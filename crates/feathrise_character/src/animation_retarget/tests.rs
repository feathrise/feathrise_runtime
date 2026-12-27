//! 真实播放器只认本实例的动画目标。名称和目标 ID 相同仍需检查静置骨架。

use super::*;
use serde_json::json;

const ARM: usize = 4;

fn body(twist: f32) -> Skeleton {
    let joint = |name: &str, parent, at| Joint {
        name: name.to_owned(),
        parent,
        rest: Transform::from_translation(at),
        skin: parent.is_some(),
        role: None,
        animated_rotation: name == "LeftArm",
    };
    let mut nodes = vec![
        joint("Wrapper", None, Vec3::ZERO),
        joint("Hips", Some(0), Vec3::Y),
        joint("Spine", Some(1), Vec3::Y * 0.4),
        joint("Head", Some(2), Vec3::Y * 0.4),
    ];
    for (side, direction) in [("Left", Vec3::X), ("Right", Vec3::NEG_X)] {
        let arm = nodes.len();
        nodes.push(joint(&format!("{side}Arm"), Some(2), direction * 0.2));
        nodes.push(joint(&format!("{side}ForeArm"), Some(arm), direction * 0.3));
        nodes.push(joint(&format!("{side}Hand"), Some(arm + 1), direction * 0.3));
        let hip = nodes.len();
        nodes.push(joint(&format!("{side}UpLeg"), Some(1), direction * 0.1));
        nodes.push(joint(&format!("{side}Leg"), Some(hip), -Vec3::Y * 0.45));
        nodes.push(joint(&format!("{side}Foot"), Some(hip + 1), -Vec3::Y * 0.45));
    }
    nodes[ARM].rest.rotation = Quat::from_rotation_x(twist);
    Skeleton::new(nodes, serde_json::Value::Null).unwrap()
}

fn targets(body: &Skeleton, start: usize) -> Vec<(Vec<String>, AnimationTargetId)> {
    (start..body.nodes().len()).map(|i| {
        let path = body.path(i)[start..].to_vec();
        let id = path.iter().collect();
        (path, id)
    }).collect()
}

pub(crate) fn previously_animated(root: &str, twist: f32, wrapper: Transform) -> Skeleton {
    let rig = body(twist);
    let mut nodes: Vec<_> = rig.nodes().iter().map(|node| json!({
        "name":node.name, "children":[], "translation":node.rest.translation.to_array(),
        "rotation":node.rest.rotation.to_array()
    })).collect();
    for (i, node) in rig.nodes().iter().enumerate() {
        if let Some(parent) = node.parent {
            nodes[parent]["children"].as_array_mut().unwrap().push(json!(i));
        }
    }
    nodes[0]["name"] = json!(root);
    nodes[0]["translation"] = json!(wrapper.translation.to_array());
    nodes[0]["rotation"] = json!(wrapper.rotation.to_array());
    nodes[0]["scale"] = json!(wrapper.scale.to_array());
    let mesh = nodes.len();
    nodes.push(json!({"name":"Body","mesh":0,"skin":0}));
    Skeleton::from_json(&json!({
        "asset":{"version":"2.0"}, "scenes":[{"nodes":[0,mesh]}], "nodes":nodes,
        "meshes":[{"primitives":[]}], "skins":[{"joints":(1..mesh).collect::<Vec<_>>()}],
        "animations":[{"channels":[
            {"target":{"node":0,"path":"rotation"}},
            {"target":{"node":0,"path":"translation"}},
            {"target":{"node":0,"path":"scale"}},
            {"target":{"node":1,"path":"rotation"}},
            {"target":{"node":1,"path":"translation"}},
            {"target":{"node":1,"path":"scale"}},
            {"target":{"node":ARM,"path":"rotation"}},
            {"target":{"node":ARM,"path":"translation"}},
            {"target":{"node":ARM,"path":"scale"}},
            {"target":{"node":ARM+1,"path":"translation"}},
            {"target":{"node":ARM+2,"path":"scale"}}
        ]}]
    })).unwrap()
}

