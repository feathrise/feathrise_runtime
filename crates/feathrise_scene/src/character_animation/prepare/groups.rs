//! 状态组在后台展开成 Bevy 剪辑、骨骼遮罩和加法节点；帧内只写预编译取样权重。

use super::*;
use crate::character_animation::definition::{GroupBlend, GroupMask};

#[derive(Clone)]
pub(in super::super) struct Sample {
    /// 播放身份属于原状态；同一成员在不同组合中的节点共用自己的时间。
    pub source: (usize, usize),
    pub node: AnimationNodeIndex,
    pub duration: f32,
    pub looping: bool,
    pub weight: f32,
}

pub(super) fn assemble(
    graph: &mut AnimationGraph, compiled: &Compiled, rig: &Rig, masks: Option<(u64, u64)>,
    handles: &HashMap<ClipRef, (Handle<AnimationClip>, f32)>, states: &mut [Vec<Nodes>], durations: &mut [Vec<f32>],
) -> Result<(), String> {
    if compiled.authored.groups.is_empty() { return Ok(()); }
    let blend_root = super::blend_root(graph);
    // 权重成员仍进入原 Blend 根；加法成员在其外层相加。这样交叉淡化只调整叶权重，
    // 不逐帧修改共享图，也不会把组内相加错误地再归一化。
    let add_root = if compiled.authored.groups.iter().flat_map(|group| &group.members).any(|member| member.blend == GroupBlend::Add) {
        let old_root = graph.root;
        let root = graph.add_additive_blend(1., old_root);
        graph.remove_edge(old_root, root);
        graph.add_edge(root, old_root);
        graph.root = root;
        root
    } else { blend_root };
    for group in &compiled.authored.groups {
        let layer = compiled.source.layers.iter().position(|layer| layer.kind == group.layer).unwrap();
        let target = compiled.layers[layer].state_index(&group.id).unwrap();
        let members = group.members.iter().map(|member| {
            let state = compiled.authored.state(member.layer, &member.state).unwrap();
            Ok((member, state.clip.as_ref().and_then(|clip| handles.get(clip)), allowed(&member.mask, graph, rig, masks)?))
        }).collect::<Result<Vec<_>, String>>()?;
        // 按骨骼归一化组内权重，保证切换时每个有贡献的部位都使用目标自身的淡化权重。
        // 自定义范围的交集也在这里准备，运行时无需遍历骨架或重建动画图。
        let totals: Vec<f32> = (0..rig.bones.len()).map(|bone| members.iter()
            .filter(|(member, clip, allowed)| member.blend == GroupBlend::Blend && clip.is_some() && allowed[bone])
            .map(|(member, _, _)| member.weight).sum()).collect();
        for (member, clip, allowed) in members {
            let Some((clip, duration)) = clip else { continue; };
            if member.weight == 0. { continue; }
            let source_layer = compiled.source.layers.iter().position(|layer| layer.kind == member.layer).unwrap();
            let source = (source_layer, compiled.layers[source_layer].state_index(&member.state).unwrap());
            durations[layer][target] = durations[layer][target].max(*duration);
            let mut regions: Vec<(f32, Vec<bool>)> = Vec::new();
            for (bone, &enabled) in allowed.iter().enumerate().filter(|(_, enabled)| **enabled) {
                let weight = if member.blend == GroupBlend::Add { member.weight } else { member.weight / totals[bone] };
                if let Some((_, region)) = regions.iter_mut().find(|(current, _)| *current == weight) { region[bone] = enabled; }
                else { let mut region = vec![false; rig.bones.len()]; region[bone] = true; regions.push((weight, region)); }
            }
            for (weight, allowed) in regions {
                let mask = exclusion(graph, rig, &allowed)?;
                let parent = if member.blend == GroupBlend::Add { add_root } else { blend_root };
                let node = graph.add_clip_with_mask(clip.clone(), mask, 1., parent);
                states[layer][target].group.push(Sample { source, node, duration: *duration, looping: member.looping, weight });
            }
        }
    }
    Ok(())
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
