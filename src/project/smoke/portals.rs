//! 实启验收只回读正式传送图和已采用实体，不补造实体、不重投射线，也不改变生产加载门。

use bevy::prelude::*;
use feathrise_grounding::{GroundSnap, GroundSnapFilter, GroundSnapSource};
use feathrise_portal::{Portal, PortalAnchor, PortalLabel};
use feathrise_scene::{ScenePortalRuntimePhase, ScenePortalRuntimeStatus, SubsceneInstance};
use feathrise_scene_content::{SceneAuthorPreview, SceneContentRegistry, SceneId, ScenePortalsAsset};
use feathrise_scene_core::residency::{InstanceResourceTable, SceneInstanceOwner};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Serialize)]
pub(super) struct Report {
    pub(super) passed: bool,
    portal_count: usize,
    grounded_count: usize,
    instances: Vec<Instance>,
}

#[derive(Serialize)]
struct Instance {
    path: String,
    scene_id: String,
    applied_scene_id: Option<String>,
    phase: Option<String>,
    revision: Option<u64>,
    detail: Option<String>,
    source_count: Option<usize>,
    portal_count: usize,
    root_count: usize,
    label_count: usize,
    grounded_count: usize,
    errors: Vec<String>,
    pairs: Vec<Pair>,
}

#[derive(Serialize)]
struct Pair {
    id: Option<String>,
    name: Option<String>,
    target_scene_id: Option<String>,
    expected_xz: Option<[f32; 2]>,
    root: Point,
    label: Point,
    error: Option<&'static str>,
}

#[derive(Serialize)]
struct Point {
    entity: Option<u64>,
    position: Option<[f32; 3]>,
    pending: Option<bool>,
    ground_offset: Option<f32>,
    snapped_y: Option<f32>,
    ground_y: Option<f32>,
    hit: bool,
    state: &'static str,
}

// 世界变换可能经历父级矩阵与逆矩阵换算，允许毫米级误差和大坐标的浮点舍入。
fn close(a: f32, b: f32) -> bool {
    (a - b).abs() <= 0.001_f32.max(8.0 * f32::EPSILON * a.abs().max(b.abs()))
}

impl Point {
    fn read(world: &World, entity: Option<Entity>) -> Self {
        let snap = entity.and_then(|e| world.get::<GroundSnap>(e));
        let position = entity
            .and_then(|e| world.get::<GlobalTransform>(e))
            .map(GlobalTransform::translation);
        let snapped_y = snap.and_then(GroundSnap::snapped_y);
        let ground_offset = snap.map(GroundSnap::ground_offset);
        let ground_y = snapped_y.zip(ground_offset).map(|(y, offset)| y - offset);
        let state = match (snap, position) {
            (None, _) | (_, None) => "missing",
            (_, Some(p)) if !p.is_finite() => "invalid",
            (Some(s), _) if s.is_pending() => {
                if s.miss_reported() {
                    "miss"
                } else {
                    "waiting"
                }
            }
            (_, Some(p)) if ground_y.is_some_and(f32::is_finite) && snapped_y.is_some_and(|y| close(y, p.y)) => "hit",
            _ => "invalid",
        };
        Self {
            entity: entity.map(Entity::to_bits),
            position: position.map(|p| p.to_array()),
            pending: snap.map(GroundSnap::is_pending),
            ground_offset,
            snapped_y,
            ground_y,
            hit: state == "hit",
            state,
        }
    }

    fn same_support(&self, label: &Self) -> bool {
        let (Some(a), Some(b), Some(ya), Some(yb), Some(offset), Some(text_offset)) = (
            self.position,
            label.position,
            self.ground_y,
            label.ground_y,
            self.ground_offset,
            label.ground_offset,
        ) else {
            return false;
        };
        // 两个偏移取自实际组件。只核对共用地表与相对高度，不复制生成方配置。
        close(a[0], b[0]) && close(a[2], b[2]) && close(ya, yb) && offset >= 0.0 && offset < text_offset && a[1] < b[1]
    }
}

#[derive(Default)]
struct Members {
    roots: Vec<Entity>,
    labels: BTreeSet<Entity>,
}

