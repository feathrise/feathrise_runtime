//! 骨架身份、后台剪辑重定向和共享动画图。只有完整候选能写入正式播放器。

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
    handle: Handle<AnimationClip>,
    converted_handle: Handle<AnimationClip>,
    source_root: Option<String>,
    clip: AnimationClip,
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
        ready.push((reference, handle, gltf, clip));
    }
    // 所有句柄都就绪后才复制一份短时冻结输入。任务挂起时沿用上一张图。
    Ok(Some(
        ready
            .into_iter()
            .map(|(reference, handle, gltf, clip)| SourceClip {
                reference: reference.clone(),
                handle: handle.clone(),
                converted_handle: clips.reserve_handle(),
                source_root: detect_anim_root_name(gltf),
                clip: clip.clone(),
            })
            .collect(),
    ))
}

pub(super) struct Computed {
    compiled: Arc<Compiled>,
    clips: Vec<(Handle<AnimationClip>, AnimationClip)>,
    graph: AnimationGraph,
    states: Vec<Vec<Nodes>>,
    durations: Vec<Vec<f32>>,
    preview_masked: bool,
}

pub(super) fn compute(
    compiled: Arc<Compiled>,
    rig: Arc<Rig>,
    sources: Vec<SourceClip>,
    base_graph: Option<AnimationGraph>,
    preview_overlays: bool,
) -> Result<Computed, String> {
    let wants_upper = compiled.source.layers.iter().any(|layer| {
        layer
            .states
            .iter()
            .any(|state| state.mask == Mask::UpperBody && state.clip.is_some())
    });
    let needs_masks = wants_upper || base_graph.is_some();
    let mut graph = base_graph.unwrap_or_default();
    let masks = if needs_masks {
        install_masks(&mut graph, &rig, compiled.source.upper_body_root.as_deref())?
    } else if preview_overlays {
        // 预览专用遮罩缺失时仍可按权重看全身混合，普通单状态预览也能继续使用。
        install_masks(&mut graph, &rig, compiled.source.upper_body_root.as_deref()).unwrap_or(None)
    } else {
        None
    };
    if wants_upper && masks.is_none() {
        return Err("上半身动作需要明确的脊柱骨骼，请在控制器里选择上半身根骨骼".into());
    }
    let paths: Vec<_> = rig.bones.iter().map(|(path, _)| path.clone()).collect();
    let bone_ids: HashSet<_> = rig.bones.iter().map(|(_, id)| *id).collect();
    let mut clips = Vec::new();
    let handles = sources
        .into_iter()
        .map(|source| {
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
    let (states, durations) = assemble(&mut graph, &compiled, masks, &handles, preview_overlays);
    Ok(Computed {
        compiled,
        clips,
        graph,
        states,
        durations,
        preview_masked: preview_overlays && masks.is_some(),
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
    pub graph: Handle<AnimationGraph>,
    pub states: Vec<Vec<Nodes>>,
    pub durations: Vec<Vec<f32>>,
    pub preview_masked: bool,
}

#[derive(Default)]
pub(super) struct Nodes {
    pub normal: Option<AnimationNodeIndex>,
    pub lower: Option<AnimationNodeIndex>,
    pub preview: Option<AnimationNodeIndex>,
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
            graph: graphs.add(self.graph),
            compiled: self.compiled,
            states: self.states,
            durations: self.durations,
            preview_masked: self.preview_masked,
        }
    }
}

fn assemble(
    graph: &mut AnimationGraph,
    compiled: &Compiled,
    masks: Option<(u64, u64)>,
    handles: &HashMap<ClipRef, (Handle<AnimationClip>, f32)>,
    preview_overlays: bool,
) -> (Vec<Vec<Nodes>>, Vec<Vec<f32>>) {
    let mut durations = Vec::with_capacity(compiled.layers.len());
    let mut states = Vec::with_capacity(compiled.layers.len());
    // RPG 原图在根下使用一个混合节点承载所有技能。挂在同一层可保留两路真实混合权重。
    let mut children = graph.graph.neighbors(graph.root);
    let root = match (children.next(), children.next()) {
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
    };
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
                let mask = if state.mask == Mask::UpperBody {
                    lower_mask
                } else {
                    0
                };
                layer_states.push(Nodes {
                    normal: Some(graph.add_clip_with_mask(clip.clone(), mask, 1.0, root)),
                    lower: (layer.kind.is_primary() && upper_mask != 0)
                        .then(|| graph.add_clip_with_mask(clip.clone(), upper_mask, 1.0, root)),
                    // 和普通节点分开，切换混合期间同一片段也可以有两条独立时钟。
                    preview: preview_overlays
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
            handle: clips.add(clip.clone()),
            converted_handle: clips.reserve_handle(),
            source_root: Some("Library".into()),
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
        let preview = prepared.states[0][0].preview.unwrap();
        assert!(prepared.preview_masked);
        assert_eq!(graph[preview].mask, upper.mask);
        let AnimationNodeType::Clip(handle) = &upper.node_type else {
            panic!("应登记剪辑节点")
        };
        let converted = clips.get(handle).unwrap();
        assert!(converted.curves().contains_key(&spine));
        assert!(converted.curves().contains_key(&leg));
    }
}
