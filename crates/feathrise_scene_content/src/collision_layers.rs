//! 工程碰撞表。场景保存稳定身份，物理后端单独分配位，改名与排序不影响任何引用。

use bevy::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub const COLLISION_CATALOG_PATH: &str = "config/project.collision_layers.json";

#[derive(
    Component,
    Clone,
    Copy,
    Default,
    Debug,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Serialize,
    Deserialize,
)]
#[serde(transparent)]
pub struct CollisionLayerId(pub u64);

impl CollisionLayerId {
    pub const WORLD: Self = Self(0);
    pub fn is_world(&self) -> bool {
        *self == Self::WORLD
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NamedCollisionLayer {
    pub id: CollisionLayerId,
    pub name: String,
    pub slot: u8,
    /// 工程代码创建的对象也属于真实引用，例如没有摆进场景的玩家。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CollisionResponse {
    Ignore,
    Block,
    Sense,
}

impl CollisionResponse {
    pub fn label(self) -> &'static str {
        match self {
            Self::Ignore => "忽略",
            Self::Block => "阻挡",
            Self::Sense => "感应",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Ignore => Self::Block,
            Self::Block => Self::Sense,
            Self::Sense => Self::Ignore,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollisionRule {
    pub pair: [CollisionLayerId; 2],
    pub response: CollisionResponse,
}

#[derive(Asset, TypePath, Resource, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollisionCatalog {
    pub layers: Vec<NamedCollisionLayer>,
    pub rules: Vec<CollisionRule>,
    /// 工程旧版或自定义物理查询占用的后端位，不能再分配给新的命名层。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reserved_slots: Vec<u8>,
    /// 删除后仍推进，旧草稿中的身份绝不会指向后来复用了物理位的新层。
    pub next_id: u64,
}

impl Default for CollisionCatalog {
    fn default() -> Self {
        let world = CollisionLayerId::WORLD;
        Self {
            layers: vec![NamedCollisionLayer {
                id: world,
                name: "默认环境".into(),
                slot: 0,
                source: Some("默认地形与未指定层的碰撞体".into()),
            }],
            reserved_slots: Vec::new(),
            rules: vec![CollisionRule {
                pair: [world, world],
                response: CollisionResponse::Block,
            }],
            next_id: 1,
        }
    }
}

fn pair(a: CollisionLayerId, b: CollisionLayerId) -> [CollisionLayerId; 2] {
    [a.min(b), a.max(b)]
}

impl CollisionCatalog {
    /// 作者工具在后台线程或共享写锁内读取与运行时相同的工程表，兼容未建表的旧工程。
    pub fn read(asset_root: &std::path::Path) -> Result<Self, String> {
        let path = crate::authoring_io::safe_content_path(asset_root, COLLISION_CATALOG_PATH)?;
        let catalog: Self = match std::fs::read(&path) {
            Ok(bytes) => crate::authoring_io::parse_json_bytes(&bytes)
                .map_err(|error| format!("碰撞配置格式无效：{error}"))?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(error) => return Err(format!("读取碰撞配置失败：{error}")),
        };
        catalog.validate()?;
        Ok(catalog)
    }

    pub fn layer(&self, id: CollisionLayerId) -> Option<&NamedCollisionLayer> {
        self.layers.iter().find(|layer| layer.id == id)
    }

    pub fn response(&self, a: CollisionLayerId, b: CollisionLayerId) -> CollisionResponse {
        self.rules
            .iter()
            .find(|rule| rule.pair == pair(a, b))
            .map_or(CollisionResponse::Ignore, |r| r.response)
    }

    pub fn set_response(
        &mut self,
        a: CollisionLayerId,
        b: CollisionLayerId,
        value: CollisionResponse,
    ) -> Result<(), String> {
        if self.layer(a).is_none() || self.layer(b).is_none() {
            return Err("碰撞层已不存在".into());
        }
        let key = pair(a, b);
        self.rules.retain(|r| r.pair != key);
        if value != CollisionResponse::Ignore {
            self.rules.push(CollisionRule {
                pair: key,
                response: value,
            });
        }
        Ok(())
    }

    fn check_name(&self, name: &str, except: Option<CollisionLayerId>) -> Result<(), String> {
        if name.trim().is_empty() || name.chars().any(char::is_control) {
            return Err("请输入有效的碰撞层名称".into());
        }
        if self
            .layers
            .iter()
            .any(|l| Some(l.id) != except && l.name == name.trim())
        {
            return Err("碰撞层名称重复".into());
        }
        Ok(())
    }

    pub fn add(&mut self, name: &str) -> Result<CollisionLayerId, String> {
        self.check_name(name, None)?;
        // Avian 的单一归属和过滤使用 32 位；删除释放的是物理位，身份始终独立。
        let slot = (0..32)
            .find(|slot| {
                !self.reserved_slots.contains(slot) && self.layers.iter().all(|l| l.slot != *slot)
            })
            .ok_or("工程可分配的物理碰撞层均已使用")?;
        let id = CollisionLayerId(self.next_id);
        self.next_id = self.next_id.checked_add(1).ok_or("碰撞层身份已耗尽")?;
        self.layers.push(NamedCollisionLayer {
            id,
            name: name.trim().into(),
            slot,
            source: None,
        });
        Ok(id)
    }

    pub fn rename(&mut self, id: CollisionLayerId, name: &str) -> Result<(), String> {
        self.check_name(name, Some(id))?;
        self.layers
            .iter_mut()
            .find(|l| l.id == id)
            .ok_or("碰撞层已不存在")?
            .name = name.trim().into();
        Ok(())
    }

    pub fn remove(&mut self, id: CollisionLayerId) -> Result<(), String> {
        let layer = self.layer(id).ok_or("碰撞层已不存在")?;
        if id.is_world() || layer.source.is_some() {
            return Err("工程内置对象正在引用该层".into());
        }
        self.layers.retain(|l| l.id != id);
        self.rules.retain(|r| !r.pair.contains(&id));
        Ok(())
    }

    pub fn validate(&self) -> Result<(), String> {
        let mut ids = BTreeSet::new();
        let mut slots = BTreeSet::new();
        for &slot in &self.reserved_slots {
            if slot >= 32 || !slots.insert(slot) {
                return Err("保留物理位无效或重复".into());
            }
        }
        for l in &self.layers {
            self.check_name(&l.name, Some(l.id))?;
            if l.slot >= 32 || l.id.0 >= self.next_id || !ids.insert(l.id) || !slots.insert(l.slot)
            {
                return Err("碰撞层身份或物理位无效、重复".into());
            }
        }
        if self
            .layer(CollisionLayerId::WORLD)
            .is_none_or(|l| l.slot != 0)
        {
            return Err("工程缺少默认环境层".into());
        }
        let mut pairs = BTreeSet::new();
        for r in &self.rules {
            let [a, b] = r.pair;
            if a > b || !ids.contains(&a) || !ids.contains(&b) || !pairs.insert(r.pair) {
                return Err("碰撞关系重复或引用了无效层".into());
            }
        }
        Ok(())
    }

    /// 一次编译该层的阻挡和感应过滤。未参与工程配置的旧应用层保留其原有双向过滤。
    pub fn masks(&self, id: CollisionLayerId) -> Option<(u32, u32, u32)> {
        let membership = 1u32 << self.layer(id)?.slot;
        let mut block = u32::MAX;
        let mut sense = 0;
        for target in &self.layers {
            let bit = 1u32 << target.slot;
            match self.response(id, target.id) {
                CollisionResponse::Block => (),
                CollisionResponse::Ignore => block &= !bit,
                CollisionResponse::Sense => {
                    block &= !bit;
                    sense |= bit;
                }
            }
        }
        Some((membership, block, sense))
    }
}

#[derive(Resource)]
struct CatalogHandle(Handle<CollisionCatalog>);

pub(crate) fn install(app: &mut App) {
    app.init_resource::<CollisionCatalog>()
        .init_asset::<CollisionCatalog>()
        .init_asset_loader::<crate::loaders::CollisionCatalogLoader>()
        .add_systems(
            Startup,
            |mut commands: Commands, server: Res<AssetServer>| {
                commands.insert_resource(CatalogHandle(server.load(COLLISION_CATALOG_PATH)));
            },
        )
        .add_systems(
            Update,
            |handle: Option<Res<CatalogHandle>>,
             assets: Res<Assets<CollisionCatalog>>,
             mut events: MessageReader<AssetEvent<CollisionCatalog>>,
             mut active: ResMut<CollisionCatalog>| {
                let Some(handle) = handle else {
                    return;
                };
                if events
                    .read()
                    .any(|e| e.is_added(handle.0.id()) || e.is_modified(handle.0.id()))
                    && let Some(catalog) = assets.get(&handle.0)
                {
                    match catalog.validate() {
                        Ok(()) => {
                            active.set_if_neq(catalog.clone());
                        }
                        Err(error) => warn!("碰撞表无效，保留上次配置：{error}"),
                    }
                }
            },
        );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collision_layers_keep_references_and_responses_across_renames_and_slot_reuse() {
        let mut table = CollisionCatalog::default();
        table.reserved_slots = vec![1, 2];
        let a = table.add("玩家").unwrap();
        assert_eq!(table.layer(a).unwrap().slot, 3);
        let b = table.add("掉落物").unwrap();
        table.set_response(a, b, CollisionResponse::Sense).unwrap();
        table
            .set_response(b, CollisionLayerId::WORLD, CollisionResponse::Block)
            .unwrap();
        table.rename(b, "战利品").unwrap();
        assert_eq!(table.response(b, a), CollisionResponse::Sense);
        assert_eq!(
            table.rules.iter().filter(|r| r.pair == pair(a, b)).count(),
            1
        );
        let record = serde_json::from_str::<crate::ScenePlacementRecord>(
            r#"{"id":"old","translation":[0,0,0],"yaw_degrees":0,"scale":[1,1,1]}"#,
        )
        .unwrap();
        assert!(record.collision_layer.is_world());
        assert!(
            serde_json::to_value(&record)
                .unwrap()
                .get("collision_layer")
                .is_none()
        );
        let slot = table.layer(b).unwrap().slot;
        table.remove(b).unwrap();
        let new = table.add("药瓶").unwrap();
        assert_eq!(table.layer(new).unwrap().slot, slot);
        assert_ne!(new, b);
        assert_eq!(table.response(a, new), CollisionResponse::Ignore);
        table.validate().unwrap();
    }
}
