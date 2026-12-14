//! 从同一角色的原地循环估算双步距离。只在共享动画图的准备任务里取样，运行帧只读取结果。
use super::Rig;
use bevy::animation::{AnimationTargetId, animated_field, animation_curves::EvaluatorId};
use bevy::{animation::AnimationEntityMut, gltf::GltfNode, prelude::*};

const BONES: [&str; 7] = [
    "mixamorig:Hips",
    "mixamorig:LeftUpLeg",
    "mixamorig:LeftLeg",
    "mixamorig:LeftFoot",
    "mixamorig:RightUpLeg",
    "mixamorig:RightLeg",
    "mixamorig:RightFoot",
];

/// 用同一组父子关系定位 GLB 静置骨架和播放器实例，顺序为髋、左大腿/小腿/脚、右大腿/小腿/脚。
pub fn resolve_humanoid_legs<T: Copy>(
    mut child: impl FnMut(Option<T>, &str) -> Option<T>,
) -> Option<[T; 7]> {
    let hips = child(None, BONES[0])?;
    let mut bones = [hips; 7];
    for i in 1..BONES.len() {
        let parent = if i == 4 { hips } else { bones[i - 1] };
        bones[i] = child(Some(parent), BONES[i])?;
    }
    Some(bones)
}

pub(super) struct Legs([Transform; 7]);

pub(super) fn targets(rig: &Rig) -> Option<[AnimationTargetId; 7]> {
    let mut ids = [rig.bones.first()?.1; 7];
    for (id, name) in ids.iter_mut().zip(BONES) {
        *id = rig
            .bones
            .iter()
            .find(|(path, _)| path.last().is_some_and(|n| n == name))?
            .1;
    }
    Some(ids)
}

impl Legs {
    pub(super) fn capture(gltf: &Gltf, nodes: &Assets<GltfNode>) -> Option<Self> {
        let chain = resolve_humanoid_legs(|parent: Option<&Handle<GltfNode>>, name| {
            let child = gltf.named_nodes.get(name)?;
            if let Some(parent) = parent
                && !nodes.get(parent)?.children.contains(child)
            {
                return None;
            }
            Some(child)
        })?;
        let mut rest = [Transform::IDENTITY; 7];
        for (local, node) in rest.iter_mut().zip(chain) {
            *local = nodes.get(node)?.transform;
        }
        Some(Self(rest))
    }

    /// 待机经常只记录上身。Bevy 不会把没有轨道的腿自动混回静置姿势。
    /// 只在图的私有副本上补足步态所用属性，绝不覆盖作者已写的旋转或位移。
    pub(super) fn fill_rest(
        &self,
        clip: &mut AnimationClip,
        targets: &[AnimationTargetId; 7],
    ) -> bool {
        let mut added = false;
        for (i, &id) in targets.iter().enumerate() {
            let missing = |clip: &AnimationClip, name| {
                let field_id = crate::animation_retarget::transform_field_id(name);
                !clip.curves().get(&id).is_some_and(|curves|curves.iter().any(|c|
                    matches!(c.0.evaluator_id(),EvaluatorId::ComponentField(field) if **field==field_id)))
            };
            if i == 0 && missing(clip, "translation") {
                clip.add_curve_to_target(
                    id,
                    AnimatableCurve::new(
                        animated_field!(Transform::translation),
                        ConstantCurve::new(Interval::EVERYWHERE, self.0[i].translation),
                    ),
                );
                added = true;
            }
            if missing(clip, "rotation") {
                clip.add_curve_to_target(
                    id,
                    AnimatableCurve::new(
                        animated_field!(Transform::rotation),
                        ConstantCurve::new(Interval::EVERYWHERE, self.0[i].rotation),
                    ),
                );
                added = true;
            }
        }
        added
    }