fn clip(body: &Skeleton) -> AnimationClip {
    let id = body.path(ARM).iter().collect();
    let mut clip = AnimationClip::default();
    clip.add_curve_to_target(id, AnimatableCurve::new(
        animated_field!(Transform::rotation),
        ConstantCurve::new(Interval::EVERYWHERE, Quat::from_rotation_z(0.5)),
    ));
    clip.add_curve_to_target(id, AnimatableCurve::new(
        animated_field!(Transform::translation),
        ConstantCurve::new(Interval::EVERYWHERE, Vec3::splat(3.)),
    ));
    clip.add_curve_to_target(id, AnimatableCurve::new(
        animated_field!(Transform::scale),
        ConstantCurve::new(Interval::EVERYWHERE, Vec3::splat(2.)),
    ));
    clip.set_duration(1.75);
    clip
}

#[test]
fn same_file_keeps_all_fields_under_the_actual_player() {
    let source = body(0.);
    let paths = targets(&source, 1);
    let actual = adapt_clip(clip(&source), &source, &source, &paths, false).unwrap();
    let id = paths[ARM - 1].1;
    assert_eq!(actual.curves().len(), 1);
    assert_eq!(actual.curves()[&id].len(), 3);
    assert_eq!(actual.duration(), 1.75);
    assert_eq!(actual.sample_clamped(animated_field!(Transform::translation), id, 0.4), Some(Vec3::splat(3.)));
    assert_eq!(actual.sample_clamped(animated_field!(Transform::scale), id, 0.4), Some(Vec3::splat(2.)));
}

#[test]
fn identical_external_rest_keeps_fields_but_a_new_wrapper_protects_bone_length() {
    let source = body(0.);
    let target = body(0.);
    let paths = targets(&target, 0);
    let direct = adapt_clip(clip(&source), &source, &target, &paths, false).unwrap();
    assert_eq!(direct.curves()[&paths[ARM].1].len(), 3);

    let mut nodes = target.nodes().to_vec();
    nodes[0].name = "Other".into();
    let target = Skeleton::new(nodes, serde_json::Value::Null).unwrap();
    let paths = targets(&target, 0);
    let direct = adapt_clip(clip(&source), &source, &target, &paths, false).unwrap();
    assert_eq!(direct.curves().len(), 1);
    assert_eq!(direct.curves()[&paths[ARM].1].len(), 1);
    assert!(direct.sample_clamped(animated_field!(Transform::rotation), paths[ARM].1, 0.4).is_some());
    assert!(!direct.curves().contains_key(&source.path(ARM).iter().collect::<AnimationTargetId>()));
}

#[test]
fn equal_paths_with_a_twisted_rest_axis_use_the_corrected_rotation_only() {
    let source = body(0.);
    let target = body(0.6);
    let paths = targets(&target, 0);
    let actual = adapt_clip(clip(&source), &source, &target, &paths, false).unwrap();
    let id = paths[ARM].1;
    assert_eq!(actual.curves()[&id].len(), 1);
    assert_eq!(actual.duration(), 1.75);
    let rotation = actual.sample_clamped(animated_field!(Transform::rotation), id, 0.4).unwrap();
    let expected = Quat::from_rotation_z(0.5) * Quat::from_rotation_x(0.6);
    assert!(rotation.abs_diff_eq(expected, 1e-5));
    let hand = paths[ARM + 2].1;
    assert!(actual.sample_clamped(animated_field!(Transform::rotation), hand, 0.4).is_some());
}

