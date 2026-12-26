//! 后台为实际播放节点建立事件索引。同一剪辑的重定向、遮罩和混合分支共享边界表。

use super::*;
use crate::character_animation::{AnimationEventMarker, AnimationEventPhase as Phase};
use mixing::StateKey;

pub(in super::super) struct Edge {
    pub time: f32,
    pub latest_end: f32,
    pub index: usize,
    pub marker: Arc<AnimationEventMarker>,
    pub phase: Phase,
}

pub(in super::super) struct Track {
    pub clip: Arc<ClipRef>,
    pub duration: f32,
    pub edges: Vec<Edge>,
}

pub(in super::super) struct EventNode {
    pub source: StateKey,
    pub state: Arc<str>,
    pub looping: bool,
    pub track: Arc<Track>,
}

pub(in super::super) type EventNodes = HashMap<AnimationNodeIndex, EventNode>;

pub(super) fn compile(sources: &[SourceClip]) -> HashMap<ClipRef, Arc<Track>> {
    sources.iter().filter_map(|source| {
        let markers = source.events.as_ref().filter(|events| !events.is_empty())?;
        let mut edges = Vec::new();
        for (index, event) in markers.iter().enumerate() {
            let marker = Arc::new(event.clone());
            let phase = if let Some(time) = marker.end {
                edges.push(Edge { time, index, marker: marker.clone(), phase: Phase::End, latest_end: 0. });
                Phase::Begin
            } else { Phase::Point };
            edges.push(Edge { time: marker.start, index, marker, phase, latest_end: 0. });
        }
        // 稳定排序使同秒事件保持作者的轨道顺序。
        // 已校验有限值。+0 与 -0 表示同一帧，避免 total_cmp 改变这一帧的作者顺序。
        edges.sort_by(|a, b| a.time.partial_cmp(&b.time).unwrap());
        // 被遮罩的动作恢复贡献时，只需向前回查仍可能覆盖当前位置的区间。
        let mut latest = 0.0_f32;
        for edge in &mut edges {
            latest = latest.max(edge.marker.end.unwrap_or(0.));
            edge.latest_end = latest;
        }
        Some((source.reference.clone(), Arc::new(Track {
            clip: Arc::new(source.reference.clone()), duration: source.clip.duration(), edges,
        })))
    }).collect()
}

pub(super) fn bind(compiled: &Compiled, states: &[Vec<Nodes>], mixing: &mixing::Mixing,
    tracks: HashMap<ClipRef, Arc<Track>>) -> EventNodes {
    let mut result = HashMap::new();
    if tracks.is_empty() { return result; }
    let mut add = |node, source: StateKey, looping| {
        let state = &compiled.source.layers[source.0].states[source.1];
        if let Some(track) = state.clip.as_ref().and_then(|clip| tracks.get(clip)) {
            result.insert(node, EventNode { source, state: Arc::from(state.id.as_str()), looping, track: track.clone() });
        }
    };
    for (layer, nodes) in states.iter().enumerate() {
        for (state, nodes) in nodes.iter().enumerate() {
            for node in [nodes.normal, nodes.upper, nodes.lower].into_iter().flatten() {
                add(node, (layer, state), compiled.source.layers[layer].states[state].looping);
            }
        }
    }
    for regions in mixing.defaults.values().chain(mixing.rules.iter().map(|rule| &rule.regions)) {
        for sample in regions.iter().flat_map(|region| region.iter().map(|part| &part.sample)) {
            add(sample.node, sample.source, sample.looping);
        }
    }
    result
}