    pub(super) fn measure(
        &self,
        clip: &AnimationClip,
        targets: &[AnimationTargetId; 7],
    ) -> Option<f32> {
        // 走、跑有不同的腾空区间。等相位采样实际 TRS，不能用片长或动作名猜步幅。
        let mut samples = [[Vec3::ZERO; 2]; 49];
        let mut pose = [Transform::IDENTITY; 7];
        let mut world = World::new();
        let target = world.spawn(Transform::IDENTITY).id();
        let mut query = world.query::<AnimationEntityMut>();
        let mut channels = Vec::new();
        for (i, id) in targets.iter().enumerate() {
            if let Some(curves) = clip.curves().get(id) {
                for curve in curves {
                    channels.push((i, &curve.0, curve.0.create_evaluator()));
                }
            }
        }
        let step = clip.duration() / (samples.len() - 1) as f32;
        for (frame, feet) in samples.iter_mut().enumerate() {
            pose.copy_from_slice(&self.0);
            // 使用 Bevy 自己的曲线取样与属性写入，隔离在任务私有的单实体世界。
            for (index, curve, evaluator) in &mut channels {
                *world.get_mut::<Transform>(target)? = pose[*index];
                curve
                    .apply(
                        &mut **evaluator,
                        frame as f32 * step,
                        1.,
                        AnimationNodeIndex::new(0),
                    )
                    .ok()?;
                evaluator
                    .commit(query.get_mut(&mut world, target).ok()?)
                    .ok()?;
                pose[*index] = *world.get::<Transform>(target)?;
            }
            for (foot, thigh) in feet.iter_mut().zip([1, 4]) {
                *foot = (pose[0] * pose[thigh] * pose[thigh + 1] * pose[thigh + 2]).translation;
            }
        }
        let length = self.0[2].translation.length() + self.0[3].translation.length();
        cycle_distance(&samples, length)
    }
}

fn cycle_distance(samples: &[[Vec3; 2]], leg: f32) -> Option<f32> {
    // 支撑时足踝相对身体后移，速度乘以周期即实际双步距离。中位数剔除触地/离地转折。
    let mut strides = [0.; 2];
    for side in 0..2 {
        let floor = samples.iter().map(|pair| pair[side].y).reduce(f32::min)?;
        let planted = |p: Vec3| p.y <= floor + leg * 0.01;
        if !samples
            .iter()
            .any(|pair| pair[side].y > floor + leg * 0.03 && planted(pair[1 - side]))
        {
            return None; // 待机、同起同落与没有明确摆动的动作保留原速。
        }
        let mut speeds: Vec<_> = samples
            .windows(2)
            .filter_map(|pair| {
                let (a, b) = (pair[0][side], pair[1][side]);
                (planted(a) && planted(b)).then_some((a.z - b.z) * (samples.len() - 1) as f32)
            })
            .collect();
        speeds.sort_unstable_by(f32::total_cmp);
        let distance = *speeds.get(speeds.len() / 2)?;
        if !distance.is_finite() || distance <= leg * 0.05 {
            return None;
        }
        strides[side] = distance;
    }
    let mean = (strides[0] + strides[1]) * 0.5;
    ((strides[0] - strides[1]).abs() < 0.2 * mean).then_some(mean)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_legs_blend_back_to_rest_without_replacing_owned_keys() {
        let targets = BONES.map(|name| AnimationTargetId::from_name(&Name::new(name)));
        let mut clip = AnimationClip::default();
        clip.add_curve_to_target(
            targets[1],
            AnimatableCurve::new(
                animated_field!(Transform::rotation),
                ConstantCurve::new(Interval::new(0., 2.8).unwrap(), Quat::from_rotation_x(0.5)),
            ),
        );
        let legs = Legs([Transform::IDENTITY; 7]);
        assert!(legs.fill_rest(&mut clip, &targets));
        assert!(!legs.fill_rest(&mut clip, &targets));
        assert_eq!(clip.duration(), 2.8);
        assert_eq!(clip.curves()[&targets[0]].len(), 2);
        assert_eq!(clip.curves()[&targets[1]].len(), 1);
        assert_eq!(clip.curves().len(), 7);
    }

    #[test]
    fn stance_speed_recovers_the_two_step_distance_and_rejects_one_sided_motion() {
        let mut samples = [[Vec3::ZERO; 2]; 17];
        for (i, feet) in samples.iter_mut().enumerate() {
            for (side, foot) in feet.iter_mut().enumerate() {
                let phase = ((i + side * 8) % 16) as f32 / 16.;
                *foot = if phase <= 0.5 {
                    Vec3::Z * (0.4 - phase * 1.6)
                } else {
                    Vec3::new(0., 0.12, (phase - 0.75) * 1.6)
                };
            }
        }
        assert!((cycle_distance(&samples, 0.9).unwrap() - 1.6).abs() < 1e-5);
        for feet in &mut samples {
            feet[1].z *= 0.45;
        }
        assert_eq!(cycle_distance(&samples, 0.9), None);
        assert_eq!(cycle_distance(&[[Vec3::ZERO; 2]; 17], 0.9), None);
    }
}
