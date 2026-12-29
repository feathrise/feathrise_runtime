//! 骨架方案、部分覆盖、跨比例根运动与缓存换代的回归。真实三路姿势对照在作者导入夹具。
use super::*;
use bevy::prelude::*;
use serde_json::{Value, json};

fn rig(unit: f32, yaw: f32) -> Vec<Joint> {
    let joint = |name: &str, parent, position| Joint {
        name: name.into(), parent, rest: Transform::from_translation(position),
        skin: parent.is_some(), role: None, animated_rotation: false,
    };
    let mut nodes = vec![
        joint("外包装", None, Vec3::ZERO),
        joint("Hips", Some(0), Vec3::Y),
        joint("Spine", Some(1), Vec3::Y * 0.4),
        joint("Head", Some(2), Vec3::Y * 0.4),
    ];
    nodes[0].rest = Transform::from_scale(Vec3::splat(unit)).with_rotation(Quat::from_rotation_y(yaw));
    for (side, axis) in [("Left", Vec3::X), ("Right", -Vec3::X)] {
        let arm = nodes.len();
        nodes.push(joint(&format!("{side}Arm"), Some(2), axis * 0.2));
        nodes.push(joint(&format!("{side}ForeArm"), Some(arm), axis * 0.3));
        nodes.push(joint(&format!("{side}Hand"), Some(arm + 1), axis * 0.3));
        nodes.push(joint(&format!("{side}UpLeg"), Some(1), axis * 0.12));
        nodes.push(joint(&format!("{side}Leg"), Some(arm + 3), -Vec3::Y * 0.45));
        nodes.push(joint(&format!("{side}Foot"), Some(arm + 4), -Vec3::Y * 0.45));
    }
    nodes
}

fn freeze(nodes: Vec<Joint>) -> Skeleton { Skeleton::new(nodes, Value::Null).unwrap() }

fn map(source: &Skeleton, target: &Skeleton) -> Result<Mapping, String> {
    let plan = Plan::build(source, target, true, false)?;
    Mapping::new(source.clone(), target.clone(), &plan)
}

fn rotation(node: usize) -> Track { Track { node, property: Property::Rotation } }

#[test]
fn translation_only_uses_real_hip_chain_and_converts_model_units_once() {
    let mut source = rig(0.01, std::f32::consts::FRAC_PI_2);
    for joint in source.iter_mut().skip(1) { joint.rest.translation *= 100.; }
    let mut carrier = source[0].clone();
    carrier.name = "载体".into();
    carrier.rest = Transform::from_translation(Vec3::X * 50.);
    carrier.parent = Some(0);
    source[1].parent = Some(source.len());
    source.push(carrier);
    let source = freeze(source);
    let target = freeze(rig(1.25, 0.));
    let mapping = map(&source, &target).unwrap();
    assert!(!mapping.coverage([]).unwrap().supports());
    let axes = mapping.motion_axes().unwrap();
    assert_eq!(axes.source.chain, [0, 16, 1]);
    assert_eq!(axes.target.chain, [0, 1]);
    assert!((axes.scale_ratio - 1.25).abs() < 1e-5);
    assert!(axes.source.rest_forward.abs_diff_eq(Vec3::X, 1e-5));
    let start = axes.source.model_at(|i| source.local()[i]).unwrap();
    let mut pose = source.local().to_vec();
    pose[16].translation.z += 100.;
    let end = axes.source.model_at(|i| pose[i]).unwrap();
    let delta = (end.w_axis - start.w_axis).truncate();
    assert!((axes.facing * delta * axes.scale_ratio).abs_diff_eq(Vec3::Z * 1.25, 1e-5));
    assert_eq!(mapping.sample(&pose).unwrap()[0].local.translation, target.local()[1].translation);
}

#[test]
fn same_names_do_not_reuse_rest_hierarchy_role_or_profile_identity() {
    let nodes = rig(1., 0.);
    let source = freeze(nodes.clone());
    let key = source.key(&(1..16).collect::<Vec<_>>());
    let mut changed = nodes.clone();
    changed[4].rest.rotation = Quat::from_rotation_z(-0.6);
    let other = freeze(changed);
    assert_eq!(key, other.key(&(1..16).collect::<Vec<_>>()));
    assert_ne!(source, other);
    assert!(matches!(resolve_clip(&source, &other, &[rotation(4)], false), Ok(ClipPlan::Mapped(_))));
    let mut reparented = nodes.clone();
    reparented[5].parent = Some(2);
    let reparented = freeze(reparented);
    assert_ne!(source, reparented);
    assert!(map(&source, &reparented).unwrap_err().contains("父级"));
    let mut assigned = nodes.clone();
    assigned[4].role = Some("LeftArm".into());
    assert_ne!(source, freeze(assigned));
    let saved = Skeleton::new(nodes.clone(), json!({(key):{"LeftArm":["LeftArm","LeftArm"]}})).unwrap();
    assert_ne!(source, saved);
    let distinct = freeze(nodes);
    assert_eq!(source, distinct);
    assert!(!source.same_asset(&distinct));
    assert!(source.same_asset(&source.clone()));
    assert!(matches!(resolve_clip(&source, &distinct, &[rotation(4)], false),
        Ok(ClipPlan::Direct { rotation_only: false, .. })));
}

