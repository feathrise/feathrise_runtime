//! 活跃状态变化时缓存匹配结果；每个骨骼区域按规则顺序接管，未覆盖部分由后加入的状态补齐。

use super::*;
use super::super::prepare::mixing::{Contribution, StateKey};
use std::collections::BTreeSet;

#[derive(Default)]
pub(super) struct MixPlan {
    active: Vec<StateKey>,
    regions: Vec<Vec<(Option<usize>, Arc<[Contribution]>)>>,
    effective: Vec<usize>,
}

impl MixPlan {
    pub(super) fn output(&mut self, prepared: &Prepared, active: &[StateKey], members: &MemberClocks,
        output: &mut NodeOutput, rules: &mut Vec<String>) {
        if self.active != active {
            self.active.clear(); self.active.extend_from_slice(active);
            let graph = &prepared.mixing;
            let candidates: BTreeSet<_> = active.iter().flat_map(|key| graph.by_state.get(key).into_iter().flatten().copied()).collect();
            let matched: Vec<_> = candidates.into_iter().filter(|&index| graph.rules[index].members.iter().all(|key| active.contains(key))).collect();
            self.regions = (0..graph.regions).map(|region| {
                matched.iter().map(|&index| (Some(index), &graph.rules[index].regions[region]))
                    .chain(active.iter().rev().filter_map(|key| graph.defaults.get(key).map(|nodes| (None, &nodes[region]))))
                    .filter(|(_, nodes)| !nodes.is_empty()).map(|(index, nodes)| (index, nodes.clone())).collect()
            }).collect();
        }
        self.effective.clear();
        for region in &self.regions {
            let mut remaining = 1.0_f32;
            for (rule, candidate) in region {
                if remaining <= f32::EPSILON { break; }
                let mut covered = 0.;
                let mut contributing = false;
                for contribution in candidate.iter() {
                    let sample = &contribution.sample;
                    let (seconds, envelope) = members.sample(sample.source);
                    let weight = sample.weight * envelope;
                    output.add(Some(sample.node), sample_time(seconds, sample.duration, sample.looping), remaining * weight);
                    contributing |= (remaining * weight).abs() > f32::EPSILON;
                    if !contribution.additive { covered += weight; }
                }
                // 只有实际贡献姿势的规则才激活；完全被覆盖或权重为零的匹配不冒充生效。
                if contributing && let Some(rule) = rule && !self.effective.contains(rule) { self.effective.push(*rule); }
                // 时间轴淡出时露出低优先级动作；加法只增加贡献，不吞掉底层姿势。
                remaining *= (1. - covered).clamp(0., 1.);
            }
        }
        self.effective.sort_unstable();
        for (index, &rule) in self.effective.iter().enumerate() {
            let id = &prepared.compiled.authored.groups[rule].id;
            if let Some(current) = rules.get_mut(index) {
                if current != id { current.clone_from(id); }
            } else { rules.push(id.clone()); }
        }
        rules.truncate(self.effective.len());
    }
}
