//! 编辑器手柄、锁脚、步态和运行时副手持握共用的两节骨链求解。
use bevy::prelude::*;

/// 两节 IK 的局部姿态快照。骨序为上段、中间关节、末端，parent 是上段父空间。
#[derive(Clone, Copy, Debug)]
pub struct PoseChain {
    pub nodes: [usize; 3],
    pub local: [Transform; 3],
    pub parent: Mat4,
}

impl PoseChain {
    pub fn validate(&self) -> Result<(), String> {
        let Self { local, parent, .. } = self;
        if !parent.is_finite() || parent.determinant() == 0. || !parent.inverse().is_finite() {
            return Err("IK 父空间不可逆".into());
        }
        let scale = local[0].scale;
        if scale.min_element() <= 0. || !scale.abs_diff_eq(Vec3::splat(scale.x), scale.x * 1e-5) {
            return Err("两节 IK 要求上段骨骼采用正的均匀缩放".into());
        }
        if (scale * local[1].translation).try_normalize().is_none()
            || (local[1].scale * local[2].translation).try_normalize().is_none()
        {
            return Err("IK 链包含零长度骨骼，请选择另一末端".into());
        }
        Ok(())
    }
}

/// 锁脚逐帧可能只修正很小的角度，保留叉积中的角度，避免点积舍入到 1 时直接丢掉微调。
pub fn align(from: Vec3, to: Vec3) -> Quat {
    let cross = from.cross(to);
    if let Some(axis) = cross.try_normalize() {
        Quat::from_axis_angle(axis, cross.length().atan2(from.dot(to)))
    } else {
        Quat::from_rotation_arc(from, to)
    }
}

/// 在可达的两个球面交圈上取弯曲点，双骨和多节骨链共用同一余弦定理。
pub fn bend_point(axis: Vec3, pole: Vec3, distance: f32, a: f32, b: f32) -> Vec3 {
    let along = ((a - b) * (a + b) / distance + distance) * 0.5;
    let height = (a * a - along * along).max(0.).sqrt();
    axis * along + pole * height
}

/// 余弦定理求肘或膝的位置。沿用当前弯曲平面，伸直时取骨骼局部 Z 轴在目标法平面的投影。
/// 超出可达球壳时拖动停在边界，锁脚则明确拒绝整段，不能通过拉长骨骼掩盖打滑。
pub fn solve(chain: PoseChain, goal: Vec3) -> Result<([Transform; 2], bool), String> {
    solve_with_pole(chain, goal, None)
}

/// 三个实际节点的局部旋转右乘量。末端抵消父链转动，保留采样时的世界朝向。
#[derive(Clone, Copy, Debug)]
pub struct WorldSolution {
    pub delta: [Quat; 3],
    /// 末端实际移动的世界距离向量，超出可达范围时不冒充目标位置。
    pub offset: Vec3,
    pub clamped: bool,
}

/// 锁脚与运行时地面跟随共用。parent 是上段直系父空间，chain 为上段、中段、末端的世界矩阵。
/// 先折叠关节间的静置辅助节点，再将结果按原局部轴写回，辅助节点本身无需改动。
pub fn solve_world(
    mut parent: Mat4,
    mut chain: [Mat4; 3],
    goal: Vec3,
    pole: Option<Vec3>,
) -> Result<WorldSolution, String> {
    // 在上段父节点附近运算，避免远离世界原点时先做大数缩放、再相减。
    let origin = parent.w_axis.truncate();
    parent.w_axis = Vec4::W;
    let mut base = parent;
    let mut local = [Transform::IDENTITY; 3];
    for (joint, pose) in chain.iter_mut().zip(&mut local) {
        joint.w_axis -= origin.extend(0.);
        if !base.is_finite() || base.determinant() == 0. {
            return Err("IK 父空间不可逆".into());
        }
        let relative = base.inverse() * *joint;
        if !relative.is_finite() || relative.determinant() <= 0. {
            return Err("IK 关节需要有效的正缩放".into());
        }
        *pose = Transform::from_matrix(relative);
        pose.rotation = pose.rotation.normalize();
        if !relative.abs_diff_eq(pose.to_matrix(), pose.scale.max_element() * 1e-5) {
            return Err("IK 关节间的辅助变换含剪切".into());
        }
        base = *joint;
    }
    let ([a, b], clamped) = solve_with_pole(
        PoseChain { nodes: [0, 1, 2], local, parent }, goal - origin, pole,
    )?;
    let [upper, middle, end] = local;
    let delta = [
        upper.rotation.inverse() * a.rotation,
        middle.rotation.inverse() * b.rotation,
        (a.rotation * b.rotation * end.rotation).inverse()
            * (upper.rotation * middle.rotation * end.rotation),
    ].map(Quat::normalize);
    let reached = a.transform_point(b.transform_point(end.translation));
    let offset = parent.transform_point3(reached) - chain[2].w_axis.truncate();
    Ok(WorldSolution { delta, offset, clamped })
}

