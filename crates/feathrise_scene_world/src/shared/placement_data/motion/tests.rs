use super::*;
use crate::shared::placement_data::{
    builtin, components::PlacementInstanceGate, resources::{PlacementActiveBatch, ScenePlacementRuntimeState},
};
use avian3d::{PhysicsPlugins, prelude::PhysicsSystems};
use bevy::{
    asset::{AssetPlugin, io::{AssetSourceBuilder, AssetSourceId, memory::{Dir, MemoryAssetReader}}},
    gltf::GltfPlugin, mesh::MeshPlugin, time::TimeUpdateStrategy, transform::TransformPlugin,
    world_serialization::WorldAsset,
};
use feathrise_scene_content_facade::{SceneContentPlugin, SceneId, SceneInstancePath, SceneMotionAsset, SceneMotionClips, ScenePlacementAssetTarget};
use feathrise_scene_core::residency::InstanceResourceTable;
use serde_json::{Value, json};
use std::{path::Path, time::{Duration, Instant}};

#[test]
fn scene_motion_collision_carries_a_rider_and_retires() {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default(), TransformPlugin, MeshPlugin, PhysicsPlugins::default()))
        .init_resource::<Assets<StandardMaterial>>()
        .insert_resource(crate::BuiltinMeshBuilder(feathrise_mesh::editable_mesh_mesh))
        .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(1.0 / 64.0)))
        .add_systems(FixedUpdate, drive);
    app.finish();

    let mut record: ScenePlacementRecord = serde_json::from_str(r#"{
        "id":"test-lift", "translation":[0,1,0], "yaw_degrees":0, "scale":[2,1,3]
    }"#).unwrap();
    record.asset_target = ScenePlacementAssetTarget::DEFAULT_CUBOID;
    let track: SceneMotionTrack = serde_json::from_str(r#"{
        "end_offset":[0,2,0], "travel_seconds":1.5, "hold_seconds":0.5,
        "collider":{"center":[0,0.25,0],"half_extents":[1.5,0.2,1.5]}
    }"#).unwrap();
    let gate = PlacementInstanceGate::new(false);
    let scene = SceneId::parse("SCENE-motion").unwrap();
    let parent = app.world_mut().spawn((Transform::from_xyz(3.0, 2.0, -1.0), InheritedVisibility::VISIBLE)).id();
    let transform = Transform::from_xyz(0.0, 1.0, 0.0).with_scale(Vec3::new(2.0, 1.0, 3.0));
    let platform = app.world_mut().spawn((
        transform, ChildOf(parent), ScenePlacementInstance::new_pending(&scene, &record, gate.clone()),
    )).id();
    let mut commands = app.world_mut().commands();
    spawn(&mut commands.entity(platform), transform, &record, Arc::new(track));
    assert!(builtin::spawn_builtin_placement_visual(&mut commands, platform, record.asset_target));
    app.world_mut().flush();
    for _ in 0..6 { app.update(); }
    let child = app.world().get::<MotionPlatform>(platform).unwrap().collider.unwrap();
    assert_eq!(app.world().get::<ColliderOf>(child).unwrap().body, platform);
    assert!(builtin::builtin_placement_visual_ready(app.world(), platform));
    let collider_count = app.world().get::<Children>(platform).unwrap().into_iter()
        .filter(|&&entity| app.world().get::<Collider>(entity).is_some()).count();
    assert_eq!(collider_count, 1, "内置可视网格不得再生成静态碰撞");
    assert!(app.world().get::<RigidBodyDisabled>(platform).is_some());
    assert_eq!(app.world().get::<Position>(platform).unwrap().0.y, 3.0);

    gate.activate();
    let rider = app.world_mut().spawn((
        Transform::from_xyz(3.0, 3.75, -1.0), RigidBody::Dynamic, Collider::sphere(0.25),
    )).id();
    for _ in 0..64 { app.update(); }
    let before_edit = app.world().get::<Position>(platform).unwrap().0;
    app.world_mut().insert_resource(EditorInputState { scene_editor_open: true, ..default() });
    for _ in 0..20 { app.update(); }
    assert_eq!(app.world().get::<Position>(platform).unwrap().0, before_edit);
    app.world_mut().resource_mut::<EditorInputState>().scene_editor_open = false;
    for _ in 64..154 { app.update(); } // 等上行减速后的乘客在高端重新落稳。
    let platform_y = app.world().get::<Position>(platform).unwrap().0.y;
    let rider_y = app.world().get::<Position>(rider).unwrap().0.y;
    assert!((platform_y - 5.0).abs() < 0.02, "上端停留时平台高度为 {platform_y}");
    assert!((rider_y - (platform_y + 0.7)).abs() < 0.06, "乘客随真实碰撞上升至 {rider_y}");

    for _ in 0..104 { app.update(); }
    let platform_y = app.world().get::<Position>(platform).unwrap().0.y;
    let rider_y = app.world().get::<Position>(rider).unwrap().0.y;
    assert!((platform_y - 3.0).abs() < 0.02, "往返后平台回到地面 {platform_y}");
    assert!((rider_y - (platform_y + 0.7)).abs() < 0.06, "乘客跟随回程到 {rider_y}");

    gate.retire();
    for _ in 0..32 { app.update(); }
    assert!(app.world().get::<RigidBodyDisabled>(platform).is_some());
    assert!(app.world().get::<TnuaNotPlatform>(platform).is_some());
    assert!(app.world().get::<Position>(rider).unwrap().0.y < 3.0, "退役平台不能继续托住乘客");
}

