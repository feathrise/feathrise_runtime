//! 已通过结构校验的姿势图在后台解析成共享节点序列。区域计算和播放帧都不沿引用路径递归展开。

use super::{BlendOp, BlendPort, ControllerDefinition, GroupBlend};
use std::collections::HashMap;

#[derive(PartialEq)]
enum Op {
    Member(usize),
    Mix { a: usize, b: usize, blend: GroupBlend, factor: f32 },
}

/// 只保留从规则输出可达的计算关系，移动节点和重命名不重置播放时间。
#[derive(PartialEq)]
pub(in crate::character_animation) struct Plan(Vec<Op>);

pub(in crate::character_animation) fn plans(doc: &ControllerDefinition) -> Vec<Option<Plan>> {
    if doc.blend_graphs.is_empty() { return Vec::new(); }
    let mut nodes = HashMap::new();
    let mut ports = HashMap::new();
    let mut outputs = HashMap::new();
    let mut bindings = HashMap::new();
    for graph in &doc.blend_graphs {
        let id = graph.id.as_str();
        for node in &graph.nodes {
            let key = (id, node.id.as_str());
            nodes.insert(key, &node.op);
            if matches!(node.op, BlendOp::Output) { outputs.insert(id, key); }
        }
        for link in &graph.links {
            ports.insert(((id, link.to.as_str()), link.port), (id, link.from.as_str()));
        }
        for b in &graph.bindings { bindings.insert((b.layer, b.rule.as_str()), id); }
    }
    if bindings.is_empty() { return Vec::new(); }
    doc.groups.iter().map(|rule| {
        let graph = bindings.get(&(rule.layer, rule.id.as_str()))?;
        let members: HashMap<_, _> = rule.members.iter().enumerate()
            .map(|(i, m)| ((m.layer, m.state.as_str()), i)).collect();
        let mut slots = HashMap::new();
        let mut steps = Vec::new();
        let mut stack = vec![outputs[*graph]];
        // 先完成依赖再写本节点。子图和输出是别名，共享分支只分配一次槽位。
        while let Some(&key) = stack.last() {
            if slots.contains_key(&key) { stack.pop(); continue; }
            let slot = match nodes[&key] {
                BlendOp::Member { layer, state } => {
                    steps.push(Op::Member(members[&(*layer, state.as_str())]));
                    steps.len() - 1
                }
                BlendOp::Mix { blend, factor } => {
                    let a = ports[&(key, BlendPort::A)];
                    let b = ports[&(key, BlendPort::B)];
                    let Some(&a) = slots.get(&a) else { stack.push(a); continue; };
                    let Some(&b) = slots.get(&b) else { stack.push(b); continue; };
                    steps.push(Op::Mix { a, b, blend: *blend, factor: *factor });
                    steps.len() - 1
                }
                op => {
                    let input = match op {
                        BlendOp::Subgraph { graph } => outputs[graph.as_str()],
                        _ => ports[&(key, BlendPort::Pose)],
                    };
                    let Some(&slot) = slots.get(&input) else { stack.push(input); continue; };
                    slot
                }
            };
            slots.insert(key, slot);
            stack.pop();
        }
        Some(Plan(steps))
    }).collect()
}

impl Plan {
    pub(in crate::character_animation) fn additive(&self) -> bool {
        self.0.iter().any(|op| matches!(op, Op::Mix { blend: GroupBlend::Add, .. }))
    }

    /// 先按骨骼区域排除没有姿势的支路，再从输出逆向分配普通和加法系数。
    /// 菱形引用先在公共槽位汇总，不给同一成员重复分配时钟或播放器节点。
    pub(in crate::character_animation) fn weights(&self, enabled: &[bool]) -> Vec<[f64; 2]> {
        let mut visible = Vec::with_capacity(self.0.len());
        for op in &self.0 {
            let present = match *op {
                Op::Member(i) => enabled[i],
                Op::Mix { a, b, .. } => visible[a] || visible[b],
            };
            visible.push(present);
        }
        let mut members = vec![[0.; 2]; enabled.len()];
        let mut weights = vec![[0.; 2]; self.0.len()];
        weights.last_mut().unwrap()[0] = 1.;
        for (i, op) in self.0.iter().enumerate().rev() {
            if !visible[i] { continue; }
            let [base, add] = weights[i];
            match *op {
                Op::Member(member) => {
                    members[member][0] += base;
                    members[member][1] += add;
                }
                Op::Mix { a, b, blend: GroupBlend::Blend, factor } => {
                    let t = if !visible[a] { 1. } else if !visible[b] { 0. } else { f64::from(factor) };
                    for (slot, scale) in [(a, 1. - t), (b, t)] {
                        weights[slot][0] += base * scale;
                        weights[slot][1] += add * scale;
                    }
                }
                Op::Mix { a, b, blend: GroupBlend::Add, factor } => {
                    weights[a][0] += base;
                    weights[a][1] += add;
                    weights[b][1] += (base + add) * f64::from(factor);
                }
            }
        }
        members
    }
}
