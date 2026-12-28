//! 静态 GLB 网格的有界捕获、后台 Trimesh 烘焙与完整采用。
//!
//! 避免把高密洞穴交给同步 ColliderConstructorHierarchy。每帧最多复制128 KiB、
//! 访问64个节点，全域一个捕获和一个CPU槽。候选只保存已完成形状，整批可见时才
//! 安装真实 Collider；活动预览和热更保留上一完整形状直到新形状成功。

use super::{
    ScenePlacementInstance,
    components::{PlacementPendingInstance, PlacementPendingRevision, PlacementWorldInstanceReady},
    resources::{ScenePlacementRuntimeState, ScenePlacementRuntimeStatus},
    source_grounding::{SourceGroundingReady, SourceGroundingRequired},
    source_mesh_properties::{SourceMeshProperties, collision_summary},
};
use crate::{
    MeshLodAuxiliary, StaticMeshLodOriginal, SubsceneInstance,
    scenes::dynamic_scene::SubsceneRetiring,
    shared::{scene_residency::ResidentAssetReplay, world_asset_lifecycle::WorldAssetLifecycleIndex},
};
use avian3d::prelude::{Collider, ColliderConstructorHierarchyReady, ColliderDisabled, RigidBody, TrimeshFlags};
use bevy::world_serialization::{WorldAsset, WorldInstance, WorldInstanceReady};
use feathrise_scene_core::residency::{
    EntitySceneScope, InstanceAssetJournalEpoch, InstanceResMut, ResidentAssetEventReader,
    ResidentSceneEntity,
};
use bevy::{
    asset::{AssetEvent, AssetId},
    ecs::{entity_disabling::Disabled, query::Allow},
    mesh::{Indices, PrimitiveTopology, VertexAttributeValues},
    prelude::*,
    tasks::{AsyncComputeTaskPool, Task, futures::check_ready},
};
use feathrise_scene_content::MeshLodMode;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque},
    ops::Bound::{Excluded, Unbounded},
    time::Duration,
};

mod components;
mod partitioned;
mod resources;
mod source_proxy;
mod static_shape; // 真正Trimesh查询，静态质量与包围球元数据不在插入帧重算。
pub(crate) use static_shape::StaticTerrainShape; // 通用碰撞LOD只能后台适配真正静态包装，不猜测Custom几何。
mod types;
pub use components::DeferredTerrainPreviewCollider;
pub(super) use components::FormalTerrainPatchCollider;
pub(crate) use components::InstallTerrainPatchCollider;
pub use components::TerrainPatchColliderFailure;
pub(crate) use components::TerrainPatchColliderReady;
pub use components::TerrainPatchCollisionRequest;
pub(super) use components::TerrainColliderProxy;
pub(crate) use components::TerrainPhysicsProxy;
pub(crate) use components::PlacementColliderOwner;
pub(crate) use components::SourceGlbPhysicsRoot;
pub(crate) use source_proxy::set_subscene_placement_collision_activity;
pub(super) use components::{PartitionColliderReady, SourceSceneCollision};
use components::{AuthorCollisionSuppression, PartitionColliderBody, PartitionColliderPreparing, ProxyCollisionSuppression, TerrainMeshSources, TerrainWorldReady};
pub(super) use partitioned::discard_ready as discard_partition_ready;
pub(super) use partitioned::discard_preparing as discard_partition_preparing;
pub(crate) use resources::TerrainCollisionGarbage;
pub(super) use resources::TerrainCollisionRuntime;
use resources::MeshChangeSweep;
use types::{Capture, CapturedMesh, CollisionMode, Cooked, CookedShape, MeshCapture, PartitionInstall};

const COPY_BYTES: usize = 128 * 1024;
const ROOTS_PER_FRAME: usize = 128; // 分帧查询预算，只控制一次推进的工作量。
const MAX_VERTICES: usize = 262_144;
const MAX_TRIANGLES: usize = 262_144;
const MAX_MESHES: usize = 32;
// Parry 的 BvhNodeData 为子树叶数保留低 30 位，高两位用于变化标记。
const PARRY_BVH_MAX_LEAVES: usize = (1 << 30) - 1;

fn sync_proxy_participation(world: &mut World, proxy: Entity, enabled: bool) {
    if world.get::<PartitionColliderBody>(proxy).is_some() {
        partitioned::set_enabled(world, proxy, enabled);
        return;
    }
    let Ok(mut proxy) = world.get_entity_mut(proxy) else { return; };
    if enabled {
        if proxy.take::<ProxyCollisionSuppression>().is_some() {
            proxy.remove::<ColliderDisabled>();
        }
    } else if !proxy.contains::<ColliderDisabled>() {
        proxy.insert((ColliderDisabled, ProxyCollisionSuppression));
    }
}

impl ScenePlacementInstance {
    /// 编辑器临时切换完整 GLB 的碰撞；只改变当前摆放拥有的独立物理根。
    pub fn set_editor_collision_participation(world: &mut World, root: Entity, enabled: bool) {
        if world.get::<Self>(root).is_none() { return; }
        if enabled {
            world.entity_mut(root).remove::<AuthorCollisionSuppression>();
        } else if world.get::<TerrainPatchCollisionRequest>(root).is_some()
            || world.get::<SourceSceneCollision>(root).is_some()
        {
            // 正在准备的新代理也读取这个标记，不会在异步结果迟到时恢复禁用碰撞。
            world.entity_mut(root).insert(AuthorCollisionSuppression);
        }
        if world.get::<SourceSceneCollision>(root).is_some() {
            source_proxy::refresh_source_proxy(world, root);
        } else if let Some(proxy) = world.get::<TerrainColliderProxy>(root).map(|proxy| proxy.0) {
            sync_proxy_participation(world, proxy, enabled);
        }
    }
}

pub(super) fn install_ready_collider(
    event: On<Insert<InstallTerrainPatchCollider>>,
    ready: Query<(
        Option<&TerrainPatchColliderReady>, Option<&PartitionColliderReady>,
        &TerrainPatchCollisionRequest, &GlobalTransform,
    )>,
    mut commands: Commands,
) {
    let Ok((single, partition, request, transform)) = ready.get(event.entity) else { return; };
    if let Some(partition) = partition.filter(|ready| ready.matches(request)) {
        partitioned::install(&mut commands, event.entity, *transform, *partition);
    } else if let Some(single) = single.filter(|ready| ready.matches(request)) {
        install_physics_proxy(
            &mut commands,
            event.entity,
            *transform,
            single.physical.clone(),
            single.lod,
            single.generation,
        );
    } else {
        return;
    }
    commands
        .entity(event.entity)
        .try_insert(FormalTerrainPatchCollider)
        .try_remove::<InstallTerrainPatchCollider>();
}

