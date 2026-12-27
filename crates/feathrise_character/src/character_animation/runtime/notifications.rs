//! 只消费本帧实际输出节点。手动取样的 Bevy 播放器不推进时钟，通知跟随控制器的原始秒数。

use super::*;
use crate::character_animation::{
    AnimationEventPhase as Phase,
    prepare::{events::{Edge, Track}, mixing::StateKey},
};

pub(super) fn install(app: &mut App) {
    app.add_message::<AnimationEventNotification>()
        // 主动停止及演出接管不再进入 play_controllers；换图、解绑和销毁同样要结清区间。
        .add_observer(|event: On<Discard<Active>>, query: Query<&mut Active>, out: MessageWriter<AnimationEventNotification>| {
            interrupt(event.entity, query, out);
        })
        .add_observer(|event: On<Add<ControllerPlaybackStopped>>, query: Query<&mut Active>, out: MessageWriter<AnimationEventNotification>| {
            interrupt(event.entity, query, out);
        })
        .add_observer(|event: On<Add<CinematicAnimationOwner>>, query: Query<&mut Active>, out: MessageWriter<AnimationEventNotification>| {
            interrupt(event.entity, query, out);
        });
}

fn interrupt(actor: Entity, mut query: Query<&mut Active>, mut out: MessageWriter<AnimationEventNotification>) {
    if let Ok(mut active) = query.get_mut(actor) {
        for (_, mut cursor) in active.events.playing.drain() { cursor.interrupt(&mut out); }
    }
}

#[derive(Default)]
pub(super) struct Cursors {
    playing: HashMap<StateKey, Cursor>,
    visible: Vec<(StateKey, AnimationNodeIndex)>,
}

/// 每个独立动作时钟一个游标，不能在角色之间共享。更换角色、播放器或剪辑时先 interrupt。
#[derive(Default)]
pub struct Cursor {
    visible: bool,
    seconds: Option<f32>,
    resume_at: Option<f32>,
    window: Option<u64>,
    looping: bool,
    open: Vec<AnimationEventNotification>,
}

/// 同一动作的全身与分区节点使用相同来源，只对实际采用的姿势取样一次。
pub struct Source<'a> {
    pub actor: Entity,
    pub player: Entity,
    pub layer: LayerKind,
    pub state: &'a Arc<str>,
    pub track: &'a Track,
    pub window_id: Option<u64>,
    pub looping: bool,
}

impl Cursors {
    /// 换稿会中断旧图上的区间。相同条块只继承最后实际通知的时刻，暂停期间不提前打开区间。
    pub(super) fn preserve(&self, old: &Prepared, new: &Prepared) -> Self {
        let playing = self.playing.iter().filter_map(|(&key, cursor)| {
            let window = cursor.window?;
            let seconds = cursor.seconds.or(cursor.resume_at)?;
            Some((new.matching_state(old, key)?, Cursor {
                window: Some(window), looping: cursor.looping, resume_at: Some(seconds), ..default()
            }))
        }).collect();
        Self { playing, ..default() }
    }

    pub(super) fn publish(&mut self, actor: Entity, player: Entity, prepared: &Prepared, members: &MemberClocks,
        action: &ActionClock, output: &NodeOutput, advancing: bool, out: &mut MessageWriter<AnimationEventNotification>) {
        if prepared.events.is_empty() { return; }
        self.visible.clear();
        for cursor in self.playing.values_mut() { cursor.visible = false; }
        for &(index, _, _) in &output.next {
            // 同一状态可以同时输出多个骨骼区域，但整个人物只能听到一次脚步声。
            if let Some(node) = prepared.events.get(&index) {
                let cursor = self.playing.entry(node.source).or_default();
                if cursor.visible { continue; }
                cursor.visible = true;
                self.visible.push((node.source, index));
            }
        }
        self.playing.retain(|_, cursor| {
            if !cursor.visible { cursor.interrupt(out); }
            cursor.visible
        });
        for &(key, index) in &self.visible {
            let node = &prepared.events[&index];
            let layer = prepared.compiled.source.layers[key.0].kind;
            let cursor = self.playing.get_mut(&key).unwrap();
            let sample = action.windows.values().find(|window| window.node == index)
                .map(|window| (window.seconds, Some(window.id), false, true, None))
                .or_else(|| members.event_sample(key, cursor.window));
            let Some((seconds, window, advanced, running, origin)) = sample else { continue; };
            // 暂停期间也会收到姿势回执。只有实际推进过的游标才有上次通知时间。
            // 从独立技能时钟交还状态时，仅恢复当前位置，不能把两个时钟的差值当成倒放。
            let source = Source { actor, player, layer, state: &node.state, track: &node.track,
                window_id: window, looping: node.looping };
            let resume = (cursor.window == window && cursor.looping == node.looping)
                .then_some(cursor.resume_at).flatten();
            if advancing && running && let Some(origin) = origin.or(resume) {
                // 加入同步组时，标记偏移不是一次快进或倒放。先恢复本帧起点，再消费真正走过的区间。
                if cursor.seconds != Some(origin) {
                    let first = cursor.seconds.is_none() && !advanced && resume.is_none();
                    cursor.interrupt(out);
                    cursor.window = window;
                    cursor.looping = node.looping;
                    cursor.advance(&source, origin, true, first, out);
                }
            }
            cursor.sample(&source, (advancing && running).then_some(seconds), advanced, out);
        }
    }
}

