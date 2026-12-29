//! 固定两个准备席位驱动完整实例；保留旧完整批次，候选六域就绪后原子显示与启用碰撞。

use avian3d::prelude::{RigidBody, RigidBodyDisabled};
use bevy_tnua::TnuaNotPlatform; // Tnua按ColliderOf读取批次刚体标记，空间树仍可见的隐藏候选也不能承托角色。
use bevy::{prelude::*, tasks::{AsyncComputeTaskPool, futures_lite::future}};
use feathrise_scene_content::{ActiveDynamicScene, ExpandedSceneInstance, SceneInstanceGraph,
    SceneInstanceGraphPhase, SceneInstanceRootRequest};
use feathrise_scene_core::residency::{initialize_instance_context, retire_instance_context,
    InstanceAssetJournalEpoch, InstanceResourceTable, SceneInstanceOwner, SceneRuntimeScope, SceneSourceFrame};
use feathrise_scene_core::state::ScenePhase;
use std::{collections::BTreeMap, sync::Arc};
use super::{components::*, planning, readiness, resources::*, schedules};
use crate::shared::placement_data::{ScenePlacementRuntimeState, set_subscene_placement_collision_activity};

const PREPARATION_SLOTS: usize = 2;
const CONTEXT_BUDGET: usize = 2;
const CLEANUP_BUDGET: usize = 128;

#[cfg(test)]
mod tests;

pub(super) fn publish_startup(scene: Res<State<ScenePhase>>, status: Res<SubsceneRuntimeStatus>,
    gate: Option<ResMut<feathrise_scene_core::state::SceneStartupGate>>, progress: Option<ResMut<feathrise_scene_core::state::LoadingProgress>>) {
    let Some(mut gate) = gate else { return; };
    if gate.ready || gate.target != *scene.get() { return; }
    gate.subscenes_ready = status.ready;
    gate.subscenes_error.clone_from(&status.last_error);
    let Some(mut progress) = progress else { return; };
    if let Some(error) = gate.subscenes_error.as_deref() {
        progress.stage = feathrise_scene_core::state::LoadingStage::Failed; progress.completed = 0; progress.total = 1;
        progress.label = format!("场景内容加载失败：{error}");
    } else if !status.ready && progress.stage == feathrise_scene_core::state::LoadingStage::SceneInit {
        // 只发布真实完成的网格/子场景数量；后续碰撞、角色阶段及其他域的失败不能被覆盖。
        progress.completed = status.prepared;
        progress.total = status.total.max(1);
        progress.label = format!("网格与子场景 {}/{} · {}", status.prepared, status.total,
            status.loading_detail.as_deref().unwrap_or("正在解析场景内容"));
    }
}


fn fall_key(value: f32) -> u32 {
    let bits = value.to_bits(); if bits & 0x8000_0000 == 0 { bits ^ 0x8000_0000 } else { !bits }
}
fn fall_value(key: u32) -> f32 {
    f32::from_bits(if key & 0x8000_0000 == 0 { !key } else { key ^ 0x8000_0000 })
}
fn refresh_fall(world: &World, context: &mut Context, node: &ExpandedSceneInstance,
    thresholds: &mut std::collections::BTreeSet<(u32, Entity)>) {
    let threshold = readiness::get::<feathrise_scene_core::state::SceneFallBoundary>(world, context.entity)
        .lower_y_for_scene(ScenePhase::Active).map(|value| node.world_pose().transform_point(Vec3::new(0.0, value, 0.0)).y);
    if context.fall_death_y == threshold { return; }
    if let Some(old) = context.fall_death_y { thresholds.remove(&(fall_key(old), context.entity)); }
    if let Some(value) = threshold.filter(|value| value.is_finite()) { thresholds.insert((fall_key(value), context.entity)); }
    context.fall_death_y = threshold;
}
fn publish_fall(world: &mut World, runtime: &SubsceneRuntime) {
    let Some(scene_id) = &runtime.root_scene_id else { return; };
    let Some(handles) = world.resource::<feathrise_scene_content::SceneContentRegistry>().handles(scene_id) else { return; };
    let Some(manifest) = world.resource::<Assets<feathrise_scene_content::SceneManifestAsset>>().get(&handles.manifest) else { return; };
    let scene = *world.resource::<State<ScenePhase>>().get();
    if scene != ScenePhase::Active && runtime.active.as_ref().is_none_or(|batch| batch.contexts.is_empty()) {
        world.resource_mut::<feathrise_scene_core::state::SceneFallBoundary>().clear_for_scene(scene); return;
    }
    let minimum = world.get_resource::<super::super::clipmap::SparseHeightPageRuntime>()
        .and_then(|pages| pages.adopted_height_bounds(scene_id))
        .map_or(manifest.terrain.base_height, |bounds| bounds[0]);
    let mut threshold = (f64::from(minimum) - 16.0).max(-f64::from(f32::MAX)) as f32;
    // 根Clipmap也按已采用浮点高程；不能每帧用旧base覆盖完整页发布的深谷死亡界。
    if let Some((key, _)) = runtime.active.as_ref().and_then(|batch| batch.fall_thresholds.first()) {
        threshold = threshold.min(fall_value(*key));
    }
    world.resource_mut::<feathrise_scene_core::state::SceneFallBoundary>().set_for_scene(scene, threshold);
}


