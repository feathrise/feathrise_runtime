//! 重定向接触绑定只缓存父链，姿势来自调用者本帧的局部工作区。求解由公共 rig 提供。
use super::{Skeleton, rotation_of};
use crate::{humanoid::Bindings, sockets};
use bevy::{math::Affine3A, prelude::*};

/// 三个语义关节可以写旋转。辅助骨和掌心挂点只参与本帧正向求值。
#[derive(Debug)]
pub struct Limb {
    pub joints: [usize; 3],
    pub tip: usize,
    path: Vec<usize>,
    slots: [usize; 3],
    orient_tip: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct ContactResult {
    pub before: Vec3,
    /// 限位后从同一帧重测的真实挂点，直接供后续副手使用。
    pub after: Mat4,
    pub residual: f32,
    pub clamped: bool,
    pub limited: bool,
}

impl Limb {
    /// 关节来自映射表。只有显式挂点缺失时才回退到该表选定的腕骨。
    pub fn bind(rig: &Skeleton, joints: [usize; 3], socket: Option<&str>) -> Result<Self, String> {
        if joints.iter().any(|&i| i >= rig.nodes().len()) {
            return Err("接触关节已失效".into());
        }
        let mut tip = joints[2];
        // 脚踝要保持地面朝向。手腕只在存在显式掌心时对齐握把，否则沿用旧角色的局部旋转。
        let mut orient_tip = socket.is_none();
        if let Some(name) = socket {
            let mut body = Bindings::default();
            for (i, joint) in rig.nodes().iter().enumerate() {
                if rig.member(i).scene0 && joint.name == name {
                    body.insert(i, name, None);
                }
            }
            if body.exact(name).is_some() {
                tip =
                    sockets::mount(name, &body).ok_or_else(|| format!("掌心挂点「{name}」重名"))?;
                orient_tip = true;
            }
        }
        let path = rig.ancestors(tip);
        let mut slots = [0; 3];
        for (slot, node) in slots.iter_mut().zip(joints) {
            *slot = path.iter().position(|&i| i == node).ok_or_else(|| {
                format!(
                    "「{}」不在末端「{}」的父链上",
                    rig.nodes()[node].name,
                    rig.nodes()[tip].name
                )
            })?;
        }
        if !(slots[0] < slots[1] && slots[1] < slots[2]) {
            return Err("接触链的三处关节顺序无效".into());
        }
        Ok(Self {
            joints,
            tip,
            path,
            slots,
            orient_tip,
        })
    }

    pub fn driven(&self) -> &[usize] {
        &self.joints[..if self.orient_tip { 3 } else { 2 }]
    }

    /// 按路径更新，包含上段的直系父骨。主手修正后可立即观察本帧武器，不依赖传播。
    fn frame(&self, local: &[Transform]) -> Result<(Mat4, [Mat4; 3], Mat4), String> {
        let mut parent = Mat4::IDENTITY;
        let mut bones = [Mat4::IDENTITY; 3];
        let mut world = Mat4::IDENTITY;
        for (slot, &index) in self.path.iter().enumerate() {
            if slot == self.slots[0] {
                parent = world;
            }
            world *= local.get(index).ok_or("接触姿势已换代")?.to_matrix();
            if let Some(i) = self.slots.iter().position(|&s| s == slot) {
                bones[i] = world;
            }
        }
        if !world.is_finite() {
            return Err("接触父链含无效变换".into());
        }
        Ok((parent, bones, world))
    }

    pub fn mount(&self, local: &[Transform]) -> Result<Mat4, String> {
        Ok(self.frame(local)?.2)
    }

    /// 由掌心朝向反算腕心。回执从限位后真实末端重测，越界时不拉长骨骼。
    pub fn solve(
        &self,
        local: &mut [Transform],
        goal: Transform,
        limit: impl Fn(usize, Quat) -> Quat,
    ) -> Result<ContactResult, String> {
        let (parent, bones, mount) = self.frame(local)?;
        let solution = crate::rig::solve_contact(
            parent,
            bones,
            self.orient_tip.then_some(mount),
            goal,
            self.joints.map(|i| local[i].rotation),
            |slot, rotation| limit(self.joints[slot], rotation),
        )?;
        for (&node, rotation) in self.driven().iter().zip(solution.rotations) {
            local[node].rotation = rotation;
        }
        let after = self.mount(local)?;
        Ok(ContactResult {
            before: mount.w_axis.truncate(),
            after,
            residual: after.w_axis.truncate().distance(goal.translation),
            clamped: solution.clamped,
            limited: solution.limited,
        })
    }
}

/// 武器静置布局只在绑定时读取一次。两握把的相对偏移不再乘一次身材比。
#[derive(Clone, Copy, Debug)]
pub struct Grip {
    secondary: Option<Mat4>,
}

impl Grip {
    pub fn read<'a>(scene0: impl IntoIterator<Item = (&'a str, Mat4)>) -> Result<Self, String> {
        let mut points = sockets::WeaponPoints::default();
        for (name, frame) in scene0 {
            points.record(name, frame);
        }
        let grip = points.checked_grip()?.ok_or("武器缺少 Socket_Grip")?;
        let inverse = sockets::inverse_grip(Affine3A::from_mat4(grip))?;
        let secondary = points
            .checked_off_hand()?
            .map(|off| inverse.to_matrix() * off);
        if let Some(frame) = secondary {
            rotation_of(frame)?;
        }
        Ok(Self { secondary })
    }

    pub fn off_hand(&self, actual_mount: Mat4) -> Result<Option<Transform>, String> {
        let Some(offset) = self.secondary else {
            return Ok(None);
        };
        let frame = actual_mount * offset;
        Ok(Some(
            Transform::from_translation(frame.w_axis.truncate()).with_rotation(rotation_of(frame)?),
        ))
    }
}