/// 由静置姿势生成步态时膝盖可能完全伸直，显式使用角色前方确定弯曲平面。
pub fn solve_with_pole(
    chain: PoseChain,
    goal: Vec3,
    pole: Option<Vec3>,
) -> Result<([Transform; 2], bool), String> {
    chain.validate()?;
    let [mut upper, mut middle, end] = chain.local;
    let first = upper.rotation * (upper.scale * middle.translation);
    let lower = middle.rotation * (middle.scale * end.translation);
    let second = upper.rotation * (upper.scale * lower);
    let (a, b) = (first.length(), second.length());
    let target = chain.parent.inverse().transform_point3(goal) - upper.translation;
    let wanted = target.length();
    if !wanted.is_finite() || !(a + b).is_finite() {
        return Err("IK 目标超出浮点范围".into());
    }
    let distance = wanted.clamp((a - b).abs(), a + b);
    let clamped = (wanted - distance).abs() > (a + b) * 1e-5;
    let old_axis = (first + second).try_normalize().unwrap_or_else(|| first.normalize());
    let axis = target.try_normalize().unwrap_or(old_axis);
    let knee = if distance == 0. {
        first
    } else {
        let bend = first.reject_from_normalized(old_axis);
        let pole = if let Some(direction) = pole {
            chain
                .parent
                .inverse()
                .transform_vector3(direction)
                .reject_from_normalized(axis)
                .try_normalize()
                .ok_or("膝盖方向与腿轴重合，请调整步幅或抬脚高度")?
        } else if bend.length_squared() > a * a * 1e-10 {
            align(old_axis, axis) * bend.normalize()
        } else {
            (upper.rotation * Vec3::Z)
                .reject_from_normalized(axis)
                .try_normalize()
                .unwrap_or_else(|| axis.any_orthonormal_vector())
        };
        bend_point(axis, pole, distance, a, b)
    };
    upper.rotation = (align(first.normalize(), knee.normalize()) * upper.rotation).normalize();
    let desired_lower = upper.rotation.inverse() * (axis * distance - knee);
    middle.rotation = (align(lower.normalize(), desired_lower.normalize()) * middle.rotation).normalize();
    if !upper.rotation.is_finite() || !middle.rotation.is_finite() {
        return Err("IK 未求得有效姿势".into());
    }
    Ok(([upper, middle], clamped))
}

#[cfg(test)]
mod world_tests {
    use super::*;

    #[test]
    fn local_deltas_reach_the_goal_through_scaled_helpers_and_preserve_end_orientation() {
        let parent = Mat4::from_scale_rotation_translation(
            Vec3::new(1.3, 0.9, 1.5), Quat::from_rotation_y(0.7), Vec3::new(3., 5., -8.),
        );
        let spacer = Mat4::from_scale_rotation_translation(
            Vec3::splat(0.01), Quat::from_rotation_y(0.45), Vec3::ZERO,
        );
        let mut bones = [
            Transform::from_xyz(0.1, 1., 0.).with_rotation(Quat::from_rotation_y(-0.35)),
            Transform::from_xyz(0., -50., 0.).with_rotation(Quat::from_rotation_x(0.2)),
            Transform::from_xyz(0., -50., 0.).with_rotation(Quat::from_rotation_z(0.3)),
        ];
        let sample = |local: [Transform; 3]| {
            let upper = parent * local[0].to_matrix();
            let middle = upper * spacer * local[1].to_matrix();
            [upper, middle, middle * local[2].to_matrix()]
        };
        let before = sample(bones);
        let target = parent.transform_point3(Vec3::new(0.2, 0.2, 0.1));
        let pose = solve_world(parent, before, target, None).unwrap();
        assert!(!pose.clamped);
        for (local, rotation) in bones.iter_mut().zip(pose.delta) {
            local.rotation *= rotation;
        }
        let after = sample(bones);
        let foot = after[2].w_axis.truncate();
        assert!(foot.abs_diff_eq(target, 1e-5));
        assert!(pose.offset.abs_diff_eq(foot - before[2].w_axis.truncate(), 1e-5));
        for axis in [Vec3::X, Vec3::Y, Vec3::Z] {
            assert!(after[2].transform_vector3(axis)
                .abs_diff_eq(before[2].transform_vector3(axis), 1e-6));
        }
    }

    #[test]
    fn unreachable_world_solution_reports_only_actual_offset_and_rejects_singular_frames() {
        let chain = [Mat4::IDENTITY, Mat4::from_translation(-Vec3::Y), Mat4::from_translation(-2. * Vec3::Y)];
        let result = solve_world(Mat4::IDENTITY, chain, -4. * Vec3::Y, None).unwrap();
        assert!(result.clamped);
        assert!(result.offset.abs_diff_eq(Vec3::ZERO, 1e-6));
        assert!(solve_world(Mat4::ZERO, chain, Vec3::ZERO, None).is_err());
    }
}
