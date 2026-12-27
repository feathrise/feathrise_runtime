//! 实际 Bevy 播放器逐帧切换。目标文件只给左臂打键，髋部位置、旋转与缩放完全由外部 A 写入。
use super::*;
use crate::character_animation::{ControllerDefinition, GroupMember, GroupMask, LayerKind, StateGroup};
use crate::animation_retarget::adapt_graph_clip;
use bevy::animation::{AnimatedBy, animated_field};
use serde_json::json;

fn skeleton(hip: bool) -> Skeleton {
    let mut json = json!({
        "asset":{"version":"2.0"}, "scenes":[{"nodes":[0,4]}],
        "nodes":[{"name":"Model","children":[1]}, {"name":"Hips","translation":[0,1,0],"children":[2]},
            {"name":"Spine","translation":[0,1,0],"children":[3]}, {"name":"LeftArm","translation":[1,0,0]},
            {"name":"Body","skin":0,"mesh":0}],
        "skins":[{"joints":[1,2,3]}],"meshes":[{"primitives":[]}],
        "animations":[{"channels":[{"sampler":0,"target":{"node":3,"path":"rotation"}}]}],
    });
    if hip {
        for path in ["translation", "rotation", "scale"] {
            json["animations"][0]["channels"].as_array_mut().unwrap()
                .push(json!({"sampler":0,"target":{"node":1,"path":path}}));
        }
    }
    Skeleton::from_json(&json).unwrap()
}

fn body(hip: bool) -> Arc<Rig> {
    let model = skeleton(hip);
    Arc::new(Rig {
        asset_token: Some(model.asset_token()), skeleton: Some(model.clone()), root: "Model".into(),
        roles: [("Spine".into(), Some(1))].into_iter().collect(),
        bones: (1..=3).map(|i| {
            let path = model.path(i);
            let id = path.iter().collect();
            (path, id)
        }).collect(),
    })
}

fn build(clips: &mut Assets<AnimationClip>, rig: &Arc<Rig>, mask: Option<Mask>,
    previous: Option<&DrivenFields>, base: Option<(AnimationGraph, BaseGraphClips)>, additive: bool)
    -> (Computed, Handle<AnimationClip>) {
    let model = rig.skeleton().unwrap().clone();
    let hip = rig.targets()[0].1;
    let arm = rig.targets()[2].1;
    let mut definition = ControllerDefinition::humanoid_template();
    let mut sources = Vec::new();
    let mut add = |layer: usize, index: usize, name: &str, source: Skeleton, clip: AnimationClip| {
        let reference = ClipRef { path: format!("{name}.glb"), name: name.into() };
        definition.layers[layer].states[index].clip = Some(reference.clone());
        let handle = clips.add(clip.clone());
        sources.push(SourceClip {
            baked: name == "B",
            reference, events: None, handle: handle.clone(), provider: clips.get_handle_provider(),
            skeleton: Some(source), clip, legs: None,
        });
        handle
    };
    let domain = Interval::new(0., 1.).unwrap();
    if let Some(mask) = mask {
        let mut clip = AnimationClip::default();
        clip.add_curve_to_target(hip, AnimatableCurve::new(animated_field!(Transform::translation),
            ConstantCurve::new(domain, Vec3::new(2., 1., 0.))));
        clip.add_curve_to_target(hip, AnimatableCurve::new(animated_field!(Transform::rotation),
            ConstantCurve::new(domain, Quat::from_rotation_y(0.7))));
        clip.add_curve_to_target(hip, AnimatableCurve::new(animated_field!(Transform::scale),
            ConstantCurve::new(domain, Vec3::splat(1.5))));
        let slot = if mask == Mask::FullBody { 0 } else { 1 };
        add(slot, slot, "A", skeleton(true), clip);
    }
    let mut arm_clip = AnimationClip::default();
    arm_clip.add_curve_to_target(arm, AnimatableCurve::new(animated_field!(Transform::rotation),
        ConstantCurve::new(domain, Quat::from_rotation_z(0.6))));
    add(0, 1, "B", skeleton(false), arm_clip.clone());
    let native = add(0, 2, "native", model, arm_clip);
    if let Some(mask) = mask { definition.layers[1].states[1].mask = mask; }
    if additive {
        let member = |state: &str, blend| GroupMember {
            layer: LayerKind::Movement, state: state.into(), mask: GroupMask::FullBody, weight: 1., blend, looping: true,
        };
        definition.groups.push(StateGroup {
            id: "overlay".into(), name: "叠加".into(), layer: LayerKind::Movement, blend_space: None,
            members: vec![member("idle", GroupBlend::Blend), member("walk", GroupBlend::Add)],
        });
    }
    let compiled = Arc::new(Compiled::new(definition).unwrap());
    let graph = compute(compiled, rig.clone(), sources, base.map(|(g, b)| (g, Some(b))), true, previous).unwrap();
    (graph, native)
}