fn scoped<T: Resource>(world: &World, owner: Option<Entity>) -> Option<&T> {
    match owner {
        None => world.get_resource::<T>(),
        Some(entity) => world.get_resource::<InstanceResourceTable<T>>()?.values.get(&entity),
    }
}

fn source<'a>(world: &'a World, owner: Option<Entity>, scene: &SceneId) -> Option<&'a ScenePortalsAsset> {
    // 对照运行时已加载的句柄。热切换期间不重新读取磁盘或借用同名兄弟实例的预览。
    let handles = world.get_resource::<SceneContentRegistry>()?.handles(scene)?;
    let handle = scoped::<SceneAuthorPreview>(world, owner)
        .and_then(|preview| preview.for_scene(scene))
        .map_or(&handles.portals, |preview| &preview.portals);
    world.get_resource::<Assets<ScenePortalsAsset>>()?.get(handle)
}

// 从已加载的原始记录和正式地形姿态核对水平位置，避免根与标签一起漂移仍互相印证。
fn expected_xz(
    world: &World,
    owner: Option<Entity>,
    record: &feathrise_scene_content::ScenePortalRecord,
    root: Entity,
    label: Entity,
) -> Option<[f32; 2]> {
    let position = if let Some(binding) = &record.terrain_binding {
        let source = world.get::<GroundSnapFilter>(root)?.source;
        if world.get::<GroundSnapFilter>(label)?.source != source {
            return None;
        }
        let transform = match source {
            GroundSnapSource::Instance(terrain) => {
                let object = &world.get::<feathrise_scene::TerrainObjectInstance>(terrain)?.definition;
                if object.id != binding.terrain_id || !object.enabled {
                    return None;
                }
                object.transform
            }
            GroundSnapSource::OwnScene if binding.terrain_id == feathrise_scene_content::TerrainId::legacy() => {
                default()
            }
            _ => return None,
        };
        binding.resolve(transform).ok()?.translation
    } else {
        record.position
    };
    let local = Vec3::new(position[0], 0., position[2]);
    let point = match owner {
        Some(parent) => world.get::<GlobalTransform>(parent)?.transform_point(local),
        None => local,
    };
    Some([point.x, point.z])
}

