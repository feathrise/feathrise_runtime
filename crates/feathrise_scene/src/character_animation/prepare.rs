//! 骨架身份、后台剪辑重定向和共享动画图。只有完整候选能写入正式播放器。

mod groups;
pub(super) mod events;
pub(super) mod stride;
pub(super) mod mixing;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use bevy::animation::{AnimatedBy, AnimationTargetId};
use bevy::prelude::*;

use super::definition::{ClipRef, Mask};
use super::evaluate::Compiled;
use crate::animation_retarget::{detect_anim_root_name, retarget_clip};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct Rig {
    root: String,
    bones: Vec<(Vec<String>, AnimationTargetId)>,
}

pub(super) type RigNode<'a> = (
    Option<&'a Name>,
    Option<&'a AnimationTargetId>,
    Option<&'a AnimatedBy>,
    Option<&'a Children>,
);

impl Rig {
    pub fn capture(player: Entity, nodes: &Query<RigNode<'_>>) -> Option<Self> {
        let root = nodes.get(player).ok()?.0?.as_str().to_owned();
        let mut bones = Vec::new();
        let mut stack = vec![(player, Vec::new())];
        while let Some((entity, mut path)) = stack.pop() {
            let Ok((name, target, animated_by, children)) = nodes.get(entity) else {
                continue;
            };
            if animated_by.is_some_and(|owner| owner.0 != player) {
                continue; // 嵌套模型的独立播放器不能污染角色参考骨架。
            }
            if let Some(name) = name {
                path.push(name.as_str().to_owned());
            }
            if let Some(target) = target.filter(|_| !path.is_empty()) {
                bones.push((path.clone(), *target));
            }
            if let Some(children) = children {
                stack.extend(children.iter().map(|child| (child, path.clone())));
            }
        }
        if bones.is_empty() {
            return None;
        }
        bones.sort_unstable_by(|left, right| left.0.cmp(&right.0)); // 兼容实例不受子节点生成顺序影响。
        Some(Self { root, bones })
    }
}

pub(super) struct SourceClip {
    reference: ClipRef,
    events: Option<Arc<[super::AnimationEventMarker]>>,
    handle: Handle<AnimationClip>,
    converted_handle: Handle<AnimationClip>,
    source_root: Option<String>,
    clip: AnimationClip,
    legs: Option<stride::Legs>,
}

pub(super) fn wanted(compiled: &Compiled) -> HashSet<ClipRef> {
    compiled
        .source
        .layers
        .iter()
        .flat_map(|layer| &layer.states)
        .filter_map(|state| state.clip.clone())
        .collect()
}

pub(super) fn capture_sources(
    references: &HashSet<ClipRef>,
    sources: &HashMap<String, Handle<Gltf>>,
    gltfs: &Assets<Gltf>,
    clips: &Assets<AnimationClip>,
    server: &AssetServer,
    nodes: Option<&Assets<bevy::gltf::GltfNode>>,
    worlds: Option<&Assets<bevy::world_serialization::WorldAsset>>,
) -> Result<Option<Vec<SourceClip>>, String> {
    let mut ready = Vec::with_capacity(references.len());
    for reference in references {
        let source = &sources[&reference.path];
        if let bevy::asset::LoadState::Failed(error) = server.load_state(source.id()) {
            return Err(format!("无法读取动作来源 {}：{error}", reference.path));
        }
        let Some(gltf) = gltfs.get(source) else {
            return Ok(None);
        };
        let Some(handle) = gltf.named_animations.get(reference.name.as_str()) else {
            return Err(format!(
                "{} 中找不到动作 {}",
                reference.path, reference.name
            ));
        };
        if let bevy::asset::LoadState::Failed(error) = server.load_state(handle.id()) {
            return Err(format!("无法读取动作 {}：{error}", reference.name));
        }
        let Some(clip) = clips.get(handle) else {
            return Ok(None);
        };
        let events = if let (Some(worlds), Some(scene)) = (worlds, gltf.default_scene.as_ref().or(gltf.scenes.first())) {
            let Some(scene) = worlds.get(scene) else { return Ok(None); };
            super::AnimationEventTracks::from_asset(scene)
                .map(|tracks| tracks.clip(&reference.name)).transpose()
                .map_err(|error| format!("{} 的动作 {}：{error}", reference.path, reference.name))?.flatten()
        } else { None };
        ready.push((reference, handle, gltf, clip, events));
    }
    // 所有句柄都就绪后才复制一份短时冻结输入。任务挂起时沿用上一张图。
    Ok(Some(
        ready
            .into_iter()
            .map(|(reference, handle, gltf, clip, events)| SourceClip {
                reference: reference.clone(),
                events,
                handle: handle.clone(),
                converted_handle: clips.reserve_handle(),
                source_root: detect_anim_root_name(gltf),
                clip: clip.clone(),
                legs: nodes.and_then(|nodes| stride::Legs::capture(gltf, nodes)),
            })
            .collect(),
    ))
}

