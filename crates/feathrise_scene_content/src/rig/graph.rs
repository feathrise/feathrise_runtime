//! 在绑定或文档变更时合并父链与目标依赖，逐帧只读受影响关节。节点编号沿用 重定向的骨架快照。
use super::{BodyCollider, RigKind, RotationLimit, Rule};
use crate::humanoid::retarget::Skeleton;
use std::collections::HashSet;

#[derive(Debug)]
pub(super) struct Operation {
    pub row: usize,
    /// 按父到子排列。IK 只改祖先旋转，扭转分配包含选中关节。
    pub driven: Vec<usize>,
}

#[derive(Debug, Default)]
pub(super) struct Step {
    pub node: usize,
    pub operations: Vec<Operation>,
}

#[derive(Debug)]
pub struct Plan {
    pub(super) skeleton: Skeleton,
    pub(super) rules: Vec<Rule>,
    pub(super) steps: Vec<Step>,
    pub(super) limits: Vec<Option<RotationLimit>>,
    pub(super) secondary: bool,
    pub(super) colliders: Vec<BodyCollider>,
}

impl Plan {
    pub fn new(skeleton: Skeleton, rules: Vec<Rule>, limits: Vec<Option<RotationLimit>>) -> Result<Self, String> {
        Self::with_colliders(skeleton, rules, limits, Vec::new())
    }

    pub fn with_colliders(
        skeleton: Skeleton, rules: Vec<Rule>, limits: Vec<Option<RotationLimit>>, colliders: Vec<BodyCollider>,
    ) -> Result<Self, String> {
        if limits.len() != skeleton.nodes().len() || limits.iter().flatten().any(|limit| !limit.valid()) {
            return Err("关节限制数量或角度无效".into());
        }
        let parents: Vec<_> = skeleton.nodes().iter().map(|n| n.parent).collect();
        let mut steps = plan(&parents, &rules, &colliders)?;
        let required = dependencies_with_colliders(&parents, &rules, &colliders, None)?;
        steps.retain(|step| required.contains(&step.node));
        let secondary = rules.iter().any(|rule| rule.enabled && matches!(rule.kind, RigKind::Spring { .. }));
        Ok(Self { skeleton, rules, steps, limits, secondary, colliders })
    }

    pub fn skeleton(&self) -> &Skeleton { &self.skeleton }
    pub fn rules(&self) -> &[Rule] { &self.rules }
    pub fn limits(&self) -> &[Option<RotationLimit>] { &self.limits }
    pub fn required(&self) -> impl Iterator<Item = usize> + '_ { self.steps.iter().map(|step| step.node) }
    pub fn driven_nodes(&self) -> impl Iterator<Item = usize> + '_ {
        self.steps.iter().flat_map(|s| &s.operations).flat_map(|op| op.driven.iter().copied())
    }
    pub fn has_secondary(&self) -> bool { self.secondary }

    pub fn check_phases(&self) -> Result<(), String> {
        let nodes = self.skeleton.nodes();
        check_phases(&self.steps, &self.rules, nodes.len(), |i| nodes[i].parent)
    }
}

/// 保存和运行共同检查阶段依赖。主骨不能读尚未求解的弹簧，权重为零的启用行也能在运行时打开。
fn check_phases(steps: &[Step], rules: &[Rule], len: usize, parent: impl Fn(usize) -> Option<usize>) -> Result<(), String> {
    if !rules.iter().any(|r| r.enabled && matches!(r.kind, RigKind::Spring { .. })) { return Ok(()); }
    let mut late = vec![false; len];
    for step in steps {
        let node = step.node;
        let mut depends = parent(node).is_some_and(|p| late[p]);
        for op in &step.operations {
            let rule = rules[op.row];
            depends |= rule.target.is_some_and(|i| late[i])
                || matches!(rule.kind, RigKind::TwoBoneIk { pole: Some(i) } if late[i]);
            if matches!(rule.kind, RigKind::Spring { .. }) {
                depends = true;
            } else if depends {
                return Err(format!("第 {} 条主骨约束依赖稍后求值的弹簧", op.row + 1));
            }
        }
        late[node] = depends;
    }
    Ok(())
}