pub(super) fn publish_root(scene: Res<State<ScenePhase>>, active: Res<ActiveDynamicScene>,
    mut request: ResMut<SceneInstanceRootRequest>) {
    let scene_id = match scene.get() { ScenePhase::Active => active.scene_id.clone(),
        _ => None };
    if request.scene_id != scene_id { request.scene_id = scene_id; }
}

fn table_mut<T: Resource>(world: &mut World, entity: Entity) -> Mut<'_, T> {
    world.resource_mut::<InstanceResourceTable<T>>().map_unchanged(|table| table.values.get_mut(&entity).unwrap())
}

/// 摆放修订必须交由完整外层批次切换，不能在活动SubsceneBatch内提前安装候选盒碰撞。
/// 【功能设计】Static会按现有物理合同归并到外层刚体，因此内层候选门不能替代外层门。
/// 每类每帧最多读取128个小通知，任意数量的同帧修改只推进一次epoch；旧完整批次保留到新批次全部Ready。
pub(super) fn invalidate_submaps_for_placement_changes(
    mut events: MessageReader<AssetEvent<feathrise_scene_content::ScenePlacementsAsset>>,
    mut glb_events: MessageReader<AssetEvent<feathrise_scene_content::SceneMotionAsset>>,
    asset_server: Res<AssetServer>,
    mut rebuilds: MessageReader<crate::ScenePlacementRebuildRequest>,
    buildings: Option<Res<feathrise_scene_content::BuildingPresetRegistry>>,
    author_preview: Option<Res<feathrise_scene_content::SceneAuthorPreview>>,
    mut previous: Local<PlacementBatchInputs>,
    mut epoch: ResMut<InstanceAssetJournalEpoch>,
) {
    let mut changed = false;
    for event in events.read().take(128) {
        if let AssetEvent::Modified { id } | AssetEvent::Removed { id } = *event {
            changed |= asset_server.get_path(id).is_none_or(|path| {
                path.path().extension().and_then(|ext| ext.to_str()) != Some("glb")
            });
        }
    }
    if !events.is_empty() { events.clear(); changed = true; } // 通知溢出也完整重建，不扫描无界消息尾部。
    for event in glb_events.read().take(128) {
        if let AssetEvent::Modified { id } | AssetEvent::Removed { id } = *event {
            // 正式主 GLB 只在完整摆放和动画入库时更新外层子场景批次。
            changed |= asset_server.get_path(id).is_some_and(|path| path.label().is_none());
        }
    }
    if !glb_events.is_empty() { glb_events.clear(); changed = true; }
    for _ in rebuilds.read().take(128) { changed = true; }
    if !rebuilds.is_empty() { rebuilds.clear(); changed = true; }
    let revision = buildings.as_deref().map(|registry| registry.revision);
    let author_document = author_preview.as_deref().and_then(|preview| preview.active.as_ref())
        .map(|input| (input.scene_id.clone(), input.placements.id()));
    changed |= previous.initialized && (previous.building_revision != revision || previous.author_document != author_document);
    previous.building_revision = revision;
    previous.author_document = author_document;
    previous.initialized = true;
    if changed { epoch.0 = epoch.0.wrapping_add(1); }
}

