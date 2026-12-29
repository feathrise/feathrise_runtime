//! 直接调用公共姿势求解，不复制求解公式。世界点由骨架的正向求值独立观察。
use super::*;
use crate::humanoid::retarget::{Joint, Skeleton};
use bevy::prelude::*;
use std::sync::Arc;

fn chain_plan(rule: Rule) -> Arc<Plan> {
    let nodes = (0usize..4).map(|i| Joint {
        name: format!("关节{i}"), parent: i.checked_sub(1),
        rest: Transform::from_translation(if i >= 2 { Vec3::X } else { Vec3::ZERO }),
        skin: true, role: None, animated_rotation: true,
    }).collect();
    let skeleton = Skeleton::new(nodes, default()).unwrap();
    Arc::new(Plan::new(skeleton, vec![rule], vec![None; 4]).unwrap())
}

fn point(target: Vec3) -> Drive {
    Drive { target: Some(target), weight: 1., ..default() }
}

fn same(a: Quat, b: Quat) {
    assert!(a.is_normalized() && b.is_normalized() && a.dot(b).abs() > 1. - 1e-6, "{a:?} 与 {b:?}");
}

#[test]
fn picking_up_an_object_matches_the_current_fk_then_tracks_a_new_target() {
    let plan = chain_plan(Rule::point(3, RigKind::TwoBoneIk { pole: None }));
    let mut pose = Pose::new(plan.clone());
    pose.local[0] = Transform::from_xyz(2., 3., -1.).with_scale(Vec3::new(1., 2., 0.8))
        .with_rotation(Quat::from_rotation_y(0.6));
    pose.local[1].rotation = Quat::from_rotation_z(-0.4);
    pose.local[2].rotation = Quat::from_rotation_z(1.);
    pose.local[3].rotation = Quat::from_rotation_x(0.3);
    let fk = pose.local.clone();
    let matched = pose.match_fk(0).unwrap();
    let history = History::default();
    assert!(matched.pole.is_some());
    pose.solve(&[matched], &history, Clock::Reset, Phase::Complete).unwrap();
    for (shown, sampled) in pose.local.iter().zip(&fk) { same(shown.rotation, sampled.rotation); }
    let goal = fk[0].transform_point(Vec3::new(0.8, -0.7, 0.4));
    pose.solve(&[point(goal)], &history, Clock::Reset, Phase::Complete).unwrap();
    let result = plan.skeleton().world_for(&pose.local).unwrap();
    assert!(result[3].w_axis.truncate().abs_diff_eq(goal, 1e-4));
    assert_eq!(pose.local[3], fk[3]);
    for (shown, sampled) in pose.local.iter().zip(fk) {
        assert_eq!((shown.scale, shown.translation), (sampled.scale, sampled.translation));
    }
}

#[test]
fn turning_head_reverses_mid_fade_pauses_and_returns_to_live_fk() {
    let plan = chain_plan(Rule::point(1, RigKind::Aim { axis: Vec3::X }));
    let mut pose = Pose::new(plan);
    let mut history = History::default();
    let mut frame = |active: bool, clock, fk: f32| {
        pose.local[1].rotation = Quat::from_rotation_z(fk);
        let drive = Drive { target: active.then_some(Vec3::Y), weight: 1., blend_seconds: 1., ..default() };
        pose.solve(&[drive], &history, clock, Phase::Complete).unwrap();
        pose.publish(&mut history);
        pose.local[1].rotation
    };
    same(frame(true, Clock::Reset, 0.), Quat::IDENTITY);
    let half = frame(true, Clock::Advance(0.5), 0.);
    same(half, Quat::from_rotation_z(std::f32::consts::FRAC_PI_4));
    same(frame(false, Clock::Advance(0.03), -0.2), half);
    let returning = frame(false, Clock::Advance(0.5), -0.2);
    same(frame(false, Clock::Paused, -0.2), returning);
    same(frame(true, Clock::Advance(0.1), 0.), returning);
    same(frame(true, Clock::Advance(1.), 0.1), Quat::from_rotation_z(std::f32::consts::FRAC_PI_2));
    frame(false, Clock::Advance(0.1), -0.2);
    same(frame(false, Clock::Advance(1.), -0.45), Quat::from_rotation_z(-0.45));
}

