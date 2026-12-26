//! 活跃状态变化时缓存匹配结果；每个骨骼区域按规则顺序接管，未覆盖部分由后加入的状态补齐。

use super::*;
use super::super::prepare::mixing::{Contribution, StateKey};
use std::collections::BTreeSet;

/// 直接点播组和按成员匹配规则共用同一处浮点输入、成员时钟和播放器回执。
pub(super) struct Frame<'a> {
    pub inputs: &'a ControllerInputs,
    pub members: &'a MemberClocks,
    pub samples: &'a mut Vec<BlendSampleStatus>,
    pub effective: &'a mut Vec<usize>,
}

impl Frame<'_> {
    pub(super) fn group(&mut self, prepared: &Prepared, rule: usize,
        output: &mut NodeOutput, weight: f32, primary: Option<&ActionWeights>) {
        let space = &prepared.mixing.rules[rule];
        if primary.is_none() { output.regional_action.resize(space.regions.len(), 0.); }
        for (region, points) in space.regions.iter().enumerate() {
            if points.is_empty() { continue; }
            let remaining = primary.map_or(weight, |covered| weight * covered.remaining(prepared, output, region));
            if remaining == 0. { continue; }
            let used = self.region(prepared, Some(rule), region, points, output, remaining);
            // 动作层只扣除有实际贡献的区域，不能因手部遮罩误扣整片上半身。
            if primary.is_none() { output.regional_action[region] += remaining * used; }
        }
    }

    fn region(&mut self, prepared: &Prepared, rule: Option<usize>, region: usize,
        points: &[Contribution], output: &mut NodeOutput, remaining: f32) -> f32 {
        let mut covered = 0.;
        let mut contributing = false;
        let mut emit = |point: &Contribution, scale: f32, axis: Option<(usize, f32)>| {
            let sample = &point.sample;
            let (seconds, envelope) = self.members.sample(sample.source);
            let weight = scale * envelope;
            let applied = remaining * weight;
            if applied == 0. { return; }
            output.add(Some(sample.node), sample_time(seconds, sample.duration, sample.looping), applied);
            contributing |= applied.abs() > f32::EPSILON;
            if !point.additive { covered += weight; }
            if let Some((rule, value)) = axis {
                self.samples.push(BlendSampleStatus { rule, member: point.member, region, value, weight: applied });
            }
        };
        if let Some(rule) = rule && let Some(index) = prepared.mixing.rules[rule].parameter {
            let definition = &prepared.compiled.authored;
            let Some(Value::Float(value)) = self.inputs.effective(&definition.parameters[index]) else {
                unreachable!("加载时已校验一维混合空间只引用浮点参数");
            };
            let axis = definition.groups[rule].blend_space.as_ref().unwrap();
            let threshold = |point: &Contribution| axis.thresholds[point.member];
            // 区域在后台按阈值排好。每帧二分定位，只向实际相邻的一到两个节点提交姿势。
            let right = points.partition_point(|point| threshold(point) < value);
            let axis = Some((rule, value));
            if right == 0 || right == points.len() {
                emit(&points[right.min(points.len() - 1)], 1., axis);
            } else {
                let (a, b) = (&points[right - 1], &points[right]);
                // 两个合法的相反极端 f32 相减也可能溢出，先提高精度再换算权重。
                let lo = f64::from(threshold(a));
                let t = ((f64::from(value) - lo) / (f64::from(threshold(b)) - lo)) as f32;
                emit(a, 1. - t, axis);
                emit(b, t, axis);
            }
        } else {
            for point in points { emit(point, point.sample.weight, None); }
        }
        // 直接点播和联播以相同的实际贡献判定生效，跨区域只回执一次。
        if contributing && let Some(rule) = rule && !self.effective.contains(&rule) { self.effective.push(rule); }
        covered
    }
}

#[derive(Default)]
pub(super) struct MixPlan {
    active: Vec<StateKey>,
    regions: Vec<Vec<(Option<usize>, Arc<[Contribution]>)>>,
}

impl MixPlan {
    pub(super) fn output(&mut self, prepared: &Prepared, active: &[StateKey], frame: &mut Frame,
        output: &mut NodeOutput) {
        if self.active != active {
            self.active.clear(); self.active.extend_from_slice(active);
            let graph = &prepared.mixing;
            let candidates: BTreeSet<_> = active.iter().flat_map(|key| graph.by_state.get(key).into_iter().flatten().copied()).collect();
            let matched: Vec<_> = candidates.into_iter().filter(|&index| graph.rules[index].members.iter().all(|key| active.contains(key))).collect();
            self.regions = (0..graph.regions.len()).map(|region| {
                matched.iter().map(|&index| (Some(index), &graph.rules[index].regions[region]))
                    .chain(active.iter().rev().filter_map(|key| graph.defaults.get(key).map(|nodes| (None, &nodes[region]))))
                    .filter(|(_, nodes)| !nodes.is_empty()).map(|(index, nodes)| (index, nodes.clone())).collect()
            }).collect();
        }
        for (index, region) in self.regions.iter().enumerate() {
            let mut remaining = 1.0_f32;
            for (rule, candidate) in region {
                if remaining <= f32::EPSILON { break; }
                let covered = frame.region(prepared, *rule, index, candidate, output, remaining);
                // 时间轴淡出时露出低优先级动作；加法只增加贡献，不吞掉底层姿势。
                remaining *= (1. - covered).clamp(0., 1.);
            }
        }
    }
}

impl ControllerStatus {
    pub(super) fn reset_mixing_samples(&mut self) {
        self.active_mixing_rule_indices.clear();
        self.blend_samples.clear();
    }

    pub(super) fn publish_mixing_rules(&mut self, definition: &ControllerDefinition) {
        // 索引是唯一依据，兼容旧调用方的 ID 列表按同一次求值生成，稳定帧复用已有字符串。
        self.active_mixing_rule_indices.sort_unstable();
        let rules = &mut self.active_mixing_rules;
        for (index, &rule) in self.active_mixing_rule_indices.iter().enumerate() {
            let id = &definition.groups[rule].id;
            if let Some(current) = rules.get_mut(index) {
                if current != id { current.clone_from(id); }
            } else { rules.push(id.clone()); }
        }
        rules.truncate(self.active_mixing_rule_indices.len());
    }
}
