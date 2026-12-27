//! 用实际可见成员的周期增量推进角色自己的同步组。事件和所有遮罩节点共用校正后的未取模秒数。

use super::*;
use prepare::mixing::StateKey;

#[derive(Clone, Default)]
pub(super) struct Phase {
    position: f64,
    previous: f64,
    weighted_step: f64,
    weight: f64,
    seen: bool,
    seeded: bool,
}

impl FootMarkers {
    fn left_span(self) -> f64 {
        (f64::from(self.right) - f64::from(self.left)).rem_euclid(1.)
    }

    /// 两个半步分别映射，保留跨过零点的轮次。不能只对最终取模的左右脚秒数直接插值。
    fn cycles(self, phase: f64) -> f64 {
        let p = phase.fract();
        let span = self.left_span();
        let offset = if p < 0.5 { 2. * p * span } else { span + (2. * p - 1.) * (1. - span) };
        phase.floor() + f64::from(self.left) + offset
    }

    fn interval(self, phase: &Phase, previous: Option<f32>, duration: f32) -> (f32, f32) {
        // 同步的是支撑位置。按该状态上次实际播放的秒数选最近完整轮，保留本帧跨过的所有圈。
        // 例如旧时间 0.10、左脚 0.25，加入时仍是 0.10，不能跳成 1.10 触发播完条件。
        let duration = f64::from(duration);
        let start = self.cycles(phase.previous);
        let offset = previous.map_or(-start.floor(), |last| {
            (f64::from(last) / duration - start).round().max(-start.floor())
        });
        let seconds = |cycles: f64| ((cycles + offset) * duration).clamp(0., f64::from(f32::MAX)) as f32;
        (seconds(start), seconds(self.cycles(phase.position)))
    }

    /// 已经在播放的成员首次组成同步组时，从其支撑位置接续，不把动作强行拉回左脚。
    fn phase(self, seconds: f32, duration: f32) -> f64 {
        let local = f64::from(seconds) / f64::from(duration) - f64::from(self.left);
        let x = local.rem_euclid(1.) % 1.;
        let span = self.left_span();
        let part = if x < span { x / span } else { 1. + (x - span) / (1. - span) };
        local.floor().max(0.) + 0.5 * part
    }
}

impl MemberClocks {
    pub(in super::super) fn synchronize(&mut self, prepared: &Prepared, inputs: &ControllerInputs,
        delta: Option<f32>, samples: &mut [BlendSampleStatus]) {
        self.group_drivers.clear();
        for phase in self.phases.values_mut() {
            phase.seen = false;
            phase.weight = 0.;
            phase.weighted_step = 0.;
        }
        let source = |s: &BlendSampleStatus| -> StateKey { prepared.mixing.rules[s.rule].members[s.member] };
        let marker = |s: &BlendSampleStatus| {
            prepared.compiled.authored.groups[s.rule].blend_space.as_ref()?.sync.as_ref()?.markers[s.member]
        };
        for (i, sample) in samples.iter().enumerate() {
            let Some(id) = &prepared.mixing.rules[sample.rule].sync_group else { continue; };
            self.record_group_driver(samples, i);
            // 零速仅剩增量端点时仍保留上次落脚位置，但增量不能建立或推进步态时钟。
            if sample.additive {
                if let Some(phase) = self.phases.get_mut(id) { phase.seen = true; }
                continue;
            }
            if sample.weight <= 0. { continue; }
            if let Some(phase) = self.phases.get_mut(id) { phase.seen = true; }
            else { self.phases.insert(id.clone(), Phase { seen: true, ..default() }); }
            let key = source(sample);
            let Some(clock) = self.entries.get_mut(&key) else { continue; };
            let duration = prepared.durations[key.0][key.1];
            if !clock.running || clock.timeline.is_some() || marker(sample).is_none()
                || !duration.is_finite() || duration <= 0. { continue; }
            // 每个状态只提供一次步频。跨规则取作者优先级，同一规则跨区域取最大实际贡献。
            if clock.driver.is_none_or(|old| {
                let other = &samples[old];
                sample.rule < other.rule || (sample.rule == other.rule && sample.weight > other.weight)
            }) { clock.driver = Some(i); }
        }
        self.phases.retain(|_, phase| phase.seen);
        if self.phases.is_empty() { return; }

        // 严格按求值顺序累加，避免角色 HashMap 迭代次序影响建立同步组时的基准。
        for (i, sample) in samples.iter().enumerate() {
            let key = source(sample);
            let Some(clock) = self.entries.get(&key).filter(|clock| clock.driver == Some(i)) else { continue; };
            let id = prepared.mixing.rules[sample.rule].sync_group.as_ref().unwrap();
            let phase = self.phases.get_mut(id).unwrap();
            let duration = prepared.durations[key.0][key.1];
            if !phase.seeded && clock.visible && let Some(old) = clock.previous.filter(|time| *time > 0.) {
                phase.position = marker(sample).unwrap().phase(old, duration);
                phase.seeded = true;
            }
            let cycle = prepared.states[key.0][key.1].cycle_distance;
            let step = if sample.direction_degrees.is_some() && sample.value <= 0. { 0. }
                else { delta.map_or(0., |dt| inputs.sample_step(cycle, duration, dt)) };
            let weight = f64::from(sample.weight);
            if step.is_finite() { phase.weighted_step += weight * f64::from(step) / f64::from(duration); }
            phase.weight += weight;
        }
        for phase in self.phases.values_mut() {
            phase.seeded = true;
            phase.previous = phase.position;
            if phase.weight > 0. { phase.position += phase.weighted_step / phase.weight; }
        }
        for i in 0..samples.len() {
            let sample = &samples[i];
            if sample.additive { continue; }
            let key = source(sample);
            let Some(clock) = self.entries.get_mut(&key) else { continue; };
            let Some(driver) = clock.driver else { continue; };
            if samples[driver].rule != sample.rule { continue; }
            let Some(id) = &prepared.mixing.rules[sample.rule].sync_group else { continue; };
            let Some(feet) = marker(sample) else { continue; };
            let phase = &self.phases[id];
            let duration = prepared.durations[key.0][key.1];
            if driver == i {
                // 遮挡期间独立时钟仍在走。重新参与对齐时只继承组的支撑位置，
                // 不能把不可见的墙钟轮数带进实际采样、事件区间或播完条件。
                let previous = clock.previous.filter(|_| clock.visible);
                let (origin, seconds) = feet.interval(phase, previous, duration);
                clock.event_origin = Some(origin);
                clock.seconds = seconds;
            }
            samples[i].support_phase = Some((phase.position.fract() as f32).min(1.0_f32.next_down()));
        }
    }
}

#[test]
fn directional_unequal_cycles_join_before_the_first_left_contact_without_an_extra_lap() {
    let walk = FootMarkers { left: 0.25, right: 0.75 };
    let run = FootMarkers { left: 0.75, right: 0.125 };
    let previous = walk.phase(0.125, 1.);
    let phase = Phase { previous, position: previous + 0.25, ..default() };
    assert_eq!(walk.interval(&phase, Some(0.125), 1.), (0.125, 0.375));
    let (start, end) = run.interval(&phase, None, 0.5);
    assert_eq!((start, end), (0.296875, 0.421875));
    assert_eq!(run.phase(end, 0.5).fract(), phase.position.fract());
    let step = Phase { previous: 0., position: 0.5, ..default() };
    assert_eq!(run.interval(&step, None, 0.5), (0.375, 0.5625));
}
