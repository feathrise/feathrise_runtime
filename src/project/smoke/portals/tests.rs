//! 复用正式生成和 Avian 贴地系统，确认验收报告能拒绝缺件、失配和旧状态。

use super::*;
use avian3d::prelude::{Collider, PhysicsPlugins, RigidBody};
use bevy::ecs::system::RunSystemOnce;
use feathrise_portal::{PortalPlugin, PortalSpawnSpec, PortalVisualMeshes, spawn_portal_entity};
use feathrise_scene_content::{
    SceneContentHandles, SceneInstanceId, SceneInstancePath, ScenePortalRecord, ScenePortalTarget,
};
use feathrise_scene_core::{residency::TerrainCollisionRegion, state::ScenePhase};

fn map() -> SceneId {
    SceneId("main".into())
}

fn register(world: &mut World, scene: SceneId, ids: &[&str]) -> ScenePortalRuntimeStatus {
    let asset = ScenePortalsAsset {
        scene_id: scene.clone(),
        portals: ids
            .iter()
            .map(|id| ScenePortalRecord {
                id: id.to_string(),
                label: "同名点".into(),
                label_customized: true,
                position: [0.; 3],
                arrival: [0.; 3],
                target: ScenePortalTarget::default_spawn(map()),
                terrain_binding: None,
                arrival_terrain_binding: None,
                arrow_degrees: 0.,
                color_srgba: [1.; 4],
            })
            .collect(),
        ..default()
    };
    let portals = world.resource_mut::<Assets<ScenePortalsAsset>>().add(asset);
    world.resource_mut::<SceneContentRegistry>().scenes.insert(
        scene.clone(),
        SceneContentHandles {
            portals,
            characters_path: None,
            manifest: default(),
            placements: default(),
            surface: None,
            vegetation: None,
            water: None,
            boundaries: None,
        },
    );
    ScenePortalRuntimeStatus {
        phase: ScenePortalRuntimePhase::Ready,
        scene_id: Some(scene),
        revision: 7,
        portal_count: ids.len(),
        detail: "已采用".into(),
    }
}

fn fixture(ids: &[&str]) -> App {
    let mut app = App::new();
    app.add_plugins((
        MinimalPlugins,
        bevy::asset::AssetPlugin::default(),
        TransformPlugin,
        bevy::mesh::MeshPlugin,
        PhysicsPlugins::default(),
        feathrise_grounding::GroundingPlugin,
        PortalPlugin,
    ))
    .insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(std::time::Duration::from_secs_f64(1. / 60.)))
    .init_resource::<Assets<StandardMaterial>>()
    .init_resource::<Assets<ScenePortalsAsset>>()
    .init_resource::<SceneContentRegistry>();
    let status = register(app.world_mut(), map(), ids);
    app.insert_resource(status);
    app.finish();
    app.update();
    app
}

fn spawn(world: &mut World, id: &str) -> [Entity; 2] {
    let pair = world
        .run_system_once(
            |mut commands: Commands,
             visuals: Res<PortalVisualMeshes>,
             mut materials: ResMut<Assets<StandardMaterial>>| {
                spawn_portal_entity(
                    &mut commands,
                    &visuals,
                    &mut materials,
                    PortalSpawnSpec {
                        position: Vec3::ZERO,
                        target_scene: ScenePhase::Active,
                        target_scene_id: Some("main"),
                        target_display_name: "目的地",
                        spawn_position: Vec3::ZERO,
                        label: "同名点",
                        color: Color::WHITE,
                        owner_scene: ScenePhase::Active,
                        direction_degrees: 0.,
                    },
                )
            },
        )
        .unwrap();
    world.entity_mut(pair.root).insert(PortalAnchor { id: id.into(), label: pair.label_anchor });
    pair.into_array()
}

fn ground(world: &mut World) -> Entity {
    world.spawn((Transform::from_xyz(0., 2.5, 0.), RigidBody::Static, Collider::cuboid(10., 1., 10.))).id()
}

fn tick(app: &mut App) {
    for _ in 0..4 {
        app.update();
    }
}

#[test]
fn empty_scene_needs_a_ready_matching_source_and_missing_roots_cannot_pass() {
    let mut app = fixture(&[]);
    let world = app.world_mut();
    let empty = inspect(world, map());
    assert!(empty.passed);
    assert_eq!(empty.portal_count, 0);
    assert!(!inspect(world, SceneId("other".into())).passed);
    world.resource_mut::<ScenePortalRuntimeStatus>().phase = ScenePortalRuntimePhase::Waiting;
    assert!(!inspect(world, map()).passed);
    world.remove_resource::<ScenePortalRuntimeStatus>();
    assert!(!inspect(world, map()).passed);
    let status = register(world, map(), &["a"]);
    world.insert_resource(status);
    let report = inspect(world, map());
    assert!(!report.passed);
    assert!(report.instances[0].errors.iter().any(|error| error.contains("未装配传送点 a")));
    world.resource_mut::<ScenePortalRuntimeStatus>().portal_count = 0;
    assert!(!inspect(world, map()).passed);
}

