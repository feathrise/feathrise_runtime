//! 骨架身份、后台剪辑重定向和共享动画图。只有完整候选能写入正式播放器。

mod groups;
mod channels;
pub(super) mod rig;
pub(super) mod events;
pub(super) mod stride;
pub(super) mod mixing;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

#[cfg(test)]
use bevy::animation::AnimationTargetId;
use bevy::prelude::*;

use super::definition::{ClipRef, Mask};
use super::evaluate::Compiled;
use crate::animation_retarget::{BaseGraphClips, DrivenFields, Skeleton, adapt, validate_native_clip};

pub(super) use rig::{ControllerRigNode as RigNode, Rig};
use rig::install_masks;

pub(super) struct SourceClip {
    baked: bool,
    reference: ClipRef,
    events: Option<Arc<[super::AnimationEventMarker]>>,
    handle: Handle<AnimationClip>,
    provider: bevy::asset::AssetHandleProvider,
    skeleton: Option<Skeleton>,
    clip: AnimationClip,
    legs: Option<Arc<stride::Legs>>,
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
    model: Option<(&str, &Rig)>,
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
        let (events, skeleton, baked) = if let (Some(worlds), Some(scene)) = (worlds, gltf.default_scene.as_ref().or(gltf.scenes.first())) {
            let Some(scene) = worlds.get(scene) else { return Ok(None); };
            let events = super::AnimationEventTracks::from_asset(scene)
                .map(|tracks| tracks.clip(&reference.name)).transpose()
                .map_err(|error| format!("{} 的动作 {}：{error}", reference.path, reference.name))?.flatten();
            let skeleton = Skeleton::from_asset(scene)
                .map_err(|error| format!("{} 的动作 {}：{error}", reference.path, reference.name))?;
            let baked = feathrise_scene_content::gltf_source::EmbeddedBakedRigClips::is_baked(scene, gltf, handle);
            (events, Some(skeleton.clone()), baked)
        } else { (None, None, false) };
        ready.push((reference, handle, skeleton, clip, events, baked));
    }
    // 同一模型的循环共享一次静置骨链快照。外部动作不读取来源腿长，避免按其他角色的比例校准。
    let legs = model.and_then(|(path, rig)| {
        stride::Legs::capture(rig, gltfs.get(sources.get(path)?)?, nodes?).map(Arc::new)
    });
    // 所有句柄都就绪后才复制一份短时冻结输入。任务挂起时沿用上一张图。
    Ok(Some(
        ready
            .into_iter()
            .map(|(reference, handle, skeleton, clip, events, baked)| SourceClip {
                baked,
                reference: reference.clone(),
                events,
                handle: handle.clone(),
                provider: clips.get_handle_provider(),
                skeleton,
                clip: clip.clone(),
                legs: legs.clone().filter(|_| model.is_some_and(|(path, _)| reference.path == path)),
            })
            .collect(),
    ))
}

