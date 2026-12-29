//! 固定各域输入，驱动真实实例协调器；只替换素材加载调度，不直接写批次计数、采用结果或等待提示。
use super::*;
use crate::{
    DynamicVegetationPhase, DynamicVegetationStatus, ScenePlacementRuntimePhase, TerrainVolumeStreamStatus,
    ScenePlacementRuntimeStatus, ScenePortalRuntimeStatus,
    scenes::dynamic_scene::{DynamicScenePlugin, resources::DynamicSceneRuntimeState},
};

fn terrain_candidate(app: &mut App, map: &SceneId, name: &str, revision: u64) -> Entity {
    create_candidate(app, map, Arc::from([object(name)]), revision);
    let world = app.world_mut();
    let (entity, instances) = {
        let mut runtime = world.resource_mut::<SubsceneRuntime>();
        let batch = runtime.candidate.as_mut().unwrap();
        let context = &mut batch.contexts[0];
        context.initialized = true;
        context.schedule = Schedule::default();
        context.follow = Schedule::default();
        (context.entity, batch.graph.clone())
    };
    world.insert_resource(SceneInstanceGraph {
        root_scene_id: Some(map.clone()), revision, instances,
        phase: SceneInstanceGraphPhase::Ready, ..default()
    });
    {
        let mut state = table_mut::<DynamicSceneRuntimeState>(world, entity);
        state.active_scene_id = Some(map.clone());
        state.root = Some(entity);
        state.sparse_height_path = Some("scenes/fixture/height.json".into());
        state.sparse_clipmap_ready = true;
        state.sparse_height_pages_ready = true;
        state.collision_ready = true;
        state.surface_ready = true;
        state.boundary_ready = true;
    }
    *table_mut::<ScenePlacementRuntimeStatus>(world, entity) = ScenePlacementRuntimeStatus {
        scene_id: Some(map.clone()), phase: ScenePlacementRuntimePhase::Ready, revision, ..default()
    };
    *table_mut::<TerrainVolumeStreamStatus>(world, entity) = TerrainVolumeStreamStatus {
        scene_id: Some(map.clone()), root: Some(entity), placement_revision: Some(revision), ready: true, ..default()
    };
    table_mut::<DynamicVegetationStatus>(world, entity).phase = DynamicVegetationPhase::Ready;
    entity
}

fn active_terrain() -> (App, SceneId, Entity) {
    let (mut app, map) = fixture();
    feathrise_scene_terrain::install(&mut app);
    app.init_asset::<Image>()
        .init_asset::<bevy::shader::Shader>()
        .add_plugins(DynamicScenePlugin)
        .init_instance_resource::<ScenePlacementRuntimeStatus>()
        .init_instance_resource::<ScenePortalRuntimeStatus>()
        .init_resource::<SceneRuntimeScope>()
        .init_resource::<InstanceAssetJournalEpoch>()
        .insert_resource(SceneInstanceRootRequest { scene_id: Some(map.clone()) });
    let empty = app.world_mut().resource_mut::<SubsceneRuntime>().active.take().unwrap();
    app.world_mut().despawn(empty.root);
    let terrain = terrain_candidate(&mut app, &map, "height", 2);
    drive(app.world_mut());
    let status = app.world().resource::<SubsceneRuntimeStatus>();
    assert!(status.ready && status.prepared == 1 && status.total == 1);
    (app, map, terrain)
}

