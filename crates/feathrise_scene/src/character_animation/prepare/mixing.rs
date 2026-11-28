//! 后台把所有配置范围划成互不重叠的骨骼区域；运行时按区域取规则优先级，不再遍历骨架。

use super::*;
use crate::character_animation::definition::{GroupBlend, GroupMask};

pub(in super::super) type StateKey = (usize, usize);

pub(in super::super) struct Contribution {
    pub sample: groups::Sample,
    pub additive: bool,
}

pub(in super::super) struct Rule {
    pub members: Vec<StateKey>,
    pub regions: Vec<Arc<[Contribution]>>,
}

#[derive(Default)]
pub(in super::super) struct Mixing {
    pub regions: usize,
    pub defaults: HashMap<StateKey, Vec<Arc<[Contribution]>>>,
    pub rules: Vec<Rule>,
    pub by_state: HashMap<StateKey, Vec<usize>>,
}

pub(super) fn assemble(graph: &mut AnimationGraph, compiled: &Compiled, rig: &Rig,
    masks: Option<(u64, u64)>, handles: &HashMap<ClipRef, (Handle<AnimationClip>, f32)>) -> Result<Mixing, String> {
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
    for allowed in defaults.iter().map(|(_, _, allowed)| allowed).chain(rules.iter().flatten().map(|(_, _, allowed)| allowed)) {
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
    // 旧组节点可能已装配外层 Add；新混合规则复用同一个 Add 根，保留旧图节点身份。
    let additive = rules.iter().flatten().any(|(_, member, _)| member.blend == GroupBlend::Add);
    let add_root = if additive && graph.root == root {
        let old = graph.root;
        let new = graph.add_additive_blend(1., old);
        graph.remove_edge(old, new); graph.add_edge(new, old); graph.root = new; new
    } else { graph.root };
    let mut result = Mixing { regions: regions.len(), ..default() };
    let mut sample = |source, clip: &ClipRef, looping, weight, region, additive| {
        handles.get(clip).map(|(handle, duration)| Contribution { additive, sample: groups::Sample {
            source, node: graph.add_clip_with_mask(handle.clone(), exclusions[region], 1., if additive { add_root } else { root }),
            duration: *duration, looping, weight,
        } })
    };
    for (key, state, allowed) in defaults {
        let entries = regions.iter().enumerate().map(|(index, region)| {
            let contribution = region.iter().zip(&allowed).any(|(a, b)| *a && *b)
                .then(|| state.clip.as_ref()).flatten()
                .and_then(|clip| sample(key, clip, state.looping, f32::from(state.mask.weight()) / 100., index, false));
            Arc::from(contribution.into_iter().collect::<Vec<_>>())
        }).collect();
        result.defaults.insert(key, entries);
    }
    for members in rules {
        let keys: Vec<_> = members.iter().map(|(key, _, _)| *key).collect();
        let regions = regions.iter().enumerate().map(|(region, bones)| {
            let members: Vec<_> = members.iter().filter(|(_, member, allowed)| member.weight != 0.
                && bones.iter().zip(allowed).any(|(a, b)| *a && *b)).collect();
            let total: f32 = members.iter().filter(|(_, member, _)| member.blend == GroupBlend::Blend
                && compiled.authored.state(member.layer, &member.state).unwrap().clip.is_some()).map(|(_, member, _)| member.weight).sum();
            let contributions: Vec<_> = members.into_iter().filter_map(|(key, member, _)| {
                let clip = compiled.authored.state(member.layer, &member.state)?.clip.as_ref()?;
                let additive = member.blend == GroupBlend::Add;
                sample(*key, clip, member.looping, if additive { member.weight } else { member.weight / total }, region, additive)
            }).collect();
            Arc::from(contributions)
        }).collect();
        for key in &keys { result.by_state.entry(*key).or_default().push(result.rules.len()); }
        result.rules.push(Rule { members: keys, regions });
    }
    Ok(result)
}
