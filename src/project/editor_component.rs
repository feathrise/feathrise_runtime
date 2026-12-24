//! 工程明确注册可编辑的玩法数据。只有工程拥有 Rust 类型和构造权限，编辑器只收到字段说明。

mod reflection;
#[cfg(test)]
mod tests;

use bevy::{
    prelude::*,
    reflect::{GetTypeRegistration, TypeRegistry},
};
use feathrise_scene::{PlacementPendingInstance, ScenePlacementInstance};
use feathrise_scene_content::editor_components::ComponentCatalog;
use serde_json::Value;
use std::{any::TypeId, collections::BTreeMap};

/// 资源根下的相对路径，空串表示未绑定。工程决定何时以及按何种类型载入。
#[derive(Reflect, Default, Clone, Debug, PartialEq, Eq)]
#[reflect(Default)]
pub struct EditorAssetPath(pub String);

/// 同场景稳定摆放 ID。场景持久化不保存跨会话失效的 Entity。
#[derive(Reflect, Default, Clone, Debug, PartialEq, Eq)]
#[reflect(Default)]
pub struct EditorPlacementId(pub String);

pub trait EditorComponentAppExt {
    /// 默认使用完整 Rust 类型路径。需要跨模块改名时请显式指定稳定 ID。
    fn register_editor_component<T>(&mut self) -> &mut Self
    where
        T: Component + Reflect + GetTypeRegistration + TypePath + Default,
    {
        self.register_editor_component_as::<T>(T::type_path())
    }

    fn register_editor_component_as<T>(&mut self, id: &str) -> &mut Self
    where
        T: Component + Reflect + GetTypeRegistration + TypePath + Default;
}

type Mount = fn(&mut EntityCommands, &TypeRegistry, &Value) -> Result<(), String>;

#[derive(Resource, Default)]
struct Bindings(BTreeMap<String, (TypeId, Mount)>);

impl EditorComponentAppExt for App {
    fn register_editor_component_as<T>(&mut self, id: &str) -> &mut Self
    where
        T: Component + Reflect + GetTypeRegistration + TypePath + Default,
    {
        assert!(
            !id.trim().is_empty() && !id.chars().any(char::is_control),
            "工程组件 ID 无效"
        );
        if !self.world().contains_resource::<Bindings>() {
            self.init_resource::<Bindings>()
                .init_resource::<ComponentCatalog>()
                .add_observer(on_created)
                .add_observer(on_adopted);
        }
        let bindings = &self.world().resource::<Bindings>().0;
        let ty = TypeId::of::<T>();
        if let Some((registered, _)) = bindings.get(id) {
            assert_eq!(*registered, ty, "不同工程组件不能共用 ID {id}");
            return self;
        }
        assert!(
            !bindings.values().any(|(other, _)| *other == ty),
            "同一工程组件不能重复登记为多个 ID"
        );
        self.register_type::<T>();
        let types = self.world().resource::<AppTypeRegistry>().read();
        let field = reflection::describe(&T::default(), &types)
            .unwrap_or_else(|reason| panic!("工程组件 {id} 无法注册 · {reason}"));
        drop(types);
        self.world_mut()
            .resource_mut::<Bindings>()
            .0
            .insert(id.into(), (ty, mount::<T>));
        self.world_mut()
            .resource_mut::<ComponentCatalog>()
            .0
            .insert(id.into(), field);
        self
    }
}

fn mount<T: Component + Reflect + Default>(
    entity: &mut EntityCommands,
    types: &TypeRegistry,
    value: &Value,
) -> Result<(), String> {
    let mut component = T::default();
    reflection::apply(&mut component, types, value)?;
    entity.try_insert(component);
    Ok(())
}

// 复用根在新的候选中也会再次带上 Pending 标记。只挂载一次，否则撤销候选也会重置玩法进度。
#[derive(Component)]
struct Mounted;

// 作者直接创建的活动根与正式候选走同一入口。
fn on_created(event: On<Add<ScenePlacementInstance>>, mut bindings: PlacementBindings) {
    bindings.attach(event.entity, false);
}

// 正式采用后沿现有分帧清理游标挂载，不扫描 World。取消候选与退役根不能实例化玩法组件。
fn on_adopted(event: On<Remove<PlacementPendingInstance>>, mut bindings: PlacementBindings) {
    bindings.attach(event.entity, true);
}

#[derive(bevy::ecs::system::SystemParam)]
struct PlacementBindings<'w, 's> {
    roots: Query<'w, 's, (&'static ScenePlacementInstance, Has<PlacementPendingInstance>), Without<Mounted>>,
    bindings: Res<'w, Bindings>,
    catalog: Res<'w, ComponentCatalog>,
    types: Res<'w, AppTypeRegistry>,
    commands: Commands<'w, 's>,
}

impl PlacementBindings<'_, '_> {
    fn attach(&mut self, entity: Entity, adopted: bool) {
        let Ok((root, pending)) = self.roots.get(entity) else {
            return;
        };
        if (!adopted && pending) || !root.is_active() || root.editor_components().is_empty() {
            return;
        }
        self.commands.entity(entity).try_insert(Mounted);
        let types = self.types.read();
        for (id, data) in root.editor_components() {
            let Some((_, mount)) = self.bindings.0.get(id) else {
                warn!("摆放 {} 的工程组件 {id} 未注册，保留原数据", root.id());
                continue;
            };
            let mut value = data.clone();
            if let Err(reason) = self.catalog.0[id]
                .complete(&mut value)
                .and_then(|_| mount(&mut self.commands.entity(entity), &types, &value))
            {
                warn!("摆放 {} 的工程组件 {id} 无法挂载 · {reason}", root.id());
            }
        }
    }
}
