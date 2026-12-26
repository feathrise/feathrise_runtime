//! 组合只决定混合关系；原状态持有独立时间，技能条块只接管对应成员的取样与淡化。

use super::*;

#[derive(Default)]
pub(super) struct MemberClocks {
    entries: HashMap<(usize, usize), MemberClock>,
    error: Option<(LayerKind, Arc<str>, &'static str)>,
}

struct MemberClock {
    seconds: f32,
    present: bool,
    running: bool,
    previous: Option<f32>,
    input: bool,
    timeline: Option<Timeline>,
}

struct Timeline {
    id: Option<u64>,
    rate: f32,
    blend_out: f32,
    blend: Blend<()>,
}

impl MemberClocks {
    pub(super) fn preserve(&self, old: &Prepared, new: &Prepared) -> Self {
        let entries = self.entries.iter().filter_map(|(&(layer, state), clock)| {
            let old_layer = &old.compiled.source.layers[layer];
            let old_state = &old_layer.states[state];
            let layer = new.compiled.source.layers.iter().position(|layer| layer.kind == old_layer.kind)?;
            let state = new.compiled.layers[layer].state_index(&old_state.id)?;
            if new.compiled.source.layers[layer].states[state].clip != old_state.clip { return None; }
            Some(((layer, state), MemberClock { seconds: clock.seconds, present: false, running: false,
                previous: Some(clock.seconds), input: false, timeline: clock.timeline.as_ref().map(|timeline| Timeline {
                    id: timeline.id, rate: timeline.rate, blend_out: timeline.blend_out,
                    blend: timeline.blend.remap(Some).unwrap(),
                }) }))
        }).collect();
        Self { entries, error: None }
    }

    fn include(&mut self, key: (usize, usize), seconds: f32, running: bool) {
        let clock = self.entries.entry(key).or_insert(MemberClock { seconds, present: false,
            running: false, previous: None, input: false, timeline: None });
        clock.present = true;
        clock.running |= running;
    }