/// 物理根使用单位缩放与已烘焙顶点，Avian插入和固定步均无需重新缩放大BVH。
/// 不挂在GLB实例树下，热重建可视节点时仍保留上一完整支撑；作者根负责有界回收。
fn install_physics_proxy(
    commands: &mut Commands,
    root: Entity,
    global: GlobalTransform,
    collider: Collider,
    lod: Option<CollisionMode>,
    generation: u64,
) {
    let matrix = global.to_matrix();
    let (_, rotation, translation) = global.to_scale_rotation_translation();
    let transform = Transform {
        rotation,
        translation,
        ..default()
    };
    commands.queue(move |world: &mut World| {
        if world.get::<TerrainPatchCollisionRequest>(root).is_none_or(|request| request.generation != generation)
            || world.get::<SourceSceneCollision>(root).is_some_and(|source| source.superseded)
        {
            if let Some(mut garbage) = world.get_resource_mut::<TerrainCollisionGarbage>() {
                garbage.retain_shape(&collider);
            }
            return;
        }
        let previous = world.get::<TerrainColliderProxy>(root).map(|proxy| proxy.0);
        let existing = previous
            .filter(|entity| world.get::<TerrainPhysicsProxy>(*entity).is_some());
        if let Some(previous) = previous.filter(|_| existing.is_none()) {
            sync_proxy_participation(world, previous, false); // 从分组换回原合并路径时先释放旧的真实承托。
        }
        // Avian on_insert从GlobalTransform分解缩放；旋转矩阵的舍入残差也可能触发
        // Custom形状同步重缩放大BVH。此独占命令内先提供精确单位缩放，物理位姿显式
        // 来自Position/Rotation，再立即恢复渲染变换；任何系统都观察不到中间状态。
        let bundle = (
            collider,
            transform,
            GlobalTransform::IDENTITY,
            avian3d::prelude::Position(translation),
            avian3d::prelude::Rotation(rotation),
        );
        let source = world.get::<SourceSceneCollision>(root).is_some();
        let proxy = if let Some(existing) = existing {
            world.entity_mut(existing).insert(bundle);
            // 所有权组件不能整项替换，否则Discard观察器会回收正在复用的物理实体。
            world.get_mut::<TerrainColliderProxy>(root).unwrap().1 = matrix;
            existing
        } else {
            let proxy = world.spawn_empty().id();
            if source {
                source_proxy::tag_source_proxy(world, root, proxy);
                // 单体同样先安装禁用标记，再插入 Collider，避免候选进入真实查询树。
                world.entity_mut(proxy).insert((ColliderDisabled, ProxyCollisionSuppression));
            } else if let Some(owner) = world.get::<ResidentSceneEntity>(root).copied() {
                // 地形代理独立于可视树，也要随所属场景停放，避免切页后仍能命中上一张图。
                world.entity_mut(proxy).insert(owner);
            }
            world.entity_mut(proxy).insert((bundle, TerrainPhysicsProxy, RigidBody::Static, Name::new("三维地形独立物理根")));
            world
                .entity_mut(root)
                .insert(TerrainColliderProxy(proxy, matrix));
            proxy
        };
        world
            .entity_mut(proxy)
            .insert(GlobalTransform::from(transform));
        if world.get::<ScenePlacementInstance>(root).is_some_and(|instance| {
            !instance.is_terrain_patch() && !instance.has_building_preset()
        }) {
            world.entity_mut(proxy).insert(PlacementColliderOwner { placement: root, lod });
        }
        if source {
            source_proxy::refresh_source_proxy(world, root);
        } else if world.get::<AuthorCollisionSuppression>(root).is_some() {
            sync_proxy_participation(world, proxy, false);
        }
    });
}

/// 按实体顺序跨帧轮转，已完成项或者暂时未就绪项都不能挡住后续根。
fn poll_roots(registered: &BTreeSet<Entity>, cursor: Option<Entity>) -> impl Iterator<Item = Entity> + '_ {
    registered
        .range((cursor.map_or(Unbounded, Excluded), Unbounded))
        .chain(registered.iter())
        .take(registered.len().min(ROOTS_PER_FRAME))
        .copied()
}

/// 活动作者预览只同步已烘焙形状的位姿；缩放或资产换代仍等待后台完整结果。
pub(super) fn sync_preview_physics_pose(
    runtime: Res<TerrainCollisionRuntime>,
    mut cursor: Local<Option<Entity>>,
    roots: Query<
        (
            &TerrainPatchColliderReady,
            &TerrainPatchCollisionRequest,
            &GlobalTransform,
            &ScenePlacementInstance,
            Option<&TerrainColliderProxy>,
            Has<SourceSceneCollision>,
        ),
        (
            Without<DeferredTerrainPreviewCollider>,
            Without<FormalTerrainPatchCollider>,
            Without<PlacementPendingInstance>,
        ),
    >,
    mut commands: Commands,
) {
    if roots.is_empty() {
        return;
    }
    for root in poll_roots(&runtime.registered, *cursor) {
        *cursor = Some(root);
        let Ok((ready, request, global, instance, proxy, source)) = roots.get(root) else {
            continue;
        };
        if !instance.is_active()
            || !(instance.uses_async_mesh_collision() || source)
            || !ready.matches(request)
            || ready.scale != global.scale()
        {
            continue;
        }
        let matrix = global.to_matrix();
        if proxy.is_some_and(|proxy| proxy.1 == matrix)
            || !matrix.is_finite()
            || !matrix.inverse().is_finite()
        {
            continue;
        }
        install_physics_proxy(&mut commands, root, *global, ready.physical.clone(), ready.lod, ready.generation);
    }
}

pub(super) fn retire_physics_proxy(
    event: On<Discard<TerrainColliderProxy>>,
    roots: Query<&TerrainColliderProxy, Allow<Disabled>>,
    partition_bodies: Query<(), (With<PartitionColliderBody>, Allow<Disabled>)>,
    mut commands: Commands,
) {
    if let Ok(proxy) = roots.get(event.entity) {
        if partition_bodies.contains(proxy.0) {
            partitioned::retire(&mut commands, proxy.0);
        } else {
            commands.entity(proxy.0).try_despawn(); // 旧单体代理没有后代，可在采用帧直接撤销。
        }
    }
}

pub fn terrain_placement_collision(
    record: &feathrise_scene_content::ScenePlacementRecord,
) -> Option<(RigidBody, TerrainPatchCollisionRequest)> {
    if record.terrain_patch.is_none() && !record.asset_target.has_gltf_collision() {
        return None;
    }
    Some((
        RigidBody::Static,
        TerrainPatchCollisionRequest { generation: 1 },
    ))
}

