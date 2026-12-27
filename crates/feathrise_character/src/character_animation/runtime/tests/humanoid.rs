//! GLB 经过真实加载、角色绑定与准备任务后，作者语义、姿势空间和 RPG 足部查询应一致。
use super::*;
use crate::character_animation::{State, assign_humanoid_masks, resolve_humanoid_leg_entities};
use bevy::world_serialization::WorldAsset;
use feathrise_scene_content::humanoid::JointRole;
use crate::animation_retarget::{InvalidSkeleton, Skeleton};
use serde_json::json;

fn gait_model(cycles: usize) -> (App, Entity, Handle<Gltf>) {
    // 厘米制骨架，左腿中继把局部 +X 转为模型 +Z。只看短骨名或只乘七段变换都会测错。
    let mut data: Vec<f32> = (0..=16).map(|i| i as f32 / 16.).collect();
    for side in 0..2 {
        for i in 0..=16 {
            let phase = ((i * cycles + side * 8) % 16) as f32 / 16.;
            let (y, z) = if phase <= 0.5 { (-45., 40. - phase * 160.) } else { (-33., (phase - 0.75) * 160.) };
            data.extend(if side == 0 { [z, y, 0.] } else { [0., y, z] });
        }
    }
    let binary: Vec<_> = data.into_iter().flat_map(f32::to_le_bytes).collect();
    let mut glb = json!({
        "asset":{"version":"2.0"}, "scene":0, "scenes":[{"nodes":[0]}],
        "nodes":[
            {"rotation":[0,0.70710678,0,0.70710678],"scale":[0.1,0.1,0.1],"children":[1]},
            {"name":"origin","scale":[0.1,0.1,0.1],"children":[2]},
            {"name":"pelvis","children":[3,7,10,11]},
            {"name":"Orbit_A7","translation":[10,0,0],"extras":{"feathriseJoint":"LeftUpLeg"},"children":[4]},
            {"name":"L_CalfSpace","rotation":[0,-0.70710678,0,0.70710678],"children":[5]},
            {"name":"calf_l","translation":[0,-45,0],"children":[6]},
            {"name":"foot_l","translation":[0,-45,0]},
            {"name":"thigh_r","translation":[-10,0,0],"children":[8]},
            {"name":"calf_r","translation":[0,-45,0],"children":[9]},
            {"name":"foot_r","translation":[0,-45,0]},
            {"name":"spine_01"},{"name":"thigh_l"}
        ],
        "buffers":[{"byteLength":binary.len()}],
        "bufferViews":[{"buffer":0,"byteLength":68},{"buffer":0,"byteOffset":68,"byteLength":204},
                       {"buffer":0,"byteOffset":272,"byteLength":204}],
        "accessors":[{"bufferView":0,"componentType":5126,"count":17,"type":"SCALAR","min":[0],"max":[1]},
                     {"bufferView":1,"componentType":5126,"count":17,"type":"VEC3"},
                     {"bufferView":2,"componentType":5126,"count":17,"type":"VEC3"}],
        "animations":[{"name":"walk","samplers":[{"input":0,"output":1},{"input":0,"output":2}],
            "channels":[{"sampler":0,"target":{"node":6,"path":"translation"}},
                        {"sampler":1,"target":{"node":9,"path":"translation"}}]}]
    });
    let mut dynamic = glb["animations"][0].clone();
    dynamic["name"] = json!("dynamic");
    dynamic["channels"].as_array_mut().unwrap().push(json!({"sampler":0,"target":{"node":4,"path":"translation"}}));
    glb["animations"].as_array_mut().unwrap().push(dynamic);
    let (mut app, model) = fixtures::load_glb(glb, binary);
    let world = app.world_mut();
    let scene = world.resource::<Assets<Gltf>>().get(&model).unwrap().scenes[0].clone();
    world.resource_scope(|world, scenes: Mut<Assets<WorldAsset>>| {
        let registry = world.resource::<AppTypeRegistry>().clone();
        scenes.get(&scene).unwrap().write_to_world_with(world, &mut default(), &registry).unwrap();
    });
    let player = world.query_filtered::<Entity, With<AnimationPlayer>>().single(world).unwrap();
    (app, player, model)
}