pub(super) struct Computed {
    compiled: Arc<Compiled>,
    events: events::EventNodes,
    clips: Vec<(Handle<AnimationClip>, AnimationClip)>,
    graph: AnimationGraph,
    states: Vec<Vec<Nodes>>,
    durations: Vec<Vec<f32>>,
    mixing: mixing::Mixing,
}

pub(super) fn compute(
    compiled: Arc<Compiled>,
    rig: Arc<Rig>,
    sources: Vec<SourceClip>,
    base_graph: Option<AnimationGraph>,
    preview_overlays: bool,
) -> Result<Computed, String> {
    let action_masks = || compiled.source.layers.iter()
        .flat_map(|layer| &layer.states)
        .filter(|state| state.clip.is_some())
        .map(|state| state.mask);
    let has_lower_action = action_masks().any(|mask| matches!(mask, Mask::LowerBody | Mask::LowerBodyBlend { .. }));
    let has_partial_action = has_lower_action || action_masks().any(|mask| matches!(mask, Mask::UpperBody | Mask::UpperBodyBlend { .. }))
        || compiled.authored.groups.iter().flat_map(|group| &group.members)
            .any(|member| matches!(member.mask, super::definition::GroupMask::UpperBody | super::definition::GroupMask::LowerBody));
    let needs_masks = has_partial_action || base_graph.is_some();
    let mut graph = base_graph.unwrap_or_default();
    let masks = if needs_masks {
        install_masks(&mut graph, &rig, compiled.source.upper_body_root.as_deref())?
    } else if preview_overlays {
        // 预览专用遮罩缺失时仍可按权重看全身混合，普通单状态预览也能继续使用。
        install_masks(&mut graph, &rig, compiled.source.upper_body_root.as_deref()).unwrap_or(None)
    } else {
        None
    };
    if has_partial_action && masks.is_none() {
        return Err("局部动作需要可区分的上半身和下半身，请在控制器里指定脊柱根骨骼".into());
    }
    let paths: Vec<_> = rig.bones.iter().map(|(path, _)| path.clone()).collect();
    let bone_ids: HashSet<_> = rig.bones.iter().map(|(_, id)| *id).collect();
    let mut clips = Vec::new();
    let mut strides = HashMap::new();
    let walking: HashSet<_> = compiled.source.layers.iter()
        .filter(|layer| layer.kind == super::definition::LayerKind::Movement)
        .flat_map(|layer| &layer.states)
        .filter(|state| state.looping)
        .filter_map(|state| state.clip.as_ref())
        .filter(|clip| Some(&clip.path) == compiled.source.preview_model.as_ref())
        .collect();
    let legs = stride::targets(&rig);
    if let Some(ids) = &legs {
        for source in &sources {
            // 重定向或外部动作的原始腿长不代表目标角色，不能用它推算当前步幅。
            if walking.contains(&source.reference) && source.clip.curves().keys().all(|id|bone_ids.contains(id))
                && let Some(distance) = source.legs.as_ref().and_then(|rest| rest.measure(&source.clip, ids))
            {
                strides.insert(source.reference.clone(), distance);
            }
        }
    }
    let event_tracks = events::compile(&sources);
    let handles = sources
        .into_iter()
        .map(|mut source| {
            let duration = source.clip.duration();
            let count = source
                .clip
                .curves()
                .keys()
                .filter(|id| bone_ids.contains(id))
                .count();

            let converted = if count < source.clip.curves().len()
                && let Some(source_root) = source.source_root
            {
                let candidate = retarget_clip(source.clip, &rig.root, &paths, &source_root);
                let remapped = candidate
                    .curves()
                    .keys()
                    .filter(|id| bone_ids.contains(id))
                    .count();
                (remapped > count).then_some(candidate)
            } else if count>0 && !strides.is_empty() && walking.contains(&source.reference)
                && let (Some(rest), Some(ids)) = (&source.legs, &legs)
                && rest.fill_rest(&mut source.clip, ids)
            {
                Some(source.clip)
            } else {
                None
            };
            if count == 0 && converted.is_none() {
                return Err(format!(
                    "{} 的动作 {} 无法匹配当前角色骨架",
                    source.reference.path, source.reference.name
                ));
            }
            let handle = if let Some(converted) = converted {
                clips.push((source.converted_handle.clone(), converted));
                source.converted_handle
            } else {
                source.handle
            };
            Ok((source.reference, (handle, duration)))
        })
        .collect::<Result<HashMap<_, _>, String>>()?;
    let (mut states, mut durations) = assemble(&mut graph, &compiled, masks, &handles, preview_overlays, has_lower_action);
    for (layer, nodes) in compiled.source.layers.iter().zip(&mut states) {
        if layer.kind == super::definition::LayerKind::Movement {
            for (state, node) in layer.states.iter().zip(nodes).filter(|(s, _)| s.looping) {
                node.cycle_distance = state.clip.as_ref().and_then(|clip| strides.get(clip)).copied();
            }
        }
    }
    let mixing = mixing::assemble(&mut graph, &compiled, &rig, masks, &handles, &mut states, &mut durations)?;
    Ok(Computed {
        events: events::bind(&compiled, &states, &mixing, event_tracks),
        compiled,
        clips,
        graph,
        states,
        durations,
        mixing,
    })
}

