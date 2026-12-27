//! 编译过渡索引并推进单个角色时钟。每层每次更新最多采用一条出边。

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use bevy::prelude::*;

use super::definition::*;
use super::playback::Blend;

#[derive(Debug)]
struct PreviewSelection {
    layer: LayerKind,
    state: String,
    revision: u64,
}

/// 宿主时间轴通过稳定状态 ID 取片段。窗口 ID 在同一次条块播放中保持不变。
/// `set_action_window` 沿用旧动作层入口；`set_member_windows` 可驱动任意组成员。
#[derive(Clone, Debug, PartialEq)]
pub struct ActionStateWindow {
    pub id: u64,
    pub state: Arc<str>,
    /// 宿主提供条块局部秒数。播放器按状态配置取循环位置或终点。
    pub seconds: f32,
    /// 条块退出后沿最后一次倍速取样，直到淡出结束。
    pub playback_rate: f32,
    /// 混合按控制器时间计秒，与剪辑取样倍速独立。
    pub blend_in: f32,
    pub blend_out: f32,
}

#[derive(Component, Clone, Default, Debug)]
pub struct ControllerInputs {
    values: HashMap<String, Value>,
    next_movement: Option<String>,
    pub(super) ground_distance: Option<f32>,
    next_action: Option<String>,
    action_window: Option<ActionStateWindow>,
    member_windows: Vec<(LayerKind, ActionStateWindow)>,
    state_activity: HashMap<LayerKind, HashMap<String, bool>>,
    paused: bool,
    preview_paused_layers: [bool; 2],
    preview_stopped_layers: [bool; 2],
    preview_action_disabled: bool,
    step: Option<f32>,
    triggers_pending: bool,
    preview_clock: bool,
    preview_restart: u64,
    preview_selection: Option<Arc<PreviewSelection>>,
    preview_overlays: Option<Arc<[(LayerKind, String)]>>,
    preview_paused_overlays: HashMap<LayerKind, HashSet<String>>,
}

impl ControllerInputs {
    /// 角色本帧实际走过的地面距离（模型单位）。默认按时间播放，预览和未标定片段不受影响。
    pub fn set_ground_distance(&mut self, distance: Option<f32>) {
        self.ground_distance = distance.filter(|d| d.is_finite() && *d >= 0.);
    }

    pub(super) fn sample_step(&self, cycle: Option<f32>, duration: f32, delta: f32) -> f32 {
        match (self.ground_distance, cycle) {
            (Some(distance), Some(stride)) if !self.preview_clock => distance / stride * duration,
            _ => delta,
        }
    }