#[test]
fn aliased_same_model_measures_scaled_rest_chain_and_rejects_animated_helpers() {
    check_gait(1);
}

#[test]
fn multi_cycle_playback_keeps_full_clip_distance_and_one_step_reach() {
    check_gait(2);
}

fn check_gait(cycles: usize) {
    let (mut app, player, _model) = gait_model(cycles);
    let mut definition = ControllerDefinition::empty();
    definition.preview_model = Some("motion.glb".into());
    definition.layers.push(Layer { kind: LayerKind::Movement, initial: "walk".into(), transitions: vec![],
        states: ["walk", "dynamic"].map(|id| State {
            id: id.into(), name: id.into(), clip: Some(ClipRef { path: "motion.glb".into(), name: id.into() }),
            mask: Mask::FullBody, looping: true, position: [0.; 2],
        }).to_vec() });
    let actor = fixtures::bind(&mut app, player, definition, &[]);
    app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().set_paused(false);
    app.update();
    let graph = &app.world().get::<Active>(actor).unwrap().prepared;
    let status = app.world().get::<ControllerStatus>(actor).unwrap();
    assert_eq!(graph.states[0][0].cycle_distance, status.cycle_distance);
    assert!((status.cycle_distance.unwrap() - 1.6 * cycles as f32).abs() < 1e-4);
    assert!((status.step_distance.unwrap() - 0.8).abs() < 1e-4);
    assert_eq!(graph.states[0][1].cycle_distance, None);
    assert_eq!(graph.states[0][1].step_distance, None);
}

#[test]
fn manual_leg_assignment_and_spine_ambiguity_are_shared_with_host_graph() {
    let (mut app, player, _model) = gait_model(1);
    let world = app.world_mut();
    let inspect = move |nodes: Query<RigNode<'_>>| {
        let mut graph = AnimationGraph::new();
        let masks = assign_humanoid_masks(&mut graph, player, &nodes, 0, 1);
        (resolve_humanoid_leg_entities(player, &nodes), masks, graph)
    };
    let (legs, masks, graph) = world.run_system_once(inspect).unwrap();
    let legs = legs.unwrap();
    assert_eq!(world.get::<Name>(legs[1]).unwrap().as_str(), "Orbit_A7");
    assert_eq!(masks, Ok(true));
    assert_eq!(graph.mask_groups[world.get::<AnimationTargetId>(legs[0]).unwrap()], 2);
    let spine = world.query::<(Entity, &Name)>().iter(world).find(|(_, name)| name.as_str() == "spine_01").unwrap().0;
    assert_eq!(graph.mask_groups[world.get::<AnimationTargetId>(spine).unwrap()], 1);
    // 既有自动候选不能盖过手动选择，两次手动指定则必须停用，不能拿第一个充当答案。
    world.entity_mut(legs[6]).insert(JointRole("LeftUpLeg".into()));
    world.spawn((Name::new("Spine"), ChildOf(player), AnimatedBy(player), AnimationTargetId::from_name(&Name::new("Spine"))));
    let (legs, masks, graph) = world.run_system_once(inspect).unwrap();
    assert!(legs.is_none() && masks.is_err() && graph.mask_groups.is_empty());
    world.entity_mut(spine).insert(JointRole("Spine".into()));
    assert_eq!(world.run_system_once(inspect).unwrap().1, Ok(true));
}