fn install_masks(
    graph: &mut AnimationGraph,
    rig: &Rig,
    explicit: Option<&str>,
) -> Result<Option<(u64, u64)>, String> {
    let mut roots = rig.bones.iter().filter(|(path, _)| {
        let name = path.last().unwrap(); // Rig 仅收集有名称路径的目标。
        if let Some(explicit) = explicit {
            name == explicit || path.join("/") == explicit
        } else {
            let leaf = name.rsplit(':').next().unwrap_or(name);
            leaf.eq_ignore_ascii_case("spine")
        }
    });
    let Some((root, _)) = roots.next() else {
        return if let Some(name) = explicit {
            Err(format!("当前角色找不到上半身根骨骼 {name}"))
        } else {
            Ok(None)
        };
    };
    if roots.next().is_some() {
        return Err("上半身根骨骼有重名，请填写完整骨骼路径".into());
    }
    if rig.bones.iter().all(|(path, _)| path.starts_with(root)) {
        return Ok(None); // 上半身根覆盖整套骨架时没有能与其互补的下半身。
    }
    // 旧 RPG 动画图可以作为基图。新组只使用空闲位，保证现有技能和演出节点索引与遮罩有效。
    let reserved = graph
        .mask_groups
        .values()
        .copied()
        .chain(graph.graph.node_weights().map(|node| node.mask))
        .fold(0_u64, |union, mask| union | mask);
    let mut free = (0..64)
        .rev()
        .filter(|index| reserved & (1_u64 << index) == 0);
    let upper = free.next().ok_or("动画图缺少可分配的骨骼组")?;
    let lower = free.next().ok_or("动画图缺少可分配的骨骼组")?;
    for (path, target) in &rig.bones {
        graph.add_target_to_mask_group(*target, if path.starts_with(root) { upper } else { lower });
    }
    Ok(Some((1_u64 << upper, 1_u64 << lower)))
}

pub(super) struct Prepared {
    pub compiled: Arc<Compiled>,
    pub events: events::EventNodes,
    pub graph: Handle<AnimationGraph>,
    pub states: Vec<Vec<Nodes>>,
    pub durations: Vec<Vec<f32>>,
    pub mixing: mixing::Mixing,
}

#[derive(Default)]
pub(super) struct Nodes {
    pub cycle_distance: Option<f32>,
    /// SDK 兼容按组 ID 点播。与成员同时播放的规则共用同一批区域节点和插值。
    pub blend_rule: Option<usize>,
    pub normal: Option<AnimationNodeIndex>,
    pub lower: Option<AnimationNodeIndex>,
    pub upper: Option<AnimationNodeIndex>,
}

impl Computed {
    pub fn publish(
        self,
        graphs: &mut Assets<AnimationGraph>,
        clips: &mut Assets<AnimationClip>,
    ) -> Prepared {
        // 图和剪辑结构已在后台完成。强引用一直持有预留句柄，到这里才登记通过代次检查的结果。
        for (handle, clip) in self.clips {
            clips
                .insert(handle.id(), clip)
                .expect("预留重定向剪辑句柄仍由采用候选持有");
        }
        Prepared {
            events: self.events,
            graph: graphs.add(self.graph),
            compiled: self.compiled,
            states: self.states,
            durations: self.durations,
            mixing: self.mixing,
        }
    }
}