    pub(super) fn update(&mut self, prepared: &Prepared, clocks: &mut [LayerClock], inputs: &ControllerInputs,
        delta: Option<f32>, action_owned: bool, overlays: &[(usize, usize)], status: &mut ControllerStatus) {
        for clock in self.entries.values_mut() {
            clock.present = false;
            clock.running = false;
            clock.previous = Some(clock.seconds);
            clock.input = false;
        }
        // 只访问正在混合的目标及其已编译成员，不在帧内解析骨架或扫描所有状态。
        for (layer, clock) in clocks.iter().enumerate() {
            let kind = prepared.compiled.source.layers[layer].kind;
            let running = !inputs.preview_layer_paused(kind) && (kind.is_primary() || !action_owned);
            for &(state, _) in clock.weights.weights() {
                let nodes = &prepared.states[layer][state];
                if nodes.normal.is_some() { self.include((layer, state), clock.times[state], running); }
                if let Some(rule) = nodes.blend_rule {
                    // 阈值之外的成员也保留时钟，反向推回参数时不会从首帧重播。
                    let group = &prepared.compiled.authored.groups[rule];
                    for (&source, member) in prepared.mixing.rules[rule].members.iter().zip(&group.members) {
                        if (group.blend_space.is_some() || member.weight != 0.) && prepared.states[source.0][source.1].normal.is_some() {
                            self.include(source, 0., running);
                        }
                    }
                }
            }
        }
        for &(layer, state) in overlays {
            let source = &prepared.compiled.source.layers[layer];
            self.include((layer, state), 0., !inputs.preview_overlay_paused(source.kind, &source.states[state].id));
        }
        self.entries.retain(|_, clock| clock.present);
        let mut error = None;
        if let Some(delta) = delta {
            for (&(layer, state), clock) in &mut self.entries {
                if !clock.running || clock.previous.is_none() { continue; }
                let rate = clock.timeline.as_ref().map_or(1., |timeline| timeline.rate);
                if clock.timeline.as_ref().is_none_or(|timeline| !timeline.blend.weights().is_empty()) {
                    // 技能时间轴始终拥有原始倍速。普通循环与出边求值共用距离时钟。
                    let cycle = prepared.states[layer][state].cycle_distance.filter(|_| clock.timeline.is_none());
                    let next = clock.seconds + inputs.sample_step(cycle, prepared.durations[layer][state], delta) * rate;
                    if next.is_finite() { clock.seconds = next; }
                }
            }
            for (kind, window) in inputs.member_windows() {
                let key = prepared.compiled.source.layers.iter().position(|layer| layer.kind == *kind)
                    .and_then(|layer| Some((layer, prepared.compiled.layers[layer].state_index(&window.state)?)));
                let reason = match key.and_then(|key| self.entries.get_mut(&key)) {
                    None => Some("状态未在当前组合中播放"),
                    Some(clock) if clock.input => Some("同一成员不能同时接收两个技能条块"),
                    Some(clock) => {
                        clock.input = true;
                        if ![window.seconds, window.playback_rate, window.blend_in, window.blend_out].into_iter().all(f32::is_finite)
                            || window.seconds < 0. || window.blend_in < 0. || window.blend_out < 0. {
                            Some("条块时间、倍速和混合时长必须有效，时间和混合时长不能为负")
                        } else {
                            if clock.running {
                                let timeline = clock.timeline.get_or_insert_with(|| Timeline {
                                    id: None, rate: window.playback_rate, blend_out: window.blend_out, blend: Blend::new(None) });
                                if timeline.id.is_none() { timeline.blend.redirect(Some(()), window.blend_in); }
                                else if timeline.id != Some(window.id) {
                                    // 相邻条块复用同一剪辑时只重播此成员，不让同一节点同时承担两个取样时间。
                                    timeline.blend = Blend::new(Some(()));
                                } else { timeline.blend.advance(delta); }
                                timeline.id = Some(window.id);
                                timeline.rate = window.playback_rate;
                                timeline.blend_out = window.blend_out;
                                clock.seconds = window.seconds;
                            }
                            None
                        }
                    }
                };
                if let Some(reason) = reason { error.get_or_insert((*kind, Arc::clone(&window.state), reason)); }
            }
            for clock in self.entries.values_mut().filter(|clock| clock.running && !clock.input) {
                if let Some(timeline) = &mut clock.timeline {
                    if timeline.id.take().is_some() { timeline.blend.redirect(None, timeline.blend_out); }
                    else { timeline.blend.advance(delta); }
                }
            }
        } else { error.clone_from(&self.error); }
        if error != self.error {
            status.member_window_error = error.as_ref().map(|(_, state, reason)| format!("{state}：{reason}"));
            self.error = error;
        }
        // 单状态与组合中的同一状态始终使用同一份时间，规则回执也读取实际成员进度。
        for (&(layer, state), clock) in &self.entries {
            if clocks[layer].weights.weights().iter().any(|&(target, _)| target == state) {
                clocks[layer].times[state] = clock.seconds;
            }
        }
        let mut count = 0;
        for (&(layer, state), clock) in &self.entries {
            let kind = prepared.compiled.source.layers[layer].kind;
            let name = &prepared.compiled.source.layers[layer].states[state].id;
            let window_id = clock.timeline.as_ref().and_then(|timeline| timeline.id);
            let weight = clock.weight();
            if let Some(item) = status.members.get_mut(count) {
                item.kind = kind; item.state.clone_from(name); item.seconds = clock.seconds;
                item.window_id = window_id; item.timeline_weight = weight;
            } else {
                status.members.push(MemberStatus { kind, state: name.clone(), seconds: clock.seconds, window_id, timeline_weight: weight });
            }
            count += 1;
        }
        status.members.truncate(count);
    }

    pub(super) fn sample(&self, key: (usize, usize)) -> (f32, f32) {
        self.entries.get(&key).map_or((0., 1.), |clock| (clock.seconds, clock.weight()))
    }

    /// 事件使用未对时长取模的时钟，低帧率下才能识别跨过的完整轮次。
    pub(super) fn event_sample(&self, key: (usize, usize), previous_window: Option<u64>) -> Option<(f32, Option<u64>, bool, bool)> {
        let clock = self.entries.get(&key)?;
        // 暂停准备阶段已经创建成员，但时间仍停在零。首次获得权重时应包含零秒通知。
        let advanced = clock.previous.is_some_and(|time| time > 0.);
        // 条块撤回即清空输入 ID，但淡出尾段仍由原条块持有时钟与事件。
        let window = clock.timeline.as_ref().and_then(|t| t.id.or(previous_window));
        Some((clock.seconds, window, advanced, clock.running))
    }
}

impl MemberClock {
    fn weight(&self) -> f32 {
        self.timeline.as_ref().map_or(1., |timeline| timeline.blend.weights().first().map_or(0., |(_, weight)| *weight))
    }
}
