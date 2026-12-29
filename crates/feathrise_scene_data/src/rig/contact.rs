//! 共享重定向与游戏的三关节接触。输入为当帧完整矩阵，辅助父骨不接收旋转写入。
use crate::{humanoid::retarget::rotation_of, two_bone};
use bevy::prelude::*;

pub struct ContactSolution {
    pub rotations: [Quat; 3],
    pub clamped: bool,
    pub limited: bool,
}

/// 显式掌心挂点同时约束位置和朝向。旧模型仅跟随腕心位置，继续使用原腕部局部旋转。
pub fn solve_contact(
    parent: Mat4,
    bones: [Mat4; 3],
    mount: Option<Mat4>,
    goal: Transform,
    mut rotations: [Quat; 3],
    limit: impl Fn(usize, Quat) -> Quat,
) -> Result<ContactSolution, String> {
    if !goal.translation.is_finite() || rotations.iter().any(|q| !q.is_normalized()) {
        return Err("接触目标或关节旋转无效".into());
    }
    let (joint_goal, wrist) = if let Some(mount) = mount {
        if !goal.rotation.is_normalized() { return Err("接触目标朝向无效".into()); }
        let end = rotation_of(bones[2])?;
        let turn = (goal.rotation * rotation_of(mount)?.inverse()).normalize();
        let offset = mount.w_axis.truncate() - bones[2].w_axis.truncate();
        (goal.translation - turn * offset, Some(turn * end))
    } else {
        (goal.translation, None)
    };
    let solution = two_bone::solve_world(parent, bones, joint_goal, None)?;
    let mut limited = false;
    let original = rotations;
    let mut base = if wrist.is_some() { rotation_of(parent)? } else { Quat::IDENTITY };
    for i in 0..3 {
        let wanted = if i == 2 {
            let Some(end) = wrist else { break };
            (base.inverse() * end).normalize()
        } else {
            (original[i] * solution.delta[i]).normalize()
        };
        let projected = limit(i, wanted);
        if !projected.is_normalized() { return Err("手脚接触限位返回了无效旋转".into()); }
        rotations[i] = projected.normalize();
        limited |= rotations[i].dot(wanted).abs() < 1. - 1e-6;
        if i < 2 && wrist.is_some() {
            // 从采样矩阵剥离下一关节的局部旋转，留下只读辅助骨。按限位后的肘膝反算腕踝。
            let helper = rotation_of(bones[i])?.inverse() * rotation_of(bones[i + 1])?
                * original[i + 1].inverse();
            base = (base * rotations[i] * helper).normalize();
        }
    }
    Ok(ContactSolution { rotations, clamped: solution.clamped, limited })
}