#[test]
fn external_hip_then_arm_or_native_restores_only_written_fields_on_the_real_player() {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default(), AnimationPlugin, TransformPlugin));
    let world = app.world_mut();
    let rig = body(false);
    let (computed, native) = build(&mut world.resource_mut::<Assets<AnimationClip>>(), &rig, Some(Mask::FullBody), None, None, false);
    let graph = world.resource_scope(|world, mut graphs: Mut<Assets<AnimationGraph>>| {
        computed.publish(&mut graphs, &mut world.resource_mut::<Assets<AnimationClip>>())
    });
    let player = world.spawn((AnimationGraphHandle(graph.graph.clone()), AnimationPlayer::default(),
        Transform::default())).id();
    let rest = rig.skeleton().unwrap().local();
    let mut parent = player;
    let [hip, spine, arm] = [0, 1, 2].map(|i| {
        parent = world.spawn((rig.targets()[i].1, AnimatedBy(player), ChildOf(parent), rest[i + 1])).id();
        parent
    });
    let sentinel = Vec3::new(0., 1.2, 0.);
    world.get_mut::<Transform>(spine).unwrap().translation = sentinel;
    for _ in 0..3 { app.update(); }
    for state in [0, 1, 0, 2] {
        let node = graph.states[0][state].normal.unwrap();
        let mut current = app.world_mut().get_mut::<AnimationPlayer>(player).unwrap();
        current.stop_all();
        current.play(node).pause().set_seek_time(0.5);
        drop(current);
        app.update();
        let world = app.world();
        let expected = if state == 0 {
            Transform::from_xyz(2., 1., 0.).with_rotation(Quat::from_rotation_y(0.7)).with_scale(Vec3::splat(1.5))
        } else { rest[1] };
        assert!(world.get::<Transform>(hip).unwrap().to_matrix().abs_diff_eq(expected.to_matrix(), 1e-5));
        assert_eq!(world.get::<Transform>(spine).unwrap().translation, sentinel);
        let angle = if state == 0 { 0. } else { 0.6 };
        let hand = expected.to_matrix() * Mat4::from_translation(sentinel) * rest[3].to_matrix()
            * Mat4::from_rotation_z(angle);
        assert!(world.get::<GlobalTransform>(arm).unwrap().to_matrix().abs_diff_eq(hand, 1e-5));
    }
    let clips = app.world().resource::<Assets<AnimationClip>>();
    assert_eq!(clips.get(&native).unwrap().curves().len(), 1, "原生片段不得被补轨");
}

#[test]
fn masked_hip_is_not_a_writer_and_reloading_without_a_clears_its_old_channels_once() {
    let mut clips = Assets::<AnimationClip>::default();
    let rig = body(false);
    let hip = rig.targets()[0].1;
    let has_hip = |graph: &Computed, state: usize| {
        let node = graph.states[0][state].normal.unwrap();
        let AnimationNodeType::Clip(handle) = &graph.graph.graph[node].node_type else { panic!() };
        graph.clips.iter().any(|(h, clip)| h == handle && clip.curves().contains_key(&hip))
    };
    for mask in [Mask::UpperBody, Mask::FullBodyBlend { action_percent: 0 }] {
        let (masked, _) = build(&mut clips, &rig, Some(mask), None, None, false);
        assert!(!has_hip(&masked, 1) && !has_hip(&masked, 2), "{mask:?}");
    }
    let (partial, _) = build(&mut clips, &rig, Some(Mask::FullBodyBlend { action_percent: 1 }), None, None, false);
    assert!(has_hip(&partial, 1) && has_hip(&partial, 2));
    let (full, _) = build(&mut clips, &rig, Some(Mask::FullBody), None, None, false);
    let empty = compute(Arc::new(Compiled::new(ControllerDefinition::empty()).unwrap()),
        rig.clone(), vec![], None, true, Some(&full.driven)).unwrap();
    let (next, _) = build(&mut clips, &rig, None, Some(&empty.driven), None, false);
    assert!(has_hip(&next, 1) && has_hip(&next, 2));
    let (fresh, _) = build(&mut clips, &rig, None, Some(&next.driven), None, false);
    assert!(!has_hip(&fresh, 1) && !has_hip(&fresh, 2));
}

