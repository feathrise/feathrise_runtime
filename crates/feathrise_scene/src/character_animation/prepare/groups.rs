//! 状态组在后台展开成 Bevy 剪辑、骨骼遮罩和加法节点；帧内只写预编译取样权重。

use super::*;
use crate::character_animation::definition::GroupMask;

#[derive(Clone)]
pub(in super::super) struct Sample {
    /// 播放身份属于原状态；同一成员在不同组合中的节点共用自己的时间。
    pub source: (usize, usize),
    pub node: AnimationNodeIndex,
    pub duration: f32,
    pub looping: bool,
    pub weight: f32,
}

pub(super) fn allowed(mask: &GroupMask, graph: &AnimationGraph, rig: &Rig, masks: Option<(u64, u64)>) -> Result<Vec<bool>, String> {
    match mask {
        GroupMask::FullBody => Ok(vec![true; rig.bones.len()]),
        GroupMask::UpperBody | GroupMask::LowerBody => {
            let (upper, lower) = masks.ok_or("状态组的局部范围需要指定可区分的脊柱根骨骼")?;
            let include = if *mask == GroupMask::UpperBody { upper } else { lower };
            Ok(rig.bones.iter().map(|(_, id)| graph.mask_groups.get(id).copied().unwrap_or_default() & include != 0).collect())
        }
        GroupMask::Custom { bones, descendants, invert } => {
            let roots = bones.iter().map(|bone| {
                let mut matches = rig.bones.iter().filter(|(path, _)| path.last() == Some(bone) || path.join("/") == *bone);
                let root = &matches.next().ok_or_else(|| format!("当前模型找不到组成员指定的骨骼：{bone}"))?.0;
                if matches.next().is_some() { return Err(format!("骨骼 {bone} 重名，请填写完整路径")); }
                Ok(root)
            }).collect::<Result<Vec<_>, String>>()?;
            Ok(rig.bones.iter().map(|(path, _)| roots.iter().any(|root| path == *root || (*descendants && path.starts_with(root))) != *invert).collect())
        }
    }
}

pub(super) fn exclusion(graph: &mut AnimationGraph, rig: &Rig, allowed: &[bool]) -> Result<u64, String> {
    if allowed.iter().all(|enabled| *enabled) { return Ok(0); }
    // 相同骨骼集合复用同一个位。64 位是 Bevy 遮罩格式的实际边界，并非作者操作门槛。
    let reserved = graph.mask_groups.values().copied().chain(graph.graph.node_weights().map(|node| node.mask)).fold(0, |all, mask| all | mask);
    for bit in 0..64 {
        let mask = 1_u64 << bit;
        if reserved & mask != 0 && rig.bones.iter().zip(allowed).all(|((_, id), allowed)|
            (graph.mask_groups.get(id).copied().unwrap_or_default() & mask != 0) != *allowed) { return Ok(mask); }
    }
    let bit = (0..64).find(|bit| reserved & (1_u64 << bit) == 0).ok_or("组内骨骼范围超出 Bevy 动画图可用的 64 个遮罩组")?;
    for ((_, id), enabled) in rig.bones.iter().zip(allowed) {
        if !enabled { graph.add_target_to_mask_group(*id, bit); }
    }
    Ok(1_u64 << bit)
}
