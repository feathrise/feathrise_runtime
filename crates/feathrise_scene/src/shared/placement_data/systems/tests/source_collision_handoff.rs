//! 复用真实摆放候选、后台形状烘焙和 Avian 射线，验证内外层活动门的交接。

use super::*;
use crate::shared::placement_data::{
    components::{PlacementBuildingCollisionGeneration, PlacementInstanceGate, PlacementPendingInstance,
        PlacementPendingRevision, PlacementStagingRoot, PlacementWorldInstanceReady},
    resources::{PlacementActiveBatch, PlacementSettlementQueue},
    settlement, terrain_topology_test_support,
    terrain_collision::{drive_terrain_collision, set_subscene_placement_collision_activity,
        TerrainColliderProxy, tests::{floor, source_collision_app, source_collision_fixture}},
    source_mesh_properties::SourceMeshProperties,
};
use crate::shared::large_scene::DynamicWaterMeshOverrideStatus;
use crate::shared::world_asset_lifecycle::WorldAssetLifecycleIndex;
use crate::{BuildingVegetationClearanceState, SubsceneActive, SubsceneInstance};
use avian3d::{collider_tree::ColliderTrees, prelude::{SpatialQuery, SpatialQueryFilter}};
use bevy::ecs::system::RunSystemOnce;
use feathrise_scene_content::SceneInstancePath;
use feathrise_scene_core::residency::{
    InstanceQuery, InstanceResMut, InstanceResourceTable, SceneInstanceContextAppExt,
    SceneInstanceOwner, SceneRuntimeScope, initialize_instance_context,
};
use std::time::Instant;

fn finish(
    mut commands: Commands,
    mut state: InstanceResMut<ScenePlacementRuntimeState>,
    mut status: InstanceResMut<ScenePlacementRuntimeStatus>,
    mut clearance: InstanceResMut<BuildingVegetationClearanceState>,
    mut visible: InstanceQuery<&mut Visibility, With<PlacementStagingRoot>>,
) {
    finish_placement_candidate(&mut commands, &mut state, &mut status, &mut clearance, &mut visible);
}

fn cancel(mut commands: Commands, mut state: InstanceResMut<ScenePlacementRuntimeState>) {
    super::super::retirement::retire_candidate(&mut commands, &mut state);
}

fn ray(app: &mut App) -> Option<f32> {
    app.world_mut().run_system_once(|query: SpatialQuery| {
        query.cast_ray(Vec3::new(8., 5., 0.), Dir3::NEG_Y, 10., true, &SpatialQueryFilter::default())
            .map(|hit| hit.distance)
    }).unwrap()
}

fn count(app: &App) -> usize {
    app.world().resource::<ColliderTrees>().static_tree.proxies.len()
}

