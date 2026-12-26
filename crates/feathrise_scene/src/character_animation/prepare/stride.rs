//! 从同一角色的原地循环估算双步距离。只在共享动画图的准备任务里取样，运行帧只读取结果。
use super::{Rig, rig::ControllerRigNode};
use bevy::animation::{AnimationTargetId, animated_field, animation_curves::EvaluatorId};
use bevy::{animation::AnimationEntityMut, gltf::GltfNode, math::Affine3A, prelude::*};
use feathrise_scene_content::humanoid::{joint_key, parse_extras};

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

/// 只接受同一骨架内唯一且按解剖顺序相连的腿链，允许两段关节之间存在静置辅助父节点。
fn leg_indices(rig: &Rig) -> Option<[usize; 7]> {
    let chain = resolve_humanoid_legs(|parent: Option<usize>, legacy| {
        let index = rig.roles.get(&joint_key(legacy)).copied().flatten()?;
        let path = &rig.bones[index].0;
        if let Some(parent) = parent {
            let ancestor = &rig.bones[parent].0;
            if path.len() <= ancestor.len() || !path.starts_with(ancestor) { return None; }
        }
        Some(index)
    })?;
    let (left, right) = (&rig.bones[chain[1]].0, &rig.bones[chain[4]].0);
    (!left.starts_with(right) && !right.starts_with(left)).then_some(chain)
}

/// 宿主只在绑定角色时解析一次，顺序与 resolve_humanoid_legs 相同。实体不会写入共享动画图。
pub fn resolve_humanoid_leg_entities(player: Entity, nodes: &Query<ControllerRigNode<'_>>) -> Option<[Entity; 7]> {
    let mut entities = Vec::new();
    let rig = Rig::capture_with(player, nodes, |entity| entities.push(entity))?;
    Some(leg_indices(&rig)?.map(|index| entities[index]))
}

pub(super) struct Legs {
    ids: [AnimationTargetId; 7],
    rest: [Transform; 7],
    /// 前置变换与关节本身的静置 TRS 必须分开，补缺轨时不能把辅助父节点的姿势再写一次。
    prefix: [Affine3A; 7],
    helpers: Vec<AnimationTargetId>,
}

impl Legs {
    pub(super) fn capture(rig: &Rig, gltf: &Gltf, nodes: &Assets<GltfNode>) -> Option<Self> {
        let chain = leg_indices(rig)?;
        let mut legs = Self {
            ids: chain.map(|index| rig.bones[index].1),
            rest: [Transform::IDENTITY; 7],
            prefix: [Affine3A::IDENTITY; 7],
            helpers: Vec::new(),
        };
        // 只沿同源文件的七条实际路径读取静置姿势，不按动作数重复遍历整个 glTF。
        // 无名包装根不在 named_nodes 中。Bevy 对它使用 GltfNode{原始下标}，回查后必须核对实际名称。
        let handle = gltf.named_nodes.get(rig.root.as_str()).or_else(|| {
            gltf.nodes.get(rig.root.strip_prefix("GltfNode")?.parse::<usize>().ok()?)
        })?;
        let root = nodes.get(handle).filter(|node| node.name == rig.root)?;
        for (i, index) in chain.into_iter().enumerate() {
            let path = &rig.bones[index].0;
            let parent = if i == 4 { 0 } else { i.saturating_sub(1) };
            let start = if i == 0 { 0 } else { rig.bones[chain[parent]].0.len() };
            let mut node = root;
            for (depth, name) in path.iter().enumerate() {
                if depth > 0 {
                    let mut matches = node.children.iter().filter_map(|child| nodes.get(child)).filter(|child| &child.name == name);
                    node = matches.next()?;
                    if matches.next().is_some() { return None; }
                }
                if depth >= start && depth + 1 < path.len() {
                    let id = path[..=depth].iter().map(String::as_str).collect();
                    if !legs.helpers.contains(&id) { legs.helpers.push(id); }
                    legs.prefix[i] *= node.transform.compute_affine();
                }
            }
            if let Some(raw) = &node.extras
                && let Some(role) = parse_extras(&raw.value).ok()?
                && role != joint_key(BONES[i]) { return None; }
            legs.rest[i] = node.transform;
            let local = legs.prefix[i] * node.transform.compute_affine();
            if !local.is_finite() || local.matrix3.determinant().abs() <= f32::MIN_POSITIVE { return None; }
        }
        Some(legs)
    }

