//! 编译过渡索引并推进单个角色时钟。每层每次更新最多采用一条出边。

use std::collections::HashMap;
use std::sync::Arc;

use bevy::prelude::*;

use super::definition::*;
use super::playback::Blend;

#[derive(Component, Clone, Default, Debug)]
pub struct ControllerInputs {
    values: HashMap<String, Value>,
    paused: bool,
    step: Option<f32>,
    triggers_pending: bool,
    preview_clock: bool,
}

impl ControllerInputs {
    pub fn set_bool(&mut self, parameter: &str, value: bool) {
        self.set(parameter, Value::Bool(value));
    }
    pub fn set_float(&mut self, parameter: &str, value: f32) {
        if value.is_finite() {
            self.set(parameter, Value::Float(value));
        }
    }
    /// 一次性信号在下一次有效求值后清除。暂停期间可用单步消费同一信号。
    pub fn trigger(&mut self, parameter: &str) {
        self.set(parameter, Value::Trigger);
        self.triggers_pending = true;
    }
    pub fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
    }
    /// 作者视口可以在玩法世界暂停时继续演示。正式角色仍跟随游戏时钟。
    pub fn set_preview_clock(&mut self, preview: bool) {
        self.preview_clock = preview;
    }
    pub fn step(&mut self, seconds: f32) {
        if seconds.is_finite() && seconds > 0.0 {
            self.step = Some(seconds);
        }
    }
    pub fn value(&self, parameter: &str) -> Option<Value> {
        self.values.get(parameter).copied()
    }
    pub fn values(&self) -> impl Iterator<Item = (&str, Value)> + '_ {
        self.values
            .iter()
            .map(|(name, &value)| (name.as_str(), value))
    }
    pub fn condition_failure(
        &self,
        definition: &ControllerDefinition,
        transition: &Transition,
        finished: bool,
    ) -> Option<String> {
        if transition.exit_on_finish && !finished {
            return Some("等待当前动作播完".into());
        }
        transition.conditions.iter().find_map(|condition| {
            let Some(parameter) = definition
                .parameters
                .iter()
                .find(|p| p.id == condition.parameter)
            else {
                return Some(format!("参数 {} 不存在", condition.parameter));
            };
            let value = self.effective(parameter);
            (!satisfies(condition.test, value)).then(|| {
                format!(
                    "{}：当前 {}，需要 {}",
                    parameter.name,
                    shown(value),
                    expected(condition.test)
                )
            })
        })
    }

    pub(super) fn advance(&mut self, play_seconds: f32, real_seconds: f32) -> Option<f32> {
        let seconds = if self.preview_clock {
            real_seconds
        } else {
            play_seconds
        };
        self.step
            .take()
            .or_else(|| (!self.paused).then_some(seconds))
    }
    pub(super) fn consume_triggers(&mut self) {
        // 一次性信号的存储与连续值共用，仅在真正写入过 Trigger 时清理。
        if self.triggers_pending {
            self.values
                .retain(|_, value| !matches!(value, Value::Trigger));
            self.triggers_pending = false;
        }
    }
    fn set(&mut self, parameter: &str, value: Value) {
        if let Some(current) = self.values.get_mut(parameter) {
            *current = value;
        } else {
            self.values.insert(parameter.to_owned(), value);
        }
    }
    fn effective(&self, parameter: &Parameter) -> Option<Value> {
        self.value(&parameter.id)
            .filter(|value| {
                std::mem::discriminant(value) == std::mem::discriminant(&parameter.default)
            })
            .or_else(|| (!matches!(parameter.default, Value::Trigger)).then_some(parameter.default))
    }
}

fn satisfies(test: ConditionTest, value: Option<Value>) -> bool {
    match (test, value) {
        (ConditionTest::Triggered, Some(Value::Trigger)) => true,
        (ConditionTest::Bool(expected), Some(Value::Bool(value))) => expected == value,
        (ConditionTest::Greater(threshold), Some(Value::Float(value))) => value > threshold,
        (ConditionTest::Less(threshold), Some(Value::Float(value))) => value < threshold,
        _ => false,
    }
}