#[test]
fn switching_from_native_trs_restores_only_animated_target_fields() {
    let source = body(0.);
    // 第一组只更换外包装，第二组同名异姿，分别走 Direct 的骨长保护与 Mapped。
    for (root, twist) in [("Other", 0.), ("Wrapper", 0.6)] {
        let target = previously_animated(root, twist, Transform::IDENTITY);
        let paths = targets(&target, 0);
        let id = paths[ARM].1;
        let previous = adapt_clip(clip(&target), &target, &target, &paths, false).unwrap();
        let next = adapt_clip(clip(&source), &source, &target, &paths, false).unwrap();
        let translation = |c: &AnimationClip, id| c.sample_clamped(animated_field!(Transform::translation), id, 0.4);
        let scale = |c: &AnimationClip, id| c.sample_clamped(animated_field!(Transform::scale), id, 0.4);
        assert_eq!(translation(&previous, id), Some(Vec3::splat(3.)));
        assert_eq!(scale(&previous, id), Some(Vec3::splat(2.)));
        assert_eq!(translation(&next, id), Some(target.local()[ARM].translation));
        assert_eq!(scale(&next, id), Some(target.local()[ARM].scale));
        assert_eq!(next.duration(), previous.duration());
        let forearm = paths[ARM + 1].1;
        let hand = paths[ARM + 2].1;
        assert_eq!(translation(&next, forearm), Some(target.local()[ARM + 1].translation));
        assert_eq!(scale(&next, forearm), None);
        assert_eq!(translation(&next, hand), None);
        assert_eq!(scale(&next, hand), Some(target.local()[ARM + 2].scale));
    }
}

#[test]
fn exact_external_translation_keeps_its_keys_and_resets_only_missing_hip_fields() {
    let source = body(0.);
    let target = previously_animated("Wrapper", 0., Transform::IDENTITY);
    let paths = targets(&target, 0);
    let hips = paths[1].1;
    let mut travel = AnimationClip::default();
    travel.add_curve_to_target(hips, AnimatableCurve::new(
        animated_field!(Transform::translation), ConstantCurve::new(Interval::EVERYWHERE, Vec3::Z),
    ));
    let output = adapt_clip(travel, &source, &target, &paths, false).unwrap();
    assert_eq!(output.curves()[&hips].len(), 3);
    assert_eq!(output.sample_clamped(animated_field!(Transform::translation), hips, 0.), Some(Vec3::Z));
    assert_eq!(output.sample_clamped(animated_field!(Transform::rotation), hips, 0.), Some(target.local()[1].rotation));
    assert_eq!(output.sample_clamped(animated_field!(Transform::scale), hips, 0.), Some(target.local()[1].scale));
}

#[test]
fn ambiguous_or_incomplete_paths_cannot_publish_a_partial_clip() {
    let source = body(0.);
    let mut paths = targets(&source, 0);
    paths.push(paths[ARM].clone());
    let error = adapt_clip(clip(&source), &source, &source, &paths, false).unwrap_err();
    assert!(error.contains("LeftArm"));
    paths.pop();
    paths.push((vec!["Other".into()], paths[ARM].1));
    let error = adapt_clip(clip(&source), &source, &source, &paths, false).unwrap_err();
    assert!(error.contains("LeftArm"));
    paths.pop();
    paths.remove(ARM);
    let error = adapt_clip(clip(&source), &source, &source, &paths, false).unwrap_err();
    assert!(error.contains("LeftArm"));
    let mut nodes = source.nodes().to_vec();
    nodes.push(nodes[ARM].clone());
    let ambiguous = Skeleton::new(nodes, serde_json::Value::Null).unwrap();
    let error = adapt_clip(clip(&ambiguous), &ambiguous, &source, &paths, false).unwrap_err();
    assert!(error.contains("重复"), "{error}");
}

