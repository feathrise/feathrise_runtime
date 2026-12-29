//! 洞内水面单任务构建、单块登记、完整GPU采用和分帧回收。
use super::*;
use super::super::super::resources::{DynamicWaterPhase, DynamicWaterStatus};
use crate::shared::large_scene::{WaterGpuUploadQueue, WaterGpuUploadReceipts, WaterGpuUploadTicket};
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, atomic::{AtomicBool, Ordering}};

#[derive(Default)]
struct Batch {
    published: Arc<AtomicBool>, // 体积批次单独发布，候选和退役批次均不得参与交互。
    root: Option<Entity>,
    owners: Vec<(Entity, Handle<ClipmapWaterMaterial>)>,
    pieces: VecDeque<(Entity, Handle<Mesh>)>,
    warmups: Vec<Entity>,
}
struct Pending {
    identity: Identity,
    remaining: VecDeque<(Entity, Mesh)>,
    batch: Batch,
    sources: BTreeMap<Entity, usize>,
    ticket: Option<WaterGpuUploadTicket>,
}
#[derive(Resource, Default)]
struct State {
    active: Option<Identity>,
    building: Option<Identity>,
    failed: Option<Identity>,
    task: Option<Task<Result<Vec<(Entity, Mesh)>, String>>>,
    pending: Option<Pending>,
    installed: Batch,
    retired: VecDeque<Batch>,
    retirement: Option<Task<()>>,
    category_hidden: bool,
}

pub(crate) fn install(app: &mut App) {
    app.init_instance_resource::<State>()
        .add_systems(
            Update,
            drive
                .after(super::super::runtime::follow_clipmap_water)
                .after(crate::scenes::dynamic_scene::ClipmapGroundPublishSet)
                .run_if(in_state(feathrise_scene_core::state::ScenePhase::Active)),
        )
        .add_systems(OnExit(feathrise_scene_core::state::ScenePhase::Active), reset);
}
fn reset(mut state: InstanceResMut<State>, mut uploads: ResMut<WaterGpuUploadQueue>) {
    if let Some(ticket) = state.pending.as_ref().and_then(|p| p.ticket) {
        uploads.retire(ticket);
    }
    state.installed.published.store(false, Ordering::Release);
    let old = std::mem::take(&mut *state);
    AsyncComputeTaskPool::get()
        .spawn(async move { drop(old) })
        .detach();
}

fn retire_batch(commands: &mut Commands, state: &mut State, batch: Batch) {
    batch.published.store(false, Ordering::Release);
    if let Some(root) = batch.root {
        commands.entity(root).insert(Visibility::Hidden);
    }
    for (root, _) in &batch.owners {
        commands
            .entity(*root)
            .remove::<DynamicWaterCpuInteraction>();
    }
    state.retired.push_back(batch);
}
/// 原生静水以体积网格为最后一道采用门，失败也必须结束该代次的公开等待。
fn fail(
    state: &mut State,
    identity: Identity,
    waiting: Option<&mut DynamicWaterStatus>,
    detail: impl Into<String>,
) {
    state.failed = Some(identity);
    if let Some(status) = waiting {
        status.phase = DynamicWaterPhase::Failed;
        status.detail = detail.into();
    }
}