    pub fn set_bool(&mut self, parameter: &str, value: bool) {
        self.set(parameter, Value::Bool(value));
    }
    pub fn set_float(&mut self, parameter: &str, value: f32) {
        if value.is_finite() {
            self.set(parameter, Value::Float(value));
        }
    }
    /// 指定通用状态轨或旧版移动层目标，接收状态 ID 或唯一显示名。同一目标不会重播。
    /// 无效或歧义目标保留当前播放并写入回执，可改正目标或调用 `clear_next`。
    pub fn set_next(&mut self, state: &str) {
        Self::set_request(&mut self.next_movement, state);
    }
    /// 交回移动层的目标选择，下一帧继续按当前状态的条件自动切换。
    pub fn clear_next(&mut self) {
        self.next_movement = None;
    }
    pub(super) fn requested_state(&self) -> Option<&str> {
        self.next_movement.as_deref()
    }
    /// 独立指定动作层目标，接收本层状态 ID 或唯一显示名。主体轨继续按自己的目标播放。
    /// 请求持续到清除。重复请求同一状态时，动作保持当前进度。
    pub fn set_next_action(&mut self, state: &str) {
        Self::set_request(&mut self.next_action, state);
    }
    /// 交回动作层的目标选择，下一次求值恢复按当前状态的出边自动切换。
    pub fn clear_next_action(&mut self) {
        self.next_action = None;
    }
    /// 返回宿主提供的动作目标，可用于读取当前请求的 ID 或显示名。
    pub fn requested_action(&self) -> Option<&str> {
        self.next_action.as_deref()
    }
    /// 宿主逐帧提交条块的局部时间；传入 `None` 时按最后一次窗口设置淡出。
    /// 仍由旧 `ControllerAction` 组件驱动的角色继续采用其原节点入口。
    pub fn set_action_window(&mut self, window: Option<ActionStateWindow>) {
        self.action_window = window;
    }
    pub(super) fn action_window(&self) -> Option<&ActionStateWindow> {
        self.action_window.as_ref()
    }
    /// 驱动组合中各成员的技能条块。成员须已在当前状态或组中，组合关系仍由文档决定。
    /// 同一成员可更新局部秒数、倍速；换条块 ID 只重播该成员。移除窗口后按其设置淡出。
    /// 暂停期间冻结取样与淡化；空列表交还所有条块，其他成员继续自己的时间。
    pub fn set_member_windows(&mut self, windows: &[(LayerKind, ActionStateWindow)]) {
        self.member_windows.clear();
        self.member_windows.extend_from_slice(windows);
    }
    pub(super) fn member_windows(&self) -> &[(LayerKind, ActionStateWindow)] {
        &self.member_windows
    }
    /// 用同一控制器中的稳定状态 ID 报告玩法状态，例如腾空是否仍在持续。
    /// 落地时即使跳跃动画仍在播放，也应报告为 `false`。
    pub fn set_state_active(&mut self, layer: LayerKind, state: &str, active: bool) {
        let states = self.state_activity.entry(layer).or_default();
        if let Some(current) = states.get_mut(state) {
            *current = active;
        } else {
            states.insert(state.to_owned(), active);
        }
    }
    /// 清除指定状态的活动值，使依赖它的切换等待下一次上报。
    pub fn clear_state_active(&mut self, layer: LayerKind, state: &str) {
        if let Some(states) = self.state_activity.get_mut(&layer) {
            states.remove(state);
        }
    }
    /// 未上报的状态返回 `None`。
    pub fn state_active(&self, layer: LayerKind, state: &str) -> Option<bool> {
        self.state_activity.get(&layer)?.get(state).copied()
    }
    /// 一次性信号在下一次有效求值后清除。暂停期间可用单步消费同一信号。
    pub fn trigger(&mut self, parameter: &str) {
        self.set(parameter, Value::Trigger);
        self.triggers_pending = true;
    }
    pub fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
    }
    /// 冻结作者预览指定层的取样时间和过渡。通用基础层和旧版移动层共用主体时钟开关。
    pub fn set_preview_layer_paused(&mut self, layer: LayerKind, paused: bool) {
        self.preview_paused_layers[usize::from(layer == LayerKind::Action)] = paused;
    }
    pub(super) fn preview_layer_paused(&self, layer: LayerKind) -> bool {
        self.preview_paused_layers[usize::from(layer == LayerKind::Action)]
    }
    /// 停止作者预览的一层，清除其取样；再次请求时从头播放，其他层不受影响。
    pub fn set_preview_layer_stopped(&mut self, layer: LayerKind, stopped: bool) {
        self.preview_stopped_layers[usize::from(layer == LayerKind::Action)] = stopped;
    }
    pub(super) fn preview_layer_stopped(&self, layer: LayerKind) -> bool {
        self.preview_clock && self.preview_stopped_layers[usize::from(layer == LayerKind::Action)]
    }
    pub(super) fn preview_stopped(&self) -> bool {
        self.preview_clock && self.preview_stopped_layers == [true; 2]
    }
    /// 旧动作层可从作者组合中移除，主体状态和旧文档均不受影响。
    pub fn set_preview_action_disabled(&mut self, disabled: bool) {
        self.preview_action_disabled = disabled;
    }
    pub(super) fn preview_action_disabled(&self) -> bool {
        self.preview_clock && self.preview_action_disabled
    }
    /// 作者视口可以在玩法世界暂停时继续演示。正式角色仍跟随游戏时钟。
    pub fn set_preview_clock(&mut self, preview: bool) {
        self.preview_clock = preview;
    }
    /// 作者停止主体并保留其他成员时清空原层。只在修订变化时处理，不重置其他状态的独立时间。
    pub fn reset_preview_layers(&mut self, revision: u64) { self.preview_restart = revision; }
    pub(super) fn preview_restart(&self) -> u64 { self.preview_restart }
    pub(super) fn uses_preview_clock(&self) -> bool {
        self.preview_clock
    }
    /// 逐状态预览沿用已配置的过渡时长。视口再次点同一状态时传入新修订可重新播放。
    pub fn set_preview_state(&mut self, selection: Option<(LayerKind, &str, u64)>) {
        let Some((layer, state, revision)) = selection else {
            self.preview_selection = None;
            return;
        };
        if self.preview_selection.as_ref().is_none_or(|current| {
            current.layer != layer || current.state != state || current.revision != revision
        }) {
            self.preview_selection = Some(Arc::new(PreviewSelection {
                layer,
                state: state.to_owned(),
                revision,
            }));
        }
    }
    pub(super) fn manual_preview(&self) -> bool {
        self.preview_clock && self.preview_selection.is_some()
    }
    /// 组合状态独立于主体目标和自动出边，可由游戏或作者预览调用。
    pub fn set_overlays(&mut self, states: &[(LayerKind, String)]) {
        if self.preview_overlays.as_deref().unwrap_or_default() != states {
            self.preview_overlays = (!states.is_empty()).then(|| Arc::from(states));
        }
    }
    /// 保留旧的作者预览入口，与游戏使用相同的组合播放器。
    pub fn set_preview_overlays(&mut self, states: &[(LayerKind, String)]) {
        self.set_overlays(states);
    }
    pub(super) fn preview_overlays(&self) -> Option<&Arc<[(LayerKind, String)]>> {
        self.preview_overlays.as_ref()
    }
    /// 每个临时叠加拥有独立时钟；暂停只冻结该动作，其他动作继续播放。
    pub fn set_preview_paused_overlays(&mut self, states: &[(LayerKind, String)]) {
        self.preview_paused_overlays.clear();
        for (layer, state) in states {
            self.preview_paused_overlays.entry(*layer).or_default().insert(state.clone());
        }
    }
    /// 暂停指定组合动作，传空列表可继续全部组合动作。
    pub fn set_paused_overlays(&mut self, states: &[(LayerKind, String)]) {
        self.set_preview_paused_overlays(states);
    }
    pub(super) fn preview_overlay_paused(&self, layer: LayerKind, state: &str) -> bool {
        self.preview_paused_overlays.get(&layer).is_some_and(|states| states.contains(state))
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
    /// 说明规则尚未能自动切换的原因。
    pub fn condition_failure(
        &self,
        definition: &ControllerDefinition,
        transition: &Transition,
        finished: bool,
        _current_states: &[(LayerKind, &str)],
    ) -> Option<String> {
        if !has_automatic_trigger(transition) {
            return Some("仅混合，等待指定目标".into());
        }
        if transition.exit_on_finish && !finished {
            return Some("等待当前动作播完".into());
        }
        transition.conditions.iter().find_map(|condition| match condition {
            Condition::Parameter { parameter, test } => {
                let Some(parameter) = definition.parameters.iter().find(|p| p.id == *parameter) else {
                    return Some(format!("参数 {parameter} 不存在"));
                };
                let value = self.effective(parameter);
                (!satisfies(*test, value)).then(|| {
                    format!("{}：当前 {}，需要 {}", parameter.name, shown(value), expected(*test))
                })
            }
            Condition::State { layer, state, active } => {
                let failure = state_failure(self.state_active(*layer, state), *active)?;
                let name = definition.layers.iter().find(|item| item.kind == *layer)
                    .and_then(|item| item.states.iter().find(|item| item.id == *state))
                    .map_or(state.as_str(), |item| item.name.as_str());
                Some(failure.describe(*layer, name))
            }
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
    fn set_request(target: &mut Option<String>, state: &str) {
        let target = target.get_or_insert_with(String::new);
        if target.as_str() != state {
            target.clear();
            target.push_str(state);
        }
    }
    fn set(&mut self, parameter: &str, value: Value) {
        if let Some(current) = self.values.get_mut(parameter) {
            *current = value;
        } else {
            self.values.insert(parameter.to_owned(), value);
        }
    }
    pub(super) fn effective(&self, parameter: &Parameter) -> Option<Value> {
        self.value(&parameter.id)
            .filter(|value| {
                std::mem::discriminant(value) == std::mem::discriminant(&parameter.default)
            })
            .or_else(|| (!matches!(parameter.default, Value::Trigger)).then_some(parameter.default))
    }
}

fn has_automatic_trigger(transition: &Transition) -> bool {
    // 混合时间决定如何切换，只有条件或播完再切决定何时自动切换。
    transition.exit_on_finish || !transition.conditions.is_empty()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StateFailure {
    Unreported,
    Mismatch { actual: bool, expected: bool },
}

fn state_failure(value: Option<bool>, expected: bool) -> Option<StateFailure> {
    match value {
        None => Some(StateFailure::Unreported),
        Some(actual) if actual != expected => Some(StateFailure::Mismatch { actual, expected }),
        Some(_) => None,
    }
}

impl StateFailure {
    fn describe(self, layer: LayerKind, name: &str) -> String {
        let layer = match layer {
            LayerKind::Base => "",
            LayerKind::Movement => "移动层",
            LayerKind::Action => "动作层",
        };
        match self {
            Self::Unreported => format!("尚未提供{layer}「{name}」状态"),
            Self::Mismatch { actual, expected } => {
                let actual = if actual { "是" } else { "否" };
                let expected = if expected { "是" } else { "否" };
                format!("{layer}「{name}」：当前 {actual}，需要 {expected}")
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RequestBlocker {
    UnknownTarget,
    AmbiguousTarget,
    WaitForFinish,
    MissingActionClip,
    InvalidActionWindow,
    State { layer: usize, state: usize, failure: StateFailure },
}

impl RequestBlocker {
    pub(super) fn describe(self, compiled: &Compiled, target: &str) -> String {
        match self {
            Self::UnknownTarget => format!("找不到目标状态「{target}」"),
            Self::AmbiguousTarget => format!("多个状态名为「{target}」，请使用状态 ID"),
            Self::WaitForFinish => "等待当前动作播完".into(),
            Self::MissingActionClip => format!("动作状态「{target}」未绑定动画片段"),
            Self::InvalidActionWindow => format!("动作状态「{target}」的条块时间、倍速或混合时长无效"),
            Self::State { layer, state, failure } => {
                let layer = &compiled.source.layers[layer];
                failure.describe(layer.kind, &layer.states[state].name)
            }
        }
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
    pub authored: Arc<ControllerDefinition>,
    pub source: Arc<ControllerDefinition>,
    pub layers: Vec<CompiledLayer>,
}

pub(super) struct CompiledLayer {
    pub initial: usize,
    states: HashMap<String, usize>,
    names: HashMap<String, Option<usize>>,
    outgoing: Vec<Vec<Edge>>,
}

// 未设入口的通用轨保持空闲，不能把数组首项偷偷当成默认状态。
pub(super) const NO_STATE: usize = usize::MAX;

impl CompiledLayer {
    pub(super) fn contains_state(&self, id: &str) -> bool {
        self.state_index(id).is_some()
    }

    pub(super) fn state_index(&self, id: &str) -> Option<usize> {
        self.states.get(id).copied()
    }

    fn target(&self, state: &str) -> Result<usize, RequestBlocker> {
        if let Some(target) = self.state_index(state) {
            return Ok(target);
        }
        match self.names.get(state) {
            Some(Some(target)) => Ok(*target),
            Some(None) => Err(RequestBlocker::AmbiguousTarget),
            None => Err(RequestBlocker::UnknownTarget),
        }
    }
}

struct Edge {
    rule: usize,
    targets: Vec<usize>,
    conditions: Vec<CompiledCondition>,
}

enum CompiledCondition {
    Parameter { index: usize, test: ConditionTest },
    State { layer: usize, state: usize, active: bool },
}

impl CompiledCondition {
    fn satisfied(&self, compiled: &Compiled, inputs: &ControllerInputs) -> bool {
        match *self {
            Self::Parameter { index, test } => {
                satisfies(test, inputs.effective(&compiled.source.parameters[index]))
            }
            Self::State { .. } => self.request_blocker(compiled, inputs).is_none(),
        }
    }

    fn request_blocker(&self, compiled: &Compiled, inputs: &ControllerInputs) -> Option<RequestBlocker> {
        let Self::State { layer, state, active } = *self else { return None; };
        let source = &compiled.source.layers[layer];
        state_failure(inputs.state_active(source.kind, &source.states[state].id), active)
            .map(|failure| RequestBlocker::State { layer, state, failure })
    }
}

impl Compiled {
    pub fn new(mut definition: ControllerDefinition) -> Result<Self, String> {
        definition.validate()?;
        let authored = Arc::new(definition.clone());
        // 组和状态进入同一个目标索引，复用原条件、播完门与交叉淡化，不维护第二套状态机。
        for group in &authored.groups {
            let layer = definition.layers.iter_mut().find(|layer| layer.kind == group.layer).unwrap();
            layer.states.push(super::definition::State { id: group.id.clone(), name: group.name.clone(),
                clip: None, looping: group.members.iter().any(|member| member.looping),
                position: [0., 0.], mask: super::definition::Mask::FullBody });
        }
        let parameters: HashMap<_, _> = definition
            .parameters
            .iter()
            .enumerate()
            .map(|(index, parameter)| (parameter.id.as_str(), index))
            .collect();
        let mut layers: Vec<_> = definition
            .layers
            .iter()
            .map(|layer| {
                let states: HashMap<_, _> = layer
                    .states
                    .iter()
                    .enumerate()
                    .map(|(index, state)| (state.id.clone(), index))
                    .collect();
                let mut names = HashMap::with_capacity(states.len());
                for (index, state) in layer.states.iter().enumerate() {
                    // 编辑器允许同名状态。只接受唯一的显示名，稳定 ID 始终可用。
                    names
                        .entry(state.name.clone())
                        .and_modify(|entry| *entry = None)
                        .or_insert(Some(index));
                }
                CompiledLayer {
                    initial: states.get(layer.initial.as_str()).copied().unwrap_or(NO_STATE),
                    states,
                    names,
                    outgoing: Vec::new(),
                }
            })
            .collect();
        for (index, layer) in definition.layers.iter().enumerate() {
            let states = &layers[index].states;
            let mut outgoing: Vec<Vec<Edge>> = (0..states.len()).map(|_| Vec::new()).collect();
            for (rule, edge) in layer.transitions.iter().enumerate() {
                // 作者可以先保存规则、随后再关联目标；未关联规则不进入运行索引。
                if edge.targets.is_empty() { continue; }
                let conditions = edge.conditions.iter().map(|condition| match condition {
                    Condition::Parameter { parameter, test } => CompiledCondition::Parameter {
                        index: parameters[parameter.as_str()],
                        test: *test,
                    },
                    Condition::State { layer, state, active } => {
                        // 跨层引用已在文档加载时验证，播放时按预编译身份查上报值。
                        let layer = definition.layers.iter().position(|item| item.kind == *layer).unwrap();
                        CompiledCondition::State { layer, state: layers[layer].states[state.as_str()], active: *active }
                    }
                }).collect();
                outgoing[states[edge.from.as_str()]].push(Edge {
                    rule,
                    targets: edge.targets.iter().map(|target| states[target.as_str()]).collect(),
                    conditions,
                });
            }
            layers[index].outgoing = outgoing;
        }
        Ok(Self {
            authored,
            source: Arc::new(definition),
            layers,
        })
    }
}

pub(super) struct LayerClock {
    pub state: usize,
    pub weights: Blend<usize>,
    pub times: Vec<f32>,
    /// 每次进入同步组时由首个有贡献的样本定起点。成员可能早已在后台计时，零秒也可能是有效起点。
    pub group_sampled: Vec<bool>,
    transition: Option<usize>,
    requested_transition: bool,
    preview_selection: Option<Arc<PreviewSelection>>,
    last_status_was_manual: bool,
}

impl LayerClock {
    pub fn new(layer: &CompiledLayer, count: usize) -> Self {
        Self {
            state: layer.initial,
            weights: Blend::new((layer.initial != NO_STATE).then_some(layer.initial)),
            times: vec![0.0; count],
            group_sampled: vec![false; count],
            transition: None,
            requested_transition: false,
            preview_selection: None,
            last_status_was_manual: false,
        }
    }
    pub fn restore(&mut self, state: usize, seconds: f32) {
        self.state = state;
        if let Some(time) = self.times.get_mut(state) {
            *time = seconds;
            self.group_sampled[state] = seconds != 0.;
        }
        self.weights = Blend::new((state != NO_STATE).then_some(state));
        self.transition = None;
        self.requested_transition = false;
    }

    pub fn remap(&self, old: &Layer, next: &Layer, compiled: &CompiledLayer) -> Option<Self> {
        let map = |index: usize| {
            let previous = old.states.get(index)?;
            let &index = compiled.states.get(previous.id.as_str())?;
            let state = &next.states[index];
            (state.clip == previous.clip && state.looping == previous.looping && state.mask == previous.mask)
                .then_some(index)
        };
        let state = map(self.state)?;
        let weights = self.weights.remap(map)?;
        let transition = match self.transition {
            // 活动边的条件、方案或目标改变时沿用原安全重建；无关边与改名不截断混合。
            Some(index) => Some(next.transitions.iter().position(|edge| old.transitions.get(index) == Some(edge))?),
            None => None,
        };
        let mut times = vec![0.; next.states.len()];
        let mut group_sampled = vec![false; next.states.len()];
        for (index, &seconds) in self.times.iter().enumerate() {
            if let Some(new) = map(index) {
                times[new] = seconds;
                group_sampled[new] = self.group_sampled[index];
            }
        }
        Some(Self { state, weights, times, group_sampled, transition, requested_transition: self.requested_transition,
            preview_selection: self.preview_selection.clone(), last_status_was_manual: self.last_status_was_manual })
    }

    fn reset_preview(&mut self, initial: usize, manual: bool) {
        if !manual && self.preview_selection.take().is_some() {
            // 切回规则测试时，从编排的默认状态开始，避免把手动点播当成规则结果。
            self.restore(initial, 0.0);
        }
    }

    #[cfg(test)]
    pub fn tick(
        &mut self,
        compiled: &Compiled,
        index: usize,
        durations: &[f32],
        inputs: &ControllerInputs,
        delta: f32,
    ) -> Option<RequestBlocker> {
        self.tick_with_nodes(compiled, index, durations, &[], inputs, delta, |_| false)
    }

    pub fn tick_with_nodes(
        &mut self,
        compiled: &Compiled,
        index: usize,
        durations: &[f32],
        nodes: &[super::prepare::Nodes],
        inputs: &ControllerInputs,
        delta: f32,
        synchronized: impl Fn(usize) -> bool,
    ) -> Option<RequestBlocker> {
        let layer = &compiled.source.layers[index];
        let compiled_layer = &compiled.layers[index];
        let selection = inputs.preview_selection.as_ref().filter(|_| inputs.preview_clock);
        self.reset_preview(compiled_layer.initial, selection.is_some());
        for &(state, _) in self.weights.weights() {
            // 淡出中的同步组也只按实际采样区间走时。反向切回时会继承该进度，不能先用墙钟判定播完。
            if synchronized(state) { continue; }
            let cycle = nodes.get(state).and_then(|node| node.cycle_distance);
            self.times[state] += inputs.sample_step(cycle, durations[state], delta);
        }
        if let Some(selection) = selection {
            // 只有新点击会改变目标。其他层保持正在预览的状态，所有层暂停自动选边。
            if self.preview_selection.as_ref().is_none_or(|seen| !Arc::ptr_eq(seen, selection)) {
                self.preview_selection = Some(selection.clone());
                if selection.layer == layer.kind
                    && let Some(&target) = compiled_layer.states.get(&selection.state)
                {
                    if target != self.state {
                        self.switch_to(layer, compiled_layer, target);
                        return None;
                    }
                    self.restore(target, 0.0);
                }
            }
            self.weights.advance(delta);
            return None;
        }
        let finished = self.times.get(self.state).zip(durations.get(self.state)).is_some_and(|(time, duration)| time >= duration);
        let request = match layer.kind {
            LayerKind::Base | LayerKind::Movement => inputs.requested_state(),
            LayerKind::Action => inputs.requested_action(),
        };
        if let Some(request) = request {
            return self.tick_request(compiled, index, inputs, request, finished, delta);
        }
        if self.state == NO_STATE { return None; }
        if let Some(edge) = compiled_layer.outgoing[self.state]
            .iter()
            .find(|edge| {
                let rule = &layer.transitions[edge.rule];
                has_automatic_trigger(rule)
                    && (!rule.exit_on_finish || finished)
                    && edge.conditions.iter().all(|condition| condition.satisfied(compiled, inputs))
            })
        {
            self.begin_transition(layer, edge.rule, edge.targets[0]);
        } else {
            self.weights.advance(delta);
        }
        None
    }

    fn tick_request(
        &mut self,
        compiled: &Compiled,
        index: usize,
        inputs: &ControllerInputs,
        request: &str,
        finished: bool,
        delta: f32,
    ) -> Option<RequestBlocker> {
        let layer = &compiled.source.layers[index];
        let compiled_layer = &compiled.layers[index];
        let target = match compiled_layer.target(request) {
            Ok(target) => target,
            Err(blocker) => {
                self.weights.advance(delta);
                return Some(blocker);
            }
        };
        if self.state == NO_STATE {
            self.restore(target, 0.0);
            return None;
        }
        if target == self.state {
            self.weights.advance(delta);
            return None;
        }

        // 用同一次判断执行切换或回报等待原因。旧参数只用于自动选边。
        let mut first_blocker = None;
        for edge in compiled_layer.outgoing[self.state].iter().filter(|edge| edge.targets.contains(&target)) {
            let rule = &layer.transitions[edge.rule];
            let blocker = (rule.exit_on_finish && !finished).then_some(RequestBlocker::WaitForFinish)
                .or_else(|| edge.conditions.iter().find_map(|condition| condition.request_blocker(compiled, inputs)));
            if let Some(blocker) = blocker {
                first_blocker.get_or_insert(blocker);
            } else {
                self.begin_transition(layer, edge.rule, target);
                self.requested_transition = true;
                return None;
            }
        }
        if first_blocker.is_none() {
            self.restore(target, 0.0);
        } else {
            self.weights.advance(delta);
        }
        first_blocker
    }

    fn switch_to(&mut self, layer: &Layer, compiled_layer: &CompiledLayer, target: usize) {
        if self.state == NO_STATE { self.restore(target, 0.0); return; }
        if let Some(edge) = compiled_layer.outgoing[self.state]
            .iter()
            .find(|edge| edge.targets.contains(&target))
        {
            self.begin_transition(layer, edge.rule, target);
        } else {
            self.restore(target, 0.0);
        }
    }

    fn begin_transition(&mut self, layer: &Layer, rule: usize, target: usize) {
        // 新状态从零开始。反向切回尚有权重的状态时，保留该动作相位及当前混合权重。
        if !self.weights.weights().iter().any(|(state, weight)| *state == target && *weight > 0.0) {
            self.times[target] = 0.0;
            self.group_sampled[target] = false;
        }
        self.state = target;
        self.transition = Some(rule);
        self.requested_transition = false;
        self.weights.redirect(Some(target), layer.transitions[rule].blend_seconds);
    }

    pub fn status(&mut self, layer: &Layer, durations: &[f32], status: &mut LayerStatus) {
        if self.state == NO_STATE {
            status.state.clear();
            status.transition = None;
            status.progress = 0.0;
            status.finished = false;
            status.blend_progress = 1.0;
            status.last_reason = None;
            return;
        }
        let state = &layer.states[self.state];
        let transition = self.transition.map(|rule| &layer.transitions[rule]);
        let manual = self.preview_selection.is_some();
        if status.state != state.id
            || status.transition.as_deref() != transition.map(|edge| edge.id.as_str())
            || self.last_status_was_manual != manual
        {
            self.last_status_was_manual = manual;
            status.state.clone_from(&state.id);
            status.transition = transition.map(|edge| edge.id.clone());
            status.last_reason = transition.map(|edge| {
                if manual {
                    format!("{} → {}，手动预览", edge.from, state.id)
                } else if self.requested_transition {
                    format!("{} → {}，玩法指定", edge.from, state.id)
                } else {
                    format!("{} → {}，{} 个条件满足", edge.from, state.id, edge.conditions.len())
                }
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

    fn base_definition() -> ControllerDefinition {
        let mut definition = ControllerDefinition::empty();
        definition.layers.push(Layer {
            kind: LayerKind::Base,
            initial: String::new(),
            states: ["first", "second"].into_iter().map(|id| super::super::definition::State {
                id: id.into(), name: id.into(), clip: None, looping: true,
                position: [0.0, 0.0], mask: Mask::FullBody,
            }).collect(),
            transitions: Vec::new(),
        });
        definition
    }

    #[test]
    fn only_calibrated_cycles_advance_by_distance_and_ignore_stalled_motion() {
        let mut inputs = ControllerInputs::default();
        assert_eq!(inputs.sample_step(Some(2.), 0.8, 0.1), 0.1);
        inputs.set_ground_distance(Some(0.5));
        assert_eq!(inputs.sample_step(Some(2.), 0.8, 0.1), 0.2);
        assert_eq!(inputs.sample_step(None, 0.8, 0.1), 0.1);
        inputs.set_ground_distance(Some(0.));
        assert_eq!(inputs.sample_step(Some(2.), 0.8, 0.1), 0.);
        inputs.set_preview_clock(true);
        assert_eq!(inputs.sample_step(Some(2.), 0.8, 0.1), 0.1);
        inputs.set_preview_clock(false);
        inputs.set_ground_distance(Some(f32::NAN));
        assert_eq!(inputs.sample_step(Some(2.), 0.8, 0.1), 0.1);
    }

    #[test]
    fn base_without_entry_is_idle_until_an_explicit_request() {
        assert!(Compiled::new(ControllerDefinition::empty()).unwrap().layers.is_empty());
        let compiled = Compiled::new(base_definition()).unwrap();
        let mut clock = LayerClock::new(&compiled.layers[0], 2);
        let mut inputs = ControllerInputs::default();
        assert!(clock.weights.weights().is_empty());
        assert_eq!(clock.tick(&compiled, 0, &[1.0, 1.0], &inputs, 0.1), None);
        assert_eq!(clock.state, NO_STATE);
        inputs.set_next("missing");
        assert_eq!(clock.tick(&compiled, 0, &[1.0, 1.0], &inputs, 0.1), Some(RequestBlocker::UnknownTarget));
        assert!(clock.weights.weights().is_empty());
        inputs.set_next("second");
        assert_eq!(clock.tick(&compiled, 0, &[1.0, 1.0], &inputs, 0.1), None);
        assert_eq!(clock.state, 1);
        assert_eq!(clock.weights.weights(), &[(1, 1.0)]);
    }

    #[test]
    fn legacy_tracks_allow_no_entry_and_unlinked_author_rules() {
        for kind in [LayerKind::Movement, LayerKind::Action] {
            let mut definition = base_definition();
            definition.layers[0].kind = kind;
            let compiled = Compiled::new(definition.clone()).unwrap();
            let mut clock = LayerClock::new(&compiled.layers[0], 2);
            let mut inputs = ControllerInputs::default();
            assert_eq!(clock.tick(&compiled, 0, &[1., 1.], &inputs, 0.1), None);
            assert_eq!(clock.state, NO_STATE);
            if kind.is_primary() { inputs.set_next("second"); }
            else { inputs.set_preview_clock(true); inputs.set_preview_state(Some((kind, "second", 1))); }
            clock.tick(&compiled, 0, &[1., 1.], &inputs, 0.1);
            assert_eq!(clock.state, 1);
            definition.layers[0].initial = "first".into();
            definition.layers[0].transitions.push(Transition { id: "unlinked".into(), from: "first".into(), targets: Vec::new(),
                conditions: Vec::new(), blend_seconds: 0., exit_on_finish: false });
            let reopened = serde_json::from_str(&serde_json::to_string(&definition).unwrap()).unwrap();
            assert!(Compiled::new(reopened).unwrap().layers[0].outgoing[0].is_empty());
            definition.layers[0].states.clear();
            definition.layers[0].initial.clear();
            definition.layers[0].transitions.clear();
            let compiled = Compiled::new(definition).unwrap();
            assert_eq!(LayerClock::new(&compiled.layers[0], 0).state, NO_STATE);
        }
    }

    #[test]
    fn unlinked_base_rule_survives_save_but_does_not_gate_requests() {
        let mut definition = base_definition();
        let layer = &mut definition.layers[0];
        layer.initial = "first".into();
        layer.transitions.push(Transition {
            id: "draft".into(), from: "first".into(), targets: Vec::new(),
            conditions: vec![Condition::State { layer: LayerKind::Base, state: "second".into(), active: false }],
            blend_seconds: 0.4, exit_on_finish: false,
        });
        let reopened = serde_json::from_str(&serde_json::to_string(&definition).unwrap()).unwrap();
        let compiled = Compiled::new(reopened).unwrap();
        assert!(compiled.layers[0].outgoing[0].is_empty());
        let mut clock = LayerClock::new(&compiled.layers[0], 2);
        let mut inputs = ControllerInputs::default();
        inputs.set_next("second");
        assert_eq!(clock.tick(&compiled, 0, &[1.0, 1.0], &inputs, 0.1), None);
        assert_eq!(clock.weights.weights(), &[(1, 1.0)]);
        definition.layers[0].transitions[0].targets = vec!["missing".into()];
        assert!(definition.validate().is_err());
    }

    #[test]
    fn empty_base_track_remains_idle_and_reports_unknown_request() {
        let mut definition = base_definition();
        definition.layers[0].states.clear();
        let compiled = Compiled::new(definition).unwrap();
        let mut clock = LayerClock::new(&compiled.layers[0], 0);
        let mut inputs = ControllerInputs::default();
        assert_eq!(clock.tick(&compiled, 0, &[], &inputs, 0.1), None);
        inputs.set_next("missing");
        assert_eq!(clock.tick(&compiled, 0, &[], &inputs, 0.1), Some(RequestBlocker::UnknownTarget));
        assert!(clock.weights.weights().is_empty());
    }

    #[test]
    fn multi_target_rule_shares_guards_and_blend_and_reports_the_chosen_target() {
        let mut definition = base_definition();
        let layer = &mut definition.layers[0];
        let mut third = layer.states[1].clone();
        third.id = "third".into();
        third.name = "third".into();
        layer.states.push(third);
        layer.initial = "first".into();
        layer.transitions.push(Transition {
            id: "shared".into(), from: "first".into(), targets: vec!["third".into(), "second".into()],
            conditions: vec![Condition::State { layer: LayerKind::Base, state: "first".into(), active: false }],
            blend_seconds: 0.4, exit_on_finish: true,
        });
        let compiled = Compiled::new(definition).unwrap();
        let layer = &compiled.source.layers[0];
        let durations = [1.0; 3];
        for (request, chosen) in [(Some("second"), 1), (Some("third"), 2), (None, 2)] {
            let mut clock = LayerClock::new(&compiled.layers[0], 3);
            let mut inputs = ControllerInputs::default();
            if let Some(target) = request { inputs.set_next(target); }
            assert_eq!(clock.tick(&compiled, 0, &durations, &inputs, 0.5),
                request.map(|_| RequestBlocker::WaitForFinish));
            assert!(clock.tick(&compiled, 0, &durations, &inputs, 0.5).is_some() == request.is_some());
            assert_eq!(clock.state, 0);
            inputs.set_state_active(LayerKind::Base, "first", false);
            assert_eq!(clock.tick(&compiled, 0, &durations, &inputs, 0.0), None);
            clock.tick(&compiled, 0, &durations, &inputs, 0.2);
            assert_eq!(clock.weights.weights(), &[(0, 0.5), (chosen, 0.5)]);
            let mut status = LayerStatus { kind: LayerKind::Base, state: String::new(), transition: None,
                progress: 0.0, finished: false, blend_progress: 0.0, last_reason: None };
            clock.status(layer, &durations, &mut status);
            assert_eq!(status.transition.as_deref(), Some("shared"));
            assert_eq!(status.state, layer.states[chosen].id);
            assert!(status.last_reason.unwrap().contains(&format!("→ {}，", status.state)));
        }
    }

    #[test]
    fn requested_walk_waits_for_landing_then_uses_authored_blend() {
        let mut definition = ControllerDefinition::humanoid_template();
        let index = definition.layers[0].transitions.iter()
            .position(|edge| edge.id == "jump-walk").unwrap();
        let edge = &mut definition.layers[0].transitions[index];
        edge.conditions.push(Condition::State {
            layer: LayerKind::Movement,
            state: "jump".into(),
            active: false,
        });
        edge.blend_seconds = 0.2;
        let compiled = Compiled::new(definition).unwrap();
        let durations = [1.0; 4];
        let mut clock = LayerClock::new(&compiled.layers[0], durations.len());
        clock.restore(3, 0.0);
        let mut inputs = ControllerInputs::default();
        inputs.set_next("walk");
        let blocker = clock.tick(&compiled, 0, &durations, &inputs, 0.016).unwrap();
        assert_eq!(blocker.describe(&compiled, "walk"), "尚未提供移动层「腾空」状态");
        assert_eq!(clock.state, 3);
        assert_eq!(clock.times[3], 0.016);

        inputs.set_state_active(LayerKind::Movement, "jump", true);
        assert_eq!(inputs.state_active(LayerKind::Movement, "jump"), Some(true));
        let blocker = clock.tick(&compiled, 0, &durations, &inputs, 0.016).unwrap();
        assert_eq!(blocker.describe(&compiled, "walk"), "移动层「腾空」：当前 是，需要 否");
        inputs.clear_state_active(LayerKind::Movement, "jump");
        assert_eq!(inputs.state_active(LayerKind::Movement, "jump"), None);
        assert!(clock.tick(&compiled, 0, &durations, &inputs, 0.016).is_some());
        assert_eq!(clock.state, 3);

        // 玩法先着地，当前动画逻辑仍在跳跃。待办请求随后使用这条过渡。
        inputs.set_state_active(LayerKind::Movement, "jump", false);
        assert!(clock.tick(&compiled, 0, &durations, &inputs, 0.016).is_none());
        assert_eq!(clock.state, 1);
        assert_eq!(clock.transition, Some(index));
        assert!(clock.tick(&compiled, 0, &durations, &inputs, 0.1).is_none());
        assert_eq!(clock.weights.weights(), &[(3, 0.5), (1, 0.5)]);
    }

    #[test]
    fn automatic_state_guards_read_only_the_reported_layer_and_id() {
        for expected in [false, true] {
            let mut definition = ControllerDefinition::humanoid_template();
            let mut same_id = definition.layers[1].states[1].clone();
            same_id.mask = Mask::FullBody;
            definition.layers[0].states.push(same_id);
            let index = definition.layers[0].transitions.iter()
                .position(|edge| edge.id == "idle-walk").unwrap();
            definition.layers[0].transitions[index].conditions.push(Condition::State {
                layer: LayerKind::Action,
                state: "attack".into(),
                active: expected,
            });
            let compiled = Compiled::new(definition).unwrap();
            let mut action = LayerClock::new(&compiled.layers[1], 2);
            let mut movement = LayerClock::new(&compiled.layers[0], 5);
            let mut inputs = ControllerInputs::default();
            inputs.set_float("speed", 1.0);
            inputs.trigger("attack");
            assert!(action.tick(&compiled, 1, &[1.0; 2], &inputs, 0.016).is_none());
            assert_eq!(action.state, 1);
            inputs.consume_triggers();

            inputs.set_state_active(LayerKind::Movement, "attack", expected);
            let rule = &compiled.source.layers[0].transitions[index];
            assert_eq!(inputs.condition_failure(&compiled.source, rule, false, &[(LayerKind::Action, "attack")]).as_deref(),
                Some("尚未提供动作层「攻击」状态"));
            for active in [None, Some(!expected), Some(expected)] {
                if let Some(active) = active {
                    inputs.set_state_active(LayerKind::Action, "attack", active);
                }
                assert!(movement.tick(&compiled, 0, &[1.0; 5], &inputs, 0.016).is_none());
                assert_eq!(movement.state, usize::from(active == Some(expected)));
            }
        }
    }

    #[test]
    fn invalid_or_ambiguous_targets_keep_current_playback_until_request_clears() {
        let mut definition = ControllerDefinition::humanoid_template();
        definition.layers[0].states[1].name = "同名".into();
        definition.layers[0].states[2].name = "同名".into();
        let compiled = Compiled::new(definition).unwrap();
        let durations = [1.0; 4];
        let mut clock = LayerClock::new(&compiled.layers[0], durations.len());
        let mut inputs = ControllerInputs::default();
        inputs.set_float("speed", 2.0); // 自动规则本可从待机进入行走。
        for (target, cause) in [("不存在", RequestBlocker::UnknownTarget), ("同名", RequestBlocker::AmbiguousTarget)] {
            inputs.set_next(target);
            assert_eq!(clock.tick(&compiled, 0, &durations, &inputs, 0.016), Some(cause));
            assert_eq!(clock.state, 0);
            assert_eq!(clock.transition, None);
        }
        inputs.clear_next();
        assert!(clock.tick(&compiled, 0, &durations, &inputs, 0.016).is_none());
        assert_eq!(clock.state, 1);
    }

    #[test]
    fn requested_movement_cuts_without_an_edge_and_keeps_playing() {
        let mut definition = ControllerDefinition::humanoid_template();
        definition.layers[0].transitions.retain(|edge| edge.id != "idle-walk");
        let compiled = Compiled::new(definition).unwrap();
        let durations = [1.0; 4];
        let mut clock = LayerClock::new(&compiled.layers[0], durations.len());
        let mut inputs = ControllerInputs::default();
        inputs.set_next("行走");
        assert!(clock.tick(&compiled, 0, &durations, &inputs, 0.016).is_none());
        assert_eq!(clock.state, 1);
        assert_eq!(clock.transition, None);
        assert_eq!(clock.weights.weights(), &[(1, 1.0)]);

        inputs.set_next("walk");
        assert!(clock.tick(&compiled, 0, &durations, &inputs, 0.25).is_none());
        assert_eq!(clock.state, 1);
        assert_eq!(clock.times[1], 0.25);
        inputs.clear_next();
        assert!(clock.tick(&compiled, 0, &durations, &inputs, 0.016).is_none());
        assert_eq!(clock.state, 0);
    }

    #[test]
    fn requested_action_waits_and_blends_while_body_keeps_moving() {
        let mut definition = ControllerDefinition::humanoid_template();
        let body = &mut definition.layers[0];
        body.kind = LayerKind::Base;
        body.transitions.retain(|edge| edge.id != "idle-walk");
        let enter_action = &mut definition.layers[1].transitions[0];
        enter_action.blend_seconds = 0.5;
        enter_action.exit_on_finish = true;
        enter_action.conditions.push(Condition::State {
            layer: LayerKind::Base,
            state: "walk".into(),
            active: true,
        });

        let compiled = Compiled::new(definition).unwrap();
        let mut clocks = [
            LayerClock::new(&compiled.layers[0], 4),
            LayerClock::new(&compiled.layers[1], 2),
        ];
        let tick = |clocks: &mut [LayerClock; 2], inputs: &ControllerInputs, seconds| {
            let [body, action] = clocks;
            assert_eq!(body.tick(&compiled, 0, &[1.0; 4], inputs, seconds), None);
            action.tick(&compiled, 1, &[0.5; 2], inputs, seconds)
        };
        let mut inputs = ControllerInputs::default();
        inputs.set_next("walk");
        inputs.set_next_action("攻击");
        assert_eq!(inputs.requested_action(), Some("攻击"));
        assert_eq!(
            tick(&mut clocks, &inputs, 0.25),
            Some(RequestBlocker::WaitForFinish)
        );
        assert_eq!(clocks[0].state, 1);
        assert_eq!(clocks[1].state, 0);
        assert!(matches!(
            tick(&mut clocks, &inputs, 0.25),
            Some(RequestBlocker::State { .. })
        ));
        assert_eq!(clocks[1].state, 0);

        inputs.set_state_active(LayerKind::Base, "walk", true);
        assert_eq!(tick(&mut clocks, &inputs, 0.0), None);
        assert_eq!(tick(&mut clocks, &inputs, 0.25), None);
        assert_eq!(clocks[0].times[1], 0.5);
        assert_eq!(clocks[0].weights.weights(), &[(1, 1.0)]);
        assert_eq!(clocks[1].weights.weights(), &[(0, 0.5), (1, 0.5)]);

        inputs.set_next_action("attack");
        assert_eq!(tick(&mut clocks, &inputs, 0.25), None);
        assert_eq!(clocks[1].times[1], 0.5);
        assert_eq!(clocks[1].state, 1);
        inputs.clear_next_action();
        assert_eq!(inputs.requested_action(), None);
        assert_eq!(tick(&mut clocks, &inputs, 0.0), None);
        assert_eq!(clocks[0].state, 1);
        assert_eq!(clocks[1].state, 0);
    }

    #[test]
    fn blend_only_rule_waits_for_request_and_keeps_authored_blend() {
        let mut definition = ControllerDefinition::humanoid_template();
        let index = definition.layers[0].transitions.iter()
            .position(|edge| edge.id == "idle-walk").unwrap();
        let rule = &mut definition.layers[0].transitions[index];
        rule.conditions.clear();
        rule.blend_seconds = 0.2;
        let compiled = Compiled::new(definition).unwrap();
        let durations = [1.0; 4];
        let mut clock = LayerClock::new(&compiled.layers[0], durations.len());
        let mut inputs = ControllerInputs::default();
        let rule = &compiled.source.layers[0].transitions[index];
        assert!(inputs.condition_failure(&compiled.source, rule, true, &[]).is_some());
        assert!(clock.tick(&compiled, 0, &durations, &inputs, 1.0).is_none());
        assert_eq!(clock.state, 0);
        assert_eq!(clock.transition, None);

        inputs.set_next("walk");
        assert!(clock.tick(&compiled, 0, &durations, &inputs, 0.016).is_none());
        assert_eq!(clock.state, 1);
        assert_eq!(clock.transition, Some(index));
        assert!(clock.tick(&compiled, 0, &durations, &inputs, 0.1).is_none());
        assert_eq!(clock.weights.weights(), &[(0, 0.5), (1, 0.5)]);
    }

    #[test]
    fn requested_movement_uses_authored_blend_without_automatic_conditions() {
        let mut definition = ControllerDefinition::humanoid_template();
        let edge = definition.layers[0]
            .transitions
            .iter_mut()
            .find(|edge| edge.from == "idle" && edge.targets == ["jump"])
            .unwrap();
        edge.blend_seconds = 0.2;
        edge.exit_on_finish = false;
        let compiled = Compiled::new(definition).unwrap();
        let durations = [1.0; 4];
        let mut clock = LayerClock::new(&compiled.layers[0], durations.len());
        let mut inputs = ControllerInputs::default();
        inputs.set_bool("grounded", true);
        inputs.set_next("jump");
        assert!(clock.tick(&compiled, 0, &durations, &inputs, 0.016).is_none());
        assert!(clock.tick(&compiled, 0, &durations, &inputs, 0.1).is_none());
        assert_eq!(clock.state, 3);
        assert_eq!(clock.weights.weights(), &[(0, 0.5), (3, 0.5)]);
    }

    #[test]
    fn requested_movement_waits_for_authored_finish_even_without_state_conditions() {
        let mut definition = ControllerDefinition::humanoid_template();
        definition.layers[0].transitions.iter_mut()
            .find(|edge| edge.id == "idle-walk")
            .unwrap()
            .exit_on_finish = true;
        let compiled = Compiled::new(definition).unwrap();
        let durations = [1.0; 4];
        let mut clock = LayerClock::new(&compiled.layers[0], durations.len());
        let mut inputs = ControllerInputs::default();
        inputs.set_next("walk");
        assert_eq!(clock.tick(&compiled, 0, &durations, &inputs, 0.5), Some(RequestBlocker::WaitForFinish));
        assert_eq!(clock.state, 0);
        assert!(clock.tick(&compiled, 0, &durations, &inputs, 0.5).is_none());
        assert_eq!(clock.state, 1);
    }

    #[test]
    fn preview_click_uses_authored_blend_and_rule_test_starts_over() {
        let mut definition = ControllerDefinition::humanoid_template();
        definition.layers[0].transitions.iter_mut().find(|edge| edge.id == "idle-walk")
            .unwrap().blend_seconds = 0.8;
        let compiled = Compiled::new(definition).unwrap();
        let durations = [1.0; 4];
        let mut clock = LayerClock::new(&compiled.layers[0], durations.len());
        let mut inputs = ControllerInputs::default();
        inputs.set_preview_state(Some((LayerKind::Movement, "walk", 1)));
        assert!(clock.tick(&compiled, 0, &durations, &inputs, 0.016).is_none());
        assert_eq!(clock.state, 0);

        inputs.set_preview_clock(true);
        assert!(clock.tick(&compiled, 0, &durations, &inputs, 0.016).is_none());
        assert_eq!(clock.state, 1);
        assert_eq!(clock.weights.progress(), 0.0);
        let edge = clock.transition.unwrap();
        assert_eq!(compiled.source.layers[0].transitions[edge].id, "idle-walk");
        // 相同请求重复输入和平时会命中的规则均不会重开或打断本次混合。
        inputs.set_preview_state(Some((LayerKind::Movement, "walk", 1)));
        assert!(clock.tick(&compiled, 0, &durations, &inputs, 0.4).is_none());
        assert_eq!(clock.state, 1);
        assert_eq!(clock.weights.weights(), &[(0, 0.5), (1, 0.5)]);
        assert!(clock.tick(&compiled, 0, &durations, &inputs, 0.4).is_none());
        assert_eq!(clock.weights.weights(), &[(1, 1.0)]);

        inputs.set_preview_state(Some((LayerKind::Movement, "walk", 2)));
        assert!(clock.tick(&compiled, 0, &durations, &inputs, 0.016).is_none());
        assert_eq!(clock.times[1], 0.0);
        inputs.set_preview_state(None);
        assert!(clock.tick(&compiled, 0, &durations, &inputs, 0.016).is_none());
        assert_eq!(clock.state, 0);
        assert_eq!(clock.transition, None);
    }

    #[test]
    fn early_transitions_have_priority_and_running_has_hysteresis() {
        let compiled = Compiled::new(ControllerDefinition::humanoid_template()).unwrap();
        let durations = [1.0; 4];
        let mut clock = LayerClock::new(&compiled.layers[0], durations.len());
        let mut inputs = ControllerInputs::default();
        inputs.set_float("speed", 4.0);
        assert!(clock.tick(&compiled, 0, &durations, &inputs, 0.016).is_none());
        assert_eq!(clock.state, 1);
        assert!(clock.tick(&compiled, 0, &durations, &inputs, 0.016).is_none());
        assert_eq!(clock.state, 2);
        inputs.set_float("speed", 3.25);
        assert!(clock.tick(&compiled, 0, &durations, &inputs, 0.016).is_none());
        assert_eq!(clock.state, 2);
        inputs.set_float("speed", 0.0);
        inputs.set_bool("grounded", false);
        assert!(clock.tick(&compiled, 0, &durations, &inputs, 0.016).is_none());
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
        assert!(clock.tick(&compiled, 1, &durations, &inputs, delta).is_none());
        inputs.consume_triggers();
        assert_eq!(clock.state, 1);
        assert!(clock.tick(&compiled, 1, &durations, &inputs, 0.4).is_none());
        assert_eq!(clock.state, 0);
        assert!(clock.tick(&compiled, 1, &durations, &inputs, 0.01).is_none());
        assert_eq!(clock.state, 0);
    }
}