#[derive(Default)]
pub(super) struct PlacementBatchInputs {
    initialized: bool,
    building_revision: Option<u64>,
    author_document: Option<(feathrise_scene_content::SceneId, bevy::asset::AssetId<feathrise_scene_content::ScenePlacementsAsset>)>,
}

fn begin_batch(world: &mut World, runtime: &mut SubsceneRuntime, revision: u64,
    graph: Arc<[ExpandedSceneInstance]>) -> Batch {
    runtime.generation = runtime.generation.wrapping_add(1);
    let scene = *world.resource::<State<ScenePhase>>().get();
    let root = world.spawn((Name::new("子场景完整隐藏候选"), SubsceneBatch,
        Transform::IDENTITY, Visibility::Hidden, RigidBody::Static, RigidBodyDisabled, TnuaNotPlatform,
        DespawnOnExit(scene))).id();
    Batch { root, graph, revision, ground_revision: 0, next: 1, contexts: Vec::new(), index: BTreeMap::new(),
        leases: Vec::new(), cursor: 0, prepared: 0, fall_thresholds: Default::default(), cleanup: Vec::new(), retirement_cursor: 0, cleanup_started: false }
}

fn hide(world: &mut World, batch: &Batch) {
    if let Ok(mut root) = world.get_entity_mut(batch.root) {
        root.insert((Visibility::Hidden, RigidBodyDisabled, TnuaNotPlatform, SubsceneRetiring))
            .remove::<SubsceneActive>();
    }
    sync_placement_collisions(world, batch);
}

fn sync_placement_collisions(world: &mut World, batch: &Batch) {
    // 只访问本批次掌握的上下文与其正式碰撞。退役游标晚于本次同步，不延长旧形状的可见期。
    let active = world.get::<SubsceneActive>(batch.root).is_some();
    for context in &batch.contexts {
        set_subscene_placement_collision_activity(world, batch.root, context.entity);
        super::super::terrain_topology::sync_volume_collision(world, context.entity, active);
    }
    world.flush(); // 固定步前完成撤回与安装，不能让原始射线多命中旧窗口一帧。
}

/// epoch在候选构造期间也可能换代；已Ready的旧上下文不能混入新修订后整体发布。
fn retire_stale_candidate(world: &mut World, runtime: &mut SubsceneRuntime, revision: u64, epoch: u64) {
    if runtime.candidate.as_ref().is_some_and(|batch| batch.revision != revision || runtime.journal_epoch != epoch)
        && runtime.retired.is_empty()
    {
        let batch = runtime.candidate.take().unwrap();
        hide(world, &batch);
        runtime.retired.push_back(batch);
    }
}

/// 批次内上下文只追加，记录直系地形的席位下标即可精确找到正在编辑的实例。
#[derive(Component)]
struct TerrainContext(usize);

fn pending_volume_owner(world: &World, active: &Batch) -> Option<usize> {
    if !world.get_resource::<crate::TerrainVolumeStreamControl>()?.editing { return None; }
    let request = world.get_resource::<crate::TerrainVolumePreviewRequest>()?;
    let target = request.target.as_ref()?;
    if request.is_adopted(target.entity, target.removal) { return None; }
    let owner = world.get::<SceneInstanceOwner>(target.entity)?.0;
    let node = world.get::<SubsceneInstance>(owner)?;
    let selected = super::TerrainObjectAuthoringTarget::selected(world.get_resource(), &target.scene_id);
    if node.batch != active.root || node.source_scene_id != target.scene_id
        || node.path.terrain_id.as_ref() != Some(selected)
        || world.get_resource::<ActiveDynamicScene>()?.scene_id.as_ref() != Some(&target.scene_id)
    {
        return None;
    }
    Some(world.get::<TerrainContext>(owner)?.0)
}

