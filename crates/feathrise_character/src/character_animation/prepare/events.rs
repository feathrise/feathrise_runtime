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

/// 一个实际源剪辑的不可变边界表。外部动画图与控制器都在准备剪辑的后台任务里建立。
pub struct Track {
    pub(in super::super) clip: Arc<ClipRef>,
    pub(in super::super) duration: f32,
    pub(in super::super) edges: Vec<Edge>,
    starts: HashMap<String, Vec<usize>>,
}

pub(in super::super) struct EventNode {
    pub source: StateKey,
    pub state: Arc<str>,
    pub looping: bool,
    pub track: Arc<Track>,
}

pub(in super::super) type EventNodes = HashMap<AnimationNodeIndex, EventNode>;

pub(super) struct Metadata {
    track: Option<Arc<Track>>,
    baked: bool,
}

/// 烘焙不依赖事件。共享同一份来源表和节点遍历，无标记且无事件的普通图不增加节点扫描。
pub(super) fn compile(sources: &[SourceClip]) -> HashMap<ClipRef, Metadata> {
    sources.iter().filter_map(|source| {
        let track = source.events.as_ref().filter(|events| !events.is_empty())
            .map(|markers| Arc::new(Track::from_validated(source.reference.clone(), source.clip.duration(), markers)));
        (track.is_some() || source.baked).then(|| (source.reference.clone(), Metadata { track, baked: source.baked }))
    }).collect()
}

impl Track {
    pub fn new(clip: ClipRef, duration: f32, markers: &[AnimationEventMarker]) -> Result<Self, String> {
        feathrise_scene_content::animation_events::validate_events(markers, duration)?;
        Ok(Self::from_validated(clip, duration, markers))
    }

    pub fn clip(&self) -> &ClipRef { &self.clip }
    pub fn duration(&self) -> f32 { self.duration }

    /// 单一类别的原始事件按开始时间排列，同秒沿用作者顺序。区间只出现一次。
    pub fn markers(&self, name: &str) -> impl Iterator<Item = &AnimationEventMarker> {
        self.starts.get(name).into_iter().flatten().map(|&index| self.edges[index].marker.as_ref())
    }

    /// 拖动时按类型恢复最后一次开关状态，不补发中间的单点或扫描整张轨道。
    pub fn latest(&self, names: &[&str], from: f32, seconds: f32, looping: bool) -> Option<&AnimationEventMarker> {
        let time = super::super::evaluate::sample_time(seconds, self.duration, looping);
        let last = |end| names.iter().filter_map(|name| {
            let indices = self.starts.get(*name)?;
            let count = indices.partition_point(|&index| self.edges[index].time <= end);
            count.checked_sub(1).map(|i| indices[i])
        }).max();
        let cycle_start = if looping { seconds - time } else { 0. };
        let (index, origin) = if let Some(index) = last(time) {
            (index, cycle_start)
        } else if looping && self.duration > 0. && seconds >= self.duration {
            (last(self.duration)?, cycle_start - self.duration)
        } else { return None };
        let edge = &self.edges[index];
        (origin + edge.time >= from).then_some(edge.marker.as_ref())
    }

    fn from_validated(clip: ClipRef, duration: f32, markers: &[AnimationEventMarker]) -> Self {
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
        let mut starts: HashMap<String, Vec<usize>> = HashMap::new();
        for (index, edge) in edges.iter_mut().enumerate() {
            if edge.phase != Phase::End {
                if let Some(indices) = starts.get_mut(&edge.marker.name) {
                    indices.push(index);
                } else {
                    starts.insert(edge.marker.name.clone(), vec![index]);
                }
            }
            latest = latest.max(edge.marker.end.unwrap_or(0.));
            edge.latest_end = latest;
        }
        Self { clip: Arc::new(clip), duration, edges, starts }
    }
}

pub(super) fn bind(compiled: &Compiled, states: &[Vec<Nodes>], mixing: &mixing::Mixing,
    metadata: HashMap<ClipRef, Metadata>, baked: &mut HashSet<AnimationNodeIndex>) -> EventNodes {
    let mut result = HashMap::new();
    if metadata.is_empty() { return result; }
    let mut add = |node, source: StateKey, looping| {
        let state = &compiled.source.layers[source.0].states[source.1];
        let Some(entry) = state.clip.as_ref().and_then(|clip| metadata.get(clip)) else { return; };
        if entry.baked { baked.insert(node); }
        if let Some(track) = &entry.track {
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
        for point in regions.iter().flat_map(|region| region.iter()) {
            for (node, ..) in point.channels() {
                add(node, point.sample.source, point.sample.looping);
            }
        }
    }
    result
}

#[test]
fn indexed_markers_restore_only_the_latest_visible_switch_even_after_a_wrap() {
    let markers = [("收剑", 0.75), ("拔剑", 0.5), ("收剑", 0.5), ("拔剑", 0.25)]
        .map(|(name, start)| AnimationEventMarker { name: name.into(), start, end: None, params: Default::default() });
    let track = Track::new(ClipRef { path: "sword.glb".into(), name: "一式".into() }, 1., &markers).unwrap();
    let names = ["收剑", "拔剑"];
    assert_eq!(track.markers("拔剑").map(|m| m.start).collect::<Vec<_>>(), [0.25, 0.5]);
    assert_eq!(track.latest(&names, 0., 0.5, false), Some(&markers[2]));
    assert_eq!(track.latest(&names, 0.3, 0.4, false), None);
    assert_eq!(track.latest(&names, 0., 1.1, true), Some(&markers[0]));
    assert_eq!(track.latest(&names, 0.8, 1.1, true), None);
}