/// 场景加载门由最小夹具给出；网格捕获、形状烘焙、Ready 观察、采用和物理查询均运行真实系统。
fn run_handoff(adopt: bool) {
    let mut app = source_collision_app();
    app.init_instance_resource::<ScenePlacementRuntimeState>()
        .init_instance_resource::<ScenePlacementRuntimeStatus>()
        .init_instance_resource::<PlacementSettlementQueue>()
        .init_instance_resource::<BuildingVegetationClearanceState>()
        .init_resource::<WorldAssetLifecycleIndex>()
        .add_observer(settlement::on_placement_building_collision_ready)
        .add_observer(settlement::queue_inserted_placement_collision_ready)
        .add_systems(Update, settlement::process_pending_placement_settlements.after(drive_terrain_collision));

    let scene = SceneId::parse("MAP-source-collision-handoff").unwrap();
    let world = app.world_mut();
    let batch = world.spawn((SubsceneActive, Transform::IDENTITY)).id();
    let instance = world.spawn((Transform::IDENTITY, ChildOf(batch), SubsceneInstance {
        path: SceneInstancePath::root(scene.clone()), source_scene_id: scene.clone(), generation: 1, batch,
    })).id();
    world.entity_mut(instance).insert(SceneInstanceOwner(instance));
    initialize_instance_context(world, instance);
    world.resource_mut::<SceneRuntimeScope>().instance = Some(instance);
    let old_container = world.spawn((PlacementStagingRoot, Transform::IDENTITY, Visibility::Inherited,
        SceneInstanceOwner(instance), ChildOf(instance))).id();
    let next_container = world.spawn((PlacementStagingRoot, Transform::IDENTITY, Visibility::Hidden,
        SceneInstanceOwner(instance), ChildOf(instance))).id();
    let record: ScenePlacementRecord = serde_json::from_value(serde_json::json!({
        "id":"source", "asset_path":"models/shared.glb",
        "asset_target":{"kind":"scene0","collision":false},
        "translation":[8,0,0], "yaw_degrees":0, "scale":[1,1,1]
    })).unwrap();
    let old_gate = PlacementInstanceGate::new(true);
    let next_gate = PlacementInstanceGate::new(false);
    let old = world.spawn((ScenePlacementInstance::new_pending(&scene, &record, old_gate.clone()),
        Transform::from_xyz(8., 0., 0.), SceneInstanceOwner(instance), ChildOf(old_container),
        source_collision_fixture())).id();
    let next = world.spawn((ScenePlacementInstance::new_pending(&scene, &record, next_gate.clone()),
        Transform::from_xyz(8., 0., 0.), SceneInstanceOwner(instance), ChildOf(next_container),
        source_collision_fixture(),
        PlacementPendingInstance, PlacementPendingRevision { generation: 4, revision: 9 },
        PlacementBuildingCollisionGeneration { world_ready: 1, collision_ready: 0 },
        PlacementWorldInstanceReady(0), DynamicWaterMeshOverrideStatus::Ready)).id();
    let meshes = [world.resource_mut::<Assets<Mesh>>().add(floor(0.)),
        world.resource_mut::<Assets<Mesh>>().add(floor(2.))];
    for (root, mesh) in [(old, &meshes[0]), (next, &meshes[1])] {
        let node = world.spawn((Transform::IDENTITY, ChildOf(root),
            SourceMeshProperties { collision: Some(true), ..default() })).id();
        world.spawn((Mesh3d(mesh.clone()), Transform::IDENTITY, ChildOf(node)));
    }
    let mut state = terrain_topology_test_support::closing_candidate(scene, next_container);
    state.terrain_patch_active = false;
    state.active = Some(PlacementActiveBatch { root: old_container, roots: vec![old],
        primitive_collision_roots: vec![old], terrain_roots: Vec::new(), gate: old_gate.clone(),
        building_preset_revision: 0, marker_cleanup_cursor: 0 });
    let staging = state.staging.as_mut().unwrap();
    staging.gate = next_gate.clone();
    staging.roots.push(next);
    staging.primitive_collision_roots.push(next);
    staging.total_instances = 1;
    staging.next_plan = 1;
    world.resource_mut::<InstanceResourceTable<ScenePlacementRuntimeState>>().values.insert(instance, state);

    let deadline = Instant::now() + std::time::Duration::from_secs(5);
    loop {
        app.update();
        if app.world().get::<TerrainColliderProxy>(old).is_some()
            && app.world().resource::<InstanceResourceTable<ScenePlacementRuntimeState>>().values[&instance]
                .staging.as_ref().is_some_and(|staging| staging.ready_roots.contains(&next)) { break; }
        assert!(Instant::now() < deadline, "真实源碰撞及候选结算未完成");
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    app.update();
    assert_eq!(count(&app), 1);
    assert!((ray(&mut app).unwrap() - 5.).abs() < 1e-4);
    assert!(app.world().get::<TerrainColliderProxy>(next).is_none(), "候选采用前不能进入物理树");

    if adopt {
        app.world_mut().run_system_once(finish).unwrap();
        assert!(!app.world().get::<ScenePlacementInstance>(old).unwrap().is_active());
        assert!(app.world().get::<ScenePlacementInstance>(next).unwrap().is_active());
        app.update();
        assert_eq!(count(&app), 1, "正式采用后不能同时保留新旧物理形状");
        assert!((ray(&mut app).unwrap() - 3.).abs() < 1e-4, "下一物理步必须命中新形状");
    } else {
        app.world_mut().run_system_once(cancel).unwrap();
        app.update();
        assert!(app.world().get::<ScenePlacementInstance>(old).unwrap().is_active());
        assert!(!app.world().get::<ScenePlacementInstance>(next).unwrap().is_active());
        assert_eq!(count(&app), 1);
        assert!((ray(&mut app).unwrap() - 5.).abs() < 1e-4, "取消必须保留旧形状");
    }
    app.world_mut().entity_mut(batch).remove::<SubsceneActive>();
    set_subscene_placement_collision_activity(app.world_mut(), batch, instance);
    app.update();
    assert_eq!(count(&app), 0, "外层退役必须撤销当前源代理");
    assert!(ray(&mut app).is_none());
}

#[test]
fn nested_source_collision_handoff_uses_the_formal_candidate_gate() { run_handoff(true); }

#[test]
fn nested_source_collision_cancel_preserves_old_shape_until_outer_retirement() { run_handoff(false); }
