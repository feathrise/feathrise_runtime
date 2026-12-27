//! 多节链逐段求解剩余骨段的可达距离。每段只做一次正向和反向遍历，链长取实际层级。
use crate::two_bone::{align, bend_point};
use bevy::prelude::*;

/// 同一角色的多条长链顺序执行，按最长已用链复用工作区，不把中间结果写回输入。
#[derive(Default)]
pub(super) struct Scratch {
    lengths: Vec<Vec3>,
    reach: Vec<(f32, f32)>,
    pub rotations: Vec<Quat>,
}

pub(super) fn rotations(
    scratch: &mut Scratch,
    driven: &[usize],
    tip: usize,
    pose: &[Transform],
    goal: Vec3,
) -> Result<(), String> {
    // 在链顶父空间求解。中间骨的缩放必须均匀，才能在转动时保持下游骨长。
    let Scratch { lengths, reach, rotations } = scratch;
    lengths.clear();
    rotations.clear();
    let mut inherited = 1.;
    let mut original = Vec3::ZERO;
    let mut orientation = Quat::IDENTITY;
    for (i, &node) in driven.iter().enumerate() {
        let scale = pose[node].scale;
        let child = driven.get(i + 1).copied().unwrap_or(tip);
        if child != tip
            && (scale.min_element() <= 0. || !scale.abs_diff_eq(Vec3::splat(scale.x), scale.x * 1e-5))
        {
            return Err("多节 IK 要求中间骨骼采用正的均匀缩放".into());
        }
        let segment = scale * pose[child].translation * inherited;
        if segment.try_normalize().is_none() {
            return Err("多节 IK 包含零长度或无效骨段".into());
        }
        lengths.push(segment);
        orientation = (orientation * pose[node].rotation).normalize();
        original += orientation * segment;
        inherited *= scale.x;
    }
    reach.resize(lengths.len() + 1, (0., 0.));
    reach[lengths.len()] = (0., 0.);
    let mut longest: f32 = 0.;
    for i in (0..lengths.len()).rev() {
        let length = lengths[i].length();
        longest = longest.max(length);
        let total = reach[i + 1].1 + length;
        reach[i] = ((2. * longest - total).max(0.), total);
    }
    let mut remaining = goal - pose[driven[0]].translation;
    if !remaining.length().is_finite() || !reach[0].1.is_finite() {
        return Err("多节 IK 的目标或链长超出浮点范围".into());
    }
    // 目标就在原末端时保留原弯曲形状。链首共线时，另选弯曲平面会让肘膝无故跳动。
    if remaining.abs_diff_eq(original, reach[0].1 * f32::EPSILON * driven.len() as f32) {
        rotations.extend(driven.iter().map(|&i| pose[i].rotation));
        return Ok(());
    }
    let axis = remaining.try_normalize().unwrap_or_else(|| pose[driven[0]].rotation * lengths[0].normalize());
    remaining = axis * remaining.length().clamp(reach[0].0, reach[0].1);
    let mut parent = Quat::IDENTITY;
    for (i, &node) in driven.iter().enumerate() {
        let orientation = parent * pose[node].rotation;
        let current = orientation * lengths[i];
        let a = lengths[i].length();
        let next = if let Some(axis) = remaining.try_normalize() {
            let d = remaining.length();
            let (min, max) = reach[i + 1];
            // 当前段与目标组成三角形。交集中的任意距离都能由剩余骨段准确连接。
            let low = (d - a).abs().max(min);
            let high = (d + a).min(max).max(low);
            let normal = current.reject_from_normalized(axis);
            let (pole, b) = if normal.length_squared() > a * a * 1e-10 {
                (normal.normalize(), (remaining - current).length().clamp(low, high))
            } else {
                // 共线收缩时主动给出弯曲平面，避免直链卡在奇异位置。
                let pole = (orientation * Vec3::Z)
                    .reject_from_normalized(axis)
                    .try_normalize()
                    .unwrap_or_else(|| axis.any_orthonormal_vector());
                (pole, (low + high) * 0.5)
            };
            if high == 0. || d >= a + max { axis * a } else { bend_point(axis, pole, d, a, b) }
        } else {
            current
        };
        let local = (parent.inverse() * align(current.normalize(), next.normalize()) * orientation).normalize();
        if !local.is_finite() {
            return Err("多节 IK 未得到有效骨骼旋转".into());
        }
        rotations.push(local);
        parent = (parent * local).normalize();
        remaining -= parent * lengths[i];
    }
    Ok(())
}