#[test]
fn scene_motion_standard_glb_rotation_and_scale_update_the_offset_collision() {
    use avian3d::prelude::{SpatialQuery, SpatialQueryFilter};
    use bevy::ecs::system::RunSystemOnce;

    let quarter = std::f32::consts::FRAC_1_SQRT_2;
    let binary: Vec<_> = [0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, quarter, 0.0, quarter,
        2.0, 1.0, 3.0, 4.0, 2.0, 1.5]
        .into_iter().flat_map(f32::to_le_bytes).collect();
    let document = json!({
        "asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[0]}],
        "nodes":[{"extras":{"feathrise_id":"旋转盒",
            "feathrise_motion_collider":{"center":[0.4,0,0],"half_extents":[1,0.2,0.3]}}}],
        "buffers":[{"byteLength":binary.len()}],
        "bufferViews":[{"buffer":0,"byteOffset":0,"byteLength":8},
                       {"buffer":0,"byteOffset":8,"byteLength":32},
                       {"buffer":0,"byteOffset":40,"byteLength":24}],
        "accessors":[{"bufferView":0,"componentType":5126,"count":2,"type":"SCALAR","min":[0],"max":[1]},
                     {"bufferView":1,"componentType":5126,"count":2,"type":"VEC4"},
                     {"bufferView":2,"componentType":5126,"count":2,"type":"VEC3"}],
        "animations":[{"extras":{"feathrise_autoplay":true},
                       "channels":[{"sampler":0,"target":{"node":0,"path":"rotation"}},
                                   {"sampler":1,"target":{"node":0,"path":"scale"}}],
                       "samplers":[{"input":0,"output":1},{"input":0,"output":2}]}]
    });
    let (mut app, motion) = motion_app(document, binary);
    let track = app.world().resource::<Assets<SceneMotionAsset>>().get(&motion)
        .unwrap().tracks.as_ref().unwrap()["旋转盒"].clone();
    let record: ScenePlacementRecord = serde_json::from_value(json!({
        "id":"旋转盒","translation":[0,1,0],"yaw_degrees":0,"scale":[2,1,3],
        "asset_target":ScenePlacementAssetTarget::DEFAULT_CUBOID,
    })).unwrap();
    let scene = SceneId::parse("SCENE-motion").unwrap();
    let parent = app.world_mut().spawn((Transform::from_xyz(3.0, 2.0, -1.0), InheritedVisibility::VISIBLE)).id();
    let origin = Transform::from_xyz(0.0, 1.0, 0.0).with_scale(Vec3::new(2.0, 1.0, 3.0));
    let platform = app.world_mut().spawn((
        origin, ChildOf(parent), ScenePlacementInstance::new(&scene, &record),
    )).id();
    spawn(&mut app.world_mut().commands().entity(platform), origin, &record, track);
    app.world_mut().flush();
    for _ in 0..90 { app.update(); }

    let pose = app.world().get::<Transform>(platform).unwrap();
    assert!(pose.translation.distance(origin.translation) < 0.001, "偏心盒转动时模型原点偏移：{pose:?}");
    assert!(pose.rotation.dot(Quat::from_rotation_y(std::f32::consts::FRAC_PI_2)).abs() > 0.9999);
    assert_eq!(pose.scale, Vec3::new(4.0, 2.0, 1.5), "可视模型采用标准 scale 的最后一键");
    let shape = app.world().get::<MotionPlatform>(platform).unwrap().collider.unwrap();
    assert_eq!(app.world().get::<Collider>(shape).unwrap().scale(), Vec3::new(2.0, 2.0, 0.5));
    let hit = app.world_mut().run_system_once(|query: SpatialQuery| {
        query.cast_ray(Vec3::new(3.0, 4.0, -3.3), Dir3::NEG_Y, 3.0, true, &SpatialQueryFilter::default())
            .map(|hit| hit.entity)
    }).unwrap();
    assert_eq!(hit, Some(shape), "射线能命中新缩放后延伸的碰撞范围");
}

#[derive(Resource, Default)]
struct FinishedClips(Vec<SceneMotionFinished>);

