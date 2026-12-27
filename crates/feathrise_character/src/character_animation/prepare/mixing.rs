//! 后台把所有配置范围划成互不重叠的骨骼区域；运行时按区域取规则优先级，不再遍历骨架。

use super::*;
use crate::character_animation::definition::{GroupBlend, GroupMask};

pub(in super::super) type StateKey = (usize, usize);

pub(in super::super) struct Contribution {
    pub sample: groups::Sample,
    pub additive: bool,
    /// 作者文档中的成员下标，独立于区域的阈值排序。
    pub member: usize,
}

pub(in super::super) type RegionLayers = Vec<(Option<usize>, Arc<[Contribution]>)>;

pub(in super::super) struct Rule {
    pub members: Vec<StateKey>,
    pub regions: Vec<Arc<[Contribution]>>,
    /// 主体参数组的默认姿势在后台按区域排好，未覆盖或淡出时直接取用。
    pub fallback: Vec<RegionLayers>,
    pub parameter: Option<usize>,
    pub direction: Option<usize>,
    /// 组名随规则在后台准备。不同控制器实例的相位始终各自保存。
    pub sync_group: Option<Arc<str>>,
}

#[derive(Default)]
pub(in super::super) struct Mixing {
    /// 仅用于兼容两层点播时扣除动作层的贡献；区域内的上下身归属一致。
    pub regions: Vec<Mask>,
    pub defaults: HashMap<StateKey, Vec<Arc<[Contribution]>>>,
    pub rules: Vec<Rule>,
    pub by_state: HashMap<StateKey, Vec<usize>>,
    /// 主体和动作层独立点播也能构成联播。按层顺序预建索引，未命中时保留旧两层求值。
    pub layer_pairs: HashSet<[StateKey; 2]>,
}

impl Mixing {
    /// 点播和联播共用同一条区域优先级链。默认姿势按后加入的状态优先。
    pub fn layers(&self, region: usize, active: &[StateKey], matched: &[usize]) -> RegionLayers {
        matched.iter().map(|&index| (Some(index), &self.rules[index].regions[region]))
            .chain(active.iter().rev().filter_map(|key| self.defaults.get(key).map(|nodes| (None, &nodes[region]))))
            .filter(|(_, nodes)| !nodes.is_empty()).map(|(index, nodes)| (index, nodes.clone())).collect()
    }
}