#[test]
fn axes_project_equivalent_quaternions_at_both_poles_and_in_rest_space() {
    let rest = Quat::from_rotation_z(0.4);
    for sign in [1_f32, -1.] {
        let y = 90. * sign;
        let limit = RotationLimit::Axes { min: Vec3::new(10., y, 30.), max: Vec3::new(20., y, 60.) };
        let legal = rest * Quat::from_euler(EulerRot::XYZ, 15_f32.to_radians(), y.to_radians(), 45_f32.to_radians());
        for q in [legal, -legal] {
            let projected = limit.project(rest, q);
            same(projected, legal);
            same(limit.project(rest, projected), legal);
        }
    }
    let limit = RotationLimit::read(&serde_json::json!({
        "order":"XYZ", "min":[-30,-20,0], "max":[30,20,0]
    })).unwrap();
    let out = rest * Quat::from_euler(EulerRot::XYZ, 0.8, -0.7, 0.2);
    let expected = rest * Quat::from_euler(EulerRot::XYZ, 30_f32.to_radians(), -20_f32.to_radians(), 0.);
    same(limit.project(rest, out), expected);
    same(limit.project(rest, -out), expected);
    let hinge = RotationLimit::read(&serde_json::json!({"axis":"X","min":-10,"max":35})).unwrap();
    same(hinge.project(rest, rest * Quat::from_rotation_x(1.)), rest * Quat::from_rotation_x(35_f32.to_radians()));
    assert!(RotationLimit::read(&serde_json::json!({"order":"XYZ","min":[1,0,0],"max":[0,0,0]})).is_none());
}

#[test]
fn degenerate_goals_lengths_and_parent_spaces_never_publish_failed_history() {
    let plan = chain_plan(Rule::point(3, RigKind::TwoBoneIk { pole: None }));
    let mut pose = Pose::new(plan.clone());
    let mut history = History::default();
    assert!(pose.match_fk(0).unwrap().pole.is_none());
    for bad in [
        Drive { pole: Some(Vec3::X), ..point(Vec3::X) },
        point(Vec3::NAN),
        Drive { weight: f32::NAN, ..point(Vec3::X) },
        Drive { blend_seconds: -1., ..point(Vec3::X) },
    ] {
        assert!(pose.solve(&[bad], &history, Clock::Reset, Phase::Complete).is_err());
        pose.publish(&mut history);
    }
    for i in [0, 2] {
        pose.local.copy_from_slice(plan.skeleton().local());
        if i == 0 { pose.local[i].scale = Vec3::ZERO; } else { pose.local[i].translation = Vec3::ZERO; }
        assert!(pose.solve(&[point(Vec3::Y)], &history, Clock::Reset, Phase::Complete).is_err());
    }
    pose.local.copy_from_slice(plan.skeleton().local());
    pose.local[2].rotation = Quat::from_xyzw(0., 0., 0., 0.);
    assert!(pose.solve(&[point(Vec3::Y)], &history, Clock::Reset, Phase::Complete).is_err());
    for goal in [Vec3::ZERO, Vec3::X * 5.] {
        pose.local.copy_from_slice(plan.skeleton().local());
        pose.solve(&[point(goal)], &history, Clock::Reset, Phase::Complete).unwrap();
        let end = plan.skeleton().world_for(&pose.local).unwrap()[3].w_axis.truncate();
        assert!(end.abs_diff_eq(goal.clamp_length_max(2.), 1e-4));
    }
    let mut head = Pose::new(chain_plan(Rule::point(1, RigKind::Aim { axis: Vec3::X })));
    assert!(head.solve(&[point(Vec3::ZERO)], &history, Clock::Reset, Phase::Complete).is_err());
    assert!(head.solve(&[point(Vec3::Y)], &history, Clock::Advance(f32::NAN), Phase::Complete).is_err());
}

#[test]
fn limited_elbow_and_rotated_helper_preserve_the_requested_palm_orientation() {
    let helper = Quat::from_rotation_x(0.5);
    let upper = Mat4::IDENTITY;
    let elbow = Mat4::from_rotation_translation(helper, Vec3::X);
    let wrist = elbow * Mat4::from_translation(Vec3::X);
    let palm = wrist * Mat4::from_translation(Vec3::X * 0.1);
    let target = Transform::from_xyz(1.1, 1., 0.).with_rotation(Quat::from_rotation_y(0.35));
    let bones = [upper, elbow, wrist];
    let limited = solve_contact(Mat4::IDENTITY, bones, Some(palm), target, [Quat::IDENTITY; 3],
        |i, q| if i == 1 { Quat::IDENTITY } else { q }).unwrap();
    assert!(limited.limited && !limited.clamped);
    let [a, b, c] = limited.rotations;
    same(a * helper * b * c, target.rotation);
    let free = solve_contact(Mat4::IDENTITY, bones, None, target, [Quat::IDENTITY; 3], |_, q| q).unwrap();
    assert_eq!(free.rotations[2], Quat::IDENTITY);
}