#[test]
fn observed_motion_region_opens_once_and_reverses_after_last_observer_leaves() {
    let (mut app, clips) = manual_motion_app();
    app.init_resource::<SceneMotionTriggerTrace>();
    let scene = SceneId::parse("SCENE-motion").unwrap();
    let [door, _] = use_motion_clips(app.world_mut(), &scene, clips, None);
    let observers = [0.0, 8.0].map(|x| app.world_mut().spawn((crate::SceneRuntimeObserver,
        Transform::from_xyz(x,1.0,0.0))).id());
    let run = |app: &mut App, count| { for _ in 0..count { app.update(); } };
    run(&mut app,85);
    let feedback = |app: &App| {
        let hit = app.world().resource::<SceneMotionTriggerTrace>().last.as_ref().unwrap();
        (hit.clip_name.clone(), hit.entering, hit.action)
    };
    let entered = feedback(&app);
    assert!(!entered.0.is_empty() && entered.1 && entered.2 == SceneMotionAction::Play);
    assert!((app.world().get::<Position>(door).unwrap().x - 4.0).abs() < 0.001);
    app.world_mut().get_mut::<Transform>(observers[1]).unwrap().translation.x = 0.5;
    run(&mut app,3);
    app.world_mut().get_mut::<Transform>(observers[0]).unwrap().translation.x = -6.0;
    run(&mut app,10);
    assert_eq!(feedback(&app), entered);
    assert!((app.world().get::<Position>(door).unwrap().x - 4.0).abs() < 0.001);
    app.world_mut().get_mut::<Transform>(observers[1]).unwrap().translation.x = 7.0;
    run(&mut app,85);
    assert!(app.world().get::<Position>(door).unwrap().x.abs() < 0.001);
    assert_eq!(feedback(&app), (entered.0, false, SceneMotionAction::Reverse));
    let events = &app.world().resource::<FinishedClips>().0;
    assert_eq!(events.iter().map(|e| e.direction).collect::<Vec<_>>(),
        [SceneMotionDirection::Forward, SceneMotionDirection::Backward]);
}

#[test]
fn trigger_hud_does_not_report_pause_or_stop_for_a_dormant_clip() {
    let (mut app, clips) = manual_motion_app_with_triggers(json!([{
        "center":[0,1,0],"half_extents":[2,1,2],"enter":"pause","exit":"stop"
    }]));
    app.init_resource::<SceneMotionTriggerTrace>();
    let scene = SceneId::parse("SCENE-motion").unwrap();
    let [door, _] = use_motion_clips(app.world_mut(), &scene, clips, None);
    let observer = app.world_mut().spawn((crate::SceneRuntimeObserver, Transform::from_xyz(0.0,1.0,0.0))).id();
    for _ in 0..5 { app.update(); }
    assert!(app.world().resource::<SceneMotionTriggerTrace>().last.is_none());
    app.world_mut().get_mut::<Transform>(observer).unwrap().translation.x = 10.0;
    for _ in 0..5 { app.update(); }
    assert!(app.world().resource::<SceneMotionTriggerTrace>().last.is_none());
    app.world_mut().write_message(SceneMotionCommand {
        instance: SceneInstancePath::root(scene),
        clip_id: "door".into(),
        action: SceneMotionAction::Play,
    });
    for _ in 0..20 { app.update(); }
    assert!(app.world().get::<Position>(door).unwrap().x > 0.0);
    app.world_mut().get_mut::<Transform>(observer).unwrap().translation.x = 0.0;
    for _ in 0..5 { app.update(); }
    let trace = app.world().resource::<SceneMotionTriggerTrace>().last.as_ref().unwrap();
    assert!(trace.entering && trace.action == SceneMotionAction::Pause);
    app.world_mut().get_mut::<Transform>(observer).unwrap().translation.x = 10.0;
    for _ in 0..5 { app.update(); }
    let trace = app.world().resource::<SceneMotionTriggerTrace>().last.as_ref().unwrap();
    assert!(!trace.entering && trace.action == SceneMotionAction::Stop);
    assert!(app.world().get::<Position>(door).unwrap().x.abs() < 0.001);
}

#[test]
fn scene_motion_commands_control_independent_targets_and_finish_once() {
    let (mut app, clips) = manual_motion_app();
    let scene = SceneId::parse("SCENE-motion").unwrap();
    let instance = SceneInstancePath::root(scene.clone());
    let [door, lift] = use_motion_clips(app.world_mut(), &scene, clips, None);
    let step = |app: &mut App, frames| {
        for _ in 0..frames { app.update(); }
    };
    let position = |app: &App, entity| app.world().get::<Position>(entity).unwrap().0;
    let command = |app: &mut App, id: &str, action| {
        app.world_mut().write_message(SceneMotionCommand {
            instance: instance.clone(), clip_id: id.into(), action,
        });
    };

    step(&mut app, 4);
    assert_eq!(position(&app, door).x, 0.0);
    assert_eq!(position(&app, lift).y, 1.0);
    command(&mut app, "door", SceneMotionAction::Play);
    step(&mut app, 30);
    assert!(position(&app, door).x > 1.0);
    assert_eq!(position(&app, lift).y, 1.0);
    command(&mut app, "lift", SceneMotionAction::Play);
    command(&mut app, "door", SceneMotionAction::Pause);
    step(&mut app, 4);
    let paused = position(&app, door);
    step(&mut app, 80);
    assert_eq!(position(&app, door), paused);
    assert!((position(&app, lift).y - 3.0).abs() < 0.001);

    command(&mut app, "door", SceneMotionAction::Reverse);
    command(&mut app, "lift", SceneMotionAction::Stop);
    step(&mut app, 70);
    assert!(position(&app, door).x.abs() < 0.001);
    assert!((position(&app, lift).y - 1.0).abs() < 0.001);
    assert!(app.world().get::<MotionPlatform>(lift).unwrap().collider_ready(app.world(), lift));
    assert!(app.world().get::<RigidBodyDisabled>(lift).is_none());
    assert_eq!(app.world().resource::<FinishedClips>().0, [
        SceneMotionFinished { instance: instance.clone(), clip_id: "lift".into(), direction: SceneMotionDirection::Forward },
        SceneMotionFinished { instance: instance.clone(), clip_id: "door".into(), direction: SceneMotionDirection::Backward },
    ]);

    command(&mut app, "door", SceneMotionAction::Play);
    command(&mut app, "door-alternate", SceneMotionAction::Play);
    step(&mut app, 18);
    assert!(position(&app, door).x < 0.0, "同一对象由后发的明确播放命令接管");
    command(&mut app, "door", SceneMotionAction::Play);
    step(&mut app, 8);
    assert!(position(&app, door).x > 0.0, "原片段可再次接管，沿其自己的时钟继续");
}