fn discard_pending(commands: &mut Commands, state: &mut State, uploads: &mut WaterGpuUploadQueue) {
    let Some(pending) = state.pending.take() else {
        return;
    };
    if let Some(ticket) = pending.ticket {
        uploads.retire(ticket);
    }
    retire_batch(commands, state, pending.batch);
    // 此任务占用同一域的退役槽，结束前不启动下一份大CPU结果。
    state.retirement = Some(AsyncComputeTaskPool::get().spawn(async move {
        drop(pending.remaining);
        drop(pending.sources);
    }));
}
fn reap(
    commands: &mut Commands,
    state: &mut State,
    meshes: &mut ResMut<Assets<Mesh>>,
    materials: &mut ResMut<Assets<ClipmapWaterMaterial>>,
) {
    // 退役任务即使没有待移除的分块也必须持续轮询；资产只在实际移除时标记变化。
    if state.retirement.as_mut().and_then(check_ready).is_some() {
        state.retirement = None;
    }
    let Some(batch) = state.retired.front_mut() else {
        return;
    };
    for _ in 0..32 {
        if let Some((entity, mesh)) = batch.pieces.pop_front() {
            commands.entity(entity).try_despawn();
            meshes.remove(mesh.id());
        } else if let Some(entity) = batch.warmups.pop() {
            commands.entity(entity).try_despawn();
        } else if let Some((entity, material)) = batch.owners.pop() {
            commands.entity(entity).try_despawn();
            materials.remove(material.id());
        } else {
            if let Some(root) = batch.root {
                commands.entity(root).try_despawn();
            }
            state.retired.pop_front();
            break;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn drive(
    mut commands: Commands,
    frame: feathrise_scene_core::residency::InstanceFrame,
    mut state: InstanceResMut<State>,
    ground: InstanceRes<DynamicClipmapGroundSurface>,
    layers: InstanceQuery<
        (
            Entity,
            &ClipmapWaterSurface,
            &MeshMaterial3d<ClipmapWaterMaterial>,
            Option<&DynamicWaterSurface>,
        ),
        Without<VolumeWaterSurface>,
    >,
    mut targets: InstanceQuery<
        (
            &Source,
            &mut ClipmapWaterSurface,
            &mut DynamicWaterSurface,
            &mut Visibility,
        ),
        With<VolumeWaterSurface>,
    >,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<ClipmapWaterMaterial>>,
    mut uploads: ResMut<WaterGpuUploadQueue>,
    receipts: Res<WaterGpuUploadReceipts>,
    water: Option<InstanceRes<super::super::super::resources::DynamicWaterState>>,
    water_status: Option<InstanceResMut<DynamicWaterStatus>>,
    clipmap_water: Option<InstanceRes<super::super::runtime::ClipmapWaterRuntime>>,
    work: Option<Res<crate::scenes::dynamic_scene::voxel_objects::VoxelWorkBudget>>,
) {
    reap(&mut commands, &mut state, &mut meshes, &mut materials);
    if water.as_deref().is_some_and(|water| water.category_disabled) {
        discard_pending(&mut commands, &mut state, &mut uploads);
        if let Some(result) = state.task.as_mut().and_then(check_ready) {
            state.task = None;
            state.building = None;
            crate::retire_water_cpu(&mut commands, result);
        }
        if state.installed.root.is_some() {
            let old = std::mem::take(&mut state.installed);
            retire_batch(&mut commands, &mut state, old);
        }
        state.active = None;
        state.failed = None;
        return;
    }
    let hidden = water.as_deref().is_some_and(|water| water.category_hidden);
    let controls = water.as_deref().map(|water| &water.still_water);
    if state.category_hidden != hidden {
        state.category_hidden = hidden;
        if let Some(root) = state.installed.root {
            commands.entity(root).try_insert(if hidden { Visibility::Hidden } else { Visibility::Inherited });
        }
    }
    let Some(ground) = ground.snapshot.as_ref().filter(|g| g.ready) else {
        for (_, _, _, mut v) in &mut targets {
            *v = Visibility::Hidden;
        }
        discard_pending(&mut commands, &mut state, &mut uploads);
        return;
    };
    // 仅原生体素以静水正式代次为准。新水网接手后旧源仍可见，但不再收取它的候选。
    let native_generation = clipmap_water.as_deref()
        .filter(|_| ground.is_density_surface())
        .map(|runtime| runtime.installed_generation(&ground.scene_id));
    let status = water_status.filter(|_| native_generation.is_some());
    let superseded = status.as_deref().is_some_and(|status| {
        Some(status.desired_generation) != native_generation
            || status.desired_generation != 0 && status.scene_id.as_ref() != Some(&ground.scene_id)
            // 无静水层时可以先于地表提交，没有后续高度绑定，旧体积仍须按当前窗口退役。
            || status.desired_generation != status.applied_generation
                && status.height_binding_revision != ground.revision
    });
    let mut waiting = status.filter(|status| {
        status.desired_generation != status.applied_generation
            && (status.phase == DynamicWaterPhase::Building
                || status.phase == DynamicWaterPhase::Failed
                    && state.failed.as_ref().is_some_and(|old| old.water_generation == status.desired_generation))
    });
    let mut identity = Identity {
        water_generation: native_generation.unwrap_or(0),
        ground: ground.content_revision_words(),
        participation_revision: controls.map_or(0, |controls| controls.participation_revision),
        window: if ground.is_density_surface() {
            ground.revision
        } else {
            [0; 3]
        },
        layers: layers
            .iter()
            .filter(|(_, s, _, _)| s.is_published())
            .map(|(e, s, m, _)| (e, m.0.id(), s.mask_identity(), layer_key(s)))
            .collect(),
    };
    identity.layers.sort_by_key(|v| v.0);
    let current = state.active.as_ref() == Some(&identity);
    let retained = state
        .active
        .as_ref()
        .is_some_and(|active| active.ground == identity.ground);
    for (source, mut surface, mut interaction, mut visibility) in &mut targets {
        let participating = controls.is_none_or(|controls| controls.enabled(&surface.layer_id));
        surface.set_participating(participating);
        *visibility = if retained || current && layers.contains(source.0) {
            controls.map_or(Visibility::Inherited, |controls| controls.visibility(&surface.layer_id))
        } else {
            Visibility::Hidden
        };
        if current {
            surface.height_revision = ground.revision;
            interaction.sync_clipmap_footprint(&surface, ground);
        }
    }
    if state
        .pending
        .as_ref()
        .is_some_and(|p| superseded || p.identity != identity)
    {
        discard_pending(&mut commands, &mut state, &mut uploads);
    }
    if let Some(result) = state.task.as_mut().and_then(check_ready) {
        let built = state.building.take().expect("构建任务带有完整身份");
        state.task = None;
        if superseded || built != identity {
            state.retirement = Some(AsyncComputeTaskPool::get().spawn(async move { drop(result) }));
        } else {
            match result {
                Ok(ready) => {
                    let root = commands
                        .spawn((
                            Name::new("三维静水候选"),
                            Transform::IDENTITY,
                            Visibility::Hidden,
                            DespawnOnExit(feathrise_scene_core::state::ScenePhase::Active),
                        ))
                        .id();
                    state.pending = Some(Pending {
                        identity: built,
                        remaining: ready.into(),
                        batch: Batch {
                            root: Some(root),
                            ..default()
                        },
                        sources: BTreeMap::new(),
                        ticket: None,
                    });
                }
                Err(error) => {
                    warn!("三维静水未采用：{error}");
                    fail(&mut state, built, waiting.as_deref_mut(), error);
                }
            }
        }
    }
    if superseded {
        return;
    }
    if let Some(pending) = state.pending.as_mut() {
        if !pending.remaining.is_empty()
            && uploads
                .try_reserve_registration(64 * 1024 * 4)
                .unwrap_or(false)
        {
            let (source_entity, mesh) = pending.remaining.pop_front().expect("已检查水面分块队列");
            let Ok((_, source_surface, source_mat, Some(source_interaction))) =
                layers.get(source_entity)
            else {
                fail(&mut state, identity, waiting.as_deref_mut(), "体积静水缺少来源层或交互数据");
                discard_pending(&mut commands, &mut state, &mut uploads);
                return;
            };
            let owner_index = if let Some(&index) = pending.sources.get(&source_entity) {
                index
            } else {
                let Some(source_material) = materials.get(&source_mat.0).cloned() else {
                    fail(&mut state, identity, waiting.as_deref_mut(), "体积静水来源材质不可用");
                    discard_pending(&mut commands, &mut state, &mut uploads);
                    return;
                };
                let material = materials.add(ClipmapWaterMaterial {
                    base: source_material.base,
                    extension: source_material.extension.for_volume(),
                });
                // 作者层比体积网格先换代。保留共享的逐层开关，足迹改随所属体积批次生效。
                let mut surface = source_surface.clone().volume_copy();
                surface.published = Some(pending.batch.published.clone());
                let interaction = source_interaction.derived_for_surface(&surface, ground);
                let owner = commands
                    .spawn((
                        VolumeWaterSurface,
                        Source(source_entity),
                        PaintedWaterSurface {
                            scene_id: surface.scene_id.clone(),
                            layer_id: surface.layer_id.clone(),
                            kind: WaterSurfaceKind::Still,
                            purpose: PaintedWaterPurpose::Runtime,
                        },
                        surface,
                        interaction,
                        MeshMaterial3d(material.clone()),
                        Transform::IDENTITY,
                        Visibility::Inherited,
                        ChildOf(pending.batch.root.unwrap()),
                    ))
                    .id();
                let index = pending.batch.owners.len();
                pending.batch.owners.push((owner, material));
                pending.sources.insert(source_entity, index);
                index
            };
            let (owner, material) = &pending.batch.owners[owner_index];
            let mesh = meshes.add(mesh);
            let piece = commands
                .spawn((
                    VolumeWaterSurface,
                    crate::shared::large_scene::WaterRenderChunk,
                    Mesh3d(mesh.clone()),
                    MeshMaterial3d(material.clone()),
                    Transform::IDENTITY,
                    Visibility::Inherited,
                    ChildOf(*owner),
                    bevy::camera::visibility::NoFrustumCulling,
                    bevy::light::NotShadowCaster,
                    feathrise_scene_core::view::CameraRaycastIgnore,
                ))
                .id();
            // 只有每个水层的首块需要管线预热；所有块仍逐一纳入GPU资产回执。
            if pending.batch.warmups.len() < pending.batch.owners.len() {
                let warmup = commands
                    .spawn((
                        // 候选场景根仍隐藏时也需进入RenderApp；只有GPU证据通过后才显示真实块。
                        feathrise_scene_core::residency::SceneInstanceDetached,
                        Mesh3d(mesh.clone()),
                        MeshMaterial3d(material.clone()),
                        Transform::from_xyz(0., -100000., 0.).with_scale(Vec3::splat(0.000001)),
                        Visibility::Inherited,
                        bevy::camera::visibility::NoFrustumCulling,
                        bevy::light::NotShadowCaster,
                        feathrise_scene_core::view::CameraRaycastIgnore,
                        DespawnOnExit(feathrise_scene_core::state::ScenePhase::Active),
                    ))
                    .id();
                if let Some(instance) = frame.instance() {
                    commands
                        .entity(warmup)
                        .insert(feathrise_scene_core::residency::SceneInstanceOwner(instance));
                }
                pending.batch.warmups.push(warmup);
            }
            pending.batch.pieces.push_back((piece, mesh));
        }
        if !pending.remaining.is_empty() {
            return;
        }
        if pending.ticket.is_none() && !pending.batch.pieces.is_empty() {
            pending.ticket = Some(
                uploads.submit_assets(
                    pending.batch.pieces.iter().map(|(_, h)| h.id()).collect(),
                    pending
                        .batch
                        .owners
                        .iter()
                        .map(|(_, m)| m.id().untyped())
                        .collect(),
                    pending.batch.warmups.clone(),
                ),
            );
        }
        if pending.ticket.is_some_and(|t| receipts.has_failed(t)) {
            fail(&mut state, identity, waiting.as_deref_mut(), "体积静水 GPU 上传或管线预热失败");
            discard_pending(&mut commands, &mut state, &mut uploads);
            return;
        }
        if pending.ticket.is_some_and(|t| !receipts.is_ready(t)) {
            return;
        }
        let mut pending = state.pending.take().expect("完整洞内水面候选存在");
        if let Some(ticket) = pending.ticket {
            uploads.retire(ticket);
        }
        for entity in pending.batch.warmups.drain(..) {
            commands.entity(entity).try_despawn();
        }
        if let Some(root) = pending.batch.root {
            commands.entity(root).insert(if hidden { Visibility::Hidden } else { Visibility::Inherited });
        }
        for (&source, &index) in &pending.sources {
            let (owner, _) = &pending.batch.owners[index];
            let visibility = layers.get(source).map_or(Visibility::Hidden, |(_, surface, _, _)| {
                controls.map_or(Visibility::Inherited, |controls| controls.visibility(&surface.layer_id))
            });
            commands
                .entity(*owner)
                .insert((visibility, DynamicWaterCpuInteraction));
        }
        let old = std::mem::replace(&mut state.installed, pending.batch);
        retire_batch(&mut commands, &mut state, old);
        state.installed.published.store(true, Ordering::Release);
        state.active = Some(identity.clone());
        if let Some(mut status) = waiting {
            status.applied_generation = status.desired_generation;
            status.phase = DynamicWaterPhase::Ready;
            status.detail = "原生静水真实水深、分块网格与透明PBR已共同采用".into();
        }
    }
    if state.task.is_none()
        && state.pending.is_none()
        && state.retirement.is_none()
        && state.active.as_ref() != Some(&identity)
        && state.failed.as_ref() != Some(&identity)
    {
        let credit = if ground.is_density_surface() {
            if let Some(work) = work.as_ref() {
                let Some(credit) = work.acquire() else {
                    return;
                };
                Some(credit)
            } else {
                None
            }
        } else {
            None
        };
        let snapshot = ground.clone();
        let input = layers
            .iter()
            .filter(|(_, s, _, _)| s.is_published())
            .map(|(e, s, _, _)| (e, s.clone()))
            .collect();
        state.building = Some(identity);
        state.task = Some(AsyncComputeTaskPool::get().spawn(async move {
            let _credit = credit;
            build(snapshot, input)
        }));
    }
}

pub(in crate::scenes::dynamic_scene::water::clipmap) fn add_instance_systems(schedule: &mut Schedule) {
    schedule.add_systems(
        drive
            .after(super::super::runtime::follow_clipmap_water)
            .after(crate::scenes::dynamic_scene::clipmap::sync_clipmap_ground_surface),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::{asset::AssetPlugin, ecs::{change_detection::DetectChanges, system::RunSystemOnce}};
    use feathrise_scene_core::residency::{
        initialize_instance_context, InstanceResourceTable, SceneRuntimeScope,
    };

    fn fixture() -> (App, Entity) {
        fixture_with(|_| {})
    }

    fn fixture_with(configure: impl FnOnce(&mut App)) -> (App, Entity) {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<Mesh>()
            .init_asset::<ClipmapWaterMaterial>()
            .init_resource::<WaterGpuUploadQueue>()
            .init_resource::<WaterGpuUploadReceipts>()
            .init_instance_resource::<State>()
            .init_instance_resource::<DynamicClipmapGroundSurface>();
        configure(&mut app);
        app.finish();
        app.cleanup();
        let scope = app.world_mut().spawn_empty().id();
        initialize_instance_context(app.world_mut(), scope);
        (app, scope)
    }

    fn drive_scope(world: &mut World, scope: Entity) {
        world.resource_mut::<SceneRuntimeScope>().instance = Some(scope);
        world.run_system_once(drive).unwrap();
        *world.resource_mut::<SceneRuntimeScope>() = SceneRuntimeScope::default();
    }

    #[test]
    fn volume_water_empty_batch_without_snapshot_retires_old_root_when_window_returns() {
        use crate::scenes::dynamic_scene::water::{
            clipmap::runtime::{ClipmapWaterRuntime, test_clipmap_water_surface},
            resources::{DynamicWaterPhase, DynamicWaterStatus},
        };

        let (mut app, scope) = fixture_with(|app| {
            app.init_instance_resource::<ClipmapWaterRuntime>()
                .init_instance_resource::<DynamicWaterStatus>();
        });
        let world = app.world_mut();
        let scene = test_clipmap_water_surface().scene_id;
        let old = world.spawn(Visibility::Inherited).id();
        world.resource_mut::<InstanceResourceTable<State>>()
            .values.get_mut(&scope).unwrap().installed.root = Some(old);
        // 新水网没有静水层，可以在缺地表时提交。后续 follow 也不会再绑定高度。
        *world.resource_mut::<InstanceResourceTable<ClipmapWaterRuntime>>()
            .values.get_mut(&scope).unwrap() = ClipmapWaterRuntime::installed_for_test(scene.clone(), 2);
        *world.resource_mut::<InstanceResourceTable<DynamicWaterStatus>>()
            .values.get_mut(&scope).unwrap() = DynamicWaterStatus {
            phase: DynamicWaterPhase::Ready,
            scene_id: Some(scene.clone()),
            desired_generation: 2,
            applied_generation: 2,
            ..default()
        };
        drive_scope(world, scope);
        let ground = ClipmapGroundSnapshot::from_density_mesh(
            scene, scope, 7, [1; 32], None, Vec3::ZERO, Vec3::splat(64.),
            1., &[Vec3::splat(32.)], 32.,
        ).unwrap();
        world.resource_mut::<InstanceResourceTable<DynamicClipmapGroundSurface>>()
            .values.get_mut(&scope).unwrap().snapshot = Some(ground);
        drive_scope(world, scope);
        assert!(world.resource::<InstanceResourceTable<State>>().values[&scope].task.is_some(),
            "已提交的空水网不能永久等待不存在的静水高度绑定");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while world.get_entity(old).is_ok() {
            drive_scope(world, scope);
            assert!(std::time::Instant::now() < deadline, "旧体积根应由原有退役队列清空");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let status = &world.resource::<InstanceResourceTable<DynamicWaterStatus>>().values[&scope];
        assert_eq!(status.phase, DynamicWaterPhase::Ready);
        assert_eq!((status.applied_generation, status.height_binding_revision), (2, [0; 3]));
    }

    #[test]
    fn volume_water_idle_and_retirement_poll_leave_mesh_assets_unchanged() {
        let (mut app, scope) = fixture();
        let before = app.world().get_resource_ref::<Assets<Mesh>>().unwrap().last_changed();
        for _ in 0..3 {
            drive_scope(app.world_mut(), scope);
            assert_eq!(app.world().get_resource_ref::<Assets<Mesh>>().unwrap().last_changed(), before);
        }

        // 即使队列为空，也要通过真实驱动轮询退役槽，而不能误改全局网格资源。
        let pending = AsyncComputeTaskPool::get().spawn(std::future::pending::<()>());
        app.world_mut().resource_mut::<InstanceResourceTable<State>>()
            .values.get_mut(&scope).unwrap().retirement = Some(pending);
        drive_scope(app.world_mut(), scope);
        assert!(app.world().resource::<InstanceResourceTable<State>>().values[&scope].retirement.is_some());
        assert_eq!(app.world().get_resource_ref::<Assets<Mesh>>().unwrap().last_changed(), before);

        let ready = AsyncComputeTaskPool::get().spawn(async {});
        app.world_mut().resource_mut::<InstanceResourceTable<State>>()
            .values.get_mut(&scope).unwrap().retirement = Some(ready);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while app.world().resource::<InstanceResourceTable<State>>().values[&scope].retirement.is_some() {
            drive_scope(app.world_mut(), scope);
            assert!(std::time::Instant::now() < deadline, "真实驱动必须结清退役任务");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert_eq!(app.world().get_resource_ref::<Assets<Mesh>>().unwrap().last_changed(), before);
    }

    #[test]
    fn volume_water_failed_receipt_only_ends_matching_build_and_keeps_installed_root() {
        use crate::scenes::dynamic_scene::water::{
            clipmap::runtime::{ClipmapWaterRuntime, test_clipmap_water_surface},
            resources::{DynamicWaterPhase, DynamicWaterStatus},
        };
        use feathrise_scene_core::residency::SceneInstanceOwner;

        // 第 2 代静水已发布，体积网格等待真实票据。若第 3 代已接手，迟到成功和失败都不能改写它。
        use DynamicWaterPhase::{Building, Failed};
        for (desired, ready, phase) in [
            (3, true, Building), (3, false, Building), (3, true, Failed), (2, false, Building),
            (2, true, Building), (2, true, Failed),
        ] {
            let (mut app, scope) = fixture_with(|app| {
                WaterGpuUploadReceipts::replacement_receipts_for_test(app, ready);
                app.init_instance_resource::<ClipmapWaterRuntime>()
                    .init_instance_resource::<DynamicWaterStatus>();
            });
            let world = app.world_mut();
            let mut surface = test_clipmap_water_surface();
            let ground = ClipmapGroundSnapshot::from_density_mesh(
                surface.scene_id.clone(), scope, 7, [1; 32], None, Vec3::ZERO, Vec3::splat(64.),
                1., &[Vec3::splat(32.)], 32.,
            ).unwrap();
            surface.height_revision = ground.revision;
            *world.resource_mut::<InstanceResourceTable<ClipmapWaterRuntime>>()
                .values.get_mut(&scope).unwrap() =
                ClipmapWaterRuntime::installed_for_test(surface.scene_id.clone(), 2);
            *world.resource_mut::<InstanceResourceTable<DynamicWaterStatus>>()
                .values.get_mut(&scope).unwrap() = DynamicWaterStatus {
                phase,
                scene_id: Some(surface.scene_id.clone()),
                desired_generation: desired,
                applied_generation: 1,
                height_binding_revision: ground.revision,
                detail: if desired == 3 && phase == Failed { "新代次遮罩加载失败" } else { "等待当前体积静水" }.into(),
                ..default()
            };
            let material = MeshMaterial3d::<ClipmapWaterMaterial>::default();
            let layer = world.spawn((SceneInstanceOwner(scope), surface.clone(), material.clone())).id();
            let identity = Identity {
                water_generation: 2,
                ground: ground.content_revision_words(),
                window: ground.revision,
                participation_revision: 0,
                layers: vec![(layer, material.0.id(), surface.mask_identity(), layer_key(&surface))],
            };
            world.resource_mut::<InstanceResourceTable<DynamicClipmapGroundSurface>>()
                .values.get_mut(&scope).unwrap().snapshot = Some(ground);
            let old = world.spawn(Visibility::Inherited).id();
            let candidate = world.spawn(Visibility::Hidden).id();
            let mesh = world.resource_mut::<Assets<Mesh>>().add(Cuboid::default());
            let piece = world.spawn(Mesh3d(mesh.clone())).id();
            let ticket = world.resource_mut::<WaterGpuUploadQueue>().submit_assets(
                vec![mesh.id()], vec![material.0.id().untyped()], vec![piece],
            );
            let mut states = world.resource_mut::<InstanceResourceTable<State>>();
            let state = states.values.get_mut(&scope).unwrap();
            state.installed.root = Some(old);
            state.active = Some(Identity { layers: Vec::new(), ..identity.clone() });
            if phase == Failed {
                // 上一驻留窗口上传失败后，同一水网的新窗口仍须按完整回执恢复。
                let mut previous = identity.clone();
                previous.window[2] -= 1;
                state.failed = Some(previous);
            }
            state.pending = Some(Pending {
                identity,
                batch: Batch {
                    root: Some(candidate),
                    pieces: VecDeque::from([(piece, mesh)]),
                    ..default()
                },
                remaining: default(),
                sources: default(),
                ticket: Some(ticket),
            });
            app.update();
            let receipts = app.world().resource::<WaterGpuUploadReceipts>();
            assert_eq!(receipts.is_ready(ticket), ready);
            assert_eq!(receipts.has_failed(ticket), !ready);
            drive_scope(app.world_mut(), scope);
            let world = app.world();
            let state = &world.resource::<InstanceResourceTable<State>>().values[&scope];
            assert!(state.pending.is_none());
            let status = &world.resource::<InstanceResourceTable<DynamicWaterStatus>>().values[&scope];
            if ready && desired == 2 {
                assert_eq!(state.installed.root, Some(candidate));
                assert_eq!(world.get::<Visibility>(candidate), Some(&Visibility::Inherited));
                assert_eq!(world.get::<Visibility>(old), Some(&Visibility::Hidden));
                assert_eq!(status.phase, DynamicWaterPhase::Ready);
                assert_eq!(status.applied_generation, desired);
                continue;
            }
            assert_eq!(state.installed.root, Some(old));
            assert_eq!(world.get::<Visibility>(old), Some(&Visibility::Inherited));
            assert_eq!(world.get::<Visibility>(candidate), Some(&Visibility::Hidden));
            assert_eq!((status.applied_generation, status.desired_generation), (1, desired));
            if desired == 2 {
                assert!(state.failed.is_some());
                assert_eq!(status.phase, DynamicWaterPhase::Failed);
                assert!(status.detail.contains("GPU"), "{}", status.detail);
            } else {
                assert_eq!(status.phase, phase);
                assert_eq!(status.detail, if phase == Failed { "新代次遮罩加载失败" } else { "等待当前体积静水" });
            }
        }
    }

    #[test]
    fn volume_water_interaction_changes_only_on_adoption_and_retirement() {
        use crate::scenes::{test_clipmap_water_material, test_clipmap_water_surface};
        use feathrise_scene_core::residency::SceneInstanceOwner;

        for ready in [false, true] {
            let (mut app, scope) = fixture_with(|app| {
                WaterGpuUploadReceipts::replacement_receipts_for_test(app, ready);
            });
            let ground = ClipmapGroundSnapshot::stacked_for_test();
            let world = app.world_mut();
            world.resource_mut::<InstanceResourceTable<DynamicClipmapGroundSurface>>()
                .values.get_mut(&scope).unwrap().snapshot = Some(ground.clone());
            let material = world.resource_mut::<Assets<ClipmapWaterMaterial>>().add(test_clipmap_water_material());
            let spawn_layer = |world: &mut World| {
                let mut layer = test_clipmap_water_surface();
                layer.scene_id = ground.scene_id.clone();
                layer.height_revision = ground.revision;
                layer.world_max = Vec2::splat(4.);
                layer.water_level = 5.;
                let published = Arc::new(AtomicBool::new(true));
                layer.published = Some(published.clone());
                let interaction = DynamicWaterSurface::from_clipmap(&layer, &ground, Vec2::X, 0.);
                world.spawn((SceneInstanceOwner(scope), layer.clone(), MeshMaterial3d(material.clone()), interaction));
                (layer, published)
            };
            let (source, published) = spawn_layer(world);
            // 首批无渲染监视器，下一批必须等正式票据回执，两个阶段均经过同一构建和登记系统。
            let advance = |world: &mut World, first: bool| {
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
                loop {
                    drive_scope(world, scope);
                    let state = &world.resource::<InstanceResourceTable<State>>().values[&scope];
                    if first && let Some((owner, _)) = state.installed.owners.first() {
                        return *owner;
                    }
                    if !first && let Some(pending) = &state.pending && pending.ticket.is_some() {
                        return pending.batch.owners[0].0;
                    }
                    assert!(std::time::Instant::now() < deadline, "体积水面未完成分块登记");
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
            };
            let old = advance(world, true);
            let old_surface = world.get::<ClipmapWaterSurface>(old).unwrap().clone();
            let depth = |layer: &ClipmapWaterSurface| layer.surface_depth_at(&ground, Vec2::ONE);
            assert_eq!(depth(&old_surface), Some(3.));
            source.set_participating(false);
            assert_eq!(depth(&old_surface), None);
            source.set_participating(true);
            app.update();

            // 作者层先退役。新体积批次仍在预热，旧交互应独占同一点，不能随作者层消失。
            published.store(false, Ordering::Release);
            let _ = spawn_layer(app.world_mut());
            let next = advance(app.world_mut(), false);
            let next_surface = app.world().get::<ClipmapWaterSurface>(next).unwrap().clone();
            assert_eq!(depth(&old_surface), Some(3.));
            assert_eq!(depth(&next_surface), None);
            app.update();
            let world = app.world_mut();
            drive_scope(world, scope);
            let mut owners = world.query_filtered::<Entity, With<DynamicWaterCpuInteraction>>();
            assert_eq!(owners.single(world).unwrap(), if ready { next } else { old });
            assert_eq!(depth(&old_surface), (!ready).then_some(3.));
            assert_eq!(depth(&next_surface), ready.then_some(3.));

            world.resource_mut::<SceneRuntimeScope>().instance = Some(scope);
            world.run_system_once(reset).unwrap();
            assert_eq!(depth(&old_surface), None);
            assert_eq!(depth(&next_surface), None);
        }
    }

    #[test]
    fn volume_water_real_retirement_removes_mesh_and_despawns_piece() {
        let (mut app, scope) = fixture();
        let mesh = app.world_mut().resource_mut::<Assets<Mesh>>().add(Cuboid::default());
        let piece = app.world_mut().spawn_empty().id();
        app.world_mut().resource_mut::<InstanceResourceTable<State>>()
            .values.get_mut(&scope).unwrap().retired.push_back(Batch {
                pieces: VecDeque::from([(piece, mesh.clone())]),
                ..default()
            });
        let before = app.world().get_resource_ref::<Assets<Mesh>>().unwrap().last_changed();
        app.world_mut().increment_change_tick();
        drive_scope(app.world_mut(), scope);
        assert!(app.world().resource::<Assets<Mesh>>().get(&mesh).is_none());
        assert!(app.world().get_entity(piece).is_err());
        assert_ne!(app.world().get_resource_ref::<Assets<Mesh>>().unwrap().last_changed(), before);
        assert!(app.world().resource::<InstanceResourceTable<State>>().values[&scope].retired.is_empty());
    }
}