pub(super) fn assemble(graph: &mut AnimationGraph, compiled: &Compiled, rig: &Rig,
    masks: Option<(u64, u64)>, handles: &HashMap<ClipRef, (Handle<AnimationClip>, f32)>,
    states: &mut [Vec<Nodes>], durations: &mut [Vec<f32>]) -> Result<Mixing, String> {
    let key = |kind, id: &str| {
        let layer = compiled.source.layers.iter().position(|layer| layer.kind == kind).unwrap();
        (layer, compiled.layers[layer].state_index(id).unwrap())
    };
    let defaults = compiled.authored.layers.iter().flat_map(|layer| layer.states.iter().filter(|state| state.clip.is_some()).map(move |state| (layer.kind, state)))
        .map(|(kind, state)| {
            let mask = match state.mask.with_weight(100) {
                Mask::UpperBody => GroupMask::UpperBody, Mask::LowerBody => GroupMask::LowerBody, _ => GroupMask::FullBody };
            Ok((key(kind, &state.id), state, groups::allowed(&mask, graph, rig, masks)?))
        }).collect::<Result<Vec<_>, String>>()?;
    let rules = compiled.authored.groups.iter().map(|rule| rule.members.iter().map(|member|
        Ok((key(member.layer, &member.state), member, groups::allowed(&member.mask, graph, rig, masks)?)))
        .collect::<Result<Vec<_>, String>>()).collect::<Result<Vec<_>, String>>()?;
    // 两根骨骼只有在所有配置范围里的归属都相同，才共用一个区域。
    // 自定义交集也在后台拆好，避免帧内组合遮罩或指数枚举状态组合。
    let mut regions: Vec<Vec<bool>> = vec![vec![true; rig.bones.len()]];
    let upper = (masks.is_some() && !rules.is_empty())
        .then(|| groups::allowed(&GroupMask::UpperBody, graph, rig, masks)).transpose()?;
    for allowed in defaults.iter().map(|(_, _, allowed)| allowed)
        .chain(rules.iter().flatten().map(|(_, _, allowed)| allowed)).chain(&upper) {
        let count = regions.len();
        for index in 0..count {
            let inside: Vec<_> = regions[index].iter().zip(allowed).map(|(a, b)| *a && *b).collect();
            let outside: Vec<_> = regions[index].iter().zip(allowed).map(|(a, b)| *a && !*b).collect();
            if inside.iter().any(|x| *x) && outside.iter().any(|x| *x) {
                regions[index] = inside; regions.push(outside);
            }
        }
    }
    let exclusions = regions.iter().map(|region| groups::exclusion(graph, rig, region)).collect::<Result<Vec<_>, _>>()?;
    let root = super::blend_root(graph);
    // 固定权重、按参数插值和旧组点播共用区域节点；加法在普通混合之外计算。
    let additive = rules.iter().flatten().any(|(_, member, _)| member.blend == GroupBlend::Add);
    // 旧技能图的普通混合根可能是子节点。加法仍须包住整张图，不能交给父 Blend 归一化。
    let add_root = if additive {
        let old = graph.root;
        let new = graph.add_additive_blend(1., old);
        graph.remove_edge(old, new); graph.add_edge(new, old); graph.root = new; new
    } else { graph.root };
    let body = regions.iter().map(|region| match &upper {
        Some(upper) if upper.iter().zip(region).any(|(a, b)| *a && *b) => Mask::UpperBody,
        Some(_) => Mask::LowerBody,
        None => Mask::FullBody,
    }).collect();
    let mut result = Mixing { regions: body, ..default() };
    let mut sample = |source, clip: &ClipRef, looping, weight, region, additive, member| {
        handles.get(clip).map(|(handle, duration)| Contribution { additive, member, sample: groups::Sample {
            source, node: graph.add_clip_with_mask(handle.clone(), exclusions[region], 1., if additive { add_root } else { root }),
            duration: *duration, looping, weight,
        } })
    };
    let regional_action = compiled.authored.groups.iter().any(|rule| rule.layer == super::super::definition::LayerKind::Action);
    for (key, state, allowed) in defaults {
        // 普通主体单播使用完整动作。只有动作层需要局部扣除时才补齐叠加遮罩之外的区域。
        let primary = regional_action && compiled.source.layers[key.0].kind.is_primary();
        let entries = regions.iter().enumerate().map(|(index, region)| {
            let enabled = region.iter().zip(&allowed).any(|(a, b)| *a && *b);
            let weight = if enabled { f32::from(state.mask.weight()) / 100. } else { 0. };
            let contribution = (primary || enabled)
                .then(|| state.clip.as_ref()).flatten()
                .and_then(|clip| sample(key, clip, state.looping, weight, index, false, 0));
            Arc::from(contribution.into_iter().collect::<Vec<_>>())
        }).collect();
        result.defaults.insert(key, entries);
    }
    for (index, members) in rules.into_iter().enumerate() {
        let rule = &compiled.authored.groups[index];
        let axis = rule.blend_space.as_ref();
        let keys: Vec<_> = members.iter().map(|(key, _, _)| *key).collect();
        if let [a, b] = keys.as_slice() && a.0 != b.0 {
            result.layer_pairs.insert([*a.min(b), *a.max(b)]);
        }
        let regions: Vec<Arc<[Contribution]>> = regions.iter().enumerate().map(|(region, bones)| {
            let mut contributions: Vec<_> = members.iter().enumerate().filter_map(|(i, (key, member, allowed))| {
                if (axis.is_none() && member.weight == 0.) || !bones.iter().zip(allowed).any(|(a, b)| *a && *b) {
                    return None;
                }
                let clip = compiled.source.layers[key.0].states[key.1].clip.as_ref()?;
                sample(*key, clip, member.looping, member.weight, region, member.blend == GroupBlend::Add, i)
            }).collect();
            // 只给覆盖本区域的样本排邻居，局部遮罩不会导致该部位在两点之间丢失姿势。
            if let Some(axis) = axis {
                contributions.sort_unstable_by(|a, b| {
                    axis.thresholds[a.member].total_cmp(&axis.thresholds[b.member]).then_with(|| {
                        let angle = |i| axis.direction.as_ref().map_or(0., |d| d.angle(i));
                        angle(a.member).total_cmp(&angle(b.member))
                    })
                });
            } else {
                // 多个有限 f32 权重相加仍可溢出，归一化后再降回播放器精度。
                let total: f64 = contributions.iter().filter(|c| !c.additive).map(|c| f64::from(c.sample.weight)).sum();
                for c in contributions.iter_mut().filter(|c| !c.additive) {
                    c.sample.weight = (f64::from(c.sample.weight) / total) as f32;
                }
            }
            Arc::from(contributions)
        }).collect();
        for key in &keys { result.by_state.entry(*key).or_default().push(result.rules.len()); }
        let (layer, state) = key(rule.layer, &rule.id);
        states[layer][state].blend_rule = Some(index);
        durations[layer][state] = regions.iter().flat_map(|points| points.iter()).map(|p| p.sample.duration).fold(0., f32::max);
        let find = |id: &str| compiled.authored.parameters.iter().position(|p| p.id == id).unwrap();
        let parameter = axis.map(|axis| find(&axis.parameter));
        let direction = axis.and_then(|axis| axis.direction.as_ref()).map(|axis| find(&axis.parameter));
        let sync_group = axis.and_then(|axis| axis.sync.as_ref()).map(|sync| Arc::from(sync.group.as_str()));
        let fallback = if axis.is_some() && rule.layer.is_primary() {
            (0..regions.len()).map(|i| result.layers(i, &keys, &[])).collect()
        } else { Vec::new() };
        result.rules.push(Rule { members: keys, regions, fallback, parameter, direction, sync_group });
    }
    Ok(result)
}