#[test]
fn a_previously_animated_target_helper_is_not_applied_twice() {
    let mut nodes = body(0.).nodes().to_vec();
    let helper = nodes.len();
    nodes[ARM].parent = Some(helper);
    let rest = Quat::from_rotation_x(0.25);
    nodes.push(Joint {
        name: "Helper".into(), parent: Some(2), rest: Transform::from_rotation(rest),
        skin: false, role: None, animated_rotation: true,
    });
    let source = Skeleton::new(nodes.clone(), serde_json::Value::Null).unwrap();
    let target = Skeleton::new(nodes, serde_json::Value::Null).unwrap();
    let paths = targets(&target, 0);
    let mut input = clip(&source);
    let moving = Quat::from_rotation_y(0.8);
    input.add_curve_to_target(paths[helper].1, AnimatableCurve::new(
        animated_field!(Transform::rotation), ConstantCurve::new(Interval::EVERYWHERE, moving),
    ));
    let output = adapt_clip(input, &source, &target, &paths, false).unwrap();
    let sample = |i: usize| output.sample_clamped(animated_field!(Transform::rotation), paths[i].1, 0.4).unwrap();
    assert!(sample(helper).abs_diff_eq(rest, 1e-5));
    let expected = moving * Quat::from_rotation_z(0.5);
    assert!((sample(helper) * sample(ARM)).abs_diff_eq(expected, 1e-5));
}

#[test]
fn same_file_wrapper_only_turn_and_translation_keep_their_original_curves() {
    let model = previously_animated("Carrier", 0., Transform::IDENTITY);
    let paths = targets(&model, 0);
    let id = paths[0].1;
    let mut turn = AnimationClip::default();
    let yaw = Quat::from_rotation_y(0.9);
    turn.add_curve_to_target(id, AnimatableCurve::new(
        animated_field!(Transform::rotation), ConstantCurve::new(Interval::EVERYWHERE, yaw),
    ));
    let mut travel = AnimationClip::default();
    travel.add_curve_to_target(id, AnimatableCurve::new(
        animated_field!(Transform::translation), ConstantCurve::new(Interval::EVERYWHERE, Vec3::Z),
    ));
    for clip in [&turn, &travel] { validate_native_clip(clip, &model).unwrap(); }
    let turn = adapt_clip(turn, &model, &model, &paths, false).unwrap();
    let travel = adapt_clip(travel, &model, &model, &paths, false).unwrap();
    assert_eq!(turn.sample_clamped(animated_field!(Transform::rotation), id, 0.5), Some(yaw));
    assert_eq!(travel.sample_clamped(animated_field!(Transform::translation), id, 0.5), Some(Vec3::Z));
}