#[test]
fn secondary_uses_current_grip_and_never_feeds_back_into_primary() {
    let spring = RigKind::Spring { stiffness: 80., damping: 8. };
    let skeleton = chain_plan(Rule::point(1, spring)).skeleton().clone();
    let bad = Plan::new(skeleton.clone(), vec![
        Rule::point(1, spring), Rule::point(2, RigKind::Aim { axis: Vec3::X }),
    ], vec![None; 4]).unwrap();
    assert!(bad.check_phases().is_err());
    let cycle = Rule { target: Some(3), ..Rule::point(1, spring) };
    assert!(Plan::new(skeleton.clone(), vec![cycle], vec![None; 4]).is_err());
    let rule = Rule { target: Some(2), ..Rule::point(3, spring) };
    let plan = Arc::new(Plan::new(skeleton, vec![rule], vec![None; 4]).unwrap());
    let mut pose = Pose::new(plan.clone());
    let mut history = History::default();
    let drives = [Drive { weight: 1., ..default() }];
    assert!(pose.solve(&drives, &history, Clock::Reset, Phase::Secondary).is_err());
    for clock in [Clock::Reset, Clock::Paused] {
        pose.local.copy_from_slice(plan.skeleton().local());
        pose.solve(&drives, &history, clock, Phase::Primary).unwrap();
        pose.local[2].translation = if clock == Clock::Reset { Vec3::Y } else { Vec3::X };
        pose.solve(&drives, &history, clock, Phase::Secondary).unwrap();
        let end = plan.skeleton().world_for(&pose.local).unwrap()[3].w_axis.truncate();
        assert!(end.abs_diff_eq(Vec3::Y, 1e-5));
        pose.publish(&mut history);
    }
}

#[test]
fn losing_a_limited_target_returns_continuously_to_out_of_range_fk() {
    let rule = Rule::point(1, RigKind::Aim { axis: Vec3::X });
    let mut limits = vec![None; 4];
    limits[1] = Some(RotationLimit::Hinge(JointLimit { axis: 2, min: -30., max: 30. }));
    let plan = Plan::new(chain_plan(rule).skeleton().clone(), vec![rule], limits).unwrap();
    let mut pose = Pose::new(Arc::new(plan));
    let mut history = History::default();
    let z = |degrees: f32| Quat::from_rotation_z(degrees.to_radians());
    let mut frame = |active: bool, clock, weight: f32| {
        pose.local[1].rotation = z(90.);
        let drive = Drive { target: active.then_some(Vec3::Y), weight, blend_seconds: 1., ..default() };
        pose.solve(&[drive], &history, clock, Phase::Complete).unwrap();
        pose.publish(&mut history);
        pose.local[1].rotation
    };
    same(frame(true, Clock::Reset, 1.), z(90.));
    same(frame(true, Clock::Advance(0.5), 1.), z(60.));
    same(frame(true, Clock::Advance(0.5), 1.), z(30.));
    same(frame(false, Clock::Advance(0.1), 1.), z(30.));
    same(frame(false, Clock::Advance(0.5), 1.), z(60.));
    same(frame(false, Clock::Paused, 1.), z(60.));
    same(frame(false, Clock::Advance(0.5), 1.), z(90.));
    same(frame(true, Clock::Reset, 0.5), z(90.));
    same(frame(true, Clock::Advance(1.), 0.5), z(60.));
}

#[test]
fn shared_chain_scratch_handles_different_lengths_and_a_straight_fk_match() {
    let joints = (0usize..9).map(|i| Joint {
        name: format!("链{i}"), parent: if i == 0 || i == 5 { None } else { Some(i - 1) },
        rest: Transform::from_translation(if i == 0 || i == 5 { Vec3::ZERO } else { Vec3::X }),
        skin: true, role: None, animated_rotation: true,
    }).collect();
    let skeleton = Skeleton::new(joints, default()).unwrap();
    let rules = vec![Rule::point(4, RigKind::ChainIk { length: 4 }), Rule::point(8, RigKind::ChainIk { length: 3 })];
    let plan = Arc::new(Plan::new(skeleton, rules, vec![None; 9]).unwrap());
    let mut pose = Pose::new(plan.clone());
    let mut history = History::default();
    for i in 0..8 {
        pose.local.copy_from_slice(plan.skeleton().local());
        let goals = if i % 2 == 0 { [Vec3::new(1., 2., 0.), Vec3::X * 3.] }
            else { [Vec3::X * 4., Vec3::new(1., 0., 2.)] };
        let drives = goals.map(|goal| Drive { blend_seconds: 0.25, ..point(goal) });
        pose.solve(&drives, &history, Clock::Advance(0.5), Phase::Complete).unwrap();
        pose.publish(&mut history);
        let world = plan.skeleton().world_for(&pose.local).unwrap();
        for (joint, expected) in [4, 8].into_iter().zip(if i == 0 { [Vec3::X * 4., Vec3::X * 3.] } else { goals }) {
            assert!(world[joint].w_axis.truncate().abs_diff_eq(expected, 1e-4));
        }
    }
}