/// 笔触可能在候选创建后到达，撤销还会借用旧原生根。让真正的所有者先结清，
/// 仍然只借用两个已有席位，不抢占在途计算，不顺序遍历整份实例目录。
fn settle_volume_owner(world: &World, runtime: &mut SubsceneRuntime) -> bool {
    let (Some(active), Some(next)) = (&mut runtime.active, &mut runtime.candidate) else { return false; };
    let Some(owner) = pending_volume_owner(world, active) else { return false; };
    if !active.leases.contains(&owner) {
        if active.leases.len() + next.leases.len() >= PREPARATION_SLOTS {
            for batch in [&mut *next, &mut *active] {
                if let Some(empty) = batch.leases.iter().position(|&i| !readiness::busy(world, batch.contexts[i].entity)) {
                    batch.leases.swap_remove(empty);
                    break;
                }
            }
        }
        if active.leases.len() + next.leases.len() < PREPARATION_SLOTS {
            active.leases.push(owner);
        }
    }
    true
}

fn create_contexts(world: &mut World, generation: u64, batch: &mut Batch, previous: Option<&Batch>) {
    for _ in 0..CONTEXT_BUDGET {
        let Some(node) = batch.graph.get(batch.next) else { break; };
        let entity = world.spawn_empty().id();
        let parent = if node.path.terrain_id.is_some() && !node.path.instances.is_empty() {
            let mut path = node.path.clone(); path.terrain_id = None;
            batch.index[&path]
        } else if node.path.instances.len() > 1 {
            let mut path = node.path.clone(); path.instances.pop();
            batch.index[&path]
        } else { batch.root };
        world.entity_mut(entity).insert((Name::new(format!("子场景 {}", node.label)),
            SubsceneInstance { path: node.path.clone(), source_scene_id: node.source_scene_id.clone(),
                generation, batch: batch.root }, SceneInstanceOwner(entity),
            node.local_pose(), SceneSourceFrame::from_transform(node.world_pose()),
            Visibility::Inherited, ChildOf(parent))); // 连续镜头跟随在Transform传播前读取当前完整源框架。
        initialize_instance_context(world, entity);
        if node.terrain.is_some() {
            if node.path.instances.is_empty() {
                world.entity_mut(entity).insert(TerrainContext(batch.contexts.len()));
            }
            let scene_instance = if node.path.instances.is_empty() { None } else { Some(parent) };
            world.entity_mut(entity).insert(feathrise_scene_core::residency::SceneTerrainOwner { scene_instance });
        }
        let previous_entity = previous.and_then(|active| active.index.get(&node.path)).copied();
        super::terrain_sources::initialize(world, entity, node, previous_entity);
        // 子调度按自己的批次解析关联姿态；不能依赖暂时移出World的协调器或借用旧批次。
        super::terrain_sources::register_lookup(world, batch.root, &node.path, entity);
        table_mut::<ActiveDynamicScene>(world, entity).select(node.source_scene_id.clone());
        *table_mut::<State<ScenePhase>>(world, entity) = State::new(ScenePhase::Active);
        table_mut::<super::super::resources::DynamicSceneRuntimeState>(world, entity).dirty = true;
        batch.index.insert(node.path.clone(), entity);
        batch.contexts.push(Context { entity, path: node.path.clone(), ground: None, schedule: if node.terrain.is_some() { schedules::advance_terrain() } else { schedules::advance(world.get_resource::<crate::SceneApplicationHooks>().copied()) },
            follow: schedules::follow(), initialized: false, ready: false, failed: false, fall_death_y: None });
        batch.next += 1;
    }
    if batch.next == batch.graph.len() {
        super::terrain_sources::seal_lookup(world, batch.root);
    }
}