pub fn driven(nodes: &[Option<usize>], c: Rule) -> Result<Vec<usize>, String> {
    if c.node >= nodes.len() || c.target.is_some_and(|target| target >= nodes.len() || c.node == target) {
        return Err("请为约束选择两个不同的有效节点".into());
    }
    if c.target.is_none() && !matches!(c.kind, RigKind::Aim { .. } | RigKind::TwoBoneIk { .. }
        | RigKind::ChainIk { .. } | RigKind::Spring { .. }) {
        return Err("该约束需要实际目标节点的完整变换".into());
    }
    match c.kind {
        RigKind::Aim { axis } | RigKind::Twist { axis, .. } if axis.try_normalize().is_none() => {
            return Err("约束的局部轴必须是非零有限向量".into());
        }
        RigKind::Spring { stiffness, damping }
            if !stiffness.is_finite() || stiffness <= 0. || !damping.is_finite() || damping < 0. =>
        {
            return Err("弹簧刚度必须为正，阻尼不能为负".into());
        }
        RigKind::Copy { translation: false, rotation: false, scale: false } => {
            return Err("请至少选择一个要复制的属性".into());
        }
        RigKind::TwoBoneIk { pole: Some(pole) }
            if pole >= nodes.len() || Some(pole) == c.target || pole == c.node =>
        {
            return Err("极向节点必须有效，且不能与目标或末端重合".into());
        }
        _ => {}
    }
    let parent = |i: usize| nodes.get(i).copied().flatten().filter(|&p| p < nodes.len())
        .ok_or("所选末端的祖先不足，请调整链长");
    let (mut current, count) = match c.kind {
        RigKind::TwoBoneIk { .. } => (parent(c.node)?, 2),
        RigKind::ChainIk { length } => (parent(c.node)?, length),
        RigKind::Twist { length, .. } => (c.node, length),
        _ => (c.node, 1),
    };
    if count == 0 || count > nodes.len() {
        return Err("链长必须在实际骨架范围内".into());
    }
    let mut path = vec![current];
    for _ in 1..count {
        current = parent(current)?;
        path.push(current);
    }
    path.reverse();
    Ok(path)
}

fn plan(nodes: &[Option<usize>], constraints: &[Rule], colliders: &[BodyCollider]) -> Result<Vec<Step>, String> {
    // 用一个只参与排序的汇合点保证全部端点先于弹簧，避免每条弹簧复制所有身体依赖。
    let body = nodes.len();
    let count = body + usize::from(!colliders.is_empty());
    let mut edges = vec![Vec::new(); count];
    let mut incoming = vec![0; count];
    for &shape in colliders {
        shape.validate(nodes.len())?;
        for i in shape.endpoints() {
            edges[i].push(body);
            incoming[body] += 1;
        }
    }
    let mut steps = Vec::with_capacity(nodes.len());
    for (i, node) in nodes.iter().enumerate() {
        steps.push(Step { node: i, operations: Vec::new() });
        if let Some(parent) = *node {
            if parent >= nodes.len() { return Err("骨骼父节点已不存在".into()); }
            edges[parent].push(i);
            incoming[i] += 1;
        }
    }
    for (row, &constraint) in constraints.iter().enumerate() {
        let driven = driven(nodes, constraint).map_err(|error| format!("第 {} 条约束：{error}", row + 1))?;
        if !constraint.enabled {
            continue;
        }
        let root = driven[0];
        if let Some(target) = constraint.target {
            edges[target].push(root);
            incoming[root] += 1;
        }
        if let RigKind::TwoBoneIk { pole: Some(pole) } = constraint.kind {
            edges[pole].push(root);
            incoming[root] += 1;
        }
        if !colliders.is_empty() && matches!(constraint.kind, RigKind::Spring { .. }) {
            edges[body].push(root);
            incoming[root] += 1;
        }
        steps[root].operations.push(Operation { row, driven });
    }
    // 父子和控制关系共同排序，能检出间接通过子节点或极向返回自身的反馈。
    let mut ready: Vec<_> = (0..count).filter(|&i| incoming[i] == 0).collect();
    let mut ordered = Vec::with_capacity(nodes.len());
    while let Some(i) = ready.pop() {
        if i != body {
            let mut step = std::mem::take(&mut steps[i]);
            if !colliders.is_empty() {
                // 同一关节先取得主骨姿势，接触后的结果不能再被复制或父子约束覆盖。
                step.operations.sort_by_key(|op| matches!(constraints[op.row].kind, RigKind::Spring { .. }));
            }
            ordered.push(step);
        }
        for &child in &edges[i] {
            incoming[child] -= 1;
            if incoming[child] == 0 {
                ready.push(child);
            }
        }
    }
    if ordered.len() != nodes.len() {
        if !colliders.is_empty() && incoming[body] > 0 && !edges[body].is_empty() {
            return Err("身体碰撞节点不能依赖受其约束的弹簧".into());
        }
        return Err("骨架、目标或极向形成循环依赖，请将控制节点移出被驱动的骨链".into());
    }
    Ok(ordered)
}