#[test]
fn switching_from_a_native_turn_restores_wrapper_hips_and_partial_arm_in_world_space() {
    let source = body(0.);
    let mut foreign = AnimationClip::default();
    let keys = [(0., Quat::IDENTITY), (1., Quat::from_rotation_z(0.9))];
    let arm_id = source.path(ARM).iter().collect();
    foreign.add_curve_to_target(arm_id, AnimatableCurve::new(
        animated_field!(Transform::rotation), bevy::curve::UnevenSampleAutoCurve::new(keys).unwrap(),
    ));
    // 严格同姿、只换根名及不同静置轴三条跨文件路径都要恢复缺轨，不能重复叠加上一段转身。
    let rest = Transform::from_translation(Vec3::X).with_rotation(Quat::from_rotation_y(0.35))
        .with_scale(Vec3::splat(1.25));
    for (name, twist, wrapper) in [("Wrapper", 0., Transform::IDENTITY), ("Carrier", 0., Transform::IDENTITY), ("Carrier", 0.6, rest)] {
        let target = previously_animated(name, twist, wrapper);
        let paths = targets(&target, 0);
        let mut turn = AnimationClip::default();
        for node in [0, 1, ARM] {
            let id = paths[node].1;
            turn.add_curve_to_target(id, AnimatableCurve::new(
                animated_field!(Transform::rotation),
                ConstantCurve::new(Interval::EVERYWHERE, Quat::from_rotation_y(1.4)),
            ));
            turn.add_curve_to_target(id, AnimatableCurve::new(
                animated_field!(Transform::translation), ConstantCurve::new(Interval::EVERYWHERE, Vec3::Z * 4.),
            ));
            turn.add_curve_to_target(id, AnimatableCurve::new(
                animated_field!(Transform::scale), ConstantCurve::new(Interval::EVERYWHERE, Vec3::splat(2.)),
            ));
        }
        let previous = adapt_clip(turn, &target, &target, &paths, false).unwrap();
        let next = adapt_clip(foreign.clone(), &source, &target, &paths, false).unwrap();
        let plan = Plan::build(&source, &target, true, false).unwrap();
        let mapping = Mapping::new(source.clone(), target.clone(), &plan).unwrap();
        assert!(mapping.pair(1).unwrap().bridges.is_empty(), "不能再把来源包装根折入髋部");
        assert!(mapping.rest_helpers.contains(&0));
        let mut actual = target.local().to_vec();
        let sample = |c: &AnimationClip, time: f32, pose: &mut [Transform]| {
            for (local, id) in pose.iter_mut().zip(paths.iter().map(|p| p.1)) {
                if let Some(q) = c.sample_clamped(animated_field!(Transform::rotation), id, time) { local.rotation = q; }
                if let Some(t) = c.sample_clamped(animated_field!(Transform::translation), id, time) { local.translation = t; }
                if let Some(s) = c.sample_clamped(animated_field!(Transform::scale), id, time) { local.scale = s; }
            }
        };
        sample(&previous, 0.5, &mut actual);
        for node in [0, 1, ARM] { assert_ne!(actual[node], target.local()[node]); }
        let mut animated = source.local().to_vec();
        for frame in 0..=60 {
            let time = frame as f32 / 60.;
            sample(&next, time, &mut actual);
            animated[ARM].rotation = foreign.sample_clamped(animated_field!(Transform::rotation), arm_id, time).unwrap();
            let mut expected = target.local().to_vec();
            for joint in mapping.sample(&animated).unwrap() { expected[joint.target] = joint.local; }
            let world = target.world_for(&actual).unwrap();
            for (node, pose) in target.world_for(&expected).unwrap().iter().enumerate() {
                assert!(world[node].abs_diff_eq(*pose, 1e-5), "{name} 静置轴 {twist}、第 {frame} 帧、节点 {node}");
            }
        }
    }
}

#[test]
fn unkeyed_swing_is_an_absolute_writer_and_never_an_additive_contribution() {
    let source = body(0.);
    let mut nodes = source.nodes().to_vec();
    nodes[ARM].animated_rotation = false;
    nodes[ARM].rest.rotation = Quat::from_rotation_z(-0.65);
    nodes[1].animated_rotation = true;
    let target = Skeleton::new(nodes, serde_json::Value::Null).unwrap();
    let paths = targets(&target, 0);
    let arm = paths[ARM].1;
    let mut hip = AnimationClip::default();
    hip.add_curve_to_target(paths[1].1, AnimatableCurve::new(animated_field!(Transform::rotation),
        ConstantCurve::new(Interval::EVERYWHERE, Quat::from_rotation_y(0.2))));
    let mut additive = None;
    let (absolute, fields) = adapt(hip.clone(), &source, &target, &paths, false, Some(&mut additive)).unwrap();
    let rotation = |clip: &AnimationClip| clip.sample_clamped(animated_field!(Transform::rotation), arm, 0.);
    assert!(rotation(&additive.unwrap()).is_none());
    assert!(rotation(&absolute).unwrap().abs_diff_eq(Quat::IDENTITY, 1e-5));
    let mut native = adapt_clip(hip, &target, &target, &paths, false).unwrap();
    assert!(rotation(&native).is_none());
    assert!(fields.complete(&mut native, &target, |_| true));
    assert_eq!(rotation(&native), Some(target.local()[ARM].rotation));
    assert!(!native.curves().contains_key(&paths[2].1), "未驱动的脊柱不得补轨");
}
