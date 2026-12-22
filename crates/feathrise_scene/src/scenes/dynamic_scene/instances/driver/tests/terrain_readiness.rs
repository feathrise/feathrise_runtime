//! 固定各域输入，驱动真实实例协调器；只替换素材加载调度，不直接写批次计数、采用结果或等待提示。
use super::*;
use crate::{
    DynamicVegetationPhase, DynamicVegetationStatus, ScenePlacementRuntimePhase,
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
        state.sparse_height_path = Some("scenes/fixture/height.json".into());
        state.sparse_clipmap_ready = true;
        state.sparse_height_pages_ready = true;
        state.collision_ready = true;
        state.surface_ready = true;
        state.boundary_ready = true;
    }
    table_mut::<ScenePlacementRuntimeStatus>(world, entity).phase = ScenePlacementRuntimePhase::Ready;
    table_mut::<DynamicVegetationStatus>(world, entity).phase = DynamicVegetationPhase::Ready;
    entity
}

fn active_terrain() -> (App, SceneId, Entity) {
    let (mut app, map) = fixture();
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

fn vegetation(world: &mut World, entity: Entity, phase: DynamicVegetationPhase, detail: &str) {
    let mut vegetation = table_mut::<DynamicVegetationStatus>(world, entity);
    vegetation.phase = phase;
    vegetation.detail = detail.into();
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
    drive(world);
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
