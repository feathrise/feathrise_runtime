//! 在 Bevy 0.20.1 原始 GLB 加载任务中纠正单键样条与多键 STEP 旋转。

use crate::humanoid::retarget::{Skeleton, step_rotation_curve};
use bevy::{
    animation::{AnimationTargetId, animated_field},
    gltf::gltf::{self, animation::{Interpolation, Property, util::ReadOutputs}},
    prelude::*,
};
use std::collections::HashMap;

/// 仅使用 GLB 已在内存中的 BIN。外链缓冲继续由原加载器处理。
#[derive(Default)]
pub(super) struct SingleRotations(HashMap<usize, Vec<(AnimationTargetId, f32, VariableCurve)>>);

impl SingleRotations {
    pub(super) fn read(file: &gltf::Gltf, skeleton: &Skeleton) -> Self {
        let mut fixes = Self::default();
        let Some(blob) = file.blob.as_deref() else { return fixes; };
        for animation in file.animations() {
            for channel in animation.channels() {
                if channel.target().property() != Property::Rotation {
                    continue;
                }
                let sampler = channel.sampler();
                let count = sampler.input().count();
                match sampler.interpolation() {
                    Interpolation::CubicSpline if count == 1 && sampler.output().count() == 3 => {}
                    Interpolation::Step if count > 1 && sampler.output().count() == count => {}
                    _ => continue,
                }
                let node = channel.target().node().index();
                let id = skeleton.path(node).iter().collect();
                if skeleton.node_for_target(id) != Ok(node) { continue; }
                let reader = channel.reader(|buffer| {
                    matches!(buffer.source(), gltf::buffer::Source::Bin).then_some(blob)
                });
                let Some(mut times) = reader.read_inputs() else { continue; };
                let Some(ReadOutputs::Rotations(values)) = reader.read_outputs() else { continue; };
                let mut values = values.into_f32().map(Quat::from_array);
                let (end, curve) = if count == 1 {
                    // CUBICSPLINE 输出依次是入切线、值、出切线。Bevy 单键分支取了入切线。
                    let (Some(time), Some(value)) = (times.next(), values.nth(1)) else { continue; };
                    let length = value.length_squared();
                    if !time.is_finite() || time < 0. || !length.is_finite() || length <= 1e-12 {
                        continue;
                    }
                    let constant = ConstantCurve::new(Interval::EVERYWHERE, value.normalize());
                    (time, VariableCurve::new(AnimatableCurve::new(animated_field!(Transform::rotation), constant)))
                } else {
                    // STEP 的归一化进度可能提前舍入到 1，改由共享采样器按原键时间查找。
                    let Ok(curve) = step_rotation_curve(times.zip(values)) else { continue; };
                    (curve.0.domain().end(), curve)
                };
                fixes.0.entry(animation.index()).or_default().push((id, end, curve));
            }
        }
        fixes
    }

    pub(super) fn apply(&mut self, index: usize, clip: &mut AnimationClip) {
        let Some(fixes) = self.0.remove(&index) else { return; };
        let field = animated_field!(Transform::rotation);
        for (id, end, replacement) in fixes {
            let Some(curves) = clip.curves_mut().get_mut(&id) else { continue; };
            let mut matches = curves.iter_mut().filter(|curve| curve.0.evaluator_id() == field.evaluator_id());
            let Some(curve) = matches.next() else { continue; };
            if matches.next().is_some() { continue; }
            *curve = replacement;
            clip.set_duration(clip.duration().max(end));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::animation::gltf_curves::SteppedKeyframeCurve;
    use serde_json::json;

    fn source(interpolation: &str, times: &[f32], values: &[[f32; 4]]) -> (gltf::Gltf, Skeleton) {
        let offset = std::mem::size_of_val(times);
        let len = std::mem::size_of_val(values);
        let doc = json!({
            "asset":{"version":"2.0"}, "scenes":[{"nodes":[0]}], "nodes":[{"name":"Hips"}],
            "buffers":[{"byteLength":offset + len}],
            "bufferViews":[{"buffer":0,"byteLength":offset},{"buffer":0,"byteOffset":offset,"byteLength":len}],
            "accessors":[{"bufferView":0,"componentType":5126,"count":times.len(),"type":"SCALAR",
                          "min":[times[0]],"max":[times[times.len()-1]]},
                         {"bufferView":1,"componentType":5126,"count":values.len(),"type":"VEC4"}],
            "animations":[{"samplers":[{"input":0,"output":1,"interpolation":interpolation}],
                           "channels":[{"sampler":0,"target":{"node":0,"path":"rotation"}}]}]
        });
        let mut file = gltf::Gltf::from_slice(&serde_json::to_vec(&doc).unwrap()).unwrap();
        file.blob = Some(times.iter().chain(values.iter().flatten()).flat_map(|v| v.to_le_bytes()).collect());
        (file, Skeleton::from_json(&doc).unwrap())
    }

    #[test]
    fn single_cubic_uses_the_middle_value_and_keeps_other_properties() {
        let value = Quat::from_rotation_z(0.7);
        let (mut file, skeleton) = source("CUBICSPLINE", &[1.], &[[0.; 4], value.to_array(), [1.; 4]]);
        let id = ["Hips"].into_iter().collect();
        let mut clip = AnimationClip::default();
        clip.add_curve_to_target(id, AnimatableCurve::new(
            animated_field!(Transform::rotation), ConstantCurve::new(Interval::EVERYWHERE, Quat::IDENTITY),
        ));
        clip.add_curve_to_target(id, AnimatableCurve::new(
            animated_field!(Transform::translation), ConstantCurve::new(Interval::EVERYWHERE, Vec3::X),
        ));
        let mut fixes = SingleRotations::read(&file, &skeleton);
        fixes.apply(0, &mut clip);
        assert_eq!(clip.duration(), 1.);
        assert!(clip.sample_clamped(animated_field!(Transform::rotation), id, 0.).unwrap().abs_diff_eq(value, 1e-6));
        assert_eq!(clip.sample_clamped(animated_field!(Transform::translation), id, 0.), Some(Vec3::X));
        file.blob = None;
        assert!(SingleRotations::read(&file, &skeleton).0.is_empty());
    }

    #[test]
    fn loaded_step_keeps_the_left_rotation_until_the_exact_key() {
        let times = [0.01_f32, 0.05];
        let values = [Quat::IDENTITY, Quat::from_rotation_x(0.8)];
        let (file, skeleton) = source("STEP", &times, &values.map(|q| q.to_array()));
        let id = ["Hips"].into_iter().collect();
        let mut clip = AnimationClip::default();
        clip.add_curve_to_target(id, AnimatableCurve::new(
            animated_field!(Transform::rotation),
            SteppedKeyframeCurve::new(times.into_iter().zip(values)).unwrap(),
        ));
        SingleRotations::read(&file, &skeleton).apply(0, &mut clip);
        let sample = |time| clip.sample_clamped(animated_field!(Transform::rotation), id, time).unwrap();
        assert_eq!(clip.duration(), times[1]);
        assert_eq!(sample(times[1].next_down()), values[0]);
        assert!(sample(times[1]).abs_diff_eq(values[1], 1e-6));
    }
}
