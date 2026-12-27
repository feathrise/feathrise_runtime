//! 组合只决定混合关系；原状态持有独立时间，技能条块只接管对应成员的取样与淡化。

use super::*;

mod sync;

#[derive(Default)]
pub(super) struct MemberClocks {
    entries: HashMap<(usize, usize), MemberClock>,
    error: Option<(LayerKind, Arc<str>, &'static str)>,
    phases: HashMap<Arc<str>, sync::Phase>,
    /// 本帧各同步规则的代表样本下标，淡化期间每条规则只推进一次。
    group_drivers: HashMap<usize, usize>,
}

struct MemberClock {
    seconds: f32,
    present: bool,
    running: bool,
    previous: Option<f32>,
    input: bool,
    timeline: Option<Timeline>,
    /// 本帧决定时钟的实际样本下标，跨区域、跨规则只采用一次。
    driver: Option<usize>,
    event_origin: Option<f32>,
    /// 暂停时可先把姿势对齐到非零落脚点，只有实际播放才消费该点的通知。
    started: bool,
    /// 被遮罩的成员也会计时，但不能用这段不可见的时间决定新组的第一步。
    visible: bool,
}

struct Timeline {
    id: Option<u64>,
    rate: f32,
    blend_out: f32,
    blend: Blend<()>,
}

impl Prepared {
    /// 成员与动作条块共用换稿约定，层、状态 ID 和片段一致才可续用时钟。
    pub(super) fn matching_state(&self, old: &Self, (layer, state): prepare::mixing::StateKey)
        -> Option<prepare::mixing::StateKey> {
        let old_layer = &old.compiled.source.layers[layer];
        let old_state = &old_layer.states[state];
        let layer = self.compiled.source.layers.iter().position(|layer| layer.kind == old_layer.kind)?;
        let state = self.compiled.layers[layer].state_index(&old_state.id)?;
        (self.compiled.source.layers[layer].states[state].clip == old_state.clip).then_some((layer, state))
    }
}

impl MemberClocks {
    pub(super) fn preserve(&self, old: &Prepared, new: &Prepared) -> Self {
        let mut phases = HashMap::new();
        let entries = self.entries.iter().filter_map(|(&old_key, clock)| {
            let (layer, state) = new.matching_state(old, old_key)?;
            // 只让实际可见且稳定状态、剪辑和组名都对应的成员接续，零权重的旧邻居不能带回已换掉的步态。
            if clock.visible && !self.phases.is_empty() && let Some(rules) = new.mixing.by_state.get(&(layer, state)) {
                for &rule in rules {
                    let Some(id) = &new.mixing.rules[rule].sync_group else { continue; };
                    if !phases.contains_key(id) && let Some(phase) = self.phases.get(id)
                        && old.mixing.by_state.get(&old_key).is_some_and(|previous| previous.iter()
                            .any(|&i| old.mixing.rules[i].sync_group.as_ref() == Some(id))) {
                        phases.insert(id.clone(), phase.clone());
                    }
                }
            }
            Some(((layer, state), MemberClock { seconds: clock.seconds, present: false, running: false,
                driver: None, event_origin: clock.event_origin, visible: clock.visible, started: clock.started,
                previous: Some(clock.seconds), input: false, timeline: clock.timeline.as_ref().map(|timeline| Timeline {
                    id: timeline.id, rate: timeline.rate, blend_out: timeline.blend_out,
                    blend: timeline.blend.remap(Some).unwrap(),
                }) }))
        }).collect();
        Self { entries, phases, ..default() }
    }

    fn include(&mut self, key: (usize, usize), seconds: f32, running: bool) {
        let clock = self.entries.entry(key).or_insert(MemberClock { seconds, present: false,
            running: false, previous: None, input: false, timeline: None, driver: None, event_origin: None,
            visible: false, started: false });
        clock.present = true;
        clock.running |= running;
    }