impl Cursor {
    /// 传入条块局部秒数（循环取余前）。暂停传 None；仅在恢复被遮罩的动作时置 advanced，
    /// 以重建活动区间并跳过已经错失的单点。换条块自动结束旧区间并从零秒重新投递。
    pub fn sample(&mut self, source: &Source, seconds: Option<f32>, advanced: bool,
        out: &mut MessageWriter<AnimationEventNotification>) {
        let restart = self.window != source.window_id || self.looping != source.looping;
        let recovered = advanced && (self.seconds.is_none() || (restart && source.window_id.is_none()));
        if restart { self.interrupt(out); }
        self.window = source.window_id;
        self.looping = source.looping;
        if let Some(seconds) = seconds.filter(|s| s.is_finite()) {
            self.advance(source, seconds.max(0.), recovered, true, out);
        }
    }

    /// 离开动作窗口、切图或销毁角色时，恰好关闭一次所有已打开的通知。
    pub fn interrupt(&mut self, out: &mut MessageWriter<AnimationEventNotification>) {
        self.seconds = None;
        self.resume_at = None;
        for mut event in self.open.drain(..) {
            event.phase = Phase::Interrupted;
            event.repetitions = 1;
            out.write(event);
        }
    }

    fn advance(&mut self, source: &Source, seconds: f32, recovered: bool, include_point: bool,
        out: &mut MessageWriter<AnimationEventNotification>) {
        let old = self.seconds.replace(seconds);
        if old == Some(seconds) { return; }
        let track = source.track;
        let locate = |seconds: f32| {
            let cycle = if source.looping && track.duration > 0. {
                (f64::from(seconds) / f64::from(track.duration)).floor() as u64
            } else { 0 };
            (cycle, sample_time(seconds, track.duration, source.looping))
        };
        let (last, end) = locate(seconds);
        let (first, start) = old.map(locate).unwrap_or((0, f32::NEG_INFINITY));
        let reverse = old.is_some_and(|previous| previous > seconds);
        let mut emit = |edge: &Edge, cycle, repetitions| {
            let phase = match (reverse, edge.phase) {
                (true, Phase::Begin) => Phase::End,
                (true, Phase::End) => Phase::Begin,
                _ => edge.phase,
            };
            if phase == Phase::End {
                let Some(i) = self.open.iter().position(|active| active.marker_index == edge.index) else { return; };
                self.open.swap_remove(i);
            }
            let event = AnimationEventNotification {
                actor: source.actor, player: source.player, layer: source.layer, state: source.state.clone(),
                clip: track.clip.clone(), marker_index: edge.index, marker: edge.marker.clone(), phase,
                reverse, cycle, repetitions, window_id: self.window,
            };
            if phase == Phase::Begin { self.open.push(event.clone()); }
            out.write(event);
        };
        let edges = &track.edges;
        if recovered && old.is_none() {
            // 被遮罩期间仍走时钟。恢复时只打开当前区间，不补发已经错过的单点。
            let low = edges.partition_point(|edge| edge.latest_end <= end && edge.time < end);
            for edge in edges[low..].iter().take_while(|edge| edge.time <= end) {
                if (include_point && edge.phase == Phase::Point && edge.time == end)
                    || (edge.phase == Phase::Begin && edge.marker.end.is_some_and(|time| time > end)) {
                    emit(edge, last, 1);
                }
            }
            return;
        }
        let wraps = source.looping && track.duration > 0.;
        let mut span = |cycle: u64, from: f32, to: f32, repetitions| {
            if reverse {
                let lo = edges.partition_point(|edge| edge.time < to);
                let hi = edges.partition_point(|edge| edge.time <= from);
                // 倒放仅反转时刻顺序，同秒仍按作者顺序。区间按 [start, end)，单点按抵达时触发。
                for group in edges[lo..hi].chunk_by(|a, b| a.time == b.time).rev() {
                    for edge in group {
                        let hit = if edge.phase == Phase::Point {
                            edge.time < from && !(wraps && edge.time == track.duration)
                        } else { edge.time > to };
                        if hit { emit(edge, cycle, repetitions); }
                    }
                }
                // 本轮零秒即上轮末帧，恰好停在边界也须交付两个单点，继续倒放时不再补发。
                if wraps && cycle > 0 && from > 0. && to <= 0. {
                    let tail = edges.partition_point(|edge| edge.time < track.duration);
                    for edge in &edges[tail..] {
                        if edge.phase == Phase::Point { emit(edge, cycle - 1, repetitions); }
                    }
                }
            } else {
                let lo = edges.partition_point(|edge| edge.time <= from);
                let hi = edges.partition_point(|edge| edge.time <= to);
                for edge in &edges[lo..hi] { emit(edge, cycle, repetitions); }
            }
        };
        if first == last {
            span(last, start, end, 1);
        } else {
            let (head, tail) = if reverse { (f32::INFINITY, f32::NEG_INFINITY) } else { (f32::NEG_INFINITY, f32::INFINITY) };
            span(first, start, tail, 1);
            // 宿主可能跨越任意多轮。中间整轮共享相同的通知序列，成本与跳转秒数无关。
            if first.abs_diff(last) > 1 {
                span(if reverse { first - 1 } else { first + 1 }, head, tail, first.abs_diff(last) - 1);
            }
            span(last, head, end, 1);
        }
    }
}