fn shown(value: Option<Value>) -> String {
    match value {
        Some(Value::Bool(value)) => if value { "是" } else { "否" }.into(),
        Some(Value::Float(value)) => format!("{value:.2}"),
        Some(Value::Trigger) => "已触发".into(),
        None => "未触发".into(),
    }
}

fn expected(test: ConditionTest) -> String {
    match test {
        ConditionTest::Bool(value) => shown(Some(Value::Bool(value))),
        ConditionTest::Greater(value) => format!("> {value:.2}"),
        ConditionTest::Less(value) => format!("< {value:.2}"),
        ConditionTest::Triggered => "触发".into(),
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct LayerStatus {
    pub kind: LayerKind,
    pub state: String,
    pub transition: Option<String>,
    /// 当前片段的归一化进度，可用于显示播放头及判别「播完」条件。
    pub progress: f32,
    pub finished: bool,
    pub blend_progress: f32,
    pub last_reason: Option<String>,
}

pub(super) struct Compiled {
    pub source: Arc<ControllerDefinition>,
    pub layers: Vec<CompiledLayer>,
}

pub(super) struct CompiledLayer {
    pub initial: usize,
    outgoing: Vec<Vec<Edge>>,
}

struct Edge {
    rule: usize,
    to: usize,
    parameters: Vec<usize>,
}

impl Compiled {
    pub fn new(definition: ControllerDefinition) -> Result<Self, String> {
        definition.validate()?;
        let parameters: HashMap<_, _> = definition
            .parameters
            .iter()
            .enumerate()
            .map(|(index, parameter)| (parameter.id.as_str(), index))
            .collect();
        let layers = definition
            .layers
            .iter()
            .map(|layer| {
                let states: HashMap<_, _> = layer
                    .states
                    .iter()
                    .enumerate()
                    .map(|(index, state)| (state.id.as_str(), index))
                    .collect();
                let mut outgoing: Vec<Vec<Edge>> = (0..states.len()).map(|_| Vec::new()).collect();
                for (rule, edge) in layer.transitions.iter().enumerate() {
                    outgoing[states[edge.from.as_str()]].push(Edge {
                        rule,
                        to: states[edge.to.as_str()],
                        parameters: edge
                            .conditions
                            .iter()
                            .map(|condition| parameters[condition.parameter.as_str()])
                            .collect(),
                    });
                }
                CompiledLayer {
                    initial: states[layer.initial.as_str()],
                    outgoing,
                }
            })
            .collect();
        Ok(Self {
            source: Arc::new(definition),
            layers,
        })
    }
}

pub(super) struct LayerClock {
    pub state: usize,
    pub weights: Blend<usize>,
    pub times: Vec<f32>,
    transition: Option<usize>,
}

impl LayerClock {
    pub fn new(layer: &CompiledLayer, count: usize) -> Self {
        Self {
            state: layer.initial,
            weights: Blend::new(Some(layer.initial)),
            times: vec![0.0; count],
            transition: None,
        }
    }
    pub fn restore(&mut self, state: usize, seconds: f32) {
        self.state = state;
        self.times[state] = seconds;
        self.weights = Blend::new(Some(state));
    }
    pub fn tick(
        &mut self,
        compiled: &Compiled,
        index: usize,
        durations: &[f32],
        inputs: &ControllerInputs,
        delta: f32,
    ) {
        let layer = &compiled.source.layers[index];
        for &(state, _) in self.weights.weights() {
            self.times[state] += delta;
        }
        // 新状态在过渡首帧从零开始。反向切回尚有权重的状态时保持它的动作相位。
        if let Some(edge) = compiled.layers[index].outgoing[self.state]
            .iter()
            .find(|edge| {
                let rule = &layer.transitions[edge.rule];
                (!rule.exit_on_finish || self.times[self.state] >= durations[self.state])
                    && rule.conditions.iter().zip(&edge.parameters).all(
                        |(condition, &parameter)| {
                            satisfies(
                                condition.test,
                                inputs.effective(&compiled.source.parameters[parameter]),
                            )
                        },
                    )
            })
        {
            if !self
                .weights
                .weights()
                .iter()
                .any(|(state, weight)| *state == edge.to && *weight > 0.0)
            {
                self.times[edge.to] = 0.0;
            }
            self.state = edge.to;
            self.transition = Some(edge.rule);
            self.weights
                .redirect(Some(edge.to), layer.transitions[edge.rule].blend_seconds);
        } else {
            self.weights.advance(delta);
        }
    }

    pub fn status(&self, layer: &Layer, durations: &[f32], status: &mut LayerStatus) {
        let state = &layer.states[self.state];
        let transition = self.transition.map(|rule| &layer.transitions[rule]);
        if status.state != state.id
            || status.transition.as_deref() != transition.map(|edge| edge.id.as_str())
        {
            status.state.clone_from(&state.id);
            status.transition = transition.map(|edge| edge.id.clone());
            status.last_reason = transition.map(|edge| {
                format!(
                    "{} → {}，{} 个条件满足",
                    edge.from,
                    edge.to,
                    edge.conditions.len()
                )
            });
        }
        let duration = durations[self.state];
        status.finished = self.times[self.state] >= duration;
        status.blend_progress = self.weights.progress();
        status.progress = if duration > 0.0 {
            sample_time(self.times[self.state], duration, state.looping) / duration
        } else {
            1.0
        };
    }
}

pub(super) fn sample_time(seconds: f32, duration: f32, looping: bool) -> f32 {
    if looping && duration > 0.0 {
        seconds.rem_euclid(duration)
    } else {
        seconds.min(duration).max(0.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn early_transitions_have_priority_and_running_has_hysteresis() {
        let compiled = Compiled::new(ControllerDefinition::humanoid_template()).unwrap();
        let durations = [1.0; 4];
        let mut clock = LayerClock::new(&compiled.layers[0], durations.len());
        let mut inputs = ControllerInputs::default();
        inputs.set_float("speed", 4.0);
        clock.tick(&compiled, 0, &durations, &inputs, 0.016);
        assert_eq!(clock.state, 1);
        clock.tick(&compiled, 0, &durations, &inputs, 0.016);
        assert_eq!(clock.state, 2);
        inputs.set_float("speed", 3.25);
        clock.tick(&compiled, 0, &durations, &inputs, 0.016);
        assert_eq!(clock.state, 2);
        inputs.set_float("speed", 0.0);
        inputs.set_bool("grounded", false);
        clock.tick(&compiled, 0, &durations, &inputs, 0.016);
        assert_eq!(clock.state, 3);
    }

    #[test]
    fn paused_trigger_waits_for_step_and_one_shot_exits() {
        let compiled = Compiled::new(ControllerDefinition::humanoid_template()).unwrap();
        let durations = [0.0, 0.4];
        let mut clock = LayerClock::new(&compiled.layers[1], durations.len());
        let mut inputs = ControllerInputs::default();
        inputs.set_paused(true);
        inputs.trigger("attack");
        assert_eq!(inputs.advance(1.0, 1.0), None);
        inputs.step(0.01);
        let delta = inputs.advance(1.0, 1.0).unwrap();
        clock.tick(&compiled, 1, &durations, &inputs, delta);
        inputs.consume_triggers();
        assert_eq!(clock.state, 1);
        clock.tick(&compiled, 1, &durations, &inputs, 0.4);
        assert_eq!(clock.state, 0);
        clock.tick(&compiled, 1, &durations, &inputs, 0.01);
        assert_eq!(clock.state, 0);
    }
}
