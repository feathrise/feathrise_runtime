// 公共 STEP 工厂在真实 Bevy 剪辑中的非零首键回归。
#[test]
fn step_switches_only_at_the_key_with_a_nonzero_first_time() {
    use super::step_rotation_curve;
    use bevy::{animation::animated_field, prelude::*};

    let (start, key, end) = (0.01_f32, 0.05_f32, 0.1_f32);
    let before = key.next_down();
    // 这个时刻尚未到达右键，但按 f32 秒值换算出的进度已舍入到 1.0。
    assert_eq!((before - start) / (key - start), 1.0);
    let (a, b, c) = (Quat::IDENTITY, Quat::from_rotation_x(0.5), Quat::from_rotation_y(0.8));
    let id = ["Hips"].into_iter().collect();
    let mut clip = AnimationClip::default();
    let curve = step_rotation_curve([(start, a), (key, b), (end, c)]).unwrap();
    clip.add_variable_curve_to_target(id, curve);
    assert_eq!(clip.duration(), end);
    for (time, expected) in [
        (0.0, a), (start, a), (before, a), (key, b), (key.next_up(), b),
        (end.next_down(), b), (end, c), (end.next_up(), c),
    ] {
        let actual = clip.sample_clamped(animated_field!(Transform::rotation), id, time).unwrap();
        assert!(actual.abs_diff_eq(expected, 1e-6), "time={time:?}, rotation={actual:?}");
    }
}