pub fn validate(nodes: &[Option<usize>], constraints: &[Rule]) -> Result<(), String> {
    validate_with_colliders(nodes, constraints, &[])
}

pub fn validate_with_colliders(
    nodes: &[Option<usize>], constraints: &[Rule], colliders: &[BodyCollider],
) -> Result<(), String> {
    let steps = plan(nodes, constraints, colliders)?;
    check_phases(&steps, constraints, nodes.len(), |i| nodes[i])
}

/// 层级变化后仅验证链长仍然足够会静默改绑。即使暂时切到 FK，也要保护以后重启的同一条控制链。
pub fn preserve_chains(before: &[Option<usize>], after: &[Option<usize>], constraints: &[Rule]) -> Result<(), String> {
    for (row, &c) in constraints.iter().enumerate() {
        if matches!(c.kind, RigKind::TwoBoneIk { .. } | RigKind::ChainIk { .. } | RigKind::Twist { .. })
            && driven(before, c)? != driven(after, c)?
        {
            return Err(format!("操作会改变第 {} 条约束实际驱动的骨骼，请先移除该约束，调整骨架后重新设置", row + 1));
        }
    }
    Ok(())
}

/// 运动轨迹从关注节点回溯。整段烘焙从全部生效的骨链回溯。两者都包含自身、父空间、末端、目标及极向。
pub fn dependencies(
    nodes: &[Option<usize>], constraints: &[Rule], focus: Option<usize>,
) -> Result<HashSet<usize>, String> {
    dependencies_with_colliders(nodes, constraints, &[], focus)
}

/// 只在关注的轨迹实际经过弹簧时追溯碰撞端点，避免无关曲线改变积分步长。
pub fn dependencies_with_colliders(
    nodes: &[Option<usize>], constraints: &[Rule], colliders: &[BodyCollider], focus: Option<usize>,
) -> Result<HashSet<usize>, String> {
    let mut springs = HashSet::new();
    let mut inputs = std::collections::HashMap::<usize, Vec<usize>>::new();
    let mut pending: Vec<_> = focus.into_iter().collect();
    for &c in constraints.iter().filter(|c| c.enabled) {
        // IK 在最高受控骨上求值。即使只查看它的另一个子分支，也要包含该 IK 末端的原键。
        let root = driven(nodes, c)?[0];
        if focus.is_none() { pending.push(root); }
        let sources = inputs.entry(root).or_default();
        sources.push(c.node);
        sources.extend(c.target);
        if !colliders.is_empty() && matches!(c.kind, RigKind::Spring { .. }) { springs.insert(root); }
        if let RigKind::TwoBoneIk { pole: Some(pole) } = c.kind { sources.push(pole); }
    }
    let mut required = HashSet::new();
    while let Some(node) = pending.pop() {
        if !required.insert(node) { continue; }
        pending.extend(*nodes.get(node).ok_or("约束采样的节点已不存在")?);
        if springs.contains(&node) {
            pending.extend(colliders.iter().copied().flat_map(BodyCollider::endpoints));
            springs.clear();
        }
        if let Some(sources) = inputs.remove(&node) { pending.extend(sources); }
    }
    Ok(required)
}

/// 预览与烘焙从同一计划取写入范围。同一属性叠加多条约束时只生成一条曲线。
pub fn channels(nodes: &[Option<usize>], constraints: &[Rule]) -> Result<Vec<(usize, usize)>, String> {
    channels_with_colliders(nodes, constraints, &[])
}

pub fn channels_with_colliders(
    nodes: &[Option<usize>], constraints: &[Rule], colliders: &[BodyCollider],
) -> Result<Vec<(usize, usize)>, String> {
    let mut seen = HashSet::new();
    let mut channels = Vec::new();
    for op in plan(nodes, constraints, colliders)?.into_iter().flat_map(|s| s.operations) {
        let mask = mask(constraints[op.row].kind);
        for node in op.driven {
            for (property, write) in mask.into_iter().enumerate() {
                if write && seen.insert((node, property)) {
                    channels.push((node, property));
                }
            }
        }
    }
    Ok(channels)
}

pub(super) fn mask(kind: RigKind) -> [bool; 3] {
    match kind {
        RigKind::Parent => [true; 3],
        RigKind::Copy { translation, rotation, scale } => [translation, rotation, scale],
        RigKind::Spring { .. } => [true, false, false],
        _ => [false, true, false],
    }
}