fn scope(world: &mut World, batch: &Batch, index: usize) {
    let node = &batch.graph[index + 1];
    let preview = node.path.terrain_id.as_ref().filter(|_| node.path.instances.is_empty())
        .and_then(|id| world.get_resource::<super::TerrainObjectTransformPreview>()?.for_object(&node.source_scene_id, id));
    *world.resource_mut::<SceneRuntimeScope>() = SceneRuntimeScope {
        instance: Some(batch.contexts[index].entity),
        frame: SceneSourceFrame::from_transform(preview.map_or_else(|| node.world_pose(), |pose| pose.as_transform())),
    };
}

/// 只复核本帧实际推进的父图地形。批次仍在 driver 手中，按实例本身取值，候选不会撤销活动批次信用。
fn observe_ground(world: &mut World, context: &mut Context, revision: &mut u64) {
    if !context.path.instances.is_empty() || context.path.terrain_id.is_none() { return; }
    let next = world.run_system_cached_with(super::super::terrain_queries::context_surface, context.entity)
        .expect("实例调度结束后可独占读取已发布的地面");
    match (context.ground.as_deref_mut(), next) {
        (None, None) => return,
        (Some(old), Some(next)) if *old == next => return,
        (Some(old), Some(next)) => *old = next,
        (_, next) => context.ground = next.map(Box::new),
    }
    *revision = revision.wrapping_add(1);
}

fn advance(world: &mut World, batch: &mut Batch, available: usize, mut progress: Option<&mut SubsceneRuntimeStatus>) {
    // 老活动批次和新候选合计最多两个席位。在途任务未结清时不轮换到第三个实例。
    while batch.leases.len() < available && !batch.contexts.is_empty() {
        let mut selected = None;
        for _ in 0..1 { // 后台释放席位只有一个，不能覆盖尚未结束的任务。
            let index = batch.cursor % batch.contexts.len(); batch.cursor = batch.cursor.wrapping_add(1);
            if !batch.leases.contains(&index) { selected = Some(index); break; }
        }
        let Some(index) = selected else { break; };
        batch.leases.push(index);
    }
    for slot in 0..batch.leases.len() {
        let index = batch.leases[slot];
        scope(world, batch, index);
        let context = &mut batch.contexts[index];
        if !context.initialized { schedules::initialize(world); context.initialized = true; }
        readiness::refresh_surface_gpu_evidence(world, context.entity);
        context.schedule.run(world);
        observe_ground(world, context, &mut batch.ground_revision);
        refresh_fall(world, context, &batch.graph[index + 1], &mut batch.fall_thresholds);
        let terrain_only = batch.graph[index + 1].terrain.is_some();
        if !terrain_only { super::characters::publish(world, context.entity, &batch.graph[index + 1]); }
        match if terrain_only { readiness::check_terrain(world, context.entity) } else { readiness::check(world, context.entity) } {
            Ok(ready) => {
                context.failed = false;
                if !ready && let Some(status) = progress.as_deref_mut() {
                    status.loading_detail = Some(format!("{}：{}", batch.graph[index + 1].label,
                        readiness::waiting_detail(world, context.entity)));
                }
                if ready != context.ready {
                    if ready { batch.prepared += 1; } else { batch.prepared = batch.prepared.saturating_sub(1); }
                    context.ready = ready;
                }
            }
            Err(error) => {
                if context.ready { batch.prepared = batch.prepared.saturating_sub(1); context.ready = false; }
                context.failed = true;
                if let Some(status) = progress.as_deref_mut() {
                    status.last_error = Some(format!("{}（{}）：{error}", batch.graph[index + 1].label, context.path));
                }
            }
        }
    }
    // 分子与分母必须来自同一批次。异步比较期间不能把旧图完成数配到新图总数上。
    if let Some(status) = progress {
        status.total = batch.graph.len().saturating_sub(1);
        status.prepared = batch.prepared;
    }
    batch.leases.retain(|&index| {
        let context = &batch.contexts[index];
        // 容器自身没有可继续等待的后台任务时，给同批独立地形一个准备席位。
        let waiting_for_ground = crate::shared::placement_data::waits_for_source_ground(world, context.entity);
        !((context.ready || context.failed || waiting_for_ground) && !readiness::busy(world, context.entity))
    });
    *world.resource_mut::<SceneRuntimeScope>() = SceneRuntimeScope::default();
}