    pub(super) fn update(&mut self, prepared: &Prepared, clocks: &[LayerClock], inputs: &ControllerInputs,
        delta: Option<f32>, action_owned: bool, overlays: &[(usize, usize)], status: &mut ControllerStatus) {
        for clock in self.entries.values_mut() {
            clock.present = false;
            clock.running = false;
            clock.previous = Some(clock.seconds);
            clock.input = false;
            clock.driver = None;
        }
        // 只访问正在混合的目标及其已编译成员，不在帧内解析骨架或扫描所有状态。
        for (layer, clock) in clocks.iter().enumerate() {
            let kind = prepared.compiled.source.layers[layer].kind;
            let running = !inputs.preview_layer_paused(kind) && (kind.is_primary() || !action_owned);
            for &(state, _) in clock.weights.weights() {
                let nodes = &prepared.states[layer][state];
                if nodes.normal.is_some() { self.include((layer, state), clock.times[state], running); }
                if let Some(rule) = nodes.blend_rule {
                    // 参数邻点和图的默认底姿势都可能来自静态零权重成员，点播与联播共用其时钟。
                    let group = &prepared.compiled.authored.groups[rule];
                    let space = &prepared.mixing.rules[rule];
                    for (&source, member) in space.members.iter().zip(&group.members) {
                        if (group.blend_space.is_some() || !space.fallback.is_empty() || member.weight != 0.)
                            && prepared.states[source.0][source.1].normal.is_some() {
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
        self.entries.retain(|_, clock| {
            // 单独暂停一层时保留上次同步身份，恢复当帧也得按真实播放时间检查出边。
            if clock.running { clock.event_origin = None; }
            clock.present
        });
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
    }

    fn synchronized_rule(prepared: &Prepared, (layer, state): (usize, usize)) -> Option<usize> {
        let rule = prepared.states[layer].get(state)?.blend_rule?;
        prepared.mixing.rules[rule].sync_group.as_ref().map(|_| rule)
    }

    pub(super) fn was_synchronized(&self, prepared: &Prepared, key: (usize, usize)) -> bool {
        // 组是没有独立剪辑的合成目标。即便刚进入、尚未写入第一帧，也不能先按墙钟放行播完边。
        Self::synchronized_rule(prepared, key).is_some()
            || (!self.phases.is_empty() && self.entries.get(&key).is_some_and(|clock| clock.event_origin.is_some()))
    }

    fn record_group_driver(&mut self, samples: &[BlendSampleStatus], index: usize) {
        let sample = &samples[index];
        let slot = self.group_drivers.entry(sample.rule).or_insert(index);
        let old = &samples[*slot];
        // 普通贡献优先。纯增量只借用成员实际经过的区间，不让增量改变步频。
        if old.additive.cmp(&sample.additive)
            .then_with(|| sample.weight.abs().total_cmp(&old.weight.abs()))
            .then_with(|| old.member.cmp(&sample.member)).is_gt() {
            *slot = index;
        }
    }

    pub(super) fn publish(&mut self, prepared: &Prepared, clocks: &mut [LayerClock], status: &mut ControllerStatus, advancing: bool) {
        // 反向切回时沿用未淡完的组时钟。每个仍在贡献的目标只消费本帧实际走过的区间。
        for (layer, clock) in clocks.iter_mut().enumerate() {
            for &(state, weight) in clock.weights.weights() {
                if weight == 0. { continue; }
                let Some(rule) = Self::synchronized_rule(prepared, (layer, state)) else { continue; };
                let Some(&index) = self.group_drivers.get(&rule) else { continue; };
                let sample = &status.blend_samples[index];
                let key = prepared.mixing.rules[rule].members[sample.member];
                let Some(member) = self.entries.get(&key).filter(|m| m.running) else { continue; };
                let duration = prepared.durations[key.0][key.1];
                let target = prepared.durations[layer][state];
                if duration <= 0. || !duration.is_finite() || !target.is_finite() { continue; }
                let time = &mut clock.times[state];
                let start = member.event_origin.or(member.previous).unwrap_or(0.);
                // 首次对齐可从非零落脚位置开始。后续只按本帧的实际增量推进，暂停不补时。
                if !clock.group_sampled[state] {
                    *time = start.rem_euclid(duration) / duration * target;
                    clock.group_sampled[state] = true;
                }
                if advancing {
                    *time = (*time + (member.seconds - start).max(0.) / duration * target).min(f32::MAX);
                }
            }
        }
        // 单状态与组合中的同一状态始终使用同一份时间，规则回执也读取实际成员进度。
        let mut count = 0;
        for (&(layer, state), clock) in &mut self.entries {
            clock.visible = false;
            clock.started |= advancing && clock.running;
            if clocks[layer].weights.weights().iter().any(|&(target, _)| target == state) {
                clocks[layer].times[state] = clock.seconds;
            }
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

    pub(super) fn output_seconds(&mut self, key: (usize, usize)) -> f32 {
        let Some(clock) = self.entries.get_mut(&key) else { return 0.; };
        clock.visible = true;
        clock.seconds
    }

    /// 事件使用未对时长取模的时钟，低帧率下才能识别跨过的完整轮次。
    pub(super) fn event_sample(&self, key: (usize, usize), previous_window: Option<u64>) -> Option<(f32, Option<u64>, bool, bool, Option<f32>)> {
        let clock = self.entries.get(&key)?;
        // 条块撤回即清空输入 ID，但淡出尾段仍由原条块持有时钟与事件。
        let window = clock.timeline.as_ref().and_then(|t| t.id.or(previous_window));
        Some((clock.seconds, window, clock.started, clock.running, clock.event_origin))
    }
}

impl MemberClock {
    fn weight(&self) -> f32 {
        self.timeline.as_ref().map_or(1., |timeline| timeline.blend.weights().first().map_or(0., |(_, weight)| *weight))
    }
}
