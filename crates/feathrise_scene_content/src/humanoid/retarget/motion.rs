//! P11/P13 在原地旋转筛选前，按同一份解析结果读取来源和目标的实际父链。
use super::{Mapping, Skeleton};
use bevy::prelude::*;
use std::collections::HashMap;

#[derive(Clone, Debug)]
pub struct RootChain {
    pub root: usize,
    pub hips: usize,
    /// 从最外层根到 Hips，包含两端及所有包装和辅助节点。下标只属于这一侧文件。
    pub chain: Vec<usize>,
    pub rest_forward: Vec3,
    /// 左右两侧大腿与小腿总长的均值，已经计入包装根缩放。
    pub rest_leg_length: f32,
}

#[derive(Clone, Debug)]
pub struct MotionAxes {
    pub source: RootChain,
    pub target: RootChain,
    /// 来源模型空间到目标模型空间，只绕 glTF 的 Y 轴旋转。
    pub facing: Quat,
    /// 模型空间相对首帧的位移只乘一次该比值。
    pub scale_ratio: f32,
}

impl RootChain {
    pub(super) fn read(rig: &Skeleton, roles: &HashMap<&str, usize>, rest_forward: Vec3) -> Result<Self, String> {
        let position = |role: &str| rig.world()[roles[role]].w_axis.truncate();
        let mut rest_leg_length = 0.;
        for [thigh, knee, foot] in [
            ["LeftUpLeg", "LeftLeg", "LeftFoot"],
            ["RightUpLeg", "RightLeg", "RightFoot"],
        ] {
            let upper = position(thigh).distance(position(knee));
            let lower = position(knee).distance(position(foot));
            if upper <= 0. || lower <= 0. || !(upper + lower).is_finite() {
                return Err(format!("关节「{knee}」的静置腿长无效，无法按身材换算位移"));
            }
            rest_leg_length += (upper + lower) * 0.5;
        }
        let hips = roles["Hips"];
        let chain = rig.ancestors(hips);
        Ok(Self { root: chain[0], hips, chain, rest_forward, rest_leg_length })
    }

    /// 由调用方按同一个时钟提供原始局部 TRS，纯位移片段也能取样。
    pub fn model_at(&self, mut local: impl FnMut(usize) -> Transform) -> Result<Mat4, String> {
        let mut world = Mat4::IDENTITY;
        for &index in &self.chain {
            world *= local(index).to_matrix();
        }
        world.is_finite().then_some(world).ok_or_else(|| "根到髋的姿势含无效变换".into())
    }
}

impl MotionAxes {
    pub(super) fn new(source: RootChain, target: RootChain, facing: Quat) -> Result<Self, String> {
        let scale_ratio = target.rest_leg_length / source.rest_leg_length;
        if !scale_ratio.is_finite() || scale_ratio <= 0. {
            return Err("根运动的身材比例无效".into());
        }
        Ok(Self { source, target, facing, scale_ratio })
    }
}

impl Mapping {
    /// 取根运动时再报告腿长问题，旧上身动作不依赖腿长。
    pub fn motion_axes(&self) -> Result<&MotionAxes, String> {
        self.motion.as_ref().map_err(Clone::clone)
    }
}
