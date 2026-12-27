//! 外部动作可能驱动角色 GLB 从未打键的字段。按已展开的实际遮罩收集一次，播放时无须遍历骨架。
use super::*;
use bevy::animation::{AnimationTargetId, graph::AnimationNodeType};
#[cfg(test)]
mod tests;

#[derive(Default)]
struct Usage {
    normal: Channel,
    additive: Channel,
}

#[derive(Default)]
struct Channel {
    masks: Vec<u64>,
    nodes: Vec<AnimationNodeIndex>,
}

impl Channel {
    fn includes(&self, graph: &AnimationGraph, id: AnimationTargetId) -> bool {
        let groups = graph.mask_groups.get(&id).copied().unwrap_or_default();
        self.masks.iter().any(|mask| mask & groups == 0)
    }
}

pub(super) fn complete<'a>(
    graph: &mut AnimationGraph, direct: impl Iterator<Item = (&'a Nodes, bool)>, mixing: &mixing::Mixing,
    handles: &HashMap<ClipRef, (Handle<AnimationClip>, f32)>,
    candidates: Vec<(SourceClip, DrivenFields, bool, Option<AnimationClip>)>,
    target: Option<&Skeleton>, previous: Option<&DrivenFields>, base: Option<&BaseGraphClips>, base_nodes: usize,
) -> (Vec<(Handle<AnimationClip>, AnimationClip)>, Arc<DrivenFields>) {
    let mut clips = Vec::new();
    let mut driven = DrivenFields::default();
    if let Some(base) = base { driven.include(&base.driven, |_| true); }
    if candidates.is_empty() {
        // 未采样的空控制器不能消耗旧姿势的复位责任。继续交给下一张有动作的图。
        if let Some(previous) = previous { driven.include(previous, |_| true); }
        return (clips, Arc::new(driven));
    }
    if previous.is_none() && driven.is_empty() && candidates.iter().all(|(_, fields, converted, additive)| {
        fields.is_empty() && additive.is_none() && !*converted
    }) {
        return (clips, Arc::new(driven));
    }
    let provider = candidates[0].0.provider.clone();
    let mut uses = HashMap::new();
    let mut visit = |index: AnimationNodeIndex, contributes: bool, additive: bool| {
        let node = &graph.graph[index];
        let AnimationNodeType::Clip(handle) = &node.node_type else { return; };
        let usage = uses.entry(handle.id()).or_insert_with(Usage::default);
        let channel = if additive { &mut usage.additive } else { &mut usage.normal };
        if contributes && !channel.masks.contains(&node.mask) { channel.masks.push(node.mask); }
        channel.nodes.push(index);
    };
    for (state, contributes) in direct {
        if let Some(index) = state.normal { visit(index, contributes, false); }
        // 上下身备用节点只用于拆分主体。不能把上身动作的备用下身节点当成实际驱动范围。
        for index in [state.upper, state.lower].into_iter().flatten() { visit(index, false, false); }
    }
    for point in mixing.defaults.values().flatten().flat_map(|region| region.iter()) {
        visit(point.sample.node, point.sample.weight != 0., point.additive);
    }
    // 固定规则已排除零权重项。参数组按每个区域的速度和方向邻点求值，静态权重为零也能独占该区域。
    for point in mixing.rule_points() {
        for (node, _, additive) in point.channels() {
            visit(node, true, additive);
        }
    }
    for (source, fields, _, delta) in &candidates {
        let usage = &uses[&handles[&source.reference].0.id()];
        // 增量只驱动分流前实际存在的轨，不能把普通版独有的姿势校正算作增量写入。
        driven.include(fields, |id| usage.normal.includes(graph, id)
            || (usage.additive.includes(graph, id) && delta.as_ref().is_some_and(|clip| clip.curves().contains_key(&id))));
    }
    // 上身独占的过渡图没有机会复位下身。只有普通节点能接手的字段才在这代消耗。
    if let Some(previous) = previous {
        driven.include(previous, |id| !uses.values().any(|usage| usage.normal.includes(graph, id)));
    }
    let mut required = driven.clone();
    if let Some(previous) = previous { required.include(previous, |_| true); }
    // 只改候选基图上的剪辑句柄，保留技能节点索引、遮罩、事件和宿主持有的原图。
    if let (Some(target), Some(base)) = (target, base) && required.extends(&base.driven) {
        let mut mapped = HashMap::new();
        for node in graph.graph.node_weights_mut().take(base_nodes) {
            let AnimationNodeType::Clip(handle) = &mut node.node_type else { continue; };
            let Some(input) = base.clips.get(&handle.id()) else { continue; };
            let replacement = mapped.entry(handle.id()).or_insert_with(|| {
                let clip = required.completed_copy(input, target)?;
                let new = provider.reserve_handle().typed::<AnimationClip>();
                clips.push((new.clone(), clip));
                Some(new)
            });
            if let Some(replacement) = replacement { *handle = replacement.clone(); }
        }
    }
    for (mut source, _, converted, contribution) in candidates {
        let handle = &handles[&source.reference].0;
        let usage = &uses[&handle.id()];
        if !usage.additive.nodes.is_empty() {
            // 原生片段的步幅补偿同样不能参与 Add。步幅和缺轨补偿均只保留在普通版。
            let raw = if let Some(clip) = contribution {
                let raw = provider.reserve_handle().typed::<AnimationClip>();
                clips.push((raw.clone(), clip));
                raw
            } else { source.handle.clone() };
            for &index in &usage.additive.nodes {
                graph.graph[index].node_type = AnimationNodeType::Clip(raw.clone());
            }
        }
        let changed = target.is_some_and(|target| required.complete(&mut source.clip, target,
            |id| usage.normal.includes(graph, id)));
        if changed && !converted {
            let derived = provider.reserve_handle().typed::<AnimationClip>();
            for &index in &usage.normal.nodes {
                graph.graph[index].node_type = AnimationNodeType::Clip(derived.clone());
            }
            clips.push((derived, source.clip));
        } else if converted {
            clips.push((handle.clone(), source.clip));
        }
    }
    (clips, Arc::new(driven))
}