pub(super) struct Computed {
    baked: HashSet<AnimationNodeIndex>,
    driven: Arc<DrivenFields>,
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
    base_graph: Option<(AnimationGraph, Option<BaseGraphClips>)>,
    preview_overlays: bool,
    previous: Option<&DrivenFields>,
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
    let (mut graph, base) = base_graph.unwrap_or_default();
    let base_nodes = graph.graph.node_count();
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
    let mut unique_targets = HashMap::new();
    for (_, id) in rig.targets() {
        unique_targets.entry(*id).and_modify(|unique| *unique = false).or_insert(true);
    }
    let native = |source: &SourceClip| {
        // 外部 GLB 即便所有名字相同也可能有不同的静置轴。程序化播放器没有 GLB 快照，
        // 只能使用全部目标都精确存在的原片段，不能重猜路径或静默丢掉未命中的分支。
        let same_model = match (source.skeleton.as_ref(), rig.skeleton()) {
            (Some(origin), Some(target)) => origin.same_asset(target),
            (_, None) => true,
            (None, Some(_)) => false,
        };
        same_model && !source.clip.curves().is_empty()
            && source.clip.curves().keys().all(|id| unique_targets.get(id) == Some(&true))
    };
    let mut strides = HashMap::new();
    let walking: HashSet<_> = compiled.source.layers.iter()
        .filter(|layer| layer.kind == super::definition::LayerKind::Movement)
        .flat_map(|layer| &layer.states)
        .filter(|state| state.looping)
        .filter_map(|state| state.clip.as_ref())
        .filter(|clip| Some(&clip.path) == compiled.source.preview_model.as_ref())
        .collect();
    for source in &sources {
        if walking.contains(&source.reference) && native(source)
            && let Some(distance) = source.legs.as_ref().and_then(|rest| rest.measure(&source.clip))
        {
            strides.insert(source.reference.clone(), distance);
        }
    }
    let metadata = events::compile(&sources);
    let mut handles = HashMap::new();
    let mut candidates = Vec::with_capacity(sources.len());
    let mut external = Vec::new();
    for mut source in sources {
        let local = native(&source);
        if local && let Some(target) = rig.skeleton() {
            validate_native_clip(&source.clip, target).map_err(|error|
                format!("{} 的动作 {}：{error}", source.reference.path, source.reference.name))?;
        }
        let converted = !local || (!strides.is_empty() && walking.contains(&source.reference)
            && source.legs.as_ref().is_some_and(|rest| rest.fill_rest(&mut source.clip)));
        // 重定向保持片段时长。先用预留句柄组图，区域展开后才知道哪些外部动作实际需要增量版。
        let handle = if converted { source.provider.reserve_handle().typed() } else { source.handle.clone() };
        handles.insert(source.reference.clone(), (handle, source.clip.duration()));
        if local { candidates.push((source, DrivenFields::default(), converted, None)); }
        else { external.push(source); }
    }
    let (mut states, mut durations) = assemble(&mut graph, &compiled, masks, &handles, preview_overlays, has_lower_action);
    for (layer, nodes) in compiled.source.layers.iter().zip(&mut states) {
        if layer.kind == super::definition::LayerKind::Movement {
            for (state, node) in layer.states.iter().zip(nodes).filter(|(s, _)| s.looping) {
                if let Some(&(cycle, step)) = state.clip.as_ref().and_then(|clip| strides.get(clip)) {
                    node.cycle_distance = Some(cycle);
                    node.step_distance = step;
                }
            }
        }
    }
    let mixing = mixing::assemble(&mut graph, &compiled, &rig, masks, &handles, &mut states, &mut durations)?;
    // 只认基图原有节点。重载缩短的基图可能把旧编号留给使用同一片段的新控制器节点。
    let mut baked = HashSet::new();
    if let Some(base) = &base {
        for (&node, &source) in base.baked.iter() {
            if node.index() < base_nodes && graph.graph.node_weight(node).is_some_and(|value| {
                matches!(&value.node_type, bevy::animation::graph::AnimationNodeType::Clip(h) if h.id() == source)
            }) {
                baked.insert(node);
            }
        }
    }
    // 补轨、增量分流可能替换句柄，须先冻结事件和烘焙标记。
    let events = events::bind(&compiled, &states, &mixing, metadata, &mut baked);
    if !external.is_empty() {
        // 同一叶可能同时走普通与增量通道。两条通道共享一次重定向，增量在补静置前分流。
        let additive: HashSet<_> = mixing.rule_points().filter(|point| point.additive || point.extra.is_some())
            .filter_map(|point| {
                let (layer, state) = point.sample.source;
                compiled.source.layers[layer].states[state].clip.as_ref()
            }).collect();
        for mut source in external {
            let describe = |error: &str| format!("{} 的动作 {}：{error}", source.reference.path, source.reference.name);
            let origin = source.skeleton.as_ref().ok_or_else(|| describe("缺少动作来源的静置骨架，无法适配"))?;
            let target = rig.skeleton().ok_or_else(|| describe("缺少角色的静置骨架，无法适配"))?;
            let mut contribution = None;
            let fields;
            (source.clip, fields) = adapt(source.clip, origin, target, rig.targets(), false,
                additive.contains(&source.reference).then_some(&mut contribution))
                .map_err(|error| describe(&error))?;
            candidates.push((source, fields, true, contribution));
        }
    }
    let direct = compiled.source.layers.iter().zip(&states).flat_map(|(layer, nodes)| {
        // 主体单播始终使用完整姿势。动作层的零权重状态仍可被规则引用，但直接播放不会写入。
        layer.states.iter().zip(nodes).map(move |(state, node)| (node, layer.kind.is_primary() || state.mask.weight() != 0))
    });
    let (clips, driven) = channels::complete(
        &mut graph, direct, &mixing, &handles, candidates, rig.skeleton(), previous, base.as_ref(), base_nodes,
    );
    Ok(Computed {
        driven,
        baked,
        events,
        compiled,
        clips,
        graph,
        states,
        durations,
        mixing,
    })
}

pub(super) struct Prepared {
    pub baked: HashSet<AnimationNodeIndex>,
    pub driven: Arc<DrivenFields>,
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
    pub step_distance: Option<f32>,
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
            baked: self.baked,
            driven: self.driven,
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
                    step_distance: None,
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