#[cfg(feature = "runtime_test_support")]
#[test]
fn world_observer_triggers_only_the_rotated_instance_containing_it() {
    use feathrise_scene_content::{SceneInstanceId, SceneInstancePlacement, SceneInstanceTransform};
    let (mut app, clips) = manual_motion_app_with_triggers(json!([{
        "center":[1,1,0],"half_extents":[0.75,1,0.2],"enter":"play","exit":"reverse"
    }]));
    let owner = SceneId::parse("SCENE-main").unwrap();
    let source = SceneId::parse("SCENE-doors").unwrap();
    crate::runtime_test_support::install_active_terrain_instances(app.world_mut(), &owner, &[]);
    for (name, x) in [("left",-20.0),("right",20.0)] {
        let placement = SceneInstancePlacement { id: SceneInstanceId::parse(name).unwrap(), source_scene_id: source.clone(),
            label: String::new(), transform: SceneInstanceTransform { translation: [x,0.0,0.0], yaw_degrees: 90.0, ..default() } };
        let instance = crate::runtime_test_support::install_active_subscene_instance(app.world_mut(), &owner, &placement);
        use_motion_clips(app.world_mut(), &source, clips.clone(), Some(instance));
    }
    // 世界 X 上的点只有忽略实例旋转时才落入这条狭长触发区。
    let observer = app.world_mut().spawn((crate::SceneRuntimeObserver,Transform::from_xyz(21.0,1.0,0.0))).id();
    for _ in 0..85 { app.update(); }
    assert!(app.world().resource::<FinishedClips>().0.is_empty());
    app.world_mut().get_mut::<Transform>(observer).unwrap().translation = Vec3::new(20.0, 1.0, -1.0);
    for _ in 0..85 { app.update(); }
    let events = &app.world().resource::<FinishedClips>().0;
    assert_eq!(events.len(),1);
    assert_eq!(events[0].instance,SceneInstancePath::root(owner).child(SceneInstanceId::parse("right").unwrap()));
}

#[cfg(feature = "runtime_test_support")]
#[test]
fn scene_motion_commands_address_one_of_two_instances_of_the_same_source() {
    use feathrise_scene_content::{SceneInstanceId, SceneInstancePlacement};

    let (mut app, clips) = manual_motion_app();
    let owner = SceneId::parse("SCENE-main").unwrap();
    let source = SceneId::parse("SCENE-shared").unwrap();
    crate::runtime_test_support::install_active_terrain_instances(app.world_mut(), &owner, &[]);
    let mut install_subscene = |id: &str| {
        let placement = SceneInstancePlacement {
            id: SceneInstanceId::parse(id).unwrap(), source_scene_id: source.clone(),
            label: String::new(), transform: default(),
        };
        let entity = crate::runtime_test_support::install_active_subscene_instance(app.world_mut(), &owner, &placement);
        use_motion_clips(app.world_mut(), &source, clips.clone(), Some(entity))[0]
    };
    let left = install_subscene("left");
    let right = install_subscene("right");
    let instance = SceneInstancePath::root(owner).child(SceneInstanceId::parse("right").unwrap());
    app.world_mut().write_message(SceneMotionCommand {
        instance: instance.clone(), clip_id: "door".into(), action: SceneMotionAction::Play,
    });
    for _ in 0..75 { app.update(); }
    assert_eq!(app.world().get::<Position>(left).unwrap().0.x, 0.0);
    assert!((app.world().get::<Position>(right).unwrap().0.x - 4.0).abs() < 0.001);
    assert_eq!(app.world().resource::<FinishedClips>().0, [
        SceneMotionFinished { instance, clip_id: "door".into(), direction: SceneMotionDirection::Forward },
    ]);
}

fn use_motion_clips(world: &mut World, scene: &SceneId, clips: Arc<SceneMotionClips>, owner: Option<Entity>) -> [Entity; 2] {
    use_motion_target(world, scene, clips, owner, ScenePlacementAssetTarget::DEFAULT_CUBOID)
}