#[test]
fn placement_epoch_retires_only_the_discarded_instances_gpu_tickets() {
    use crate::WaterGpuUploadQueue;
    use feathrise_scene_core::residency::{SceneDetachedRoots, SceneInstanceDetached};

    let (mut app, map, active) = active_terrain();
    let candidate = terrain_candidate(&mut app, &map, "height", 2);
    let world = app.world_mut();
    world.init_resource::<WaterGpuUploadQueue>();
    let warmup = |world: &mut World, instance| {
        world.resource_mut::<SceneRuntimeScope>().instance = instance;
        let entity = world.spawn((SceneInstanceDetached, Mesh3d::default(), Transform::IDENTITY)).id();
        *world.resource_mut::<SceneRuntimeScope>() = default();
        entity
    };
    // 同一路径新旧实例共用资产。候选既有多层预热，也有先于批次清理退出的独立预热。
    let old = warmup(world, Some(active));
    let first = warmup(world, Some(candidate));
    let second = warmup(world, Some(candidate));
    let early = warmup(world, Some(candidate));
    let parent = warmup(world, None);
    assert_eq!(table_mut::<SceneDetachedRoots>(world, candidate).0, [first, second, early]);
    let mut submit = |entities| world.resource_mut::<WaterGpuUploadQueue>().submit_assets(
        vec![Handle::<Mesh>::default().id()], vec![Handle::<StandardMaterial>::default().id().untyped()], entities,
    );
    let parent_ticket = submit(vec![parent]);
    let layers = submit(vec![first, second]);
    let active_ticket = submit(vec![old]);
    let independent = submit(vec![early]);

    world.resource_mut::<InstanceAssetJournalEpoch>().0 += 1;
    drive(world); // 旧候选不再执行安装或撤销日程。
    assert!(world.resource::<SubsceneRuntime>().candidate.is_none());
    assert!(world.resource::<WaterGpuUploadQueue>().has_request(layers));
    world.entity_mut(early).insert(bevy::ecs::entity_disabling::Disabled);
    world.despawn(early);
    world.despawn(parent); // 父图的原取消入口仍独占自己的票。
    drive(world); // 正式游标回收其余离屏实体和实例资源表。
    assert!(world.get_entity(first).is_err() && world.get_entity(second).is_err());
    assert!(!world.resource::<InstanceResourceTable<SceneDetachedRoots>>().values.contains_key(&candidate));
    let queue = world.resource::<WaterGpuUploadQueue>();
    assert!(queue.has_request(active_ticket) && queue.has_request(parent_ticket));
    assert!(!queue.has_request(layers) && !queue.has_request(independent), "废弃候选仍在等待 GPU 回执");
}

#[test]
fn terrain_ground_epoch_rejects_replaced_retired_and_switched_surfaces_but_keeps_page_changes() {
    use crate::scenes::dynamic_scene::{
        TerrainQuerySources, clipmap::{DynamicClipmapGroundSurface, test_ground_snapshot},
        voxel_objects::VoxelObjectRuntime,
    };
    use bevy::ecs::system::RunSystemOnce;
    use feathrise_scene_core::residency::{ResidentSceneToken, SceneResidencyActivity};

    let (mut app, map, entity) = active_terrain();
    let world = app.world_mut();
    let capture = |world: &mut World| {
        let id = map.clone();
        world.run_system_once(move |queries: TerrainQuerySources| {
            (queries.ground_epoch(&id), queries.capture_versioned(entity, &id).map(|(_, _, version)| version))
        }).unwrap()
    };
    let current = |world: &mut World, version: &crate::TerrainSurfaceVersion| {
        let id = map.clone();
        let version = version.clone();
        world.run_system_once(move |queries: TerrainQuerySources| queries.is_surface_current(&id, &version)).unwrap()
    };
    // 同一活动实体的有效三角面换代，旧任务即使场景和作者修订都没动也不能采用。
    let collider = world.spawn_empty().id();
    {
        let mut runtime = table_mut::<VoxelObjectRuntime>(world, entity);
        runtime.active = Some(collider);
        runtime.display_query = Some(avian3d::prelude::Collider::cuboid(1., 2., 3.));
    }
    drive(world);
    let (first, version) = capture(world);
    let version = version.unwrap();
    assert!(first.is_some() && current(world, &version));
    table_mut::<VoxelObjectRuntime>(world, entity).generation += 1;
    assert!(!current(world, &version));
    drive(world);
    let (second, replacement) = capture(world);
    assert_ne!(first, second);
    table_mut::<VoxelObjectRuntime>(world, entity).active = None;
    assert!(!current(world, &replacement.unwrap()));
    drive(world);
    let (retired, missing) = capture(world);
    assert_ne!(second, retired);
    assert!(missing.is_none());

    let mut snapshot = test_ground_snapshot();
    snapshot.scene_id = map.clone();
    table_mut::<DynamicClipmapGroundSurface>(world, entity).snapshot = Some(snapshot);
    drive(world);
    let (epoch, original) = capture(world);
    let original = original.unwrap();
    table_mut::<DynamicClipmapGroundSurface>(world, entity).snapshot.as_mut().unwrap().missing_pages[0] ^= UVec4::ONE;
    drive(world);
    let (again, page) = capture(world);
    assert_eq!(epoch, again);
    assert!(page.unwrap() != original && current(world, &original));
    world.insert_resource(SceneResidencyActivity { enabled: true, switching: true, ..default() });
    assert!(capture(world).0.is_none() && !current(world, &original));
    world.insert_resource(SceneResidencyActivity { enabled: true, active: Some(ResidentSceneToken(97)), ..default() });
    let replacement = capture(world).0;
    assert_ne!(replacement, epoch);
    let root = world.resource::<SubsceneRuntime>().active.as_ref().unwrap().root;
    world.increment_change_tick();
    world.get_mut::<SubsceneActive>(root).unwrap().set_changed();
    assert_eq!(capture(world).0, replacement, "子场景内容更新不改变父图活动门");
    world.entity_mut(root).remove::<SubsceneActive>();
    assert!(capture(world).0.is_none() && !current(world, &original));
    world.increment_change_tick();
    world.entity_mut(root).insert(SubsceneActive);
    let reactivated = capture(world).0;
    assert!(reactivated.is_some() && reactivated != replacement);
}

