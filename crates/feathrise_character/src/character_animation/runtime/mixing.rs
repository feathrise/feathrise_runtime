//! 活跃状态变化时缓存匹配结果；每个骨骼区域按规则顺序接管，未覆盖部分由后加入的状态补齐。

use super::*;
use super::super::prepare::mixing::{Contribution, RegionLayers, StateKey};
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
            let remaining = primary.map_or(weight, |covered| weight * covered.remaining(prepared, output, region));
            if remaining == 0. { continue; }
            let used = if points.is_empty() { 0. } else {
                self.region(prepared, Some(rule), region, points, output, remaining)
            };
            if primary.is_none() {
                // 动作层只扣除实际覆盖量，空区和加法的底姿势留给主体。
                output.regional_action[region] += remaining * used;
            } else if let Some(defaults) = space.fallback.get(region) {
                self.layers(prepared, region, defaults, output, remaining * (1. - used).clamp(0., 1.));
            }
        }
    }

    fn layers(&mut self, prepared: &Prepared, region: usize, layers: &RegionLayers,
        output: &mut NodeOutput, mut remaining: f32) {
        for (rule, points) in layers {
            if remaining <= f32::EPSILON { break; }
            let covered = self.region(prepared, *rule, region, points, output, remaining);
            // 淡出只露出本层剩余的份额。加法增加贡献，不占用底层姿势。
            remaining *= (1. - covered).clamp(0., 1.);
        }
    }

    fn region(&mut self, prepared: &Prepared, rule: Option<usize>, region: usize,
        points: &[Contribution], output: &mut NodeOutput, remaining: f32) -> f32 {
        let mut covered = 0.;
        let mut contributing = false;
        let mut emit = |point: &Contribution, scale: f32, total: f64, axis: Option<(usize, f32, Option<f32>)>| {
            let sample = &point.sample;
            let (_, envelope) = self.members.sample(sample.source);
            for (node, factor, additive) in point.channels() {
                let value = f64::from(scale) * f64::from(factor);
                let weight = if additive { value as f32 } else if total > 0. { (value / total) as f32 } else { 0. };
                let weight = weight * envelope;
                let applied = remaining * weight;
                if applied == 0. { continue; }
                output.add(Some(node), NodeTime::Member(sample.source, sample.looping), applied);
                contributing |= applied.abs() > f32::EPSILON;
                if !additive { covered += weight; }
                if let Some((rule, value, direction_degrees)) = axis {
                    self.samples.push(BlendSampleStatus { rule, member: point.member, region, value, additive,
                        direction_degrees, weight: applied, support_phase: None });
                }
            }
        };
        if let Some(rule) = rule && let Some(index) = prepared.mixing.rules[rule].parameter {
            let definition = &prepared.compiled.authored;
            let read = |index: usize| match self.inputs.effective(&definition.parameters[index]) {
                Some(Value::Float(value)) => value,
                _ => unreachable!("加载时已校验混合空间只引用浮点参数"),
            };
            let axis = definition.groups[rule].blend_space.as_ref().unwrap();
            let value = read(index);
            let direction = prepared.mixing.rules[rule].direction.map(read);
            let receipt = Some((rule, value, direction));
            if prepared.mixing.plans.get(rule).is_some_and(Option::is_some) {
                // 速度与方向各取两个邻居。只归一化本次实际采到的普通姿势，增量保留符号和幅度。
                let mut neighbours = [None; 4];
                let mut count = 0;
                let mut total = 0.;
                sample_space(axis, points, |point| point.member, value, direction, |point, weight| {
                    neighbours[count] = Some((point, weight));
                    count += 1;
                    if !point.additive { total += f64::from(weight) * f64::from(point.sample.weight); }
                });
                for (point, weight) in neighbours.into_iter().flatten() { emit(point, weight, total, receipt); }
            } else {
                sample_space(axis, points, |point| point.member, value, direction,
                    |point, weight| emit(point, weight, 1., receipt));
            }
        } else {
            for point in points { emit(point, 1., 1., None); }
        }
        // 直接点播和联播以相同的实际贡献判定生效，跨区域只回执一次。
        if contributing && let Some(rule) = rule && !self.effective.contains(&rule) { self.effective.push(rule); }
        covered
    }
}

/// 只在本骨骼区域的可用点中查找。二维先沿用一维速度插值，再在每个等速切片上找圆周邻居。
pub(super) fn sample_space<'a, T>(axis: &BlendSpace, points: &'a [T], member: impl Fn(&T) -> usize, value: f32,
    direction: Option<f32>, mut emit: impl FnMut(&'a T, f32)) {
    let speed = |point: &T| f64::from(axis.thresholds[member(point)]);
    neighbours(points, speed, f64::from(value), false, |point, radial| {
        let (Some(angles), Some(heading)) = (&axis.direction, direction) else {
            emit(point, radial);
            return;
        };
        let radius = speed(point);
        let start = points.partition_point(|p| speed(p) < radius);
        let end = points.partition_point(|p| speed(p) <= radius);
        let angle = |p: &T| angles.angle(member(p));
        neighbours(&points[start..end], angle, DirectionAxis::normalize(heading), true,
            |p, angular| emit(p, radial * angular));
    });
}

/// 非循环轴取端点，循环轴在最后一点与首点的下一圈之间插值。单点区域只提交一次。
fn neighbours<'a, T>(points: &'a [T], coordinate: impl Fn(&T) -> f64, value: f64, circular: bool,
    mut emit: impl FnMut(&'a T, f32)) {
    let n = points.len();
    if n == 0 { return; }
    let right = points.partition_point(|point| coordinate(point) < value);
    if n == 1 || (!circular && (right == 0 || right == n)) || (right < n && coordinate(&points[right]) == value) {
        emit(&points[right.min(n - 1)], 1.);
        return;
    }
    let a = &points[if right == 0 { n - 1 } else { right - 1 }];
    let b = &points[right % n];
    // 先提高精度再相减，极端的两个有限 f32 也能安全插值。
    let lo = coordinate(a) - if right == 0 { 360. } else { 0. };
    let hi = coordinate(b) + if right == n { 360. } else { 0. };
    let t = ((value - lo) / (hi - lo)) as f32;
    if t < 1. { emit(a, 1. - t); }
    if t > 0. { emit(b, t); }
}

#[derive(Default)]
pub(super) struct MixPlan {
    active: Vec<StateKey>,
    regions: Vec<RegionLayers>,
}

impl MixPlan {
    pub(super) fn output(&mut self, prepared: &Prepared, active: &[StateKey], frame: &mut Frame,
        output: &mut NodeOutput) {
        if self.active != active {
            self.active.clear(); self.active.extend_from_slice(active);
            let graph = &prepared.mixing;
            let candidates: BTreeSet<_> = active.iter().flat_map(|key| graph.by_state.get(key).into_iter().flatten().copied()).collect();
            let matched: Vec<_> = candidates.into_iter().filter(|&index| graph.rules[index].members.iter().all(|key| active.contains(key))).collect();
            self.regions = (0..graph.regions.len()).map(|i| graph.layers(i, active, &matched)).collect();
        }
        for (index, region) in self.regions.iter().enumerate() {
            frame.layers(prepared, index, region, output, 1.);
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