fn use_motion_target(world: &mut World, scene: &SceneId, clips: Arc<SceneMotionClips>, owner: Option<Entity>,
    target: ScenePlacementAssetTarget) -> [Entity; 2] {
    let gate = PlacementInstanceGate::new(true);
    let root = world.spawn((
        Transform::IDENTITY, InheritedVisibility::VISIBLE, MotionController::new(scene.clone(), clips.clone(), gate.clone()),
    )).id();
    if let Some(owner) = owner { world.entity_mut(root).insert((ChildOf(owner), SceneInstanceOwner(owner))); }
    let objects = [("door", 0.0), ("lift", 4.0)].map(|(id, z)| {
        let record: ScenePlacementRecord = serde_json::from_value(json!({
            "id":id, "translation":[0,1,z], "yaw_degrees":0, "scale":[1,1,1],
            "asset_target":target,
        })).unwrap();
        let origin = Transform::from_xyz(0.0, 1.0, z);
        let entity = world.spawn((origin, ChildOf(root), ScenePlacementInstance::new_pending(scene, &record, gate.clone()))).id();
        if let Some(owner) = owner { world.entity_mut(entity).insert(SceneInstanceOwner(owner)); }
        if let Some(tracks) = clips.placement(id) {
            spawn(&mut world.commands().entity(entity), origin, &record, PlacementMotion::Glb(tracks.clone()));
        }
        entity
    });
    let state = ScenePlacementRuntimeState {
        active_scene_id: Some(scene.clone()),
        active: Some(PlacementActiveBatch {
            building_preset_revision: 0, terrain_roots: Vec::new(), primitive_collision_roots: Vec::new(),
            root, roots: objects.to_vec(), gate, marker_cleanup_cursor: 0,
        }),
        ..default()
    };
    if let Some(owner) = owner {
        world.get_resource_or_init::<InstanceResourceTable<ScenePlacementRuntimeState>>().values.insert(owner, state);
    } else {
        world.insert_resource(state);
    }
    world.flush();
    objects
}

fn material_document() -> (Value, Vec<u8>) {
    use bevy::gltf::gltf::binary::Glb;
    use feathrise_scene_content_facade::{ScenePlacementsAsset, write_scene_placements_glb};

    let scene = SceneId::parse("SCENE-motion").unwrap();
    let target = ScenePlacementAssetTarget::DEFAULT_CUBOID;
    let record: ScenePlacementRecord = serde_json::from_value(json!({
        "id":"door", "translation":[0,1,0], "yaw_degrees":0, "scale":[1,1,1], "asset_target":target,
    })).unwrap();
    let placements = ScenePlacementsAsset { scene_id: scene.clone(), placements: vec![record], ..default() };
    let bytes = write_scene_placements_glb(&placements, "scene.glb", None).unwrap();
    let glb = Glb::from_slice(&bytes).unwrap();
    let mut document: Value = serde_json::from_slice(&glb.json).unwrap();
    let root = &mut document["nodes"][0]["extras"];
    root["feathrise_scene_animation"] = json!(true);
    root["feathrise_scene_animation_draft"] = json!({
        "id":"finish", "name":"材质切换", "duration_seconds":1.0, "playback":"once", "auto_play":false,
        "feathrise_material_tracks":{"door":{
            "color":[{"time":0.0,"value":[1.0,0.0,0.0]},{"time":1.0,"value":[0.0,0.0,1.0]}],
            "roughness":[{"time":0.0,"value":[0.25,0.0,0.0]},{"time":1.0,"value":[0.75,0.0,0.0]}],
        }},
    });
    (document, glb.bin.unwrap().into_owned())
}

#[test]
fn material_clip_uses_instance_material_and_keeps_static_collision() {
    use super::super::components::BuiltinPlacementVisualRoot;
    let scene = SceneId::parse("SCENE-motion").unwrap();
    let target = ScenePlacementAssetTarget::DEFAULT_CUBOID;
    let (document, binary) = material_document();
    let (mut app, motion) = motion_app(document, binary);
    let clips = app.world().resource::<Assets<SceneMotionAsset>>().get(&motion).unwrap().clips.clone();
    let track = clips.placement("door").unwrap()[0].track.as_ref();
    assert!(!track.has_transform());
    assert_eq!(track.sample_material(0.5), SceneMotionMaterialSample { color: Some([0.5, 0.0, 0.5]), roughness: Some(0.5) });
    let [object, sibling] = use_motion_clips(app.world_mut(), &scene, clips, None);
    let world = app.world_mut();
    world.insert_resource(crate::BuiltinMeshBuilder(feathrise_mesh::editable_mesh_mesh));
    for root in [object, sibling] {
        assert!(builtin::spawn_builtin_placement_visual(&mut world.commands(), root, target.clone()));
    }
    world.flush();
    let [visual, sibling_visual] = [object, sibling].map(|root| world.get::<BuiltinPlacementVisualRoot>(root).unwrap().0);
    let material = world.get::<MeshMaterial3d<StandardMaterial>>(visual).unwrap().0.clone();
    assert_eq!(world.get::<MeshMaterial3d<StandardMaterial>>(sibling_visual).unwrap().0, material);
    assert!(world.get::<RigidBody>(object).is_none());
    assert!(world.get::<Collider>(visual).is_some());
    assert!(builtin::builtin_placement_visual_ready(world, object));
    // 工程可独立控制根实体的物理状态，材质片段仍可播放。
    world.entity_mut(object).insert((RigidBody::Static, RigidBodyDisabled));

    let instance = SceneInstancePath::root(scene);
    app.world_mut().write_message(SceneMotionCommand { instance: instance.clone(), clip_id: "finish".into(), action: SceneMotionAction::Play });
    for _ in 0..70 { app.update(); }
    let world = app.world();
    let animated = world.get::<MeshMaterial3d<StandardMaterial>>(visual).unwrap().0.clone();
    assert_ne!(animated, material);
    let assets = world.resource::<Assets<StandardMaterial>>();
    assert_eq!(assets.get(&animated).unwrap().base_color, Color::srgb(0.0, 0.0, 1.0));
    assert_eq!(assets.get(&animated).unwrap().perceptual_roughness, 0.75);
    assert_eq!(world.get::<MeshMaterial3d<StandardMaterial>>(sibling_visual).unwrap().0, material);
    assert_eq!(world.get::<Transform>(object).unwrap().translation, Vec3::Y);
    assert_eq!(world.resource::<FinishedClips>().0.len(), 1);

    app.world_mut().write_message(SceneMotionCommand { instance, clip_id: "finish".into(), action: SceneMotionAction::Stop });
    for _ in 0..3 { app.update(); }
    let world = app.world();
    assert_eq!(world.get::<MeshMaterial3d<StandardMaterial>>(visual).unwrap().0, animated);
    let assets = world.resource::<Assets<StandardMaterial>>();
    assert_eq!(assets.get(&animated).unwrap().base_color, Color::srgb(1.0, 0.0, 0.0));
    assert_eq!(assets.get(&animated).unwrap().perceptual_roughness, 0.25);
    assert!(world.get::<Collider>(visual).is_some());
}