    fn graph_skeleton(root: &str, spine_rotation: Quat) -> Skeleton {
        Skeleton::from_json(&serde_json::json!({
            "asset":{"version":"2.0"}, "scenes":[{"nodes":[0,3]}],
            "nodes":[{"name":root,"children":[1,2]},
                     {"name":"Spine","rotation":spine_rotation.to_array()},{"name":"Leg"},
                     {"name":"Body","skin":0,"mesh":0}],
            "skins":[{"joints":[1,2]}], "meshes":[{"primitives":[]}],
            "animations":[{"name":"demo","channels":[
                {"sampler":0,"target":{"node":1,"path":"rotation"}},
                {"sampler":0,"target":{"node":2,"path":"rotation"}},
                {"sampler":0,"target":{"node":0,"path":"rotation"}},
                {"sampler":0,"target":{"node":3,"path":"rotation"}}
            ]}],
        })).unwrap()
    }

    fn graph_fixture(source_root: &str) -> (Arc<Compiled>, Arc<Rig>, SourceClip, Assets<AnimationClip>) {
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
        let target = graph_skeleton("Model", Quat::IDENTITY);
        let rig = Arc::new(Rig {
            asset_token: Some(target.asset_token()),
            skeleton: Some(target),
            root: "Model".into(),
            roles: [("Spine".to_owned(), Some(0))].into_iter().collect(),
            bones: vec![
                (vec!["Model".into(), "Spine".into()], spine),
                (vec!["Model".into(), "Leg".into()], leg),
                // graph_skeleton 给包装根打过键，实例必须能接收跨文件切换时的静置复位。
                (vec!["Model".into()], ["Model"].into_iter().collect()),
            ],
        });
        let mut clip = AnimationClip::default();
        for target in ["Spine", "Leg"] {
            clip.add_curve_to_target(
                [source_root, target].into_iter().collect(),
                AnimatableCurve::new(
                    animated_field!(Transform::rotation),
                    ConstantCurve::new(Interval::new(0.0, 1.0).unwrap(), Quat::IDENTITY),
                ),
            );
        }
        let mut clips = Assets::<AnimationClip>::default();
        let source = SourceClip {
            baked: false,
            reference: clip_ref,
            events: None,
            handle: clips.add(clip.clone()),
            provider: clips.get_handle_provider(),
            skeleton: Some(graph_skeleton(source_root, Quat::IDENTITY)),
            legs: None,
            clip,
        };
        (compiled, rig, source, clips)
    }

    #[test]
    fn shortened_base_cannot_mark_a_reused_controller_index_as_baked() {
        let (compiled, rig, mut source, _) = graph_fixture("Model");
        source.skeleton = rig.skeleton().cloned();
        let mut graph = AnimationGraph::new();
        let previous = graph.add_clip(source.handle.clone(), 1., graph.root);
        let base = BaseGraphClips {
            graph: Handle::default(), rig: rig.clone(), clips: default(), driven: default(),
            baked: Arc::new([(previous, source.handle.id())].into()),
        };
        // 基图删去最后一个节点，控制器恰好在原编号使用同一个原生片段。
        graph.graph.remove_node(previous).unwrap();
        let result = compute(compiled, rig, vec![source], Some((graph, Some(base))), true, None).unwrap();
        assert_eq!(result.states[0][0].normal, Some(previous));
        assert!(result.baked.is_empty());
    }

    #[test]
    fn native_and_empty_fast_paths_keep_only_their_own_baked_nodes() {
        let (compiled, rig, mut source, _) = graph_fixture("Model");
        source.skeleton = rig.skeleton().cloned();
        source.baked = true;
        let mut graph = AnimationGraph::new();
        let node = graph.add_clip(source.handle.clone(), 1., graph.root);
        let stale = graph.add_clip(Handle::default(), 1., graph.root);
        let base = BaseGraphClips {
            graph: Handle::default(), rig: rig.clone(), clips: default(), driven: default(),
            baked: Arc::new([(stale, source.handle.id())].into()),
        };
        let result = compute(compiled, rig.clone(), vec![source], Some((graph.clone(), Some(base))),
            true, None).unwrap();
        assert!(result.clips.is_empty(), "同源动作不能因标记而派生副本");
        assert!(result.baked.contains(&result.states[0][0].normal.unwrap()));
        assert!(!result.baked.contains(&node), "同句柄的基图节点不能冒领控制器来源标记");
        assert!(!result.baked.contains(&stale), "同编号已换实际片段");
        let base = BaseGraphClips {
            graph: Handle::default(), rig: rig.clone(), clips: default(), driven: default(),
            baked: Arc::new([(stale, Handle::<AnimationClip>::default().id())].into()),
        };
        let empty = Arc::new(Compiled::new(ControllerDefinition::empty()).unwrap());
        let result = compute(empty, rig, vec![], Some((graph, Some(base))), false, None).unwrap();
        assert_eq!(result.baked, HashSet::from([stale]));
    }

