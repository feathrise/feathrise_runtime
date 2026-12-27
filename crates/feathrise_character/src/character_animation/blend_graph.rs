//! 控制器内共享的姿势图。节点和图用永久 ID 寻址，状态身份沿用播放层与状态 ID。
//! 子图本身不参与状态机选路，不占混合优先级，也不拥有计时器。

pub(super) mod plan;

use super::{ControllerDefinition, GroupBlend, LayerKind, StateGroup};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlendGraph {
    pub id: String,
    pub name: String,
    /// 一个图可以直接供多条规则使用，也可以只作为子图。优先级取自原 groups。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bindings: Vec<BlendBinding>,
    pub nodes: Vec<BlendNode>,
    pub links: Vec<BlendLink>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlendBinding {
    pub layer: LayerKind,
    pub rule: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlendNode {
    pub id: String,
    pub position: [f32; 2],
    pub op: BlendOp,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum BlendOp {
    Member { layer: LayerKind, state: String },
    Subgraph { graph: String },
    /// B 的系数。普通混合用 1−系数 与 系数，加法保留 A 的底姿势。
    Mix { blend: GroupBlend, factor: f32 },
    Output,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlendPort { A, B, Pose }

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlendLink {
    /// 除输出节点外，每个节点都只有一个姿势出口。允许多个输入复用该出口。
    pub from: String,
    pub to: String,
    pub port: BlendPort,
}

impl BlendOp {
    pub fn inputs(&self) -> &'static [BlendPort] {
        match self {
            Self::Member { .. } | Self::Subgraph { .. } => &[],
            Self::Mix { .. } => &[BlendPort::A, BlendPort::B],
            Self::Output => &[BlendPort::Pose],
        }
    }
}

impl BlendGraph {
    pub fn bound_to(&self, layer: LayerKind, rule: &str) -> bool {
        self.bindings.iter().any(|b| b.layer == layer && b.rule == rule)
    }

    pub fn refers_to(&self, id: &str) -> bool {
        self.nodes.iter().any(|n| matches!(&n.op, BlendOp::Subgraph { graph } if graph == id))
    }

    pub fn mentions(&self, kind: LayerKind, id: &str) -> bool {
        self.nodes.iter().any(|n| matches!(&n.op,
            BlendOp::Member { layer, state } if *layer == kind && state == id))
    }
}

impl ControllerDefinition {
    pub fn blend_graph(&self, rule: &StateGroup) -> Option<&BlendGraph> {
        self.blend_graphs.iter().find(|g| g.bound_to(rule.layer, &rule.id))
    }

    /// 已绑定图的可达叶必须与 members 完全一致。筛选、联播、遮罩、事件和同步继续读原成员表。
    pub fn can_play_members(&self, rule: &StateGroup) -> bool {
        rule.blend_space.is_some() || self.blend_graph(rule).is_some()
    }
}

/// 节点连线和图间依赖共用迭代式深搜。仅当前路径上的灰点构成环，已完成的黑点可由菱形两端共享。
fn check_cycles(edges: &[Vec<usize>], label: impl Fn(usize) -> String) -> Result<(), String> {
    let mut done = vec![false; edges.len()];
    let mut active = vec![None; edges.len()];
    let mut stack = Vec::new();
    for start in 0..edges.len() {
        if done[start] { continue; }
        active[start] = Some(0);
        stack.push((start, 0));
        while let Some((at, next)) = stack.last_mut() {
            let at = *at;
            let Some(&child) = edges[at].get(*next) else {
                stack.pop();
                active[at] = None;
                done[at] = true;
                continue;
            };
            *next += 1;
            if let Some(begin) = active[child] {
                let path = stack[begin..].iter().map(|(i, _)| label(*i))
                    .chain(std::iter::once(label(child))).collect::<Vec<_>>();
                return Err(format!("循环引用 {}", path.join(" → ")));
            }
            if !done[child] {
                active[child] = Some(stack.len());
                stack.push((child, 0));
            }
        }
    }
    Ok(())
}

fn unique<'a>(ids: impl Iterator<Item = &'a str>, scope: &str) -> Result<HashMap<&'a str, usize>, String> {
    let mut index = HashMap::new();
    for (i, id) in ids.enumerate() {
        if id.trim().is_empty() || index.insert(id, i).is_some() {
            return Err(format!("{scope} 的 ID 为空或重复 [{id}]"));
        }
    }
    Ok(index)
}

impl BlendGraph {
    /// 在作者输入和后台验证中使用相同端口定义。临时断线只属于弹框，不能写入控制器。
    fn check_links(&self) -> Result<(), String> {
        let nodes = unique(self.nodes.iter().map(|n| n.id.as_str()), &self.id)?;
        let mut inputs = HashSet::new();
        let mut downstream = vec![Vec::new(); nodes.len()];
        let mut outputs = 0;
        for node in &self.nodes {
            if !node.position.into_iter().all(f32::is_finite) {
                return Err(format!("图 {} 节点 {} 的位置无效", self.id, node.id));
            }
            match node.op {
                BlendOp::Output => outputs += 1,
                BlendOp::Mix { blend, factor } if !factor.is_finite()
                    || (blend == GroupBlend::Blend && !(0.0..=1.0).contains(&factor)) =>
                    return Err(format!("图 {} 节点 {} 的混合系数无效", self.id, node.id)),
                _ => {}
            }
        }
        if outputs != 1 { return Err(format!("图 {} 需要唯一输出，当前有 {outputs} 个", self.id)); }
        for link in &self.links {
            let index = |id: &str| nodes.get(id).copied()
                .ok_or_else(|| format!("图 {} 引用了不存在的节点 {id}", self.id));
            let from = index(&link.from)?;
            let to = index(&link.to)?;
            if matches!(self.nodes[from].op, BlendOp::Output)
                || !self.nodes[to].op.inputs().contains(&link.port) {
                return Err(format!("图 {} 端口不匹配 {} → {}.{:?}", self.id, link.from, link.to, link.port));
            }
            if !inputs.insert((to, link.port)) {
                return Err(format!("图 {} 节点 {}.{:?} 重复接线", self.id, link.to, link.port));
            }
            downstream[from].push(to);
        }
        // 错误提示用作者能在画布上找到的图名和卡片编号。连线引用仍只认永久 ID。
        let label = |i: usize| {
            let kind = match self.nodes[i].op {
                BlendOp::Mix { blend: GroupBlend::Blend, .. } => "混合",
                BlendOp::Mix { blend: GroupBlend::Add, .. } => "叠加",
                BlendOp::Output => "输出",
                BlendOp::Member { .. } => "成员",
                BlendOp::Subgraph { .. } => "子图",
            };
            format!("{kind} {}", i + 1)
        };
        check_cycles(&downstream, label)
            .map_err(|path| format!("图「{}」{path}。请断开或改接回到上游的连线", self.name))?;
        for (i, node) in self.nodes.iter().enumerate() {
            for &port in node.op.inputs() {
                if !inputs.contains(&(i, port)) {
                    return Err(format!("图「{}」的 {}.{port:?} 缺少输入", self.name, label(i)));
                }
            }
        }
        // 断线先定位到待接的输入口，避免因节点顺序不同只提示上游悬空。
        for (i, node) in self.nodes.iter().enumerate() {
            if downstream[i].is_empty() && !matches!(node.op, BlendOp::Output) {
                return Err(format!("图「{}」的 {} 未接入输出", self.name, label(i)));
            }
        }
        Ok(())
    }
}

/// 调用方已校验普通层和成员。状态机的往返过渡不属于姿势依赖，不能参加此处的环检查。
pub(super) fn validate(doc: &ControllerDefinition, states: &HashMap<LayerKind, HashSet<&str>>) -> Result<(), String> {
    let library = &doc.blend_graphs;
    if library.is_empty() { return Ok(()); }
    let graphs = unique(library.iter().map(|g| g.id.as_str()), "混合图")?;
    let mut children = vec![Vec::new(); library.len()];
    for (i, graph) in library.iter().enumerate() {
        if graph.name.trim().is_empty() { return Err(format!("图 {} 需要名称", graph.id)); }
        graph.check_links()?;
        for node in &graph.nodes {
            match &node.op {
                BlendOp::Subgraph { graph: id } => {
                    let child = graphs.get(id.as_str())
                        .ok_or_else(|| format!("图 {} 节点 {} 引用了不存在的子图 {id}", graph.id, node.id))?;
                    children[i].push(*child);
                }
                BlendOp::Member { layer, state } if !states.get(layer).is_some_and(|s| s.contains(state.as_str())) =>
                    return Err(format!("图 {} 节点 {} 引用了不存在的状态 {layer:?}/{state}", graph.id, node.id)),
                _ => {}
            }
        }
    }
    check_cycles(&children, |i| library[i].name.clone())?;
    let rules: HashMap<_, _> = doc.groups.iter().map(|r| ((r.layer, r.id.as_str()), r)).collect();
    let mut owners = HashSet::new();
    // 每个有绑定的根仅沿可达子图访问一次，不沿每条引用路径展开成员，也不为未绑定的库图复制闭包。
    let mut seen = vec![None; library.len()];
    for (root, graph) in library.iter().enumerate().filter(|(_, g)| !g.bindings.is_empty()) {
        let mut required = HashSet::new();
        let mut pending = vec![root];
        while let Some(i) = pending.pop() {
            if seen[i] == Some(root) { continue; }
            seen[i] = Some(root);
            pending.extend(children[i].iter().copied());
            for node in &library[i].nodes {
                if let BlendOp::Member { layer, state } = &node.op { required.insert((*layer, state.as_str())); }
            }
        }
        for binding in &graph.bindings {
            let key = (binding.layer, binding.rule.as_str());
            let rule = rules.get(&key).ok_or_else(|| format!("图 {} 绑定的规则 {key:?} 不存在", graph.id))?;
            if !owners.insert(key) { return Err(format!("规则 {key:?} 重复绑定了输出图")); }
            let actual: HashSet<_> = rule.members.iter().map(|m| (m.layer, m.state.as_str())).collect();
            if let Some((layer, state)) = required.symmetric_difference(&actual).min_by_key(|(l,s)| (*s, *l as u8)) {
                return Err(format!("图 {} 与规则 {} 的成员不一致，请核对 {layer:?}/{state}", graph.id, rule.name));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
pub(super) mod tests;