fn vegetation(world: &mut World, entity: Entity, phase: DynamicVegetationPhase, detail: &str) {
    let mut vegetation = table_mut::<DynamicVegetationStatus>(world, entity);
    vegetation.phase = phase;
    vegetation.detail = detail.into();
}

#[test]
fn terrain_readiness_rejects_missing_or_stale_volume_window() {
    let (mut app, _, terrain) = active_terrain();
    let world = app.world_mut();
    let other = world.spawn_empty().id();
    for (root, revision, ready) in [(terrain, 2, false), (other, 2, true), (terrain, 1, true)] {
        {
            let mut window = table_mut::<TerrainVolumeStreamStatus>(world, terrain);
            window.root = Some(root);
            window.placement_revision = Some(revision);
            window.ready = ready;
            window.detail = "等待驻留显示和碰撞".into();
        }
        assert!(!readiness::check_terrain(world, terrain).unwrap());
        assert_eq!(readiness::waiting_detail(world, terrain), "等待驻留显示和碰撞");
    }
    table_mut::<DynamicSceneRuntimeState>(world, terrain).sparse_height_path = None;
    assert!(readiness::check_terrain(world, terrain).unwrap(), "普通 GLB 不等待体积回执");
}

#[test]
fn terrain_readiness_reports_vegetation_instead_of_unused_portals() {
    let (mut app, _, terrain) = active_terrain();
    vegetation(app.world_mut(), terrain, DynamicVegetationPhase::Building, "正在重建测试植被");
    assert!(!readiness::check_terrain(app.world(), terrain).unwrap());
    assert_eq!(readiness::waiting_detail(app.world(), terrain), "正在重建测试植被");
}