    #[test]
    fn complete_graph_registers_remapped_clip_and_complementary_masks() {
        let (compiled, rig, mut source, mut clips) = graph_fixture("Library");
        source.baked = true;
        let spine = rig.targets()[0].1;
        let leg = rig.targets()[1].1;
        let root = rig.targets()[2].1;
        let mut graphs = Assets::<AnimationGraph>::default();
        let computed = compute(compiled, rig, vec![source], None, true, None).unwrap();
        let prepared = computed.publish(&mut graphs, &mut clips);
        let graph = graphs.get(&prepared.graph).unwrap();
        assert!(prepared.baked.contains(&prepared.states[0][0].lower.unwrap()));
        assert!(prepared.baked.contains(&prepared.states[1][1].normal.unwrap()));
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
        assert_eq!(converted.sample_clamped(animated_field!(Transform::rotation), root, 0.5), Some(Quat::IDENTITY));
    }

    #[test]
    fn same_file_keeps_original_clip_and_missing_external_snapshot_is_reported() {
        let (compiled, rig, mut source, _clips) = graph_fixture("Model");
        let (_, distinct, _, _) = graph_fixture("Model");
        assert_eq!(rig.skeleton(), distinct.skeleton());
        assert_ne!(rig, distinct, "同内容独立文件不能共享同源直放的缓存判定");
        assert!(!rig.matches_snapshot(distinct.skeleton()));
        source.skeleton = rig.skeleton().cloned();
        let computed = compute(compiled, rig, vec![source], None, true, None).unwrap();
        assert!(computed.clips.is_empty(), "同源直放不应再登记重定向副本");

        let (compiled, rig, mut source, _clips) = graph_fixture("Library");
        source.skeleton = None;
        let error = compute(compiled, rig, vec![source], None, true, None).err().unwrap();
        assert!(error.contains("motion/demo.glb") && error.contains("静置骨架"), "{error}");
    }

    #[test]
    fn same_file_controller_requires_a_body_target_even_with_an_exact_id() {
        for (name, valid) in [("Model", true), ("Body", false)] {
            let (compiled, mut rig, mut source, mut clips) = graph_fixture("Model");
            source.skeleton = rig.skeleton().cloned();
            let id: AnimationTargetId = [name].into_iter().collect();
            if name == "Body" { Arc::make_mut(&mut rig).bones.push((vec![name.into()], id)); }
            source.clip = AnimationClip::default();
            source.clip.add_curve_to_target(id, AnimatableCurve::new(
                animated_field!(Transform::rotation),
                ConstantCurve::new(Interval::new(0., 1.).unwrap(), Quat::from_rotation_y(0.5)),
            ));
            source.handle = clips.add(source.clip.clone());
            let result = compute(compiled, rig, vec![source], None, true, None);
            if valid {
                assert!(result.unwrap().clips.is_empty());
            } else {
                assert!(result.err().unwrap().contains("没有共同的人形骨骼目标"));
            }
        }
    }

    #[test]
    fn duplicate_live_target_cannot_bypass_binding_validation() {
        let (compiled, mut rig, mut source, _clips) = graph_fixture("Model");
        source.skeleton = rig.skeleton().cloned();
        let duplicate = rig.targets()[0].clone();
        Arc::make_mut(&mut rig).bones.push(duplicate);
        let error = compute(compiled, rig, vec![source], None, true, None).err().unwrap();
        assert!(error.contains("motion/demo.glb") && error.contains("Spine"), "{error}");
    }

    #[test]
    fn equal_target_ids_cannot_hide_incompatible_rest_pose() {
        let (compiled, rig, mut source, _clips) = graph_fixture("Model");
        // 两条路径都能命中，但脊柱轴变了，短链又缺少完整人形，必须报告无法适配。
        source.skeleton = Some(graph_skeleton("Model", Quat::from_rotation_x(0.5)));
        let error = compute(compiled, rig, vec![source], None, true, None).err().unwrap();
        assert!(error.contains("motion/demo.glb") && error.contains("demo"), "{error}");
    }
}