#[test]
fn real_snap_distinguishes_waiting_miss_hit_and_stale_coordinates() {
    let mut app = fixture(&["a"]);
    let [root, label] = spawn(app.world_mut(), "a");
    let pending = inspect(app.world_mut(), map());
    assert!(!pending.passed);
    assert_eq!(pending.instances[0].pairs[0].root.state, "waiting");
    tick(&mut app);
    let miss = inspect(app.world_mut(), map());
    assert!(!miss.passed);
    assert_eq!(miss.instances[0].pairs[0].root.state, "miss");
    assert_eq!(miss.instances[0].pairs[0].label.state, "miss");

    ground(app.world_mut());
    tick(&mut app);
    let world = app.world_mut();
    let hit = inspect(world, map());
    assert!(hit.passed);
    let json = serde_json::to_value(&hit).unwrap();
    assert_eq!(json["instances"][0]["revision"], 7);
    assert_eq!(json["grounded_count"], 1);
    let pair = &hit.instances[0].pairs[0];
    for sample in [&pair.root, &pair.label] {
        assert!(sample.hit && sample.pending == Some(false));
        assert!(close(sample.ground_y.unwrap(), 3.));
        assert!(close(sample.position.unwrap()[1], 3. + sample.ground_offset.unwrap()));
    }
    let pose = *world.get::<GlobalTransform>(root).unwrap();
    let label_pose = *world.get::<GlobalTransform>(label).unwrap();
    for (entity, original) in [(root, pose), (label, label_pose)] {
        world.entity_mut(entity).insert(GlobalTransform::from_translation(original.translation() + Vec3::X));
    }
    assert!(!inspect(world, map()).passed); // 两者同时错位，互相核对仍相符，也必须查出。
    world.entity_mut(label).insert(label_pose);
    world.entity_mut(root).insert(GlobalTransform::from_xyz(0., 8., 0.));
    assert!(!inspect(world, map()).passed);
    world.entity_mut(root).insert(GlobalTransform::from_xyz(f32::NAN, 0., 0.));
    assert_eq!(inspect(world, map()).instances[0].pairs[0].root.state, "invalid");
    world.entity_mut(root).insert(pose);
    world.get_mut::<GroundSnap>(label).unwrap().set_ground_offset(1.);
    assert!(!inspect(world, map()).passed);
    world.entity_mut(label).remove::<GroundSnap>();
    assert_eq!(inspect(world, map()).instances[0].pairs[0].label.state, "missing");
    world.despawn(label);
    assert!(!inspect(world, map()).passed);
}

#[test]
fn duplicate_display_names_and_coordinates_still_need_distinct_ids_and_labels() {
    let mut app = fixture(&["a", "b"]);
    ground(app.world_mut());
    let [_, first_label] = spawn(app.world_mut(), "a");
    let [second, second_label] = spawn(app.world_mut(), "b");
    tick(&mut app);
    let world = app.world_mut();
    assert!(inspect(world, map()).passed);
    world.get_mut::<PortalAnchor>(second).unwrap().label = first_label;
    assert!(!inspect(world, map()).passed);
    world.entity_mut(second).insert(PortalAnchor { id: "a".into(), label: second_label });
    assert!(!inspect(world, map()).passed);
    world.entity_mut(second).remove::<PortalAnchor>();
    assert!(!inspect(world, map()).passed);
}

#[test]
fn active_instances_use_their_own_support_and_ignore_pending_candidates() {
    let mut app = fixture(&[]);
    let world = app.world_mut();
    world.init_resource::<InstanceResourceTable<ScenePortalRuntimeStatus>>();
    world.init_resource::<InstanceResourceTable<TerrainCollisionRegion>>();
    let child = SceneId("child".into());
    let status = register(world, child.clone(), &["a"]);
    let mut anchors = Vec::new();
    for (name, x) in [("left", -20.), ("right", 20.), ("candidate", 60.)] {
        let batch = world.spawn_empty().id();
        let owner = world
            .spawn((
                Transform::from_xyz(x, 5., 0.),
                SubsceneInstance {
                    path: SceneInstancePath::root(map()).child(SceneInstanceId(name.into())),
                    source_scene_id: child.clone(),
                    generation: 1,
                    batch,
                },
            ))
            .id();
        let pair = spawn(world, "a");
        for entity in pair {
            world.entity_mut(entity).insert((ChildOf(owner), SceneInstanceOwner(owner)));
        }
        if name == "candidate" {
            continue;
        }
        anchors.push(pair);
        world.entity_mut(batch).insert(feathrise_scene::SubsceneActive);
        world.resource_mut::<InstanceResourceTable<ScenePortalRuntimeStatus>>().values.insert(owner, status.clone());
        world.resource_mut::<InstanceResourceTable<TerrainCollisionRegion>>().values.insert(
            owner,
            TerrainCollisionRegion {
                enabled: true,
                center: Vec2::ZERO,
                max_distance_meters: 10.,
                supported_bounds: vec![(Vec2::splat(-10.), Vec2::splat(10.))],
                ..default()
            },
        );
        let floor = ground(world);
        world.entity_mut(floor).insert((ChildOf(owner), SceneInstanceOwner(owner)));
    }
    tick(&mut app);
    let world = app.world_mut();
    let report = inspect(world, map());
    assert!(report.passed);
    assert_eq!(report.instances.len(), 3);
    assert_eq!(report.grounded_count, 2);
    for child in &report.instances[1..] {
        assert!(close(child.pairs[0].root.ground_y.unwrap(), 8.));
    }
    world.get_mut::<PortalAnchor>(anchors[0][0]).unwrap().label = anchors[1][1];
    assert!(!inspect(world, map()).passed);
}