#[test]
fn replacing_a_snapshot_on_the_same_player_rejects_an_obsolete_job() {
    let (mut app, player, _model) = gait_model(1);
    let actor = fixtures::bind(&mut app, player, ControllerDefinition::empty(), &[]);
    let original = app.world().get::<Skeleton>(player).unwrap().clone();
    let initial = app.world().get::<Active>(actor).unwrap().key.clone();
    assert!(initial.rig.skeleton().unwrap().same_asset(&original));

    // 同一个播放器换了静置姿态，其他身份都保持相同。结果返回前再切回原快照。
    let other = Skeleton::from_json(&json!({
        "asset":{"version":"2.0"},"scenes":[{"nodes":[0]}],
        "nodes":[{"name":"Rig","children":[1]},{"name":"pelvis","translation":[0.,1.,0.]}],
    })).unwrap();
    app.world_mut().entity_mut(player).insert(other);
    // 在发起准备与帧末轮询之间切回原快照，避免小任务在同帧完成。
    app.world_mut().run_system_once(prepare_actors).unwrap();
    let stale = app.world().get::<Pending>(actor).unwrap().key.clone().unwrap();
    assert_ne!(stale, initial);
    assert!(app.world().resource::<Preparation>().task.is_some());
    app.world_mut().entity_mut(player).insert(original);
    let deadline = Instant::now() + Duration::from_secs(8);
    while app.world().resource::<Preparation>().task.is_some() {
        app.update();
        assert!(Instant::now() < deadline, "过期骨架任务未归还工作槽");
        std::thread::yield_now();
    }
    let state = app.world().resource::<Preparation>();
    assert!(!state.cache.contains_key(&stale));
    assert!(!state.completed.as_ref().is_some_and(|(key, _)| key == &stale));
    assert_eq!(app.world().get::<Active>(actor).unwrap().key, initial);
}

#[test]
fn malformed_model_never_uses_a_procedural_fallback() {
    let (mut app, player, _model) = gait_model(1);
    let actor = fixtures::bind(&mut app, player, ControllerDefinition::empty(), &[]);
    let old = app.world().get::<Active>(actor).unwrap().key.clone();
    let reason = "角色文件中的人形映射方案格式不受支持";
    app.world_mut().entity_mut(player).remove::<Skeleton>().insert(InvalidSkeleton(reason.into()));
    app.update();
    assert_eq!(app.world().get::<ControllerStatus>(actor).unwrap().error.as_deref(), Some(reason));
    assert_eq!(app.world().get::<Active>(actor).unwrap().key, old);
    let captured = app.world_mut().run_system_once(move |nodes: Query<RigNode<'_>>| {
        let masks = assign_humanoid_masks(&mut AnimationGraph::new(), player, &nodes, 0, 1);
        (Rig::try_capture(player, &nodes), masks)
    }).unwrap();
    assert_eq!(captured.0.unwrap_err(), reason);
    assert_eq!(captured.1.unwrap_err(), reason);
    app.world_mut().entity_mut(player).remove::<InvalidSkeleton>();
    app.update();
    let status = app.world().get::<ControllerStatus>(actor).unwrap();
    assert!(status.error.as_deref().unwrap().contains("缺少已加载的静置骨架"));
}

#[test]
fn axis_threshold_restores_hips_when_a_zero_static_weight_member_expands_its_mask() {
    check_axis_hips(false);
}

#[test]
fn directional_axis_restores_hips_from_a_zero_percent_action() {
    check_axis_hips(true);
}

