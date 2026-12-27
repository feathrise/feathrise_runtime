//! 公共限位、辅助父链和握把的接口回归。所有矩阵都从相同的局部姿势取得。
use super::contact::{Grip, Limb};
use super::{Joint, Skeleton, rotation_of};
use crate::sockets::{GRIP, OFF_HAND, RIGHT_HAND};
use bevy::prelude::*;

fn arm() -> Skeleton {
    let local = [
        Transform::from_xyz(1., 2., 3.).with_rotation(Quat::from_rotation_y(0.4)),
        Transform::from_rotation(Quat::from_rotation_x(0.12)),
        Transform::from_rotation(Quat::from_rotation_x(-0.35)),
        Transform::from_xyz(0.4, 0., 0.).with_rotation(Quat::from_rotation_z(0.6)),
        Transform::from_rotation(Quat::from_rotation_x(0.19)),
        Transform::from_xyz(0.25, 0., 0.),
        Transform::from_xyz(0.03, 0., 0.05).with_rotation(Quat::from_rotation_y(-0.25)),
    ];
    let joints = local
        .into_iter()
        .enumerate()
        .map(|(index, rest)| Joint {
            name: if index == 6 {
                RIGHT_HAND.to_owned()
            } else {
                format!("节点{index}")
            },
            parent: index.checked_sub(1),
            rest,
            skin: matches!(index, 1 | 3 | 5),
            role: None,
            animated_rotation: false,
        })
        .collect();
    Skeleton::new(joints, serde_json::Value::Null).unwrap()
}

#[test]
fn projected_elbow_preserves_palm_axis_through_both_helpers() {
    let rig = arm();
    let arm = Limb::bind(&rig, [1, 3, 5], Some(RIGHT_HAND)).unwrap();
    let mut local = rig.local().to_vec();
    local[2].rotation = Quat::from_rotation_x(0.51);
    let original = local.clone();
    let goal = Transform::from_xyz(1.33, 2.31, 3.04).with_rotation(Quat::from_rotation_y(1.1));
    let result = arm
        .solve(
            &mut local,
            goal,
            |node, q| if node == 3 { Quat::IDENTITY } else { q },
        )
        .unwrap();
    let actual = local.iter().fold(Mat4::IDENTITY, |m, t| m * t.to_matrix());
    assert!(result.limited);
    assert!(rotation_of(actual).unwrap().dot(goal.rotation).abs() > 1. - 1e-5);
    assert!(result.after.abs_diff_eq(actual, 1e-5));
    assert!((result.residual - actual.w_axis.truncate().distance(goal.translation)).abs() < 1e-5);
    for i in [0, 2, 4, 6] {
        assert_eq!(local[i], original[i]);
    }
    for i in arm.joints {
        assert_eq!(local[i].translation, original[i].translation);
    }
}

#[test]
fn inner_and_outer_reach_clamp_without_stretch_and_failures_are_atomic() {
    let rig = arm();
    let limb = Limb::bind(&rig, [1, 3, 5], None).unwrap();
    let shoulder = rig.world()[1].w_axis.truncate();
    for (distance, expected) in [(0., 0.15), (0.43, 0.43), (2., 0.65)] {
        let mut local = rig.local().to_vec();
        let goal = Transform::from_translation(shoulder + Vec3::Z * distance);
        let result = limb.solve(&mut local, goal, |_, q| q).unwrap();
        assert_eq!(result.clamped, distance != expected);
        assert!((result.after.w_axis.truncate().distance(shoulder) - expected).abs() < 2e-4);
        assert_eq!(result.before, rig.world()[5].w_axis.truncate());
    }
    let mut local = rig.local().to_vec();
    let before = local.clone();
    assert!(
        limb.solve(&mut local, Transform::IDENTITY, |_, _| Quat::NAN)
            .is_err()
    );
    assert_eq!(before, local);
    assert!(limb.mount(&local[..4]).is_err());
    assert!(Limb::bind(&rig, [3, 1, 5], None).is_err());
}

#[test]
fn missing_palm_preserves_the_original_local_wrist_channel() {
    let rig = arm();
    let limb = Limb::bind(&rig, [1, 3, 5], Some(crate::sockets::LEFT_HAND)).unwrap();
    let mut local = rig.local().to_vec();
    let wrist = Quat::from_rotation_z(0.45);
    local[5].rotation = wrist;
    let target = Transform::from_xyz(1.3, 2.2, 3.);
    let result = limb
        .solve(&mut local, target, |i, q| {
            assert_ne!(i, 5);
            q
        })
        .unwrap();
    assert_eq!(limb.driven(), &[1, 3]);
    assert_eq!(local[5].rotation, wrist);
    assert!(result.residual < 1e-4);
}

#[test]
fn only_a_missing_secondary_is_optional_and_duplicate_palms_are_rejected() {
    let point = (GRIP, Mat4::IDENTITY);
    let off = (OFF_HAND, Mat4::from_translation(Vec3::X));
    assert!(Grip::read([off]).is_err());
    assert!(Grip::read([point, point]).is_err());
    assert!(Grip::read([point, off, off]).is_err());
    assert!(Grip::read([(GRIP, Mat4::ZERO)]).is_err());
    assert!(
        Grip::read([point])
            .unwrap()
            .off_hand(Mat4::IDENTITY)
            .unwrap()
            .is_none()
    );
    let mut nodes = arm().nodes().to_vec();
    nodes[4].name = RIGHT_HAND.to_owned();
    let rig = Skeleton::new(nodes, serde_json::Value::Null).unwrap();
    assert!(Limb::bind(&rig, [1, 3, 5], Some(RIGHT_HAND)).is_err());
}
