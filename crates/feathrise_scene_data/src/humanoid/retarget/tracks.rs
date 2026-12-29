//! 人形旋转轨的公共插值与适配烘焙。试播、另存和外部播放按同一映射顺序折叠辅助骨。

use super::MappedJoint;
use bevy::prelude::{Mat4, Quat, Transform, Vec4};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Interpolation {
    Linear,
    Step,
    CubicSpline,
}

impl Interpolation {
    pub fn parse(name: &str) -> Result<Self, String> {
        match name {
            "LINEAR" => Ok(Self::Linear),
            "STEP" => Ok(Self::Step),
            "CUBICSPLINE" => Ok(Self::CubicSpline),
            _ => Err(format!("不支持旋转插值 {name}")),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Linear => "LINEAR",
            Self::Step => "STEP",
            Self::CubicSpline => "CUBICSPLINE",
        }
    }
}

/// glTF 的切线是 XYZW 每秒导数，允许零长度和径向分量。
#[derive(Clone, Copy, Debug)]
pub struct RotationKey {
    pub time: f32,
    pub value: Quat,
    pub incoming: Vec4,
    pub outgoing: Vec4,
}

impl RotationKey {
    pub fn new(time: f32, value: Quat) -> Self {
        Self { time, value, incoming: Vec4::ZERO, outgoing: Vec4::ZERO }
    }
}

#[derive(Clone, Debug)]
pub struct RotationTrack {
    pub interpolation: Interpolation,
    pub keys: Vec<RotationKey>,
}

/// 沿用作者工具的双精度 Hermite 系数。值、裁剪切点和补键导数共用同一时间尺度。
pub fn hermite_weights(amount: f32, duration: f32, derivative: bool) -> [f64; 4] {
    let t = f64::from(amount);
    let duration = f64::from(duration);
    if derivative {
        [
            (6.0 * t * t - 6.0 * t) / duration,
            3.0 * t * t - 4.0 * t + 1.0,
            (-6.0 * t * t + 6.0 * t) / duration,
            3.0 * t * t - 2.0 * t,
        ]
    } else {
        [
            2.0 * t * t * t - 3.0 * t * t + 1.0,
            (t * t * t - 2.0 * t * t + t) * duration,
            -2.0 * t * t * t + 3.0 * t * t,
            (t * t * t - t * t) * duration,
        ]
    }
}

fn normalized(q: Quat) -> Quat {
    let length = q.length_squared();
    if length.is_finite() && length > 1.0e-12 { q.normalize() } else { Quat::IDENTITY }
}

/// STEP 直接比较原秒值，避免相邻浮点时刻换算成归一化时间后提前跳变。
pub fn sample_rotation_segment(
    a: RotationKey, b: RotationKey, interpolation: Interpolation, time: f32,
) -> Quat {
    if !time.is_finite() || time <= a.time { return normalized(a.value); }
    if time >= b.time { return normalized(b.value); }
    let duration = b.time - a.time;
    let amount = (time - a.time) / duration;
    match interpolation {
        Interpolation::Step => normalized(a.value),
        Interpolation::Linear => normalized(a.value).slerp(normalized(b.value), amount).normalize(),
        Interpolation::CubicSpline => {
            let [h00, h10, h01, h11] = hermite_weights(amount, duration, false);
            let left = a.value.to_array();
            let right = b.value.to_array();
            let q = Quat::from_array(std::array::from_fn(|i| {
                (f64::from(left[i]) * h00 + f64::from(a.outgoing[i]) * h10
                    + f64::from(right[i]) * h01 + f64::from(b.incoming[i]) * h11) as f32
            }));
            // 极端切线过冲时沿用编辑器的上一有效姿态回退。
            normalized(if q.is_finite() { q } else { a.value })
        }
    }
}