#[test]
fn terrain_readiness_recovers_on_the_same_active_batch_after_a_pose_change() {
    let (mut app, map, terrain) = active_terrain();
    let world = app.world_mut();
    let batch = world.resource::<SubsceneRuntime>().active.as_ref().unwrap();
    let root = batch.root;
    let mut moved = object("height");
    moved.transform.translation[1] = 5.;
    let next = graph(&map, Arc::from([moved]), 3);
    let update = planning::compare(root, 3, batch.graph.clone(), next.clone());
    assert!(!update.structural && update.poses.len() == 1);
    world.resource_mut::<SubsceneRuntime>().transform_update = Some(update);
    world.resource_mut::<SceneInstanceGraph>().instances = next;
    world.resource_mut::<SceneInstanceGraph>().revision = 3;
    vegetation(world, terrain, DynamicVegetationPhase::Building, "正在重建测试植被");
    let stamp = world.entity(root).get_ref::<SubsceneActive>().unwrap().last_changed();
    world.increment_change_tick();
    drive(world);
    assert_eq!(world.entity(root).get_ref::<SubsceneActive>().unwrap().last_changed(), stamp,
        "父图独立地形移动不应撤销子场景拾取");
    assert_eq!(world.get::<Transform>(terrain).unwrap().translation.y, 5.);
    let pending = world.resource::<SubsceneRuntimeStatus>();
    assert!(pending.ready && pending.loading_detail.is_some());
    let prepared_during_update = pending.prepared;
    assert!(!readiness::check_terrain(world, terrain).unwrap());

    table_mut::<DynamicVegetationStatus>(world, terrain).phase = DynamicVegetationPhase::Ready;
    drive(world);
    let active = world.resource::<SubsceneRuntime>().active.as_ref().unwrap();
    assert_eq!(active.root, root);
    assert_eq!(active.prepared, 1);
    assert!(readiness::check_terrain(world, terrain).unwrap());
    let status = world.resource::<SubsceneRuntimeStatus>();
    assert!(status.loading_detail.is_none(), "同批地形已恢复，仍显示 {:?}", status.loading_detail);
    assert_eq!(prepared_during_update, 0);
    assert!(status.ready && status.prepared == status.total && status.applied_revision == 3);
}

#[test]
fn subscene_pose_slices_revoke_picks_before_the_full_revision_is_published() {
    use feathrise_scene_content::SceneInstanceId;
    let (mut app, map, _) = active_terrain();
    let world = app.world_mut();
    let child = SceneId::parse("MAP-child").unwrap();
    let handles = world.resource::<SceneContentRegistry>().handles(&map).unwrap().clone();
    world.resource_mut::<SceneContentRegistry>().scenes.insert(child.clone(), handles);
    // 在已采用批次上建立 33 个同源兄弟，沿用生产上下文和姿态比较，仅隔离素材调度。
    let mut batch = world.resource_mut::<SubsceneRuntime>().active.take().unwrap();
    let root = batch.root;
    let mut nodes = batch.graph.to_vec();
    let parent = nodes[0].clone();
    for index in 0..33 {
        nodes.push(ExpandedSceneInstance {
            path: parent.path.child(SceneInstanceId::parse(format!("child-{index}")).unwrap()),
            source_scene_id: child.clone(), ..parent.clone()
        });
    }
    batch.graph = nodes.clone().into();
    let generation = world.resource::<SubsceneRuntime>().generation;
    while batch.next < batch.graph.len() { create_contexts(world, generation, &mut batch, None); }
    for context in batch.contexts.iter_mut().skip(1) {
        context.initialized = true;
        context.schedule = Schedule::default();
        context.follow = Schedule::default();
    }
    let first = batch.contexts[1].entity;
    let last = batch.contexts.last().unwrap().entity;
    for node in nodes.iter_mut().skip(2) {
        node.local_transform.translation[1] = 5.;
        node.transform.translation[1] = 5.;
    }
    let next: Arc<[_]> = nodes.into();
    let update = planning::compare(root, 3, batch.graph.clone(), next.clone());
    assert!(!update.structural && update.poses.len() == 33);
    world.resource_mut::<SubsceneRuntime>().active = Some(batch);
    world.resource_mut::<SubsceneRuntime>().transform_update = Some(update);
    world.resource_mut::<SceneInstanceGraph>().instances = next;
    world.resource_mut::<SceneInstanceGraph>().revision = 3;
    let stamp = |world: &World| world.entity(root).get_ref::<SubsceneActive>().unwrap().last_changed();
    let before = stamp(world);
    world.increment_change_tick(); // 直接调用独占驱动，显式区分三个帧刻度。
    drive(world);
    let partial = stamp(world);
    assert_ne!(partial, before, "首批姿态已变，旧点击必须立即失效");
    assert_eq!(world.resource::<SubsceneRuntimeStatus>().applied_revision, 2);
    assert_eq!(world.get::<Transform>(first).unwrap().translation.y, 5.);
    assert_eq!(world.get::<Transform>(last).unwrap().translation.y, 0.);
    world.increment_change_tick();
    drive(world);
    let complete = stamp(world);
    assert_ne!(complete, partial);
    assert_eq!(world.get::<Transform>(last).unwrap().translation.y, 5.);
    assert_eq!(world.resource::<SubsceneRuntimeStatus>().applied_revision, 3);
    world.increment_change_tick();
    drive(world);
    assert_eq!(stamp(world), complete, "稳定帧不得反复撤销点击");
}