#[test]
fn omitted_finger_is_per_source_and_stale_target_names_never_authorize_dropping_a_track() {
    let mut nodes = rig(1., 0.);
    let mut finger = nodes[6].clone();
    finger.parent = Some(6);
    finger.name = "LeftHandRing1".into();
    nodes.push(finger);
    let source = freeze(nodes);
    let target = freeze(rig(1., 0.));
    let plan = Plan::build(&source, &target, true, false).unwrap();
    let save = |name: &str| Skeleton::new(target.nodes().to_vec(), json!({
        (plan.key.clone()):{"LeftHandRing1":["LeftHandRing1",name]}
    })).unwrap();
    let stale = save("已删除关节");
    let tracks = [rotation(4), rotation(16)];
    assert!(resolve_clip(&source, &stale, &tracks, false).unwrap_err().contains("LeftHandRing1"));
    assert!(resolve_clip(&source, &stale, &tracks, true).unwrap_err().contains("LeftHandRing1"));
    assert!(resolve_clip(&source, &stale, &tracks[..1], false).is_ok());
    let approved = save("");
    let coverage = map(&source, &approved).unwrap().coverage([4, 16]).unwrap();
    assert_eq!(coverage.contributing, [4]);
    assert_eq!(coverage.omitted, [16]);
    assert!(!map(&source, &approved).unwrap().coverage([16]).unwrap().supports());
    let mut reassigned = Plan::build(&source, &approved, true, false).unwrap();
    let row = reassigned.rows.iter().position(|p| p.role == "LeftHand").unwrap();
    reassigned.assign(row, 0, Some(16));
    assert!(!reassigned.omitted.contains(&16));
    assert!(resolve_clip(&source, &target, &tracks, true).is_ok());
    assert!(resolve_clip(&source, &target, &tracks[1..], true).is_err());
}

#[test]
fn gltf_metadata_and_static_projection_share_scene_membership_and_unnamed_paths() {
    let doc = json!({
        "asset":{"version":"2.0","extras":{"feathriseHumanoidMappings":{"unrelated":{}}}},
        "scenes":[{"nodes":[0]},{"nodes":[2]}],
        "nodes":[{"children":[1]}, {"name":"ArmMotor","extras":{"feathriseJoint":"LeftArm"}},
            {"name":"ArmMotor","rotation":[0.,0.,0.,1.]}],
    });
    let raw = serde_json::to_vec(&doc).unwrap();
    let loaded = bevy::gltf::gltf::Gltf::from_slice(&raw).unwrap();
    let a = Skeleton::from_json(&doc).unwrap();
    let b = Skeleton::from_gltf(&loaded).unwrap();
    assert_eq!(a, b);
    assert_eq!(a.path(1), ["GltfNode0", "ArmMotor"]);
    assert_eq!(a.nodes()[0].name, "节点 0");
    assert!(a.member(2).reachable && !a.member(2).scene0);
    assert_eq!(a.nodes()[1].role.as_deref(), Some("LeftArm"));
    assert!(a.profiles().get("unrelated").is_some());
}

#[test]
fn cyclic_parent_and_degenerate_model_space_are_diagnosed_before_sampling() {
    let mut cycle = rig(1., 0.);
    cycle[0].parent = Some(3);
    assert!(Skeleton::new(cycle, Value::Null).unwrap_err().contains("循环"));
    let target = freeze(rig(1., 0.));
    let mut collapsed = rig(1., 0.);
    collapsed[4].rest.translation = collapsed[10].rest.translation;
    assert!(map(&freeze(collapsed), &target).unwrap_err().contains("朝向"));
    let mut mirror = rig(1., 0.);
    mirror[0].rest.scale.x = -1.;
    assert!(map(&freeze(mirror), &target).unwrap_err().contains("镜像"));
}