pub(super) fn invalidate_world_ready(
    event: On<WorldInstanceReady>,
    mut roots: Query<(
        &bevy::world_serialization::WorldInstance,
        &mut TerrainPatchCollisionRequest,
    ), Without<SourceSceneCollision>>,
    mut commands: Commands,
) {
    if let Ok((instance, mut request)) = roots.get_mut(event.entity)
        && **instance == event.instance_id
    {
        request.generation = request.generation.wrapping_add(1).max(1);
        commands.entity(event.entity).insert(TerrainWorldReady);
    }
}

/// 只对正式普通 GLB 查看当前已实例化场景摘要。源节点显式开启也能启动后台碰撞请求。
pub(super) fn sync_source_world_collision(
    event: On<WorldInstanceReady>,
    context: EntitySceneScope,
    scene_assets: Option<Res<Assets<WorldAsset>>>,
    mut state: InstanceResMut<ScenePlacementRuntimeState>,
    subscenes: Query<&SubsceneInstance>,
    live_batches: Query<(), Without<SubsceneRetiring>>,
    mut epoch: Option<ResMut<InstanceAssetJournalEpoch>>,
    mut roots: Query<(
        &WorldInstance, &WorldAssetRoot, &ScenePlacementInstance, &mut SourceSceneCollision,
        Option<&TerrainPatchCollisionRequest>, Option<&PlacementPendingRevision>,
    )>,
    mut commands: Commands,
) {
    let root = event.entity;
    let Ok((instance, asset_root, placement, mut source, request, pending)) = roots.get_mut(root) else { return; };
    if **instance != event.instance_id || !(placement.is_active() || placement.is_pending()) { return; }
    let scope = context.instance(root);
    if let Some(batch) = adopted_source_batch(scope, &subscenes, placement, &source) {
        // World 热实例化可以早于外层切换。碰撞必须保持本批最初采用的形状，包括零形状。
        source.superseded = true;
        if live_batches.contains(batch) && let Some(epoch) = epoch.as_mut() {
            epoch.0 = epoch.0.wrapping_add(1);
        }
        return;
    }
    let summary = scene_assets.as_ref().and_then(|assets| assets.get(&asset_root.0)).map(collision_summary).unwrap_or_default();
    source.partitioned = summary.has_overrides;
    // 即使新源没有碰撞，也推进单调票据，避免迟到结果跨过无请求的间隙。
    source.generation = source.generation.max(request.map_or(0, |request| request.generation)).wrapping_add(1).max(1);
    let generation = source.generation;
    if !placement.asset_target().has_scene_collision() && !summary.any_enabled {
        if request.is_some() {
            commands.queue(move |world: &mut World| {
                if world.get::<SourceSceneCollision>(root).is_none_or(|source| source.generation != generation || source.superseded) { return; }
                if let Some(old) = world.get::<TerrainColliderProxy>(root).map(|proxy| proxy.0) {
                    sync_proxy_participation(world, old, false);
                }
                world.entity_mut(root).remove::<(TerrainPatchCollisionRequest, TerrainWorldReady, TerrainPatchColliderReady, TerrainPatchColliderFailure)>();
            });
        }
        return;
    }
    if !source.is_tracked()
        && let Some(state) = state.for_instance_mut(scope)
    {
        if let Some(staging) = state.staging.as_mut().filter(|staging| {
            pending.is_some_and(|pending| pending.generation == staging.generation && pending.revision == staging.revision)
        }) {
            staging.primitive_collision_roots.push(root);
            source.owner = Some(staging.root);
        } else if let Some(active) = state.active.as_mut().filter(|_| placement.is_active()) {
            active.primitive_collision_roots.push(root);
            source.owner = Some(active.root);
        }
    }
    commands.queue(move |world: &mut World| {
        if world.get::<SourceSceneCollision>(root).is_some_and(|source| source.generation == generation && !source.superseded) {
            world.entity_mut(root).insert((RigidBody::Static, TerrainPatchCollisionRequest { generation }, TerrainWorldReady));
        }
    });
}

pub(super) fn invalidate_world_root(
    event: On<Insert<WorldAssetRoot>>,
    context: EntitySceneScope,
    subscenes: Query<&SubsceneInstance>,
    mut roots: Query<(&mut TerrainPatchCollisionRequest, Option<&ScenePlacementInstance>, Option<&mut SourceSceneCollision>)>,
    mut commands: Commands,
) {
    if let Ok((mut request, placement, source)) = roots.get_mut(event.entity) {
        if let (Some(placement), Some(mut source)) = (placement, source)
            && adopted_source_batch(context.instance(event.entity), &subscenes, placement, &source).is_some()
        {
            source.superseded = true; // 新 World 就绪后才通过实际来源推进外层日志。
            return;
        }
        request.generation = request.generation.wrapping_add(1).max(1);
        commands.entity(event.entity).remove::<TerrainWorldReady>();
    }
}

fn adopted_source_batch(
    scope: Option<Entity>, subscenes: &Query<&SubsceneInstance>,
    placement: &ScenePlacementInstance, source: &SourceSceneCollision,
) -> Option<Entity> {
    if source.generation == 0 || !placement.is_active() { return None; }
    subscenes.get(scope?).ok().map(|instance| instance.batch)
}

pub(super) fn retire_ready_shape(
    event: On<Discard<TerrainPatchColliderReady>>,
    ready: Query<&TerrainPatchColliderReady, Allow<Disabled>>,
    mut garbage: ResMut<TerrainCollisionGarbage>,
) {
    if let Ok(ready) = ready.get(event.entity) {
        garbage.retain_shape(&ready.collider);
        garbage.retain_shape(&ready.physical);
    }
}

/// Avian可能为非均匀缩放创建独立形状，正式Collider自身的最后引用也交后台释放。
pub(super) fn retire_installed_shape(
    event: On<Discard<Collider>>,
    installed: Query<&Collider, (With<TerrainPhysicsProxy>, Allow<Disabled>)>,
    mut garbage: ResMut<TerrainCollisionGarbage>,
) {
    if let Ok(shape) = installed.get(event.entity) {
        garbage.retain_shape(shape);
    }
}

/// 采用边界立即撤销旧物理和请求，实体树回收随后分帧完成。
pub(super) fn retire_formal_terrain(commands: &mut Commands, roots: &[Entity]) {
    for &root in roots {
        commands
            .entity(root)
            .try_remove::<(Collider, TerrainPatchCollisionRequest)>();
    }
}

pub(super) fn register_request(
    event: On<Add<TerrainPatchCollisionRequest>>,
    mut runtime: ResMut<TerrainCollisionRuntime>,
) {
    runtime.registered.insert(event.entity);
}

pub(super) fn unregister_request(
    event: On<Remove<TerrainPatchCollisionRequest>>,
    mut runtime: ResMut<TerrainCollisionRuntime>,
    mut commands: Commands,
) {
    runtime.registered.remove(&event.entity);
    runtime.failed.remove(&event.entity);
    commands
        .entity(event.entity)
        .try_remove::<(TerrainColliderProxy, PartitionColliderPreparing, PartitionColliderReady)>();
}