fn inspect_instance(
    world: &World,
    owner: Option<Entity>,
    scene: SceneId,
    path: String,
    mut members: Members,
) -> Instance {
    let status = scoped::<ScenePortalRuntimeStatus>(world, owner);
    let asset = source(world, owner, &scene);
    let mut errors = Vec::new();
    let portal_count = status.map_or(0, |s| s.portal_count);
    let root_count = members.roots.len();
    let label_count = members.labels.len();
    if !status.is_some_and(|s| s.phase == ScenePortalRuntimePhase::Ready && s.scene_id.as_ref() == Some(&scene)) {
        errors.push("传送图尚未就绪或已采用的场景身份不符".to_owned());
    }
    if !asset.is_some_and(|a| a.scene_id == scene) {
        errors.push("当前传送图资产缺失或来源场景不符".to_owned());
    }
    let source_count = asset.map(|a| a.portals.len());
    if source_count != Some(portal_count) || portal_count != root_count || portal_count != label_count {
        errors.push("源记录、已采用传送点、根与标签数量不一致".to_owned());
    }
    let mut expected: BTreeMap<_, _> = asset
        .into_iter()
        .flat_map(|a| &a.portals)
        .map(|p| (p.id.as_str(), p))
        .collect();
    let mut pairs = Vec::with_capacity(root_count);
    for entity in members.roots {
        let portal = world.get::<Portal>(entity);
        let anchor = world.get::<PortalAnchor>(entity);
        let root = Point::read(world, Some(entity));
        let label = Point::read(world, anchor.map(|a| a.label));
        let record = anchor.and_then(|a| expected.remove(a.id.as_str()));
        let expected_xz = anchor
            .zip(record)
            .and_then(|(a, r)| expected_xz(world, owner, r, entity, a.label));
        // 同名、同位置甚至同源实例都允许，必须由本实例的稳定 ID 和实际标签实体一一对应。
        let error = match (portal, anchor) {
            (None, _) | (_, None) => Some("缺少传送根组件或作者身份"),
            (_, Some(a)) if a.id.trim().is_empty() || record.is_none() => Some("传送点 ID 为空、重复或不属于本图"),
            (_, Some(a)) if a.label == entity || !members.labels.remove(&a.label) => Some("标签缺失、重复使用或跨实例"),
            (Some(p), Some(a)) if world.get::<PortalLabel>(a.label).is_none_or(|l| l.source() != p.label) => {
                Some("标签原文与传送根不符")
            }
            _ if root.state == "miss" || label.state == "miss" => Some("碰撞覆盖已就绪，根或标签射线未命中地面"),
            _ if !root.hit || !label.hit => Some("根或标签尚未取得与世界坐标一致的贴地结果"),
            _ if !root
                .position
                .zip(expected_xz)
                .is_some_and(|(p, [x, z])| close(p[0], x) && close(p[2], z)) =>
            {
                Some("无法核实绑定地形或水平位置与来源记录不符")
            }
            _ if !root.same_support(&label) => Some("根与标签的水平位置、地面高度或偏移不符"),
            _ => None,
        };
        pairs.push(Pair {
            id: anchor.map(|a| a.id.clone()),
            name: portal.map(|p| p.label.clone()),
            target_scene_id: portal.and_then(|p| p.target_scene_id.clone()),
            expected_xz,
            root,
            label,
            error,
        });
    }
    for id in expected.keys() {
        errors.push(format!("未装配传送点 {id}"));
    }
    for entity in members.labels {
        errors.push(format!("未配对标签 {}", entity.to_bits()));
    }
    let grounded_count = pairs.iter().filter(|p| p.error.is_none()).count();
    Instance {
        path,
        scene_id: scene.0,
        applied_scene_id: status.and_then(|s| s.scene_id.as_ref().map(ToString::to_string)),
        phase: status.map(|s| format!("{:?}", s.phase)),
        // 正式修订只在完整采用时递增，包含本实例换图前的采用，不能用日志条数推断。
        revision: status.map(|s| s.revision),
        detail: status.map(|s| s.detail.clone()),
        source_count,
        portal_count,
        root_count,
        label_count,
        grounded_count,
        errors,
        pairs,
    }
}

pub(super) fn observe(world: &mut World) -> Report {
    let map = world.resource::<super::SavedGameStartup>().scene_id.clone();
    inspect(world, map)
}

fn inspect(world: &mut World, scene: SceneId) -> Report {
    // 先列出全部已采用场景，再收集实体。一个点也没生成的场景仍须验状态和应有记录。
    let mut scopes = BTreeMap::from([(None, (scene.clone(), scene.to_string(), Members::default()))]);
    for (owner, instance) in world.query::<(Entity, &SubsceneInstance)>().iter(world) {
        if super::active_subscene(world, instance, scene.as_str()) {
            scopes.insert(
                Some(owner),
                (
                    instance.source_scene_id.clone(),
                    instance.path.to_string(),
                    Members::default(),
                ),
            );
        }
    }
    let mut query = world.query_filtered::<(
        Entity,
        Option<&SceneInstanceOwner>,
        Has<PortalLabel>,
        Has<Portal>,
        Has<PortalAnchor>,
    ), Or<(With<Portal>, With<PortalAnchor>, With<PortalLabel>)>>();
    for (entity, owner, label, portal, anchor) in query.iter(world) {
        let Some((_, _, members)) = scopes.get_mut(&owner.map(|o| o.0)) else {
            continue;
        };
        if label {
            members.labels.insert(entity);
        }
        if portal || anchor {
            members.roots.push(entity);
        }
    }
    let instances: Vec<_> = scopes
        .into_iter()
        .map(|(owner, (scene, path, members))| inspect_instance(world, owner, scene, path, members))
        .collect();
    Report {
        passed: instances
            .iter()
            .all(|s| s.errors.is_empty() && s.grounded_count == s.portal_count),
        portal_count: instances.iter().map(|s| s.portal_count).sum(),
        grounded_count: instances.iter().map(|s| s.grounded_count).sum(),
        instances,
    }
}

#[cfg(test)]
mod tests;