    fn static_helpers(&self, clip: &AnimationClip) -> bool {
        self.helpers.iter().all(|id| !clip.curves().contains_key(id))
    }

    /// 腿长和位移必须在相同的模型空间求值，厘米制骨架的包装根通常带 0.01 缩放。
    fn joints(&self, pose: &[Transform; 7], thigh: usize) -> [Vec3; 3] {
        let mut parent = self.prefix[0] * pose[0].compute_affine();
        [thigh, thigh + 1, thigh + 2].map(|i| {
            parent *= self.prefix[i] * pose[i].compute_affine();
            parent.translation.into()
        })
    }

    /// 待机经常只记录上身。Bevy 不会把没有轨道的腿自动混回静置姿势。
    /// 只在图的私有副本上补足步态所用属性，绝不覆盖作者已写的旋转或位移。
    pub(super) fn fill_rest(&self, clip: &mut AnimationClip) -> bool {
        if !self.static_helpers(clip) { return false; }
        let mut added = false;
        for (i, &id) in self.ids.iter().enumerate() {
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
                        ConstantCurve::new(Interval::EVERYWHERE, self.rest[i].translation),
                    ),
                );
                added = true;
            }
            if missing(clip, "rotation") {
                clip.add_curve_to_target(
                    id,
                    AnimatableCurve::new(
                        animated_field!(Transform::rotation),
                        ConstantCurve::new(Interval::EVERYWHERE, self.rest[i].rotation),
                    ),
                );
                added = true;
            }
        }
        added
    }

    pub(super) fn measure(&self, clip: &AnimationClip) -> Option<f32> {
        // 中继节点有自己的轨道时静置前缀不再成立，保留时间播放。
        if !self.static_helpers(clip) { return None; }
        // 走、跑有不同的腾空区间。等相位采样实际 TRS，不能用片长或动作名猜步幅。
        let mut samples = [[Vec3::ZERO; 2]; 49];
        let mut pose = [Transform::IDENTITY; 7];
        let mut world = World::new();
        let target = world.spawn(Transform::IDENTITY).id();
        let mut query = world.query::<AnimationEntityMut>();
        let mut channels = Vec::new();
        for (i, id) in self.ids.iter().enumerate() {
            if let Some(curves) = clip.curves().get(id) {
                for curve in curves {
                    channels.push((i, &curve.0, curve.0.create_evaluator()));
                }
            }
        }
        let step = clip.duration() / (samples.len() - 1) as f32;
        for (frame, feet) in samples.iter_mut().enumerate() {
            pose.copy_from_slice(&self.rest);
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
                *foot = self.joints(&pose, thigh)[2];
                if !foot.is_finite() { return None; }
            }
        }
        let legs = [1, 4].map(|thigh| self.joints(&self.rest, thigh));
        let length = legs.map(|[hip, knee, foot]| hip.distance(knee) + knee.distance(foot));
        // 与编辑器原地步态使用同一左右方向约定。包装根转向后，不能再只读取世界 Z 分量。
        let front = (legs[0][0] - legs[1][0]).cross(Vec3::Y).try_normalize().unwrap_or(Vec3::Z);
        cycle_distance(&samples, length, front)
    }
}

fn cycle_distance(samples: &[[Vec3; 2]], lengths: [f32; 2], front: Vec3) -> Option<f32> {
    // 支撑时足踝相对身体后移，速度乘以周期即实际双步距离。中位数剔除触地/离地转折。
    let mut strides = [0.; 2];
    for (side, leg) in lengths.into_iter().enumerate() {
        if !leg.is_finite() || leg <= 0. { return None; }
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
                (planted(a) && planted(b)).then_some((a - b).dot(front) * (samples.len() - 1) as f32)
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
        let legs = Legs { ids: targets, rest: [Transform::IDENTITY; 7], prefix: [Affine3A::IDENTITY; 7], helpers: vec![] };
        assert!(legs.fill_rest(&mut clip));
        assert!(!legs.fill_rest(&mut clip));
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
        assert!((cycle_distance(&samples, [0.9; 2], Vec3::Z).unwrap() - 1.6).abs() < 1e-5);
        for feet in &mut samples {
            feet[1].z *= 0.45;
        }
        assert_eq!(cycle_distance(&samples, [0.9; 2], Vec3::Z), None);
        assert_eq!(cycle_distance(&[[Vec3::ZERO; 2]; 17], [0.9; 2], Vec3::Z), None);
    }
}