#[test]
fn direct_mesh_material_clip_plays_all_primitives_and_restores_original_handles() {
    use bevy::ecs::system::RunSystemOnce;
    use super::super::{components::PlacementDirectVisuals, direct_mesh::{SceneDirectMeshBuilder, SceneDirectMeshAdvance}};
    let (mut document, binary) = material_document();
    let extras = document["nodes"][1]["extras"].as_object_mut().unwrap();
    extras.remove("feathrise_builtin");
    extras.remove("feathrise_builtin_mesh");
    let mut primitives = vec![document["meshes"][0]["primitives"][0].clone(); 6];
    for (i, primitive) in primitives.iter_mut().enumerate() { primitive["material"] = json!(i % 2); }
    document["meshes"][0]["primitives"] = json!(primitives);
    document["materials"] = json!([
        {"pbrMetallicRoughness":{"baseColorFactor":[0.14,0.2,0.3,0.4],"metallicFactor":0.65,"roughnessFactor":0.8}},
        {"pbrMetallicRoughness":{"baseColorFactor":[0.9,0.7,0.6,0.5],"metallicFactor":0.1,"roughnessFactor":0.3}},
    ]);
    let (mut app, motion) = motion_app(document, binary);
    let scene = SceneId::parse("SCENE-motion").unwrap();
    let clips = app.world().resource::<Assets<SceneMotionAsset>>().get(&motion).unwrap().clips.clone();
    let target = ScenePlacementAssetTarget::Mesh { mesh: 0, materials: [Some(0), Some(1)].repeat(3).into(), collision: true };
    let record: ScenePlacementRecord = serde_json::from_value(json!({
        "id":"door", "translation":[0,1,0], "yaw_degrees":0, "scale":[1,1,1],
        "asset_target":target, "asset_path":"scene.glb",
    })).unwrap();
    let roots = use_motion_target(app.world_mut(), &scene, clips, None, target);
    let [object, sibling] = roots;
    // 走与编辑器相同的实际子资产请求。两个实例的六个图元交替引用两份不同的材质。
    for root in roots {
        let mut builder = SceneDirectMeshBuilder::for_record(&record).unwrap();
        let server = app.world().resource::<AssetServer>().clone();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let progress = app.world_mut().resource_scope(|world, meshes: Mut<Assets<Mesh>>| {
                builder.advance(&mut world.commands(), &server, &meshes, root).unwrap()
            });
            app.update();
            if progress == SceneDirectMeshAdvance::Finished { break; }
            assert!(Instant::now() < deadline, "图元依赖未就绪");
        }
    }
    let visuals = |world: &World, root| world.get::<PlacementDirectVisuals>(root).unwrap().0.clone();
    let handle = |world: &World, entity| world.get::<MeshMaterial3d<StandardMaterial>>(entity).unwrap().0.clone();
    let ids = visuals(app.world(), object);
    assert_eq!(ids.len(), 6);
    let sources: Vec<_> = ids.iter().map(|&id| handle(app.world(), id)).collect();
    assert_ne!(sources[0], sources[1]);
    let originals: Vec<_> = sources.iter().map(|source|
        app.world().resource::<Assets<StandardMaterial>>().get(source).unwrap().clone()).collect();
    let base = app.world_mut().run_system_once(move |materials: SceneMotionMaterialOverrides| materials.base(object)).unwrap();
    assert_eq!(base.roughness, Some(0.8));
    assert_eq!(base.color, Some(originals[0].base_color.to_srgba().to_f32_array_no_alpha()));
    assert!(app.world().get::<RigidBody>(object).is_none());
    app.world_mut().write_message(SceneMotionCommand {
        instance: SceneInstancePath::root(scene), clip_id: "finish".into(), action: SceneMotionAction::Play,
    });
    for _ in 0..70 { app.update(); }
    let world = app.world_mut();
    for (i, &id) in ids.iter().enumerate() {
        let animated = handle(world, id);
        assert_ne!(animated, sources[i]);
        let material = world.resource::<Assets<StandardMaterial>>().get(&animated).unwrap();
        assert_eq!(material.base_color, Color::srgba(0., 0., 1., originals[i].base_color.alpha()));
        assert_eq!(material.perceptual_roughness, 0.75);
        assert_eq!(material.metallic, originals[i].metallic);
        let source = world.resource::<Assets<StandardMaterial>>().get(&sources[i]).unwrap();
        assert_eq!(source.base_color, originals[i].base_color);
        assert_eq!(source.perceptual_roughness, originals[i].perceptual_roughness);
    }
    assert!(visuals(world, sibling).iter().enumerate().all(|(i, &id)| handle(world, id) == sources[i]));
    world.run_system_once(move |mut materials: SceneMotionMaterialOverrides| {
        assert_eq!(materials.base(object), base);
        materials.apply(object, SceneMotionMaterialSample { color: None, roughness: Some(0.5) });
    }).unwrap();
    for (i, &id) in ids.iter().enumerate() {
        let current = world.resource::<Assets<StandardMaterial>>().get(&handle(world, id)).unwrap();
        assert_eq!(current.base_color, originals[i].base_color);
        assert_eq!(current.perceptual_roughness, 0.5);
    }
    world.run_system_once(move |mut materials: SceneMotionMaterialOverrides|
        materials.apply(object, SceneMotionMaterialSample { color: Some([1., 0., 0.]), roughness: None })).unwrap();
    for (i, &id) in ids.iter().enumerate() {
        let current = world.resource::<Assets<StandardMaterial>>().get(&handle(world, id)).unwrap();
        assert_eq!(current.perceptual_roughness, originals[i].perceptual_roughness);
    }
    // 同帧已被外部接管的图元绝不恢复旧句柄。
    let foreign = world.resource_mut::<Assets<StandardMaterial>>().add(StandardMaterial::default());
    world.get_mut::<MeshMaterial3d<StandardMaterial>>(ids[0]).unwrap().0 = foreign.clone();
    world.run_system_once(move |mut materials: SceneMotionMaterialOverrides| materials.apply(object, default())).unwrap();
    assert_eq!(handle(world, ids[0]), foreign);
    assert!(ids.iter().enumerate().skip(1).all(|(i, &id)| handle(world, id) == sources[i]));
}