impl RotationTrack {
    pub fn sample(&self, time: f32) -> Quat {
        let Some(first) = self.keys.first() else { return Quat::IDENTITY };
        let upper = self.keys.partition_point(|key| key.time <= time);
        if upper == 0 || !time.is_finite() { return normalized(first.value); }
        let a = self.keys[upper - 1];
        match self.keys.get(upper) {
            Some(&b) => sample_rotation_segment(a, b, self.interpolation, time),
            None => normalized(a.value),
        }
    }
}

impl MappedJoint {
    /// 只在准备任务中构造候选。用来源下标读取局部姿势，目标编号只供调用方写回。
    pub fn bake(
        &self,
        rest: &[Transform],
        channels: &HashMap<usize, RotationTrack>,
        duration: f32,
        active: impl Fn() -> Result<(), String>,
    ) -> Result<RotationTrack, String> {
        active()?;
        if !duration.is_finite() || duration < 0.0 { return Err("动作时长无效".into()); }
        // 删除草稿最后一个键后，空轨和缺轨一样回到对应关节的静置值。
        let track = |node: usize| channels.get(&node).filter(|curve| !curve.keys.is_empty());
        let mut inputs = Vec::new();
        for node in self.bridges.iter().copied().chain([self.source]) {
            if !rest.get(node).is_some_and(|pose| pose.rotation.is_normalized()) {
                return Err(format!("来源关节 {node} 的静置旋转无效"));
            }
            let Some(curve) = track(node) else { continue };
            let mut previous = None;
            for key in &curve.keys {
                active()?;
                let length = key.value.length_squared();
                if !key.time.is_finite() || key.time < 0.0 || previous.is_some_and(|t| t >= key.time)
                    || !length.is_finite() || length <= 1.0e-12
                    || !key.incoming.is_finite() || !key.outgoing.is_finite()
                {
                    return Err(format!("来源关节 {node} 的旋转关键帧或切线无效"));
                }
                previous = Some(key.time);
            }
            inputs.push((node, curve));
        }
        let local = |node: usize, time: f32| {
            track(node).map_or(rest[node].rotation, |curve| curve.sample(time))
        };
        let sample = |time| self.rotation(|node| local(node, time));
        let mut moving = inputs.iter().copied().filter(|(_, curve)| curve.keys.len() > 1);
        let Some((node, curve)) = moving.next().or_else(|| inputs.last().copied()) else {
            return Ok(RotationTrack {
                interpolation: Interpolation::Linear,
                keys: vec![RotationKey::new(0.0, sample(0.0))],
            });
        };
        if moving.next().is_none() {
            // 单条动态轨左右的固定旋转构成四维线性变换，即使动态轨位于辅助父骨。
            // 对单位基调用公共折叠器，再用矩阵变换非单位切线，保留原曲线及导数长度。
            let [x, y, z, w] = [Vec4::X, Vec4::Y, Vec4::Z, Vec4::W].map(|axis| {
                Vec4::from(self.rotation(|index| {
                    if index == node { Quat::from_vec4(axis) } else { local(index, 0.0) }
                }))
            });
            let basis = Mat4::from_cols(x, y, z, w);
            let mut keys = Vec::with_capacity(curve.keys.len());
            for key in &curve.keys {
                active()?;
                let value = (basis * Vec4::from(key.value)).try_normalize().ok_or("静置校正后旋转无效")?;
                let incoming = basis * key.incoming;
                let outgoing = basis * key.outgoing;
                if !incoming.is_finite() || !outgoing.is_finite() {
                    return Err("静置校正后旋转切线超出有效范围".into());
                }
                keys.push(RotationKey { time: key.time, value: Quat::from_vec4(value), incoming, outgoing });
            }
            return Ok(RotationTrack { interpolation: curve.interpolation, keys });
        }
        // 多条动态轨的乘积一般无法由原端点直接插值，先合并所有时刻，再对连续区间细分。
        let step = inputs.iter().all(|(_, curve)| {
            curve.keys.len() == 1 || curve.interpolation == Interpolation::Step
        });
        let mut times = vec![0.0, duration];
        for (_, curve) in inputs {
            for (index, key) in curve.keys.iter().enumerate() {
                active()?;
                times.push(key.time);
                if !step && index != 0 && curve.interpolation == Interpolation::Step {
                    times.push(key.time.next_down());
                }
            }
        }
        times.sort_unstable_by(f32::total_cmp);
        times.dedup();
        let mut keys = Vec::with_capacity(times.len());
        for time in times {
            active()?;
            let key = RotationKey::new(time, sample(time));
            if !key.value.is_finite() { return Err("辅助骨旋转采样失败".into()); }
            if !step && let Some(&last) = keys.last() {
                refine(&sample, &mut keys, last, key, &active)?;
            }
            keys.push(key);
        }
        let interpolation = if step { Interpolation::Step } else { Interpolation::Linear };
        Ok(RotationTrack { interpolation, keys })
    }
}