/// 场景退出和热更新可能已经递归移除同一根；过期/重叠登记仍消耗预算但不得重复销毁。
pub(super) fn cleanup_entities(world: &mut World, cleanup: &mut Vec<Entity>, budget: usize) {
    for _ in 0..budget {
        let Some(&entity) = cleanup.last() else { break; };
        if world.get_entity(entity).is_err() { cleanup.pop(); continue; }
        let child = world.get::<Children>(entity).and_then(|children| children.first()).copied();
        if let Some(child) = child { cleanup.push(child); }
        else { cleanup.pop(); world.entity_mut(entity).despawn(); }
    }
}

fn retire(world: &mut World, runtime: &mut SubsceneRuntime) {
    if let Some(task) = runtime.releasing.as_mut() {
        if future::block_on(future::poll_once(task)).is_none() { return; }
        runtime.releasing = None;
    }
    let Some(batch) = runtime.retired.front_mut() else { return; };
    // 资源表必须活到最后一个所属实体退出，迟到World/Collider回执才有可用上下文。
    if !batch.cleanup_started {
        for _ in 0..1 { // 后台释放席位只有一个，不能覆盖尚未结束的任务。
            let Some(context) = batch.contexts.get(batch.retirement_cursor) else { break; };
            if !readiness::finished(world, context.entity) { return; }
            let detached = std::mem::take(&mut table_mut::<feathrise_scene_core::residency::SceneDetachedRoots>(world, context.entity).0);
            batch.cleanup.extend(detached);
            let replaced = runtime.active.as_ref().is_some_and(|active| active.index.contains_key(&context.path));
            if !replaced {
                if let Some(source) = super::characters::retire(world, context.entity, &context.path) {
                    runtime.releasing = Some(AsyncComputeTaskPool::get().spawn(async move { drop(source); }));
                }
            }
            batch.retirement_cursor += 1;
        }
        if batch.retirement_cursor != batch.contexts.len() { return; }
        batch.cleanup.push(batch.root); batch.cleanup_started = true;
    }
    cleanup_entities(world, &mut batch.cleanup, CLEANUP_BUDGET);
    if !batch.cleanup.is_empty() { return; }
    if let Some(context) = batch.contexts.pop() {
        super::terrain_sources::remove_lookup(world, batch.root, &context.path, context.entity);
        let values = retire_instance_context(world, context.entity);
        runtime.releasing = Some(AsyncComputeTaskPool::get().spawn(async move { drop(values); drop(context); }));
        return;
    }
    let batch = runtime.retired.pop_front().unwrap();
    // 空场景没有上下文可逐条退役，也必须回收其小型“创建完整”索引行。
    super::terrain_sources::remove_empty_lookup(world, batch.root);
    runtime.releasing = Some(AsyncComputeTaskPool::get().spawn(async move { drop(batch); }));
}

/// 已就绪的子图也不能越过本帧尚待扫尾的资产失效，或沿用推进实例前的源代次。
fn sources_current(world: &World, epoch: u64) -> bool {
    world.resource::<InstanceAssetJournalEpoch>().0 == epoch
        && world.get_resource::<ScenePlacementRuntimeState>().is_none_or(|state| {
            state.world_asset_events_caught_up && state.collision_mesh_events_caught_up
        })
}