#[test]
fn material_clip_rejects_unknown_or_incompatible_placement() {
    for missing in [false, true] {
        let (mut document, _) = material_document();
        if missing {
            document["nodes"][1]["extras"]["feathrise_id"] = json!("another");
        } else {
            document["nodes"][1].as_object_mut().unwrap().remove("mesh");
        }
        let file = bevy::gltf::gltf::Gltf::from_slice(&serde_json::to_vec(&document).unwrap()).unwrap();
        let motion = SceneMotionAsset::from_standard_glb(&file, default());
        assert!(motion.tracks.is_err_and(|error| error.contains("door") && error.contains("材质目标")));
    }
}

#[test]
fn cinematic_sampling_uses_only_the_named_placement_track_without_advancing_game_time() {
    let (mut app, clips) = manual_motion_app();
    let scene = SceneId::parse("SCENE-motion").unwrap();
    let [door, lift] = use_motion_clips(app.world_mut(), &scene, clips, None);
    let (origin, half) = crate::sample_placement_clip(app.world(), door, "door", 0.5).unwrap();
    assert_eq!(origin.translation, Vec3::Y);
    assert!((half.translation.x - 2.).abs() < 0.0001);
    let (_, end) = crate::sample_placement_clip(app.world(), door, "door-alternate", 5.).unwrap();
    assert_eq!(end.translation.x, -2.);
    assert!(crate::sample_placement_clip(app.world(), lift, "door", 0.5).is_err());
    assert_eq!(app.world().get::<Transform>(door).unwrap().translation, origin.translation);
    assert!(app.world().resource::<FinishedClips>().0.is_empty());
}

#[test]
fn cinematic_scene_clip_samples_match_playback_modes_without_fixed_steps() {
    let scene = SceneId::parse("SCENE-motion").unwrap();
    for (playback, x) in [("once", 4.0), ("loop", 1.0), ("ping_pong", 3.0)] {
        let (mut app, clips) = manual_motion_app_with_playback(json!([]), playback);
        let [door, lift] = use_motion_clips(app.world_mut(), &scene, clips, None);
        let world = app.world();
        let clips = crate::active_scene_motion_clips(world, None, &scene).unwrap();
        let clip = &clips.clips()[clips.clip_index("door").unwrap()];
        assert_eq!(clip.placements().collect::<Vec<_>>(), ["door"]);
        let sample = crate::sample_scene_placement_clip(world, door, "door", 1.25).unwrap();
        assert_eq!(sample.pose.unwrap().translation, Vec3::new(x, 1.0, 0.0));
        assert!(sample.material.is_none());
        assert!(crate::sample_scene_placement_clip(world, lift, "door", 1.25).is_err());
        assert_eq!(world.get::<Transform>(door).unwrap().translation, Vec3::Y);
        assert!(world.resource::<FinishedClips>().0.is_empty());
    }
}

pub(in crate::shared::placement_data) fn manual_motion_app() -> (App, Arc<SceneMotionClips>) {
    manual_motion_app_with_triggers(json!([{
        "center":[0,1,0],"half_extents":[2,1,2],"enter":"play","exit":"reverse"
    }]))
}