enum CaptureStep {
    Pending,
    Complete,
    Invalidated,
}

// 首次登记和后续每个分帧切片都要复验。原句柄可能在两帧之间换成变形网格或交给渲染世界。
fn collision_source(mesh: &Mesh) -> Result<(&[[f32; 3]], &Indices), String> {
    if mesh.primitive_topology() != PrimitiveTopology::TriangleList
        || feathrise_scene_content::mesh::has_skin_or_morph_targets(mesh)
            .map_err(|_| "三维地形网格顶点属性无法读取")?
    {
        return Err("三维地形只接受静态三角网格".into());
    }
    let positions = mesh.try_attribute(Mesh::ATTRIBUTE_POSITION).ok()
        .and_then(VertexAttributeValues::as_float3).ok_or("三维地形位置属性无效")?;
    let indices = mesh.try_indices().map_err(|_| "三维地形缺少索引")?;
    Ok((positions, indices))
}

fn capture_step(
    capture: &mut Capture,
    meshes: &Assets<Mesh>,
    children: &Query<&Children>,
    visuals: &Query<(&Mesh3d, &GlobalTransform, Option<&ChildOf>, Option<&StaticMeshLodOriginal>), Without<MeshLodAuxiliary>>,
    properties: &Query<&SourceMeshProperties>,
) -> Result<CaptureStep, String> {
    let mut bytes = COPY_BYTES;
    let mut nodes = 64;
    let legacy_limits = !capture.streamed && !capture.scene_collision;
    while bytes > 0 {
        if let Some(current) = capture.current.as_mut() {
            let mesh = meshes
                .get(&current.handle)
                .ok_or("三维地形网格在捕获期间被移除")?;
            let (positions, indices) = collision_source(mesh)?;
            if positions.len() != current.vertex_count || indices.len() != current.index_count {
                return Err("三维地形网格在捕获期间换代".into());
            }
            let from = current.mesh.vertices.len();
            let end = (from + bytes / 12).min(positions.len());
            current
                .mesh.vertices
                .extend(positions[from..end].iter().map(|p| Vec3::from_array(*p)));
            bytes -= (end - from) * 12;
            if end < positions.len() {
                return Ok(CaptureStep::Pending);
            }
            let from = current.mesh.indices.len();
            let end = (from + bytes / 4).min(indices.len());
            match indices {
                Indices::U32(values) => current.mesh.indices.extend_from_slice(&values[from..end]),
                Indices::U16(values) => current.mesh
                    .indices
                    .extend(values[from..end].iter().map(|i| u32::from(*i))),
            }
            bytes -= (end - from) * 4;
            if end < indices.len() {
                return Ok(CaptureStep::Pending);
            }
            let current = capture.current.take().expect("本帧正在捕获网格");
            // 矩阵变换移交后台，不把一次完整顶点变换塞到捕获结束帧。
            capture.meshes.push(current.mesh);
            continue;
        }
        if nodes == 0 {
            return Ok(CaptureStep::Pending);
        }
        if let Some((entity, offset, count)) = capture.child_cursor {
            let Ok(children) = children.get(entity) else { return Ok(CaptureStep::Invalidated); };
            // 热更或退役可能缩短列表，不能沿用上一帧的游标拼出半套碰撞。
            if children.len() != count { return Ok(CaptureStep::Invalidated); }
            let end = (offset + nodes).min(count);
            capture.stack.extend(children.iter().skip(offset).take(end - offset));
            nodes -= end - offset;
            capture.child_cursor = (end < count).then_some((entity, end, count));
            continue; // 单个根有很多块时，子列表也分帧遍历，不能在首帧复制整条列表。
        }
        let Some(entity) = capture.stack.pop_front() else {
            return Ok(CaptureStep::Complete);
        };
        nodes -= 1;
        capture.nodes += 1;
        if legacy_limits && capture.nodes > 1024 {
            return Err("三维地形节点超过1024项预算".into());
        }
        if let Ok((visual, transform, parent, original)) = visuals.get(entity) {
            // 显示 LOD 可以在截取期间变更，物理始终读取权威原始句柄。
            let handle = original.map_or(&visual.0, |original| &original.mesh);
            let mut group = None;
            if capture.partitioned {
                let node = parent.map(ChildOf::parent);
                let properties = node.and_then(|node| properties.get(node).ok());
                // primitive 仅继承直接 glTF 节点，不把父节点策略传播到另一子网格。
                if !properties.and_then(|properties| properties.collision).unwrap_or(capture.root_collision) {
                    capture.excluded_mesh = true;
                    continue;
                }
                group = node.zip(properties.and_then(|properties| properties.collision_lod));
            }
            let Some(mesh) = meshes.get(handle) else {
                capture.stack.push_front(entity);
                capture.nodes -= 1;
                return Ok(CaptureStep::Pending);
            };
            let (positions, indices) = collision_source(mesh)?;
            let count = indices.len();
            if count == 0 || !count.is_multiple_of(3) {
                return Err("三维地形索引不是非空三角列表".into());
            }
            capture.vertices = capture
                .vertices
                .checked_add(positions.len())
                .ok_or("三维地形顶点数量溢出")?;
            capture.triangles = capture
                .triangles
                .checked_add(count / 3)
                .ok_or("三维地形三角数量溢出")?;
            if legacy_limits
                && (capture.vertices > MAX_VERTICES
                    || capture.triangles > MAX_TRIANGLES
                    || capture.meshes.len() >= MAX_MESHES)
            {
                return Err("三维地形超过单实例网格/顶点/三角预算，请拆分资产".into());
            }
            if capture.scene_collision && !capture.partitioned {
                if u32::try_from(capture.vertices).is_err() {
                    return Err("顶点总数超出三角网格的32位索引表示范围".into());
                }
                if capture.triangles > PARRY_BVH_MAX_LEAVES {
                    return Err("三角面总数超出 Parry 碰撞树的叶数表示范围".into());
                }
            }
            let mut vertices = Vec::new();
            let mut indices = Vec::new();
            if capture.scene_collision {
                // 先预留空缓冲，再按帧复制，避免密集资产扩容时搬运此前已捕获的数据。
                vertices.try_reserve_exact(positions.len())
                    .map_err(|error| format!("顶点缓冲分配失败：{error}"))?;
                indices.try_reserve_exact(count)
                    .map_err(|error| format!("三角索引缓冲分配失败：{error}"))?;
            }
            capture.sources.insert(handle.id());
            capture.mesh_entities.push((entity, handle.clone()));
            capture.current = Some(MeshCapture {
                handle: handle.clone(),
                vertex_count: positions.len(),
                index_count: count,
                mesh: CapturedMesh {
                    matrix: capture.inverse_root * transform.to_matrix(),
                    vertices,
                    indices,
                    group,
                },
            });
        }
        if let Ok(children) = children.get(entity) {
            if legacy_limits && capture.stack.len() + children.len() > 1024 {
                return Err("三维地形节点超过1024项预算".into());
            }
            capture.child_cursor = Some((entity, 0, children.len()));
        }
    }
    Ok(CaptureStep::Pending)
}