#[test]
fn terrain_readiness_preserves_the_candidates_wait_while_the_old_batch_recovers() {
    let (mut app, map, old) = active_terrain();
    vegetation(app.world_mut(), old, DynamicVegetationPhase::Building, "旧批植被");
    drive(app.world_mut());
    let next = terrain_candidate(&mut app, &map, "next", 3);
    vegetation(app.world_mut(), next, DynamicVegetationPhase::Building, "新批植被");
    drive(app.world_mut());
    table_mut::<DynamicVegetationStatus>(app.world_mut(), old).phase = DynamicVegetationPhase::Ready;
    drive(app.world_mut());
    let status = app.world().resource::<SubsceneRuntimeStatus>();
    assert!(status.ready && status.applied_revision == 2 && status.prepared == 0);
    assert!(status.loading_detail.as_deref().is_some_and(|detail| detail.ends_with("新批植被")));
    assert!(readiness::check_terrain(app.world(), old).unwrap());
    assert!(!readiness::check_terrain(app.world(), next).unwrap());
}

#[test]
fn terrain_readiness_keeps_active_failure_until_all_inputs_recover() {
    let (mut app, _, terrain) = active_terrain();
    let world = app.world_mut();
    vegetation(world, terrain, DynamicVegetationPhase::Failed, "植被加载失败");
    drive(world);
    let status = world.resource::<SubsceneRuntimeStatus>();
    assert!(status.ready && status.prepared == 0);
    assert!(status.last_error.as_deref().is_some_and(|error| error.ends_with("植被加载失败")));
    vegetation(world, terrain, DynamicVegetationPhase::Building, "重试中");
    drive(world);
    assert!(world.resource::<SubsceneRuntimeStatus>().last_error.is_some());
    vegetation(world, terrain, DynamicVegetationPhase::Ready, "");
    drive(world);
    let status = world.resource::<SubsceneRuntimeStatus>();
    assert!(status.ready && status.prepared == 1 && status.loading_detail.is_none());
    assert!(status.last_error.is_none(), "原批次已恢复，仍报告 {:?}", status.last_error);
}

#[test]
fn terrain_readiness_keeps_candidate_failure_until_atomic_adoption() {
    let (mut app, map, _) = active_terrain();
    let next = terrain_candidate(&mut app, &map, "next", 3);
    let world = app.world_mut();
    vegetation(world, next, DynamicVegetationPhase::Failed, "候选植被加载失败");
    drive(world);
    let status = world.resource::<SubsceneRuntimeStatus>();
    assert!(status.ready && status.prepared == 0 && status.applied_revision == 2);
    assert!(status.last_error.as_deref().is_some_and(|error| error.ends_with("候选植被加载失败")));

    // 域已恢复，资产事件仍未收口。旧批次保持可用，候选还没有资格清除这次失败。
    world.init_resource::<ScenePlacementRuntimeState>();
    world.resource_mut::<ScenePlacementRuntimeState>().world_asset_events_caught_up = false;
    vegetation(world, next, DynamicVegetationPhase::Ready, "");
    drive(world);
    let status = world.resource::<SubsceneRuntimeStatus>();
    assert!(status.prepared == 1 && status.applied_revision == 2 && status.last_error.is_some());
    {
        let mut state = world.resource_mut::<ScenePlacementRuntimeState>();
        state.world_asset_events_caught_up = true;
        state.collision_mesh_events_caught_up = true;
    }
    drive(world);
    let status = world.resource::<SubsceneRuntimeStatus>();
    assert!(status.ready && status.applied_revision == 3 && status.last_error.is_none());
}