fn play_hips(rig: &Rig, clips: Assets<AnimationClip>, computed: Computed, steps: &[(Vec<AnimationNodeIndex>, Vec3)]) {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default(), AnimationPlugin, TransformPlugin));
    app.insert_resource(clips);
    let world = app.world_mut();
    let graph = world.resource_scope(|world, mut graphs: Mut<Assets<AnimationGraph>>| {
        computed.publish(&mut graphs, &mut world.resource_mut::<Assets<AnimationClip>>())
    });
    let player = world.spawn((AnimationGraphHandle(graph.graph.clone()), AnimationPlayer::default(), Transform::default())).id();
    let hip = world.spawn((rig.targets()[0].1, AnimatedBy(player), ChildOf(player), Transform::default())).id();
    for _ in 0..3 { app.update(); }
    for (nodes, expected) in steps {
        let mut current = app.world_mut().get_mut::<AnimationPlayer>(player).unwrap();
        current.stop_all();
        for &node in nodes { current.play(node).pause().set_seek_time(0.5); }
        drop(current);
        app.update();
        let pose = app.world().get::<Transform>(hip).unwrap();
        assert!(pose.translation.abs_diff_eq(*expected, 1e-5), "{pose:?} 应为 {expected:?}");
    }
}

#[test]
fn additive_arm_never_adds_the_models_embedded_hip_rest_to_the_base() {
    let rig = body(true);
    let mut clips = Assets::default();
    let (graph, _) = build(&mut clips, &rig, Some(Mask::FullBody), None, None, true);
    let mut nodes = Vec::new();
    let hip = rig.targets()[0].1;
    let mut saw_add = false;
    for part in graph.mixing.rules[0].regions.iter().flat_map(|region| region.iter()) {
        let node = part.sample.node;
        nodes.push(node);
        if part.additive {
            saw_add = true;
            assert!(graph.baked.contains(&node), "加法分流换了句柄仍按原节点跳过求解");
            let AnimationNodeType::Clip(handle) = &graph.graph.graph[node].node_type else { panic!() };
            let clip = &graph.clips.iter().find(|(h, _)| h == handle).unwrap().1;
            assert!(!clip.curves().contains_key(&hip));
            assert!(clip.curves().contains_key(&rig.targets()[2].1));
        }
    }
    assert!(saw_add);
    play_hips(&rig, clips, graph, &[(nodes, Vec3::new(2., 1., 0.))]);
}

#[test]
fn skill_and_controller_clear_each_others_hip_without_changing_the_base_graph() {
    for skill_pushes in [true, false] {
        let rig = body(false);
        let mut clips = Assets::default();
        let mut clip = AnimationClip::default();
        let domain = Interval::new(0., 1.).unwrap();
        if skill_pushes {
            clip.add_curve_to_target(rig.targets()[0].1, AnimatableCurve::new(
                animated_field!(Transform::translation), ConstantCurve::new(domain, Vec3::X)));
        } else {
            clip.add_curve_to_target(rig.targets()[2].1, AnimatableCurve::new(
                animated_field!(Transform::rotation), ConstantCurve::new(domain, Quat::from_rotation_z(0.7))));
        }
        let (clip, driven) = adapt_graph_clip(clip, &skeleton(skill_pushes),
            rig.skeleton().unwrap(), rig.targets(), false).unwrap();
        let handle = clips.add(clip.clone());
        let mut original = AnimationGraph::new();
        let blend = original.add_blend(1., original.root);
        let skill = original.add_clip(handle.clone(), 1., blend);
        let upper = original.add_clip_with_mask(handle.clone(), 1, 1., blend);
        original.add_target_to_mask_group(rig.targets()[0].1, 0);
        let fields = BaseGraphClips {
            rig: rig.clone(), driven: Arc::new(driven), graph: Handle::default(),
            baked: Arc::new([(skill, handle.id()), (upper, handle.id())].into()),
            clips: Arc::new([(handle.id(), Arc::new(clip))].into()),
        };
        let (graph, _) = build(&mut clips, &rig, (!skill_pushes).then_some(Mask::FullBody),
            None, Some((original.clone(), fields)), false);
        assert_eq!(graph.graph[upper].mask, 1);
        assert!(graph.baked.contains(&skill) && graph.baked.contains(&upper));
        assert!(graph.baked.contains(&graph.states[0][1].normal.unwrap()));
        assert!(!graph.baked.contains(&graph.states[0][2].normal.unwrap()));
        if !skill_pushes {
            assert!(matches!(&graph.graph[skill].node_type, AnimationNodeType::Clip(h) if h != &handle));
        }
        assert!(matches!(&original[skill].node_type, AnimationNodeType::Clip(h) if h == &handle));
        assert_eq!(clips.get(&handle).unwrap().curves().contains_key(&rig.targets()[0].1), skill_pushes);
        let arm = graph.states[0][1].normal.unwrap();
        let steps = if skill_pushes {
            vec![(vec![skill], Vec3::X), (vec![arm], Vec3::Y), (vec![skill], Vec3::X)]
        } else {
            let push = graph.states[0][0].normal.unwrap();
            let pushed = Vec3::new(2., 1., 0.);
            vec![(vec![push], pushed), (vec![push, upper], pushed), (vec![skill], Vec3::Y), (vec![push], pushed)]
        };
        play_hips(&rig, clips, graph, &steps);
    }
}