pub(super) fn drive(world: &mut World) {
    world.resource_scope(|world, mut runtime: Mut<SubsceneRuntime>| {
        world.resource_scope(|world, mut status: Mut<SubsceneRuntimeStatus>| {
            let requested = world.resource::<SceneInstanceRootRequest>().scene_id.clone();
            if runtime.root_scene_id != requested {
                if let Some(batch) = runtime.candidate.take() { hide(world, &batch); runtime.retired.push_back(batch); }
                if let Some(batch) = runtime.active.take() { hide(world, &batch); runtime.retired.push_back(batch); }
                runtime.root_scene_id = requested.clone(); runtime.observed_revision = 0;
                if let Some(hooks) = world.get_resource::<crate::SceneApplicationHooks>().copied() {
                    (hooks.reset_instances)(world, requested.clone());
                }
                *status = SubsceneRuntimeStatus { ready: requested.is_none(), ..default() };
            }
            status.root_scene_id = requested.clone();
            retire(world, &mut runtime);
            if requested.is_none() { return; }
            let graph = world.resource::<SceneInstanceGraph>();
            if graph.phase == SceneInstanceGraphPhase::Failed {
                status.last_error = graph.last_error.clone();
                return; // 坏引用或循环不覆盖上一套完整可用实例。
            }
            if graph.phase != SceneInstanceGraphPhase::Ready || graph.root_scene_id != requested { return; }
            let revision = graph.revision; let structural_revision = graph.structural_revision; let nodes = graph.instances.clone();
            let epoch = world.resource::<InstanceAssetJournalEpoch>().0;
            if let Some(task) = runtime.comparison.as_mut() {
                if let Some(done) = future::block_on(future::poll_once(task)) {
                    runtime.comparison = None;
                    if runtime.active.as_ref().is_some_and(|batch| done.compatible(batch.root, revision, structural_revision)) {
                        runtime.transform_update = Some(done);
                    }
                }
            }
            if let Some(mut update) = runtime.transform_update.take() {
                if runtime.active.as_ref().is_some_and(|batch| update.compatible(batch.root, revision, structural_revision)) {
                    if update.structural {
                        if runtime.retired.is_empty() && runtime.candidate.is_none() {
                            runtime.candidate = Some(begin_batch(world, &mut runtime, revision, update.graph));
                        } else { runtime.transform_update = Some(update); }
                    } else if let Some(batch) = runtime.active.as_mut() {
                        let mut moved_subscene = false;
                        for _ in 0..32 { // 单个父实例拖动仅改一条相对Transform，后代依靠正式层级传播。
                            let Some(index) = update.poses.pop_front() else { break; };
                            let context = &mut batch.contexts[index - 1];
                            moved_subscene |= !context.path.instances.is_empty();
                            world.entity_mut(context.entity).insert((update.graph[index].local_pose(),
                                SceneSourceFrame::from_transform(update.graph[index].world_pose())));
                            if let Some(definition) = &update.graph[index].terrain {
                                world.entity_mut(context.entity).insert(super::terrain_sources::TerrainObjectInstance { definition: definition.clone() });
                            }
                            // 旧式子场景也可以直接拥有自己的体积窗口。
                            super::super::terrain_topology::sync_volume_pose(world, context.entity);
                            *world.resource_mut::<SceneRuntimeScope>() = SceneRuntimeScope { instance: Some(context.entity), frame: SceneSourceFrame::from_transform(update.graph[index].world_pose()) };
                            context.follow.run(world);
                            observe_ground(world, context, &mut batch.ground_revision);
                            refresh_fall(world, context, &update.graph[index], &mut batch.fall_thresholds);
                            if update.graph[index].terrain.is_none() { super::characters::publish(world, context.entity, &update.graph[index]); }
                            *world.resource_mut::<SceneRuntimeScope>() = SceneRuntimeScope::default();
                        }
                        // 后台只排入真实变化。整组姿态可能跨帧，每个变动帧都须撤销旧拾取，
                        // 不能等末帧发布 applied_revision；父图独立地形不触发子场景通知。
                        if moved_subscene && let Some(mut active) = world.get_mut::<SubsceneActive>(batch.root) {
                            active.set_changed();
                        }
                        if update.poses.is_empty() { batch.graph = update.graph; batch.revision = update.revision; runtime.observed_revision = update.revision;
                            status.applied_revision = update.revision; }
                        else { runtime.transform_update = Some(update); }
                    }
                }
            }
            retire_stale_candidate(world, &mut runtime, revision, epoch);
            // 冷启动可能还在回收旧场景，此时没有可沿用的批次，先展示目标图的 0/N。
            if runtime.active.is_none() && runtime.candidate.is_none() {
                status.total = nodes.len().saturating_sub(1);
                status.prepared = 0;
            }
            if runtime.candidate.is_none() && runtime.retired.is_empty() && runtime.comparison.is_none()
                && runtime.transform_update.is_none() && (runtime.observed_revision != revision || runtime.journal_epoch != epoch) {
                if runtime.journal_epoch != epoch || runtime.active.is_none() {
                    runtime.candidate = Some(begin_batch(world, &mut runtime, revision, nodes));
                    runtime.journal_epoch = epoch;
                } else {
                    let batch = runtime.active.as_ref().unwrap(); let root = batch.root; let old = batch.graph.clone();
                    runtime.comparison = Some(AsyncComputeTaskPool::get().spawn(async move {
                        let mut comparison = planning::compare(root, revision, old, nodes);
                        comparison.structural_revision = structural_revision;
                        comparison
                    }));
                }
            }
            let mut occupied = 0;
            let preparing = runtime.candidate.is_some();
            let settling_author = preparing && settle_volume_owner(world, &mut runtime);
            let current_epoch = runtime.journal_epoch == epoch;
            let generation = runtime.generation;
            let updating_pose = runtime.transform_update.is_some();
            if let Some(batch) = runtime.active.as_mut() {
                // 准备新完整候选时活动实例只结清旧席位，暂停新区域申请，画面继续使用旧完整页。
                occupied = batch.leases.len();
                if !updating_pose && (!preparing || occupied > 0) {
                    // 准备候选时，旧批只结清自己的席位。它的计数和等待不能覆盖新图的进度。
                    let current = !preparing && current_epoch && batch.revision == revision;
                    advance(world, batch, if preparing { occupied } else { PREPARATION_SLOTS }, current.then_some(&mut *status));
                    // 仅目标批次全部恢复才撤销诊断。候选的错误必须等它正式采用后再清理。
                    if current && batch.prepared == status.total && (status.loading_detail.is_some() || status.last_error.is_some())
                        && sources_current(world, epoch) {
                        status.loading_detail = None;
                        status.last_error = None;
                    }
                }
                occupied = batch.leases.len();
            }
            let retired_empty = runtime.retired.is_empty();
            // 显式借用活动/候选两个字段，供初始化继承预览；作用域内World暂不含协调器资源。
            let runtime_state = &mut *runtime;
            if let Some(batch) = runtime_state.candidate.as_mut() {
                create_contexts(world, generation, batch, runtime_state.active.as_ref());
                let current = current_epoch && batch.revision == revision;
                advance(world, batch, PREPARATION_SLOTS.saturating_sub(occupied), current.then_some(&mut *status));
                if current && batch.next == batch.graph.len() && batch.prepared == batch.contexts.len()
                    && retired_empty && !settling_author && sources_current(world, epoch)
                    && super::authoring_target::volume_handoff_ready(world, &batch.index)
                {
                    super::authoring_target::transfer_volume_previews(world, &batch.index);
                    if let Some(old) = runtime_state.active.take() { hide(world, &old); runtime_state.retired.push_back(old); }
                    let batch = runtime_state.candidate.take().unwrap();
                    world.entity_mut(batch.root).insert((Visibility::Inherited, SubsceneActive)).remove::<(RigidBodyDisabled, TnuaNotPlatform)>();
                    sync_placement_collisions(world, &batch);
                    if let Some(hooks) = world.get_resource::<crate::SceneApplicationHooks>().copied() {
                        (hooks.expect_instances)(world, batch.graph.iter().skip(1).filter(|node| node.terrain.is_none()).count());
                    }
                    runtime_state.active = Some(batch); runtime_state.observed_revision = revision;
                    status.ready = true; status.applied_revision = revision; status.last_error = None; status.loading_detail = None;
                }
            }
            publish_fall(world, &runtime); // 最低合法子地形进入同一父世界死亡边界，不误杀低于父图的玩家。
        });
    });
}