#[test]
fn terrain_readiness_old_batch_cannot_clear_an_invalidated_candidates_failure() {
    let (mut app, map, old) = active_terrain();
    vegetation(app.world_mut(), old, DynamicVegetationPhase::Building, "旧批植被");
    drive(app.world_mut());
    let next = terrain_candidate(&mut app, &map, "height", 2);
    let world = app.world_mut();
    vegetation(world, old, DynamicVegetationPhase::Ready, "");
    vegetation(world, next, DynamicVegetationPhase::Failed, "候选植被加载失败");
    drive(world);
    assert!(readiness::check_terrain(world, old).unwrap());
    assert!(world.resource::<SubsceneRuntimeStatus>().last_error.is_some());
    // 同一图修订可发生多轮资产更新。候选过期退役，到下一批开始之前只剩原活动实例。
    world.resource_mut::<InstanceAssetJournalEpoch>().0 += 1;
    drive(world);
    let runtime = world.resource::<SubsceneRuntime>();
    assert!(runtime.candidate.is_none() && !runtime.retired.is_empty());
    let status = world.resource::<SubsceneRuntimeStatus>();
    assert!(status.ready && status.prepared == 0 && status.applied_revision == 2);
    assert!(status.last_error.as_deref().is_some_and(|error| error.ends_with("候选植被加载失败")));
}

#[test]
fn terrain_readiness_resets_progress_for_a_different_root_before_its_graph_arrives() {
    let (mut app, _, _) = active_terrain();
    let world = app.world_mut();
    world.resource_mut::<SceneInstanceRootRequest>().scene_id = Some(SceneId::parse("MAP-next").unwrap());
    drive(world);
    let status = world.resource::<SubsceneRuntimeStatus>();
    assert!(!status.ready && status.applied_revision == 0);
    assert_eq!((status.prepared, status.total), (0, 0));
}

#[test]
fn terrain_readiness_keeps_both_counts_on_the_active_graph_during_comparison() {
    let (mut app, map, _) = active_terrain();
    let world = app.world_mut();
    {
        let mut target = world.resource_mut::<SceneInstanceGraph>();
        target.revision = 3;
        target.structural_revision += 1;
        target.instances = graph(&map, Arc::from([]), 3);
    }
    drive(world);
    assert!(world.resource::<SubsceneRuntime>().comparison.is_some());
    let status = world.resource::<SubsceneRuntimeStatus>();
    assert!(status.ready && status.applied_revision == 2);
    assert_eq!((status.prepared, status.total), (1, 1), "新图还未接手，不能出现 1/0");
}

#[test]
fn terrain_readiness_shows_the_requested_total_before_a_cold_candidate_can_start() {
    let (mut app, _, _) = active_terrain();
    let world = app.world_mut();
    let next = SceneId::parse("MAP-next").unwrap();
    world.insert_resource(SceneInstanceGraph {
        instances: graph(&next, Arc::from([object("a"), object("b")]), 3),
        root_scene_id: Some(next.clone()), revision: 3, phase: SceneInstanceGraphPhase::Ready,
        ..default()
    });
    world.resource_mut::<SceneInstanceRootRequest>().scene_id = Some(next);
    drive(world);
    let runtime = world.resource::<SubsceneRuntime>();
    assert!(runtime.active.is_none() && runtime.candidate.is_none() && !runtime.retired.is_empty());
    let status = world.resource::<SubsceneRuntimeStatus>();
    assert!(!status.ready && status.applied_revision == 0);
    assert_eq!((status.prepared, status.total), (0, 2));
}