// 与顶点数组同属唯一捕获快照；只在后台使用矩阵。
fn cook(capture: Capture) -> Cooked {
    let single = |meshes, lod| {
        cook_meshes(meshes, capture.streamed, capture.scale)
            .map(|(collider, physical)| CookedShape::Single { collider, physical, lod })
    };
    let shape = if capture.partitioned {
        if capture.meshes.is_empty() && !capture.excluded_mesh {
            Err("GLB 没有可用的真实网格".into())
        } else {
            let mut groups = BTreeMap::<_, (_, Vec<_>)>::new();
            for mesh in capture.meshes {
                let (key, policy) = mesh.group.unzip();
                groups.entry(key).or_insert_with(|| (policy, Vec::new())).1.push(mesh);
            }
            let (originals, mut groups): (Vec<_>, Vec<_>) = groups.into_values()
                .partition(|(lod, _)| *lod == Some(MeshLodMode::Disabled));
            // 保原没有各自的近区及接触回退。只合并彼此分离且索引可表示的网格，避免焊接改变接缝法线。
            // 自适应档位即使参数相同，也需要原有各自的空间范围和接触判断。
            if originals.len() > 1 && u32::try_from(capture.vertices).is_ok()
                && capture.triangles <= PARRY_BVH_MAX_LEAVES && original_bounds_are_disjoint(&originals)
            {
                groups.push((Some(MeshLodMode::Disabled), originals.into_iter().flat_map(|(_, meshes)| meshes).collect()));
            } else {
                groups.extend(originals);
            }
            if groups.len() == 1 {
                // 单形状只在正式采用时登记，无需跨帧预放一个禁用刚体与子代理。
                let (lod, meshes) = groups.pop().expect("已有唯一碰撞组");
                single(meshes, lod)
            } else {
                groups.into_iter().map(|(lod, meshes)| {
                    cook_meshes(meshes, false, capture.scale).map(|(_, physical)| (physical, lod))
                }).collect::<Result<_, _>>().map(CookedShape::Partitioned)
            }
        }
    } else {
        single(capture.meshes, None)
    };
    Cooked {
        root: capture.root,
        generation: capture.generation,
        inverse_root: capture.inverse_root,
        scale: capture.scale,
        shape,
        meshes: capture.mesh_entities.into(),
    }
}

fn original_bounds_are_disjoint(groups: &[(Option<CollisionMode>, Vec<CapturedMesh>)]) -> bool {
    use avian3d::parry::{bounding_volume::Aabb, partitioning::Bvh};

    let mut bounds = Bvh::default();
    groups.iter().enumerate().all(|(index, (_, meshes))| {
        let aabb = Aabb::from_points(meshes.iter().flat_map(|mesh| {
            mesh.vertices.iter().map(|&point| mesh.matrix.transform_point3(point))
        }));
        if !aabb.mins.is_finite() || !aabb.maxs.is_finite() || bounds.intersect_aabb(&aabb).next().is_some() {
            return false;
        }
        bounds.insert(aabb, index as u32); // 组数不超过上面已核验的三角数。
        true
    })
}

