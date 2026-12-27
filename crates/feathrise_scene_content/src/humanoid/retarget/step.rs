//! 将共享的 STEP 采样器接入 Bevy。首末键保留 glTF 原秒值，防止键前一刻被舍入到下一键。

use super::{Interpolation, RotationKey, RotationTrack};
use bevy::{animation::animated_field, prelude::*};
use std::sync::Arc;

/// 把多键旋转装入 AnimationClip 可直接使用的曲线。静态单键仍由原加载器处理。
pub fn step_rotation_curve(
    samples: impl IntoIterator<Item = (f32, Quat)>,
) -> Result<VariableCurve, String> {
    let keys: Vec<_> = samples.into_iter().map(|(t, q)| RotationKey::new(t, q)).collect();
    if keys.len() < 2 || keys[0].time < 0.0 || keys.windows(2).any(|w| w[0].time >= w[1].time) {
        return Err("STEP 旋转至少需要两个时间非负且严格递增的键".into());
    }
    for key in &keys {
        let length = key.value.length_squared();
        if !key.time.is_finite() || !length.is_finite() || length <= 1e-12 {
            return Err("STEP 旋转键的时间或四元数无效".into());
        }
    }
    let domain = Interval::new(keys[0].time, keys[keys.len() - 1].time)
        .map_err(|_| "STEP 旋转键的时间范围无效")?;
    let track = Arc::new(RotationTrack { interpolation: Interpolation::Step, keys });
    Ok(VariableCurve::new(AnimatableCurve::new(
        animated_field!(Transform::rotation),
        FunctionCurve::new(domain, move |time| track.sample(time)),
    )))
}