fn manual_motion_app_with_triggers(regions: Value) -> (App, Arc<SceneMotionClips>) {
    manual_motion_app_with_playback(regions, "once")
}

fn manual_motion_app_with_playback(regions: Value, playback: &str) -> (App, Arc<SceneMotionClips>) {
    let binary: Vec<_> = [0.0, 1.0, 0.0, 1.0, 0.0, 4.0, 1.0, 0.0, 0.0, 1.0, 4.0, 0.0, 3.0, 4.0,
        0.0, 1.0, 0.0, -2.0, 1.0, 0.0]
        .into_iter().flat_map(f32::to_le_bytes).collect();
    let nodes = ["door", "lift"].map(|id| json!({"extras":{"feathrise_id":id}}));
    let mut animations = [("door", 0, 1), ("lift", 1, 2), ("door-alternate", 0, 3)].map(|(id, node, output)| json!({
        "name":id, "extras":{"feathrise_scene_animation":true,"feathrise_clip_id":id},
        "channels":[{"sampler":0,"target":{"node":node,"path":"translation"}}],
        "samplers":[{"input":0,"output":output}],
    }));
    animations[0]["extras"]["feathrise_motion_triggers"] = regions;
    animations[0]["extras"]["feathrise_playback"] = json!(playback);
    let document = json!({
        "asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[0,1]}],"nodes":nodes,
        "buffers":[{"byteLength":binary.len()}],
        "bufferViews":[{"buffer":0,"byteOffset":0,"byteLength":8},
                       {"buffer":0,"byteOffset":8,"byteLength":24},
                       {"buffer":0,"byteOffset":32,"byteLength":24},
                       {"buffer":0,"byteOffset":56,"byteLength":24}],
        "accessors":[{"bufferView":0,"componentType":5126,"count":2,"type":"SCALAR","min":[0],"max":[1]},
                     {"bufferView":1,"componentType":5126,"count":2,"type":"VEC3"},
                     {"bufferView":2,"componentType":5126,"count":2,"type":"VEC3"},
                     {"bufferView":3,"componentType":5126,"count":2,"type":"VEC3"}],
        "animations":animations,
    });
    let (app, motion) = motion_app(document, binary);
    let clips = app.world().resource::<Assets<SceneMotionAsset>>().get(&motion).unwrap().clips.clone();
    (app, clips)
}

fn motion_app(document: Value, binary: Vec<u8>) -> (App, Handle<SceneMotionAsset>) {
    let mut document = serde_json::to_vec(&document).unwrap();
    document.resize(document.len().next_multiple_of(4), b' ');
    let mut glb = b"glTF".to_vec();
    glb.extend(2_u32.to_le_bytes());
    glb.extend(((28 + document.len() + binary.len()) as u32).to_le_bytes());
    glb.extend((document.len() as u32).to_le_bytes());
    glb.extend(b"JSON");
    glb.extend(document);
    glb.extend((binary.len() as u32).to_le_bytes());
    glb.extend(b"BIN\0");
    glb.extend(binary);

    let files = Dir::default();
    files.insert_asset(Path::new("scene.glb"), glb);
    let mut app = App::new();
    app.register_asset_source(AssetSourceId::Default, AssetSourceBuilder::new(move || {
        Box::new(MemoryAssetReader { root: files.clone() })
    }))
    .add_plugins((MinimalPlugins, AssetPlugin::default(), TransformPlugin, MeshPlugin,
        GltfPlugin::default(), SceneContentPlugin, PhysicsPlugins::default()))
    .init_asset::<AnimationClip>()
    .init_asset::<WorldAsset>()
    .init_asset::<StandardMaterial>()
    // 真实 PBR 扩展负责发布直接图元加载所需的 MaterialN/std。
    .init_asset::<Image>()
    .init_asset::<bevy::mesh::skinning::SkinnedMeshInverseBindposes>()
    .init_asset::<bevy::shader::Shader>().register_asset_loader(bevy::shader::ShaderLoader)
    .init_asset::<bevy::light::atmosphere::ScatteringMedium>()
    .add_plugins(bevy::pbr::PbrPlugin { add_default_deferred_lighting_plugin: false, ..default() })
    .init_resource::<FinishedClips>()
    .add_message::<SceneMotionCommand>()
    .add_message::<SceneMotionFinished>()
    .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(1.0 / 64.0)))
    .add_systems(PostUpdate, apply_commands)
    .add_systems(FixedUpdate, (advance_playback, drive).chain().before(PhysicsSystems::Prepare))
    .add_systems(Last, |mut events: MessageReader<SceneMotionFinished>, mut clips: ResMut<FinishedClips>| {
        clips.0.extend(events.read().cloned());
    });
    app.finish();
    app.cleanup();
    let motion = app.world().resource::<AssetServer>().load::<SceneMotionAsset>("scene.glb#SceneMotion");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        app.update();
        if app.world().resource::<Assets<SceneMotionAsset>>().get(&motion).is_some() { return (app, motion); }
        assert!(Instant::now() < deadline, "真实 GLB 片段未加载");
        std::thread::sleep(Duration::from_millis(1));
    }
}