#[test]
fn matching_helpers_still_contribute_to_rotation_even_for_a_skinless_action() {
    let mut nodes = rig(1., 0.);
    nodes[2].parent = Some(16);
    nodes.push(Joint {
        name: "Helper".into(), parent: Some(1), rest: Transform::IDENTITY,
        skin: false, role: None, animated_rotation: true,
    });
    let target = freeze(nodes.clone());
    for skinned in [true, false] {
        if !skinned { for node in &mut nodes { node.skin = false; } }
        let source = freeze(nodes.clone());
        for tracks in [vec![rotation(16)], vec![rotation(16), rotation(2)]] {
            let ClipPlan::Mapped(mapping) = resolve_clip(&source, &target, &tracks, false).unwrap()
                else { panic!("未蒙皮的旋转父骨被漏掉") };
            let spine = mapping.pair(2).unwrap();
            assert_eq!(spine.bridges, [16]);
            let mut pose = source.local().to_vec();
            pose[16].rotation = Quat::from_rotation_y(0.7);
            if tracks.len() == 2 { pose[2].rotation = Quat::from_rotation_x(0.4); }
            let expected = pose[16].rotation * pose[2].rotation;
            assert!(spine.rotation(|i| pose[i].rotation).abs_diff_eq(expected, 1e-5));
        }
    }
    nodes[16].rest.scale.x = 2.;
    let mut counter = nodes[16].clone();
    counter.name = "Counter".into();
    counter.parent = Some(16);
    counter.rest.scale.x = 0.5;
    nodes[2].parent = Some(17);
    nodes.push(counter);
    assert!(map(&freeze(nodes), &target).unwrap_err().contains("Helper"));
}

#[test]
fn only_reachable_named_nodes_match_automatically_and_weights_do_not_count_as_trs() {
    let mut doc = json!({
        "scenes":[{"nodes":[0,2]}],
        "nodes":[{"name":"Hips","children":[1]}, {}, {"mesh":0,"skin":0}],
        "skins":[{"joints":[0,1]}],
        "animations":[{"channels":[{"target":{"node":1,"path":"rotation"}}]}]
    });
    let source = Skeleton::from_json(&doc).unwrap();
    let target = Skeleton::from_json(&doc).unwrap();
    let plan = Plan::build(&source, &target, true, false).unwrap();
    assert_eq!(plan.resolve_pairs(false).unwrap()[0].len(), 1);
    assert!(resolve_clip(&source, &target, &[rotation(1)], false).is_err());
    assert!(resolve_clip(&source, &source, &[rotation(1)], false).is_ok());
    let weights = Track { node: 0, property: Property::Other };
    assert!(resolve_clip(&source, &target, &[weights], false).is_err());
    doc["asset"] = json!({"extras":{"feathriseHumanoidMappings":{
        (plan.key):{"节点 1":["节点 1","节点 1"]}
    }}});
    let saved = Skeleton::from_json(&doc).unwrap();
    let pairs = Plan::build(&source, &saved, true, false).unwrap();
    assert_eq!(pairs.resolve_pairs(false).unwrap()[1]["节点 1"], 1);
    doc["nodes"][1]["extras"] = json!({"feathriseJoint":"Spine"});
    let assigned = Skeleton::from_json(&doc).unwrap();
    let explicit = Plan::build(&assigned, &assigned, false, false).unwrap();
    assert_eq!(explicit.resolve_pairs(false).unwrap()[0]["Spine"], 1);

    let motion = Skeleton::from_json(&json!({
        "scenes":[{}, {"nodes":[0]}], "nodes":[{"name":"Hips"}, {"name":"Hips"}]
    })).unwrap();
    let plan = Plan::build(&motion, &target, true, false).unwrap();
    assert_eq!(plan.choices[0], [0]);
    assert_eq!(plan.key, motion.key(&[0, 1]));
}

#[test]
fn same_file_accepts_scene_zero_skin_ancestors_but_not_unrelated_tracks() {
    // 备用皮肤只在另一场景启用。它的关节先于真实关节出现，公共祖先仍须记住实际蒙皮。
    let rig = Skeleton::from_json(&json!({
        "scenes":[{"nodes":[0,5,6]}, {"nodes":[7,8]}],
        "nodes":[{"name":"Outer","children":[1,3]}, {"name":"Inactive","children":[2]},
            {"name":"Unused"}, {"name":"Carrier","children":[4]}, {"name":"Hips"},
            {"name":"Light"}, {"name":"Body","mesh":0,"skin":0},
            {"name":"OtherScene","mesh":1,"skin":1}, {"name":"Remote"}],
        "skins":[{"joints":[4]}, {"joints":[2]}]
    })).unwrap();
    for node in [0, 3, 4] {
        for path in ["rotation", "translation", "scale"] {
            let animation = json!({"channels":[{"target":{"node":node,"path":path}}]});
            validate_animation(&rig, &rig, &animation, false).unwrap();
        }
    }
    for node in [1, 2, 5, 6, 7, 8] {
        for partial in [false, true] {
            assert!(resolve_clip(&rig, &rig, &[rotation(node)], partial).is_err(), "节点 {node}");
        }
    }
    let weights = Track { node: 0, property: Property::Other };
    assert!(resolve_clip(&rig, &rig, &[weights], false).is_err());
}