fn cook_meshes(meshes: Vec<CapturedMesh>, streamed: bool, scale: Vec3) -> Result<(Collider, Collider), String> {
        if meshes.is_empty() {
            return Err("三维地形没有可用的真实网格".into());
        }
        let (vertex_count, triangle_count) = meshes.iter().try_fold((0usize, 0usize), |(vertices, triangles), mesh| {
            Some((vertices.checked_add(mesh.vertices.len())?, triangles.checked_add(mesh.indices.len() / 3)?))
        }).ok_or("合并三角网格的容量超出表示范围")?;
        if u32::try_from(vertex_count).is_err() || triangle_count > PARRY_BVH_MAX_LEAVES {
            return Err("合并三角网格超过 Parry 的索引表示范围".into());
        }
        // 一个实例的所有primitive合并为同一个Trimesh；保留真实空腔与倒扣。
        // Parry禁止Compound嵌套Trimesh，不能按材质再包一层复合形状。
        let mut merged_vertices = Vec::new();
        merged_vertices
            .try_reserve_exact(vertex_count)
            .map_err(|e| format!("三维地形碰撞顶点内存分配失败：{e}"))?;
        let mut triangles = Vec::new();
        triangles
            .try_reserve_exact(triangle_count)
            .map_err(|e| format!("三维地形碰撞三角内存分配失败：{e}"))?;
        let mut welded = HashMap::<[u32; 3], u32>::new();
        for CapturedMesh { mut vertices, indices, matrix, .. } in meshes {
            for vertex in &mut vertices {
                *vertex = matrix.transform_point3(*vertex);
            }
            if vertices.iter().any(|p| !p.is_finite())
                || indices.iter().any(|i| *i as usize >= vertices.len())
            {
                return Err("三维地形含非有限位置或越界索引".into());
            }
            if streamed {
                // 显示块在接缝处会复制顶点；物理必须重新焊接，内边缘处理才能识别连续地面。
                let mut remap = Vec::with_capacity(vertices.len());
                for vertex in vertices {
                    let key = vertex
                        .to_array()
                        .map(|v| if v == 0. { 0 } else { v.to_bits() });
                    let next = u32::try_from(merged_vertices.len())
                        .map_err(|_| "三维地形碰撞超出32位顶点索引格式")?;
                    let index = *welded.entry(key).or_insert_with(|| {
                        merged_vertices.push(vertex);
                        next
                    });
                    remap.push(index);
                }
                triangles.extend(indices.chunks_exact(3).map(|i| {
                    [
                        remap[i[0] as usize],
                        remap[i[1] as usize],
                        remap[i[2] as usize],
                    ]
                }));
                continue;
            }
            let base = u32::try_from(merged_vertices.len())
                .map_err(|_| "三维地形碰撞超出32位顶点索引格式")?;
            if merged_vertices
                .len()
                .checked_add(vertices.len())
                .is_none_or(|n| n > u32::MAX as usize)
            {
                return Err("三维地形碰撞超出32位顶点索引格式".into());
            }
            triangles.extend(
                indices
                    .chunks_exact(3)
                    .map(|i| [i[0] + base, i[1] + base, i[2] + base]),
            );
            merged_vertices.extend(vertices);
        }
        let mesh = avian3d::parry::shape::TriMesh::with_flags(
            merged_vertices,
            triangles,
            TrimeshFlags::FIX_INTERNAL_EDGES.into(),
        )
        .map_err(|error| format!("三维地形三角网格无法烘焙：{error}"))?;
        let query = static_shape::StaticTerrainShape::new(mesh);
        let physical = if scale == Vec3::ONE {
            avian3d::parry::shape::SharedShape::new(query.clone())
        } else {
            avian3d::parry::shape::SharedShape(std::sync::Arc::from(
                avian3d::parry::shape::Shape::scale_dyn(&query, scale, 10)
                    .expect("已校验正缩放Trimesh"),
            ))
        };
        Ok((
            Collider::from(avian3d::parry::shape::SharedShape::new(query)),
            Collider::from(physical),
        ))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn drive_terrain_collision(
    mut commands: Commands,
    mut runtime: ResMut<TerrainCollisionRuntime>,
    meshes: Res<Assets<Mesh>>,
    (mut events, replay, time): (ResidentAssetEventReader<Mesh>, ResidentAssetReplay<Mesh>, Res<Time<Real>>),
    (children, cleanup_children): (Query<&Children>, Query<&Children, Allow<Disabled>>),
    visuals: Query<(&Mesh3d, &GlobalTransform, Option<&ChildOf>, Option<&StaticMeshLodOriginal>), Without<MeshLodAuxiliary>>,
    properties: Query<&SourceMeshProperties>,
    mut roots: Query<(
        Entity,
        &mut TerrainPatchCollisionRequest,
        &ScenePlacementInstance,
        Option<&WorldAssetRoot>,
        Option<&TerrainWorldReady>,
        Option<&TerrainPatchColliderReady>,
        Option<&TerrainMeshSources>,
        &GlobalTransform,
        Option<&FormalTerrainPatchCollider>,
        Option<&mut SourceSceneCollision>,
        Option<&PartitionColliderReady>,
        Has<SourceGroundingRequired>,
        Option<&SourceGroundingReady>,
    )>,
    mut state: InstanceResMut<ScenePlacementRuntimeState>,
    mut status: InstanceResMut<ScenePlacementRuntimeStatus>,
    mut garbage: ResMut<TerrainCollisionGarbage>,
    world_assets: Option<Res<WorldAssetLifecycleIndex>>,
    (context, subscenes, live_batches, mut epoch, pending_roots): (
        EntitySceneScope, Query<&SubsceneInstance>, Query<(), Without<SubsceneRetiring>>,
        Option<ResMut<InstanceAssetJournalEpoch>>, Query<&PlacementPendingRevision>,
    ),
    deferred: Query<(), With<DeferredTerrainPreviewCollider>>,
    uploading: Query<(), With<super::terrain_mesh_upload::TerrainMeshUpload>>,
    fields: Query<&crate::VolumeSurfaceFields>,
) {
    // 内层摆放在分帧退役期间还可被查询。外层撤回后，任何捕获或回执都不能再推进它。
    let source_current = |root, source: Option<&SourceSceneCollision>| {
        source.is_none_or(|source| !source.superseded)
            && context.instance(root).and_then(|owner| subscenes.get(owner).ok())
                .is_none_or(|instance| live_batches.contains(instance.batch))
    };
    let grounded = |required: bool, ready: Option<&SourceGroundingReady>, root: Entity, world: Option<&WorldAssetRoot>| {
        !required || ready.zip(world).is_some_and(|(ready, world)| {
            world_assets.as_ref().and_then(|lifecycle| lifecycle.current_ready_epoch(root, world.0.id())) == Some(ready.0)
        })
    };
    // 暖切已停放的代理也按叶回收，不能因默认查询过滤 Disabled 而整树递归销毁。
    partitioned::cleanup(&mut commands, &mut garbage, &cleanup_children);
    let mesh_events_caught_up = {
        let runtime = &mut *runtime;
        // Bevy消息只有短寿命，先合并真实换代ID，再分帧撤销受影响根的旧就绪证明。
        runtime.pending_mesh_changes.extend(events.read_invalidations().filter_map(|event| match event {
            AssetEvent::Modified { id } | AssetEvent::Removed { id } => Some(*id),
            _ => None,
        }));
        if runtime.mesh_sweep.is_none() && !runtime.pending_mesh_changes.is_empty() {
            runtime.mesh_sweep = Some(MeshChangeSweep {
                changed: std::mem::take(&mut runtime.pending_mesh_changes),
                cursor: None,
            });
        }
        if let Some(sweep) = &mut runtime.mesh_sweep {
            let mut affected_subscene = false;
            let mut remaining = runtime.registered.range((sweep.cursor.map_or(Unbounded, Excluded), Unbounded));
            for &root in remaining.by_ref().take(ROOTS_PER_FRAME) {
                sweep.cursor = Some(root);
                let Ok((_, mut request, placement, world, _, _, sources, _, _, source, ..)) = roots.get_mut(root) else { continue; };
                let source_changed = sources.is_some_and(|sources| !sources.0.is_disjoint(&sweep.changed));
                let capture_changed = runtime.capture.as_ref().is_some_and(|capture| {
                    capture.root == root && !capture.sources.is_disjoint(&sweep.changed)
                });
                if source_changed || capture_changed {
                    if let Some(mut source) = source
                        && let Some(batch) = adopted_source_batch(context.instance(root), &subscenes, placement, &source)
                    {
                        // 精确网格句柄换代也要求整批重做，不能在旧碰撞上逐模型热换。
                        source.superseded = true;
                        affected_subscene |= live_batches.contains(batch);
                        continue;
                    }
                    request.generation = request.generation.wrapping_add(1).max(1);
                    let world_epoch = world.and_then(|world| {
                        world_assets.as_ref()?.current_ready_epoch(root, world.0.id())
                    });
                    if let Some(state) = state.for_instance_mut(context.instance(root)) {
                        invalidate_candidate(root, state, &mut commands, &pending_roots, world_epoch);
                    }
                }
            }
            if remaining.next().is_none() {
                runtime.mesh_sweep = None;
            }
            if affected_subscene && let Some(epoch) = epoch.as_mut() {
                epoch.0 = epoch.0.wrapping_add(1);
            }
        }
        // 后台烘焙随场景停放，暖恢复时原生消息可能已过期。等本图的回放和根扫描都结束，
        // 再按现有请求代次采用；期间旧代理继续承托，不影响别的活动场景。
        runtime.mesh_sweep.is_none() && runtime.pending_mesh_changes.is_empty()
            && (runtime.registered.is_empty() || !replay.pending())
    };
    if state.collision_mesh_events_caught_up != mesh_events_caught_up {
        state.collision_mesh_events_caught_up = mesh_events_caught_up;
    }
    if !mesh_events_caught_up {
        return; // 队尾根还可能持有旧形状，暂不继续捕获或采用后台完成值。
    }
    // 休眠时系统不运行，回放和扫尾帧也没有采用资格，不能把切到别页的时间记成工作超时。
    if let Some((_, _, elapsed)) = &mut runtime.active_time {
        *elapsed += time.delta();
    }
    if let Some((root, generation, elapsed)) = runtime.active_time
        && elapsed.as_secs() >= 30
        && roots
            .get(root)
            .is_ok_and(|(_, request, instance, _, _, _, _, _, _, source, ..)| {
                request.generation == generation && source_current(root, source)
                    && !instance.terrain_patch().is_some_and(|p| p.streamed_volume)
            })
        && runtime.failed.get(&root) != Some(&generation)
    {
        runtime.failed.insert(root, generation);
        reject(
            root, context.instance(root), &pending_roots,
            &mut state,
            &mut status,
            "三维地形碰撞准备超过30秒，保留上一完整形状".into(),
        );
    }
    if runtime
        .release
        .as_mut()
        .is_some_and(|task| check_ready(task).is_some())
    {
        runtime.release = None;
    }
    if runtime.release.is_some() {
        return;
    }
    if !garbage.shapes.is_empty() {
        let shapes = std::mem::take(&mut garbage.shapes);
        runtime.release = Some(AsyncComputeTaskPool::get().spawn(async move {
            drop(shapes);
        }));
        return;
    } // 同域单飞释放槽，不为每根创建任务。
    if let Some(mut install) = runtime.partition.take() {
        let root = install.root;
        let valid = roots.get(root).ok().filter(|(_, request, _, world, _, _, _, global, _, source, _, requires_ground, ground)| {
            request.generation == install.generation && global.to_matrix().inverse() == install.inverse_root
                && source_current(root, *source)
                && grounded(*requires_ground, *ground, root, *world)
        });
        let Some((_, _, instance, _, _, _, _, global, _, _, _, _, _)) = valid else {
            if let Some(body) = install.body { partitioned::retire(&mut commands, body); }
            commands.entity(root).try_remove::<PartitionColliderPreparing>();
            runtime.release = Some(AsyncComputeTaskPool::get().spawn(async move { drop(install); }));
            return;
        };
        let Some(ready) = partitioned::prepare(&mut install, &mut commands, *global) else {
            runtime.partition = Some(install);
            advance_candidate_progress(root, context.instance(root), &pending_roots, &mut state, &mut status);
            return;
        };
        commands.entity(root)
            .try_remove::<(TerrainPatchColliderFailure, TerrainPatchColliderReady)>()
            .try_insert(ready)
            .try_remove::<PartitionColliderPreparing>();
        let pending = advance_candidate_progress(root, context.instance(root), &pending_roots, &mut state, &mut status);
        if !pending && instance.is_active() && !deferred.contains(root) {
            partitioned::install(&mut commands, root, *global, ready);
        }
        commands.trigger(ColliderConstructorHierarchyReady { entity: root });
        return;
    }
    let mut completed_root = None;
    if let Some(result) = runtime.task.as_mut().and_then(check_ready) {
        runtime.task = None;
        runtime.active_time = None;
        let valid = runtime.failed.get(&result.root) != Some(&result.generation)
            && roots.get(result.root).is_ok_and(
                |(_, request, instance, world, _, _, _, transform, _, source, _, requires_ground, ground)| {
                    request.generation == result.generation
                        && (instance.uses_async_mesh_collision() || source.is_some())
                        && source_current(result.root, source)
                        && transform.to_matrix().inverse() == result.inverse_root
                        && grounded(requires_ground, ground, result.root, world)
                },
            );
        if !valid {
            runtime.release = Some(AsyncComputeTaskPool::get().spawn(async move {
                drop(result);
            }));
            return;
        }
        match result.shape {
            Ok(CookedShape::Partitioned(shapes)) => {
                runtime.partition = Some(PartitionInstall {
                    root: result.root, generation: result.generation, inverse_root: result.inverse_root,
                    scale: result.scale, body: None, shapes,
                });
                return;
            }
            Ok(CookedShape::Single { collider, physical, lod }) => {
                completed_root = Some(result.root); // Ready命令尚未应用，本帧无需把刚完成的根再次排队。
                let pending = advance_candidate_progress(result.root, context.instance(result.root), &pending_roots, &mut state, &mut status);
                let update_active = !pending && roots.get(result.root).is_ok_and(|(_, _, instance, _, _, _, _, _, formal, source, ..)| {
                    instance.is_active()
                        && (formal.is_none() || source.is_some()
                            || (!instance.is_terrain_patch() && instance.asset_target().has_gltf_collision()))
                });
                // 完整模型热更无需地形拓扑接管，可在新形状准备完成后更新活动代理。
                if update_active && !deferred.contains(result.root) {
                    let global = *roots.get(result.root).expect("已复验当前根").7;
                    install_physics_proxy(&mut commands, result.root, global, physical.clone(), lod, result.generation);
                }
                commands
                    .entity(result.root)
                    .try_remove::<(TerrainPatchColliderFailure, PartitionColliderReady)>()
                    .try_insert(TerrainPatchColliderReady {
                        collider,
                        physical,
                        lod,
                        scale: result.scale,
                        generation: result.generation,
                        meshes: result.meshes,
                        surface_ready: !fields.get(result.root).is_ok_and(|f| f.0.cell_size > 0.),
                    });
                commands.trigger(ColliderConstructorHierarchyReady {
                    entity: result.root,
                });
            }
            Err(error) => {
                runtime.failed.insert(result.root, result.generation);
                commands
                    .entity(result.root)
                    .insert(TerrainPatchColliderFailure(error.clone()));
                reject(
                    result.root, context.instance(result.root), &pending_roots,
                    &mut state,
                    &mut status,
                    format!("三维地形碰撞失败：{error}"),
                );
            }
        }
    }
    if runtime.task.is_some() {
        return;
    }
    if runtime.capture.as_ref().is_some_and(|capture| {
        runtime.failed.get(&capture.root) == Some(&capture.generation)
            || roots
                .get(capture.root)
            .map_or(true, |(_, request, _, world, _, _, _, transform, _, source, _, requires_ground, ground)| {
                    request.generation != capture.generation
                        || transform.to_matrix().inverse() != capture.inverse_root
                        || !source_current(capture.root, source)
                        || !grounded(requires_ground, ground, capture.root, world)
                })
    }) {
        runtime.active_time = None;
        let capture = runtime.capture.take();
        runtime.release = Some(AsyncComputeTaskPool::get().spawn(async move {
            drop(capture);
        }));
        return;
    }
    if runtime.capture.is_none() {
        let runtime = &mut *runtime;
        for root in poll_roots(&runtime.registered, runtime.capture_cursor) {
            runtime.capture_cursor = Some(root);
            if completed_root == Some(root) {
                continue;
            }
            let Ok((root, request, instance, world, world_ready, ready, _, transform, _, source, partition, requires_ground, ground)) =
                roots.get(root)
            else {
                continue;
            };
            if !(instance.uses_async_mesh_collision() || source.is_some())
                || !source_current(root, source)
                || uploading.contains(root)
                || (world.is_some() && world_ready.is_none())
                || !grounded(requires_ground, ground, root, world)
                || ready.is_some_and(|ready| {
                    ready.generation == request.generation && ready.scale == transform.scale()
                })
                || partition.is_some_and(|ready| ready.matches(request) && ready.scale == transform.scale())
                || runtime.failed.get(&root) == Some(&request.generation)
            {
                continue;
            }
            let root_collision = instance.asset_target().has_gltf_collision();
            let partitioned = source.is_some_and(|source| source.partitioned);
            let scene_collision = !instance.is_terrain_patch() && (root_collision || partitioned);
            runtime.capture = Some(Capture {
                root,
                generation: request.generation,
                inverse_root: transform.to_matrix().inverse(),
                scale: transform.scale(),
                stack: VecDeque::from([root]),
                current: None,
                meshes: Vec::new(),
                sources: HashSet::new(),
                mesh_entities: Vec::new(),
                nodes: 0,
                vertices: 0,
                triangles: 0,
                scene_collision,
                root_collision,
                partitioned,
                excluded_mesh: false,
                streamed: instance.terrain_patch().is_some_and(|p| p.streamed_volume),
                child_cursor: None,
            });
            // 普通GLB保留分帧进度和同代采用门，持续处理的大网格不受旧地形的累计秒数约束。
            runtime.active_time = (!scene_collision).then_some((root, request.generation, Duration::ZERO));
            break;
        }
    }
    let Some(capture) = runtime.capture.as_mut() else {
        return;
    };
    let before = (
        capture.nodes,
        capture.child_cursor,
        capture
            .current
            .as_ref()
            .map(|mesh| mesh.mesh.vertices.len() + mesh.mesh.indices.len()),
        capture.meshes.len(),
    );
    let result = capture_step(capture, &meshes, &children, &visuals, &properties);
    let after = (
        capture.nodes,
        capture.child_cursor,
        capture
            .current
            .as_ref()
            .map(|mesh| mesh.mesh.vertices.len() + mesh.mesh.indices.len()),
        capture.meshes.len(),
    );
    if before != after {
        advance_candidate_progress(capture.root, context.instance(capture.root), &pending_roots, &mut state, &mut status);
    }
    match result {
        Ok(CaptureStep::Pending) => {}
        Ok(CaptureStep::Complete) => {
            let mut capture = runtime.capture.take().expect("完整捕获已就绪");
            commands
                .entity(capture.root)
                .try_insert(TerrainMeshSources(std::mem::take(&mut capture.sources)));
            runtime.task = Some(AsyncComputeTaskPool::get().spawn(async move { cook(capture) }));
        }
        Ok(CaptureStep::Invalidated) => {
            runtime.active_time = None;
            let capture = runtime.capture.take();
            runtime.release = Some(AsyncComputeTaskPool::get().spawn(async move { drop(capture); }));
        }
        Err(error) => {
            let capture = runtime.capture.take().expect("错误捕获存在");
            runtime.failed.insert(capture.root, capture.generation);
            commands
                .entity(capture.root)
                .insert(TerrainPatchColliderFailure(error.clone()));
            reject(
                capture.root, context.instance(capture.root), &pending_roots,
                &mut state,
                &mut status,
                if capture.scene_collision {
                    format!("完整 GLB 碰撞捕获失败：{error}")
                } else {
                    format!("三维地形捕获失败：{error}")
                },
            );
            runtime.release = Some(AsyncComputeTaskPool::get().spawn(async move {
                drop(capture);
            }));
        }
    }
}

fn root_is_pending(
    root: Entity,
    state: &ScenePlacementRuntimeState,
    pending_roots: &Query<&PlacementPendingRevision>,
) -> bool {
    let Some(staging) = &state.staging else { return false; };
    pending_roots.get(root).is_ok_and(|pending| {
        pending.generation == staging.generation && pending.revision == staging.revision
    })
}

fn advance_candidate_progress(
    root: Entity,
    instance: Option<Entity>,
    pending_roots: &Query<&PlacementPendingRevision>,
    state: &mut InstanceResMut<ScenePlacementRuntimeState>,
    status: &mut InstanceResMut<ScenePlacementRuntimeStatus>,
) -> bool {
    // 后台推进属于真实摆放上下文，不能借父图同号修订确认子图或串写错误状态。
    let pending = state.for_instance_mut(instance).is_some_and(|state| root_is_pending(root, state, pending_roots));
    if pending && let Some(status) = status.for_instance_mut(instance) { status.advance_progress(); }
    pending
}

fn invalidate_candidate(
    root: Entity,
    state: &mut ScenePlacementRuntimeState,
    commands: &mut Commands,
    pending_roots: &Query<&PlacementPendingRevision>,
    world_epoch: Option<u64>,
) {
    if !root_is_pending(root, state, pending_roots) {
        return;
    }
    let staging = state.staging.as_mut().expect("已核对当前候选根所属修订");
    staging.ready_roots.remove(&root);
    staging.eligibility_epoch = staging.eligibility_epoch.wrapping_add(1);
    commands
        .entity(root)
        .remove::<super::components::PlacementBuildingCollisionReady>();
    if let Some(epoch) = world_epoch {
        // 只有Mesh改动时World仍就绪，重新授予同代证据供下一份碰撞参加联合结算。
        commands.entity(root).insert(PlacementWorldInstanceReady(epoch));
    }
    state.asset_retry_requested = true;
}

fn reject(
    root: Entity,
    instance: Option<Entity>,
    pending_roots: &Query<&PlacementPendingRevision>,
    state: &mut InstanceResMut<ScenePlacementRuntimeState>,
    status: &mut InstanceResMut<ScenePlacementRuntimeStatus>,
    error: String,
) {
    if let Some(state) = state.for_instance_mut(instance)
        && root_is_pending(root, state, pending_roots)
        && let Some(status) = status.for_instance_mut(instance)
    {
        super::systems::fail_revision(state, status, error);
    } else {
        warn!("{error}");
    }
}

/// 跨所有权回归只创建同代碰撞证明，不开放生产组件的换代字段。
#[cfg(test)]
pub(super) fn collision_fixture(
    generation: u64,
    collider: Collider,
    meshes: std::sync::Arc<[(Entity, Handle<Mesh>)]>,
) -> (TerrainPatchCollisionRequest, TerrainPatchColliderReady) {
    (
        TerrainPatchCollisionRequest { generation },
        TerrainPatchColliderReady {
            physical: collider.clone(),
            lod: None,
            scale: Vec3::ONE,
            collider,
            generation,
            meshes,
            surface_ready: true,
        },
    )
}

#[cfg(test)]
#[path = "terrain_collision_tests.rs"]
pub(super) mod tests;