fn assemble(
    graph: &mut AnimationGraph,
    compiled: &Compiled,
    masks: Option<(u64, u64)>,
    handles: &HashMap<ClipRef, (Handle<AnimationClip>, f32)>,
    preview_overlays: bool,
    has_lower_action: bool,
) -> (Vec<Vec<Nodes>>, Vec<Vec<f32>>) {
    let mut durations = Vec::with_capacity(compiled.layers.len());
    let mut states = Vec::with_capacity(compiled.layers.len());
    // RPG 原图在根下使用一个混合节点承载所有技能。挂在同一层可保留两路真实混合权重。
    let root = blend_root(graph);
    let (upper_mask, lower_mask) = masks.unwrap_or_default();
    for layer in &compiled.source.layers {
        let mut layer_durations = Vec::new();
        let mut layer_states = Vec::new();
        for state in &layer.states {
            if let Some((clip, duration)) = state
                .clip
                .as_ref()
                .and_then(|reference| handles.get(reference))
            {
                let mask = match state.mask {
                    Mask::UpperBody | Mask::UpperBodyBlend { .. } => lower_mask,
                    Mask::LowerBody | Mask::LowerBodyBlend { .. } => upper_mask,
                    _ => 0,
                };
                layer_states.push(Nodes {
                    cycle_distance: None,
                    blend_rule: None,
                    // 主体单独播放时始终显示完整动作；遮罩仅用于它作为叠加时。
                    normal: Some(graph.add_clip_with_mask(clip.clone(), if layer.kind.is_primary() { 0 } else { mask }, 1.0, root)),
                    lower: (upper_mask != 0)
                        .then(|| graph.add_clip_with_mask(clip.clone(), upper_mask, 1.0, root)),
                    // 下半身有动作时，基础轨仍可用同一采样时间补齐上半身。
                    upper: ((has_lower_action || preview_overlays) && lower_mask != 0)
                        .then(|| graph.add_clip_with_mask(clip.clone(), lower_mask, 1.0, root)),
                });
                layer_durations.push(*duration);
            } else {
                layer_states.push(Nodes::default());
                layer_durations.push(0.0);
            }
        }
        states.push(layer_states);
        durations.push(layer_durations);
    }
    (states, durations)
}

fn blend_root(graph: &AnimationGraph) -> AnimationNodeIndex {
    let mut children = graph.graph.neighbors(graph.root);
    match (children.next(), children.next()) {
        (Some(node), None)
            if matches!(
                graph.graph[node].node_type,
                bevy::animation::graph::AnimationNodeType::Blend
            ) && graph.graph[node].weight == 1.0
                && graph.graph[node].mask == 0 =>
        {
            node
        }
        _ => graph.root,
    }
}

#[cfg(test)]
mod tests {
    use bevy::animation::{animated_field, graph::AnimationNodeType};

    use super::*;
    use crate::character_animation::ControllerDefinition;

    #[test]
    fn complete_graph_registers_remapped_clip_and_complementary_masks() {
        let clip_ref = ClipRef {
            path: "motion/demo.glb".into(),
            name: "demo".into(),
        };
        let mut definition = ControllerDefinition::humanoid_template();
        definition.layers[0].states[0].clip = Some(clip_ref.clone());
        definition.layers[1].states[1].clip = Some(clip_ref.clone());
        let compiled = Arc::new(Compiled::new(definition).unwrap());
        let spine: AnimationTargetId = ["Model", "Spine"].into_iter().collect();
        let leg: AnimationTargetId = ["Model", "Leg"].into_iter().collect();
        let rig = Arc::new(Rig {
            root: "Model".into(),
            bones: vec![
                (vec!["Model".into(), "Spine".into()], spine),
                (vec!["Model".into(), "Leg".into()], leg),
            ],
        });
        let mut clip = AnimationClip::default();
        for target in ["Spine", "Leg"] {
            clip.add_curve_to_target(
                ["Library", target].into_iter().collect(),
                AnimatableCurve::new(
                    animated_field!(Transform::rotation),
                    ConstantCurve::new(Interval::new(0.0, 1.0).unwrap(), Quat::IDENTITY),
                ),
            );
        }
        let mut clips = Assets::<AnimationClip>::default();
        let source = SourceClip {
            reference: clip_ref,
            events: None,
            handle: clips.add(clip.clone()),
            converted_handle: clips.reserve_handle(),
            source_root: Some("Library".into()),
            legs: None,
            clip,
        };
        let mut graphs = Assets::<AnimationGraph>::default();
        let computed = compute(compiled, rig, vec![source], None, true).unwrap();
        let prepared = computed.publish(&mut graphs, &mut clips);
        let graph = graphs.get(&prepared.graph).unwrap();
        let lower = &graph[prepared.states[0][0].lower.unwrap()];
        let upper = &graph[prepared.states[1][1].normal.unwrap()];
        assert_ne!(lower.mask & graph.mask_groups[&spine], 0);
        assert_eq!(lower.mask & graph.mask_groups[&leg], 0);
        assert_ne!(upper.mask & graph.mask_groups[&leg], 0);
        assert_eq!(upper.mask & graph.mask_groups[&spine], 0);
        let mixed = &prepared.mixing.defaults[&(1, 1)];
        let preview = mixed.iter().flat_map(|nodes| nodes.iter()).next().unwrap().sample.node;
        assert_eq!(graph[preview].mask, upper.mask);
        let AnimationNodeType::Clip(handle) = &upper.node_type else {
            panic!("应登记剪辑节点")
        };
        let converted = clips.get(handle).unwrap();
        assert!(converted.curves().contains_key(&spine));
        assert!(converted.curves().contains_key(&leg));
    }
}
