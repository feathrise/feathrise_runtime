//! 角色控制器和宿主技能图共享同一套实际目标、手动部位与上下身分区。

use std::collections::{BTreeMap, HashSet};

use bevy::{animation::{AnimatedBy, AnimationTargetId}, prelude::*};
use feathrise_scene_content::{gltf_source::EmbeddedNodeIndex, humanoid::{Bindings, JointRole, joint_key}};
use crate::animation_retarget::{InvalidSkeleton, Skeleton};

/// 只沿当前播放器的子树捕获，排除嵌套模型。宿主可用同一查询解析足底和技能遮罩。
pub type ControllerRigNode<'a> = (
    Option<&'a Name>,
    Option<&'a AnimationTargetId>,
    Option<&'a AnimatedBy>,
    Option<&'a Children>,
    Option<&'a JointRole>,
    Option<&'a Skeleton>,
    Option<&'a InvalidSkeleton>,
    Has<EmbeddedNodeIndex>,
);

/// 角色控制器可借用 ECS，分帧冻结的作者预览可借用任务快照。两者都从真实播放器开始取路径。
pub struct ControllerNodeView<'a> {
    pub name: Option<&'a str>,
    pub target: Option<AnimationTargetId>,
    pub owner: Option<Entity>,
    pub children: &'a [Entity],
    pub role: Option<&'a str>,
    pub skeleton: Option<&'a Skeleton>,
}

/// 共享图只依赖真实目标路径、角色指派和不可变骨架。静置与映射换代必须使旧候选失效。
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Rig {
    pub(super) skeleton: Option<Skeleton>,
    // 两份文件内容一致仍有同源与跨文件之分。快照强引用和标识同存，保证缓存生存期内地址有效。
    pub(super) asset_token: Option<usize>,
    pub(super) root: String,
    pub(super) bones: Vec<(Vec<String>, AnimationTargetId)>,
    /// 角色指派也参与共享图身份。实例实体不入缓存，重名或重复指派保留歧义。
    pub(super) roles: BTreeMap<String, Option<usize>>,
}

impl Rig {
    /// 程序化播放器可以没有来源，GLB 则必须保留加载时的静置快照和具体失败原因。
    pub(in super::super) fn snapshot<'a>(
        player: Entity,
        nodes: &'a Query<ControllerRigNode<'_>, impl bevy::ecs::query::QueryFilter>,
    ) -> Result<Option<&'a Skeleton>, &'a str> {
        let (.., skeleton, invalid, embedded) = nodes.get(player).map_err(|_| "动画播放器已离开当前世界")?;
        if let Some(error) = invalid { return Err(&error.0); }
        if embedded && skeleton.is_none() { return Err("角色 GLB 缺少已加载的静置骨架"); }
        Ok(skeleton)
    }

    pub fn try_capture(player: Entity, nodes: &Query<ControllerRigNode<'_>>) -> Result<Option<Self>, String> {
        Self::snapshot(player, nodes)?;
        Ok(Self::capture_with(player, nodes, |_| {}))
    }

    pub fn capture(player: Entity, nodes: &Query<ControllerRigNode<'_>>) -> Option<Self> {
        Self::try_capture(player, nodes).ok().flatten()
    }

    pub fn targets(&self) -> &[(Vec<String>, AnimationTargetId)] { &self.bones }

    pub fn skeleton(&self) -> Option<&Skeleton> { self.skeleton.as_ref() }

    pub(in super::super) fn matches_snapshot(&self, other: Option<&Skeleton>) -> bool {
        self.asset_token == other.map(Skeleton::asset_token)
    }

    pub fn from_nodes<'a>(player: Entity, lookup: impl Fn(Entity) -> Option<ControllerNodeView<'a>>) -> Option<Self> {
        Self::collect(player, lookup, |_| {})
    }

    pub(super) fn capture_with(player: Entity, nodes: &Query<ControllerRigNode<'_>>, retain: impl FnMut(Entity)) -> Option<Self> {
        Self::collect(player, |entity| {
            let (name, target, owner, children, role, skeleton, ..) = nodes.get(entity).ok()?;
            Some(ControllerNodeView {
                name: name.map(Name::as_str),
                target: target.copied(),
                owner: owner.map(|owner| owner.0),
                children: children.map_or(&[], |children| &children[..]),
                role: role.map(|role| role.0.as_str()),
                skeleton,
            })
        }, retain)
    }

    fn collect<'a>(player: Entity, lookup: impl Fn(Entity) -> Option<ControllerNodeView<'a>>,
        mut retain: impl FnMut(Entity)) -> Option<Self> {
        let first = lookup(player)?;
        let root = first.name?.to_owned();
        let skeleton = first.skeleton.cloned();
        let mut targets = Vec::new();
        // 每个目标只复制一次完整路径，遍历深层辅助链时共用同一条工作路径。
        let mut path = Vec::new();
        let mut stack = vec![(player, 0)];
        let mut visited = HashSet::new();
        while let Some((entity, depth)) = stack.pop() {
            // 分帧冻结期间换父可能使不同帧的父子表成环。整份候选作废，不能重复绑定。
            if !visited.insert(entity) { return None; }
            path.truncate(depth);
            let Some(node) = lookup(entity) else { continue; };
            if node.owner.is_some_and(|owner| owner != player) { continue; }
            if let Some(name) = node.name {
                path.push(name.to_owned());
                if let Some(target) = node.target {
                    targets.push((path.clone(), target, entity, node.role));
                }
            }
            stack.extend(node.children.iter().rev().map(|&child| (child, path.len())));
        }
        if targets.is_empty() { return None; }
        // 实例节点创建顺序可能不同，先固定真实路径顺序再记录部位下标。
        targets.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        let mut bindings = Bindings::default();
        let bones = targets.into_iter().enumerate().map(|(index, (path, id, entity, role))| {
            bindings.insert(index, path.last().unwrap(), role);
            retain(entity);
            (path, id)
        }).collect();
        let asset_token = skeleton.as_ref().map(Skeleton::asset_token);
        Some(Self { root, bones, skeleton, asset_token, roles: bindings.into_roles().into_iter().collect() })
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

    /// 已冻结的图准备任务直接使用自己的实际目标，避免回到主线程重扫角色。
    pub fn assign_humanoid_masks(&self, graph: &mut AnimationGraph, upper: u32, lower: u32) -> Result<bool, String> {
        split_masks(graph, Some(self), upper, lower)
    }
}

/// 在宿主预留的组号上按脊柱子树分区。无可用上下身返回 false，不写入半套遮罩。
pub fn assign_humanoid_masks(graph: &mut AnimationGraph, player: Entity, nodes: &Query<ControllerRigNode<'_>>,
    upper: u32, lower: u32) -> Result<bool, String> {
    split_masks(graph, Rig::try_capture(player, nodes)?.as_ref(), upper, lower)
}

fn split_masks(graph: &mut AnimationGraph, rig: Option<&Rig>, upper: u32, lower: u32) -> Result<bool, String> {
    if upper == lower || upper >= u64::BITS || lower >= u64::BITS {
        return Err("上下身需要两个不同的有效动画遮罩组".into());
    }
    let Some(rig) = rig else { return Ok(false); };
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