fn check_axis_hips(directional: bool) {
    // 外部 A 默认只覆盖上身或不直接输出，但在采样阈值 0 能驱动全身。目标 GLB 和 B 都没有髋轨。
    let data = [0_f32, 1., 2.,1.,0., 2.,1.,0., 0.,0.,0.,1., 0.,0.,0.,1.];
    let binary: Vec<_> = data.into_iter().flat_map(f32::to_le_bytes).collect();
    let mut doc = json!({
        "asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[0]}],
        "nodes":[{"name":"Rig","children":[1]},{"name":"Hips","translation":[0,1,0],"children":[2]},
                 {"name":"Spine","children":[3]},{"name":"LeftArm","translation":[1,0,0]}],
        "buffers":[{"byteLength":binary.len()}],
        "bufferViews":[{"buffer":0,"byteLength":8},{"buffer":0,"byteOffset":8,"byteLength":24},
                       {"buffer":0,"byteOffset":32,"byteLength":32}],
        "accessors":[{"bufferView":0,"componentType":5126,"count":2,"type":"SCALAR","min":[0],"max":[1]},
                     {"bufferView":1,"componentType":5126,"count":2,"type":"VEC3"},
                     {"bufferView":2,"componentType":5126,"count":2,"type":"VEC4"}],
        "animations":[{"name":"A","samplers":[{"input":0,"output":1}],
            "channels":[{"sampler":0,"target":{"node":1,"path":"translation"}}]},
            {"name":"B","samplers":[{"input":0,"output":2}],
            "channels":[{"sampler":0,"target":{"node":3,"path":"rotation"}}]}]
    });
    let (mut app, _model) = fixtures::load_glb(doc.clone(), binary);
    doc["animations"].as_array_mut().unwrap().remove(0);
    doc["scenes"][0]["nodes"] = json!([0, 4]);
    doc["nodes"].as_array_mut().unwrap().push(json!({"name":"Body","mesh":0,"skin":0}));
    doc["meshes"] = json!([{"primitives":[]}]);
    doc["skins"] = json!([{"joints":[1,2,3]}]);
    let body = Skeleton::from_json(&doc).unwrap();
    let world = app.world_mut();
    let player = world.spawn((Name::new("Rig"), AnimationPlayer::default(), body.clone(), Transform::IDENTITY)).id();
    let mut parent = player;
    let [hip, ..] = [1, 2, 3].map(|i| {
        let path = body.path(i);
        parent = world.spawn((Name::new(path.last().unwrap().clone()), path.iter().collect::<AnimationTargetId>(),
            AnimatedBy(player), body.local()[i], ChildOf(parent))).id();
        parent
    });
    let mut definition = ControllerDefinition::humanoid_template();
    let clip = |name: &str| Some(ClipRef { path: "motion.glb".into(), name: name.into() });
    definition.layers[1].states[1].clip = clip("A");
    definition.layers[0].states[1].clip = clip("B");
    let member = |layer, id: &str| GroupMember { layer, state: id.into(), mask: GroupMask::FullBody,
        weight: 0., blend: GroupBlend::Blend, looping: true };
    definition.groups.push(StateGroup {
        id: "motion".into(), name: "移动".into(), layer: LayerKind::Movement,
        members: vec![member(LayerKind::Action, "attack"), member(LayerKind::Movement, "walk")],
        blend_space: Some(BlendSpace1D { parameter: "speed".into(), thresholds: vec![0., 2.], ..default() }),
    });
    if directional {
        definition.layers[1].states[1].mask = Mask::FullBodyBlend { action_percent: 0 };
        definition.parameters.push(Parameter { id: "heading".into(), name: "方向".into(), default: Value::Float(0.) });
        definition.groups[0].blend_space.as_mut().unwrap().direction =
            Some(DirectionAxis { parameter: "heading".into(), degrees: vec![0., 45.] });
    }
    let actor = fixtures::bind(&mut app, player, definition, &[]);
    app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().set_next("motion");
    for (index, speed) in [(0, 0.), (1, 2.)] {
        app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().set_float("speed", speed);
        step_composition(&mut app, actor, None);
        let samples = &app.world().get::<ControllerStatus>(actor).unwrap().blend_samples;
        assert!(!samples.is_empty() && samples.iter().all(|p| p.member == index && p.weight == 1.), "{samples:?}");
        let expected = if index == 0 { Vec3::new(2., 1., 0.) } else { Vec3::Y };
        assert_eq!(app.world().get::<Transform>(hip).unwrap().translation, expected);
    }
}
