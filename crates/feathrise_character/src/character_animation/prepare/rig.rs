//! 角色控制器和宿主技能图共享同一套实际目标、手动部位与上下身分区。

use std::collections::BTreeMap;

use bevy::{animation::{AnimatedBy, AnimationTargetId}, prelude::*};
use feathrise_scene_content::humanoid::{Bindings, JointRole, joint_key};

/// 只沿当前播放器的子树捕获，排除嵌套模型。宿主可用同一查询解析足底和技能遮罩。
pub type ControllerRigNode<'a> = (
    Option<&'a Name>,
    Option<&'a AnimationTargetId>,
    Option<&'a AnimatedBy>,
    Option<&'a Children>,
    Option<&'a JointRole>,
);

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(in super::super) struct Rig {
    pub(super) root: String,
    pub(super) bones: Vec<(Vec<String>, AnimationTargetId)>,
    /// 角色指派也参与共享图身份。实例实体不入缓存，重名或重复指派保留歧义。
    pub(super) roles: BTreeMap<String, Option<usize>>,
}

impl Rig {
    pub(in super::super) fn capture(player: Entity, nodes: &Query<ControllerRigNode<'_>>) -> Option<Self> {
        Self::capture_with(player, nodes, |_| {})
    }

    pub(super) fn capture_with(player: Entity, nodes: &Query<ControllerRigNode<'_>>, mut retain: impl FnMut(Entity)) -> Option<Self> {
        let root = nodes.get(player).ok()?.0?.as_str().to_owned();
        let mut targets = Vec::new();
        let mut stack = vec![(player, Vec::new())];
        while let Some((entity, mut path)) = stack.pop() {
            let Ok((name, target, animated_by, children, role)) = nodes.get(entity) else { continue; };
            if animated_by.is_some_and(|owner| owner.0 != player) { continue; }
            if let Some(name) = name {
                path.push(name.as_str().to_owned());
                if let Some(target) = target {
                    targets.push((path.clone(), *target, entity, role));
                }
            }
            if let Some(children) = children {
                stack.extend(children.iter().map(|child| (child, path.clone())));
            }
        }
        if targets.is_empty() { return None; }
        // 实例节点创建顺序可能不同，先固定真实路径顺序再记录部位下标。
        targets.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        let mut bindings = Bindings::default();
        let bones = targets.into_iter().enumerate().map(|(index, (path, id, entity, role))| {
            bindings.insert(index, path.last().unwrap(), role.map(|r| r.0.as_str()));
            retain(entity);
            (path, id)
        }).collect();
        Some(Self { root, bones, roles: bindings.into_roles().into_iter().collect() })
    }

    /// 显式路径和原骨名保留精确选择；其他模型缺少同名骨时才按部位匹配。
    pub(super) fn mask_root(&self, explicit: Option<&str>) -> Result<Option<&Vec<String>>, String> {
        if let Some(name) = explicit {
            let mut matches = self.bones.iter().filter(|(path, _)| path.last().is_some_and(|n| n == name) || path.join("/") == name);
            if let Some((root, _)) = matches.next() {
                if matches.next().is_some() { return Err(format!("骨骼 {name} 重名，请填写完整路径")); }
                return Ok(Some(root));
            }
        }
        let key = explicit.map_or_else(|| "Spine".into(), joint_key);
        match self.roles.get(&key) {
            Some(Some(index)) => Ok(Some(&self.bones[*index].0)),
            Some(None) => Err(format!("骨骼部位 {key} 不唯一，请指定完整骨骼路径或手动指定部位")),
            None if explicit.is_some() => Err(format!("当前角色找不到遮罩根骨骼 {}", explicit.unwrap())),
            None => Ok(None),
        }
    }

    fn upper_body(&self, explicit: Option<&str>) -> Result<Option<&Vec<String>>, String> {
        let root = self.mask_root(explicit)?;
        Ok(root.filter(|root| self.bones.iter().any(|(path, _)| !path.starts_with(root))))
    }

    fn assign(&self, graph: &mut AnimationGraph, root: &[String], upper: u32, lower: u32) {
        for (path, target) in &self.bones {
            graph.add_target_to_mask_group(*target, if path.starts_with(root) { upper } else { lower });
        }
    }
}

/// 在宿主预留的组号上按脊柱子树分区。无可用上下身返回 false，不写入半套遮罩。
pub fn assign_humanoid_masks(graph: &mut AnimationGraph, player: Entity, nodes: &Query<ControllerRigNode<'_>>,
    upper: u32, lower: u32) -> Result<bool, String> {
    if upper == lower || upper >= u64::BITS || lower >= u64::BITS {
        return Err("上下身需要两个不同的有效动画遮罩组".into());
    }
    let Some(rig) = Rig::capture(player, nodes) else { return Ok(false); };
    let Some(root) = rig.upper_body(None)? else { return Ok(false); };
    rig.assign(graph, root, upper, lower);
    Ok(true)
}

pub(super) fn install_masks(graph: &mut AnimationGraph, rig: &Rig, explicit: Option<&str>) -> Result<Option<(u64, u64)>, String> {
    let Some(root) = rig.upper_body(explicit)? else { return Ok(None); };
    // 旧 RPG 动画图可以作为基图。新组只使用空闲位，保证现有技能和演出节点索引与遮罩有效。
    let reserved = graph.mask_groups.values().copied().chain(graph.graph.node_weights().map(|node| node.mask))
        .fold(0_u64, |union, mask| union | mask);
    let mut free = (0..u64::BITS).rev().filter(|index| reserved & (1_u64 << index) == 0);
    let upper = free.next().ok_or("动画图缺少可分配的骨骼组")?;
    let lower = free.next().ok_or("动画图缺少可分配的骨骼组")?;
    rig.assign(graph, root, upper, lower);
    Ok(Some((1_u64 << upper, 1_u64 << lower)))
}