/// 沿用原适配粘贴的 0.1° 局部检查。四分点判定采用四元数弦长，反号代表同一姿势。
fn refine(
    sample: &impl Fn(f32) -> Quat, keys: &mut Vec<RotationKey>,
    a: RotationKey, b: RotationKey, active: &impl Fn() -> Result<(), String>,
) -> Result<(), String> {
    active()?;
    let mid = a.time.midpoint(b.time);
    if mid <= a.time || mid >= b.time { return Ok(()); }
    let limit = 2.0 * (0.1f32.to_radians() / 4.0).sin();
    for time in [a.time.midpoint(mid), mid, mid.midpoint(b.time)] {
        let expected = sample(time);
        let actual = sample_rotation_segment(a, b, Interpolation::Linear, time);
        if !expected.is_finite() || !actual.is_finite() { return Err("辅助骨旋转采样失败".into()); }
        if (actual - expected).length().min((actual + expected).length()) > limit {
            let key = RotationKey::new(mid, sample(mid));
            refine(sample, keys, a, key, active)?;
            keys.push(key);
            refine(sample, keys, key, b, active)?;
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::{animation::gltf_curves::CubicRotationCurve, curve::Curve};
    use std::cell::Cell;

    fn pair() -> MappedJoint {
        MappedJoint {
            source: 2,
            target: 7,
            before: Quat::from_rotation_x(0.29),
            after: Quat::from_rotation_y(-0.38),
            bridges: vec![0, 1],
        }
    }

    fn track(interpolation: Interpolation, end: Quat) -> RotationTrack {
        RotationTrack {
            interpolation,
            keys: vec![RotationKey::new(0., Quat::IDENTITY), RotationKey::new(2., end)],
        }
    }

    fn check_rotation(actual: Quat, expected: Quat, chord: f32) {
        let error = (actual - expected).length().min((actual + expected).length());
        assert!(error <= chord, "旋转弦长误差 {error}，容差 {chord}");
    }

    #[test]
    fn one_cubic_helper_preserves_seconds_tangents_and_matches_native_samples() {
        let mut cubic = track(Interpolation::CubicSpline, Quat::from_rotation_z(1.1));
        cubic.keys[0].outgoing = Vec4::new(-0.1, 0.23, 1.7, -0.24);
        cubic.keys[1].incoming = Vec4::new(0.63, -0.08, 0.4, 0.11);
        let native = CubicRotationCurve::new(
            cubic.keys.iter().map(|key| key.time),
            cubic.keys.iter().flat_map(|key| [key.incoming, Vec4::from(key.value), key.outgoing]),
        ).unwrap();
        let mut rest = [Transform::IDENTITY; 3];
        rest[0].rotation = Quat::from_rotation_y(0.19);
        rest[2].rotation = Quat::from_rotation_x(-0.28);
        let joint = pair();
        let channels = HashMap::from([(1, cubic)]);
        let baked = joint.bake(&rest, &channels, 2.5, || Ok(())).unwrap();
        assert_eq!(baked.interpolation, Interpolation::CubicSpline);
        assert_eq!(baked.keys.len(), 2);
        assert_eq!(baked.keys[0].incoming, Vec4::ZERO);
        for (key, original) in baked.keys.iter().zip(&channels[&1].keys) {
            assert!((key.incoming.length() - original.incoming.length()).abs() < 1e-5);
            assert!((key.outgoing.length() - original.outgoing.length()).abs() < 1e-5);
        }
        for frame in 0..=150 {
            let time = frame as f32 / 60.;
            let expected = joint.before * rest[0].rotation * native.sample_clamped(time)
                * rest[2].rotation * joint.after;
            check_rotation(baked.sample(time), expected, 2e-6);
        }
    }

    #[test]
    fn mixed_step_and_linear_keep_the_last_instant_before_the_jump() {
        let mut step = track(Interpolation::Step, Quat::from_rotation_z(0.8));
        step.keys[1].time = 1.25;
        let linear = track(Interpolation::Linear, Quat::from_rotation_x(1.27));
        let channels = HashMap::from([(0, step), (2, linear)]);
        let joint = pair();
        let baked = joint.bake(&[Transform::IDENTITY; 3], &channels, 2., || Ok(())).unwrap();
        assert_eq!(baked.interpolation, Interpolation::Linear);
        let before = 1.25_f32.next_down();
        assert!(baked.keys.windows(2).any(|k| k[0].time == before && k[1].time == 1.25));
        for time in [0., 0.4, before, 1.25, 1.25_f32.next_up(), 2.] {
            let helper = if time < 1.25 { Quat::IDENTITY } else { Quat::from_rotation_z(0.8) };
            let expected = joint.before * helper * Quat::from_rotation_x(1.27 * time / 2.) * joint.after;
            check_rotation(baked.sample(time), expected, 2e-6);
        }
    }

    #[test]
    fn two_continuous_axes_refine_but_two_steps_remain_discrete() {
        for mode in [Interpolation::Linear, Interpolation::Step] {
            let channels = HashMap::from([
                (0, track(mode, Quat::from_rotation_y(1.4))),
                (2, track(mode, Quat::from_rotation_x(1.2))),
            ]);
            let joint = pair();
            let baked = joint.bake(&[Transform::IDENTITY; 3], &channels, 2., || Ok(())).unwrap();
            assert_eq!(baked.interpolation, mode);
            assert_eq!(baked.keys.len() > 2, mode == Interpolation::Linear);
            for frame in 0..=120 {
                let time = frame as f32 / 60.;
                let expected = joint.before * channels[&0].sample(time) * channels[&2].sample(time) * joint.after;
                check_rotation(baked.sample(time), expected, 0.00088);
            }
        }
    }

    #[test]
    fn equal_indices_keep_rest_correction_and_empty_drafts_use_rest() {
        let mut joint = pair();
        joint.target = joint.source;
        let mut rest = [Transform::IDENTITY; 3];
        rest[1].rotation = Quat::from_rotation_z(-0.4);
        let channels = HashMap::from([(1, RotationTrack { interpolation: Interpolation::Linear, keys: vec![] })]);
        let baked = joint.bake(&rest, &channels, 1., || Ok(())).unwrap();
        assert_eq!(baked.keys.len(), 1);
        check_rotation(baked.sample(0.5), joint.before * rest[1].rotation * joint.after, 1e-6);
    }

    #[test]
    fn cancellation_and_bad_input_reject_the_whole_candidate() {
        let mut channels = HashMap::from([(2, track(Interpolation::Step, Quat::from_rotation_y(0.7)))]);
        let joint = pair();
        let rest = [Transform::IDENTITY; 3];
        let checks = Cell::new(0);
        let result = joint.bake(&rest, &channels, 2., || {
            checks.set(checks.get() + 1);
            if checks.get() > 2 { Err("已取消".into()) } else { Ok(()) }
        });
        assert_eq!(result.unwrap_err(), "已取消");
        assert!(joint.bake(&rest[..2], &channels, 2., || Ok(())).is_err());
        channels.get_mut(&2).unwrap().keys[1].time = 0.;
        assert!(joint.bake(&rest, &channels, 2., || Ok(())).is_err());
    }
}
