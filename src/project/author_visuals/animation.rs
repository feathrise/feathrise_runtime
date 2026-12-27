//! 本地作者动画：分帧冻结真实骨架，后台复用正式重定向算法，完整身份仍有效才挂图。

use super::{AuthorPrefabError, AuthorPrefabReady, Preparing};
use bevy::{
    animation::{AnimatedBy, AnimationTargetId},
    prelude::*,
    world_serialization::WorldAsset,
    tasks::{AsyncComputeTaskPool, Task, futures::check_ready},
};
use feathrise_character::{
    animation_retarget::{DrivenFields, InvalidSkeleton, Skeleton, adapt_graph_clip},
    character_animation::{ControllerNodeView, ControllerRig},
    humanoid::JointRole,
};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::Instant,
};

// 同时保留至多4份源剪辑与冻结骨架；过期任务真正返回前仍占槽，不按鼠标/热更频率启动工作。
const MAX_JOBS: usize = 4;
const MAX_NODES: usize = 65_536;
const MAX_PLAYERS: usize = 32;

struct Node {
    entity: Entity,
    parent: Option<Entity>,
    name: Option<String>,
    player: Option<Result<Skeleton, String>>,
    target: Option<AnimationTargetId>,
    owner: Option<Entity>,
    role: Option<String>,
}
struct Prepared {
    players: Vec<Entity>,
    driven: Arc<DrivenFields>,
    target: Skeleton,
    clip: AnimationClip,
    graph: Option<(Handle<AnimationGraph>, AnimationNodeIndex)>,
    installed: usize,
}
type Output = Result<Prepared, String>;
#[derive(Default)]
pub(super) struct Work {
    epoch: u64,
    source: Option<AssetId<AnimationClip>>,
    // 重载待机只换剪辑，身体仍在原地。模型实例换代时另行撤销这份写入记录。
    previous: Option<Arc<DrivenFields>>,
    nodes: Vec<Node>,
    frozen: Option<Arc<Vec<Node>>>,
    ready: Option<Output>,
    installed: bool,
}
#[derive(Clone, Copy)]
struct Key {
    root: Entity,
    epoch: u64,
    source: AssetId<AnimationClip>,
}
struct Pending {
    key: Key,
    task: Task<Output>,
}
#[derive(Resource, Default)]
pub(super) struct Jobs {
    pending: Vec<Pending>,
}

fn retire<T: Send + 'static>(value: T) {
    AsyncComputeTaskPool::get()
        .spawn(async move { drop(value) })
        .detach();
}

fn invalidate_work(work: &mut Work) {
    work.epoch = work.epoch.wrapping_add(1);
    work.source = None;
    work.installed = false;
    if let Some(ready) = work.ready.take() {
        retire(ready);
    }
}

pub(super) fn reset_skeleton(work: &mut Work) {
    invalidate_work(work);
    work.previous = None;
    let retired = (std::mem::take(&mut work.nodes), work.frozen.take());
    if !retired.0.is_empty() || retired.1.is_some() {
        retire(retired);
    }
}

pub(super) fn capture(world: &World, entity: Entity, work: &mut Work) -> Result<(), String> {
    if work.nodes.len() >= MAX_NODES {
        return Err("作者模型超过65536个节点的冻结预算".into());
    }
    work.nodes.push(Node {
        entity,
        // 每件附件都是独立的模型根。身体的待机动作只交给身体实例中的播放器。
        parent: if world.get::<super::ModelOwner>(entity).is_some() {
            None
        } else {
            world.get::<ChildOf>(entity).map(ChildOf::parent)
        },
        name: world.get::<Name>(entity).map(ToString::to_string),
        player: world.get::<AnimationPlayer>(entity).map(|_| {
            if let Some(error) = world.get::<InvalidSkeleton>(entity) {
                return Err(error.0.clone());
            }
            world.get::<Skeleton>(entity).cloned().ok_or_else(|| "作者模型缺少骨架快照".to_owned())
        }),
        target: world.get::<AnimationTargetId>(entity).copied(),
        owner: world.get::<AnimatedBy>(entity).map(|owner| owner.0),
        role: world.get::<JointRole>(entity).map(|role| role.0.clone()),
    });
    Ok(())
}

/// 只有动画源发生真实变更才撤回就绪；普通Added包含本执行器派生资产，不能造成自触发重建。
pub(super) fn invalidate(
    mut gltf_events: MessageReader<AssetEvent<Gltf>>,
    mut clip_events: MessageReader<AssetEvent<AnimationClip>>,
    mut roots: Query<(Entity, &mut Preparing)>,
    mut commands: Commands,
) {
    let gltfs: HashSet<_> = gltf_events
        .read()
        .filter_map(|event| match event {
            AssetEvent::Modified { id } | AssetEvent::Removed { id } => Some(*id),
            _ => None,
        })
        .collect();
    let clips: HashSet<_> = clip_events
        .read()
        .filter_map(|event| match event {
            AssetEvent::Modified { id } | AssetEvent::Removed { id } => Some(*id),
            _ => None,
        })
        .collect();
    if gltfs.is_empty() && clips.is_empty() {
        return;
    }
    for (root, mut state) in &mut roots {
        if state
            .animation
            .as_ref()
            .is_some_and(|h| gltfs.contains(&h.id()))
            || state
                .animation_work
                .source
                .is_some_and(|id| clips.contains(&id))
        {
            invalidate_work(&mut state.animation_work);
            state.started = Instant::now();
            commands
                .entity(root)
                .remove::<(AuthorPrefabReady, AuthorPrefabError)>()
                .insert(Visibility::Hidden);
        }
    }
}

pub(super) fn poll(world: &mut World) {
    let Some(mut jobs) = world.get_resource_mut::<Jobs>() else {
        return;
    };
    let mut completed = Vec::with_capacity(MAX_JOBS);
    let mut index = 0;
    while index < jobs.pending.len() {
        if let Some(output) = check_ready(&mut jobs.pending[index].task) {
            let pending = jobs.pending.swap_remove(index);
            completed.push((pending.key, output));
        } else {
            index += 1;
        }
    }
    drop(jobs);
    for (key, output) in completed {
        accept(world, key, output);
    }
}

fn accept(world: &mut World, key: Key, output: Output) {
    let valid = world.get::<AuthorPrefabError>(key.root).is_none()
        && world.get::<Preparing>(key.root).is_some_and(|state| {
            state.animation_work.epoch == key.epoch
                && state.animation_work.source == Some(key.source)
        });
    if valid {
        world
            .get_mut::<Preparing>(key.root)
            .unwrap()
            .animation_work
            .ready = Some(output);
    } else {
        // 身体、附件、动画换代或关闭后的迟到结果不会注册Assets，也不能打开Ready门。
        retire(output);
    }
}

pub(super) fn prepare(
    world: &mut World,
    root: Entity,
    state: &mut Preparing,
) -> Result<bool, String> {
    let Some(animation) = &state.prefab.idle else {
        return Ok(true);
    };
    let work = &mut state.animation_work;
    if work.installed {
        return Ok(true);
    }
    if let Some(output) = work.ready.take() {
        let mut prepared = output?;
        // 同一实体换了模型也必须拒绝旧结果。登记前和跨帧续装前均复核全组，避免发布半套播放器。
        if prepared.players.iter().any(|&player| {
            world.get::<AnimationPlayer>(player).is_none() || world.get::<InvalidSkeleton>(player).is_some()
                || world.get::<Skeleton>(player).is_none_or(|s| !s.same_asset(&prepared.target))
        }) {
            return Err("重定向完成时真实动画根或静置骨架已失效".into());
        }
        let (graph, node) = prepared.graph.get_or_insert_with(|| {
            let clip = world
                .resource_mut::<Assets<AnimationClip>>()
                .add(std::mem::take(&mut prepared.clip));
            let (graph, node) = AnimationGraph::from_clip(clip);
            (world.resource_mut::<Assets<AnimationGraph>>().add(graph), node)
        });
        // 各播放器共用一张不可变图和一份剪辑，原先每帧四个播放器的安装预算保持有效。
        for &player in prepared.players.iter().skip(prepared.installed).take(4) {
            world
                .entity_mut(player)
                .insert(AnimationGraphHandle(graph.clone()));
            world
                .get_mut::<AnimationPlayer>(player)
                .unwrap()
                .stop_all()
                .play(*node)
                .repeat();
            prepared.installed += 1;
        }
        if prepared.installed == prepared.players.len() {
            work.previous = Some(prepared.driven);
            work.installed = true;
            return Ok(true);
        }
        work.ready = Some(Ok(prepared));
        return Ok(false);
    }
    if state.players.is_empty() {
        return Err("完整模型没有动画播放器".into());
    }
    let jobs = world.resource::<Jobs>();
    if jobs.pending.len() >= MAX_JOBS || jobs.pending.iter().any(|p| p.key.root == root) {
        return Ok(false);
    }
    let Some(gltf) = world
        .resource::<Assets<Gltf>>()
        .get(state.animation.as_ref().expect("有动画配置必有强句柄"))
    else {
        return Ok(false);
    };
    let source = gltf
        .named_animations
        .get(animation.name.as_str())
        .cloned()
        .ok_or_else(|| format!("待机剪辑不存在：{}", animation.name))?;
    let scene = gltf.default_scene.as_ref().or(gltf.scenes.first()).ok_or("待机动作缺少来源场景")?;
    let Some(asset) = world.resource::<Assets<WorldAsset>>().get(scene) else {
        return Ok(false);
    };
    let skeleton = Skeleton::from_asset(asset)?.clone();
    let Some(clip) = world.resource::<Assets<AnimationClip>>().get(&source) else {
        return Ok(false);
    };
    // 与正式游戏共享剪辑缓存相同：仅首次缺失冻结一次源资产；路径展开/曲线映射全在计算池执行。
    let clip = clip.clone();
    let nodes = work
        .frozen
        .get_or_insert_with(|| Arc::new(std::mem::take(&mut work.nodes)))
        .clone();
    let key = Key {
        root,
        epoch: work.epoch,
        source: source.id(),
    };
    work.source = Some(key.source);
    let body = state.body;
    let previous = work.previous.clone();
    let task = AsyncComputeTaskPool::get().spawn(async move { build(nodes, body, clip, skeleton, previous.as_deref()) });
    world
        .resource_mut::<Jobs>()
        .pending
        .push(Pending { key, task });
    Ok(false)
}

fn build(nodes: Arc<Vec<Node>>, body: Entity, clip: AnimationClip, source: Skeleton,
    previous: Option<&DrivenFields>) -> Output {
    let lookup: HashMap<_, _> = nodes
        .iter()
        .enumerate()
        .map(|(i, n)| (n.entity, i))
        .collect();
    let mut children: HashMap<Entity, Vec<Entity>> = HashMap::new();
    for (index, node) in nodes.iter().enumerate() {
        if lookup[&node.entity] != index {
            continue;
        }
        if let Some(parent) = node.parent {
            children.entry(parent).or_default().push(node.entity);
        }
    }
    let mut players = Vec::new();
    let mut pending = vec![body];
    let mut visited = HashSet::new();
    while let Some(entity) = pending.pop() {
        if !visited.insert(entity) { return Err("作者模型的节点父链已改变".into()); }
        let index = lookup.get(&entity).ok_or("作者模型根已失效")?;
        if let Some(skeleton) = &nodes[*index].player {
            skeleton.as_ref().map_err(Clone::clone)?;
            players.push(entity);
        } else if let Some(children) = children.get(&entity) {
            pending.extend(children.iter().copied());
        }
    }
    if players.is_empty() || players.len() > MAX_PLAYERS {
        return Err("作者模型的动画播放器数应在1至32之间".into());
    }
    // 一个 GLB 可以有多个动画根。先收齐同一身体的目标，再一次性校验整段，避免把兄弟根的轨道判为缺失。
    let mut target: Option<Skeleton> = None;
    let mut targets = Vec::new();
    for &player in &players {
        let rig = ControllerRig::from_nodes(player, |entity| {
            let node = &nodes[*lookup.get(&entity)?];
            Some(ControllerNodeView {
                name: node.name.as_deref(),
                target: node.target,
                owner: node.owner,
                children: children.get(&entity).map_or(&[], Vec::as_slice),
                role: node.role.as_deref(),
                skeleton: node.player.as_ref().and_then(|source| source.as_ref().ok()),
            })
        }).ok_or("作者模型播放器没有有效动画目标")?;
        let skeleton = rig.skeleton().ok_or("作者模型缺少骨架快照")?;
        if target.as_ref().is_some_and(|body| !body.same_asset(skeleton)) {
            return Err("作者模型含不同代次或不同来源的动画根".into());
        }
        target.get_or_insert_with(|| skeleton.clone());
        targets.extend_from_slice(rig.targets());
    }
    let target = target.ok_or("作者模型缺少身体动画根")?;
    let (mut clip, driven) = adapt_graph_clip(clip, &source, &target, &targets, false)?;
    if let Some(old) = previous { old.complete(&mut clip, &target, |_| true); }
    Ok(Prepared { players, target, driven: Arc::new(driven), clip, graph: None, installed: 0 })
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::animation::animated_field;

    fn skeleton(root: &str) -> Skeleton {
        Skeleton::from_json(&serde_json::json!({
            "asset":{"version":"2.0"}, "scenes":[{"nodes":[0,2]}],
            "nodes":[{"name":root,"children":[1]}, {"name":"mixamorig:Hips"},
                     {"name":"Body","mesh":0,"skin":0}],
            "skins":[{"joints":[1]}], "meshes":[{"primitives":[]}],
            "animations":[{"channels":[{"target":{"node":1,"path":"rotation"}}]}]
        })).unwrap()
    }

    #[test]
    fn local_idle_uses_real_player_root_and_rejects_hot_reload_late_result() {
        AsyncComputeTaskPool::get_or_init(bevy::tasks::TaskPool::new);
        let mut world = World::new();
        let root = world.spawn_empty().id();
        let wrapper = world.spawn((Name::new("Scene0"), ChildOf(root))).id();
        let player = world
            .spawn((
                Name::new("Player"),
                skeleton("Player"),
                AnimationPlayer::default(),
                ChildOf(wrapper),
            ))
            .id();
        let bone = world
            .spawn((Name::new("mixamorig:Hips"), ChildOf(player)))
            .id();
        let id: AnimationTargetId = ["Player", "mixamorig:Hips"].into_iter().collect();
        world.entity_mut(bone).insert((id, AnimatedBy(player)));
        let attachment = world.spawn((super::super::ModelOwner(root), ChildOf(bone))).id();
        let other = world.spawn((AnimationPlayer::default(), ChildOf(attachment))).id();
        let mut work = Work::default();
        for entity in [root, wrapper, player, bone, attachment, other] {
            capture(&world, entity, &mut work).unwrap();
        }
        let source: bevy::animation::AnimationTargetId =
            ["巨剑_待机_05", "mixamorig:Hips"].into_iter().collect();
        let expected: bevy::animation::AnimationTargetId =
            ["Player", "mixamorig:Hips"].into_iter().collect();
        let wrong: bevy::animation::AnimationTargetId =
            ["Scene0", "Player", "mixamorig:Hips"].into_iter().collect();
        let mut clip = AnimationClip::default();
        clip.add_curve_to_target(
            source,
            AnimatableCurve::new(
                animated_field!(Transform::rotation),
                ConstantCurve::new(Interval::EVERYWHERE, Quat::IDENTITY),
            ),
        );
        let nodes = Arc::new(work.nodes);
        let mut push = AnimationClip::default();
        push.add_curve_to_target(expected, AnimatableCurve::new(animated_field!(Transform::translation),
            ConstantCurve::new(Interval::EVERYWHERE, Vec3::X)));
        let old = build(nodes.clone(), wrapper, push, skeleton("Player"), None).unwrap();
        assert_eq!(old.clip.sample_clamped(animated_field!(Transform::translation), expected, 0.), Some(Vec3::X));
        let task = AsyncComputeTaskPool::get()
            .spawn(async move { build(nodes, wrapper, clip, skeleton("巨剑_待机_05"), Some(&old.driven)) });
        let mut task = task;
        let deadline = Instant::now() + std::time::Duration::from_secs(5);
        let output = loop {
            if let Some(output) = check_ready(&mut task) {
                break output;
            }
            assert!(Instant::now() < deadline, "本地待机后台映射未完成");
            std::thread::yield_now();
        };
        assert_eq!(output.as_ref().unwrap().players, [player], "武器播放器不接管身体待机");
        let mapped = &output.as_ref().unwrap().clip;
        assert!(mapped.curves().contains_key(&expected));
        assert_eq!(mapped.sample_clamped(animated_field!(Transform::translation), expected, 0.), Some(Vec3::ZERO));
        assert!(!mapped.curves().contains_key(&wrong));
        let source = AssetId::<AnimationClip>::default();
        let prefab = Arc::new(feathrise_scene_content::author_visuals::AuthorPrefab {
            model: None,
            transform: feathrise_scene_content::author_visuals::AuthorPose {
                translation: [0.; 3],
                rotation: [0., 0., 0., 1.],
                scale: [1.; 3],
            },
            garments: vec![],
            attachments: vec![],
            idle: Some(feathrise_scene_content::author_visuals::AuthorAnimation {
                asset: "idle.glb".into(), name: "idle".into(),
            }),
        });
        let mut state = Preparing {
            prefab,
            layers: bevy::camera::visibility::RenderLayers::layer(31),
            body: wrapper,
            expected: Default::default(),
            arrived: Default::default(),
            queue: Default::default(),
            names: Default::default(),
            players: vec![player],
            attachments: true,
            started: Instant::now(),
            animation: None,
            animation_work: Work {
                source: Some(source),
                ..default()
            },
        };
        // 同一实体重载同名、同姿势的文件时，即使值摘要相等也不能登记上一代的图。
        state.animation_work.ready = Some(Ok(Prepared {
            players: vec![player], driven: default(), target: skeleton("Player"), clip: AnimationClip::default(),
            graph: None, installed: 0,
        }));
        assert!(prepare(&mut world, root, &mut state).unwrap_err().contains("静置骨架"));
        assert!(world.get::<AnimationGraphHandle>(player).is_none());
        world.entity_mut(root).insert(state);
        let key = Key {
            root,
            epoch: 0,
            source,
        };
        reset_skeleton(&mut world.get_mut::<Preparing>(root).unwrap().animation_work);
        accept(&mut world, key, output);
        assert!(
            world
                .get::<Preparing>(root)
                .unwrap()
                .animation_work
                .ready
                .is_none()
        );
        assert!(world.get::<AuthorPrefabReady>(root).is_none());
        world.despawn(root);
        accept(&mut world, key, Err("模型已关闭".into())); // 关闭后迟到结果同样不能重建根。
        assert!(world.get_entity(root).is_err());
    }

    #[test]
    fn sibling_players_validate_the_body_once_and_share_all_targets() {
        let rig = Skeleton::from_json(&serde_json::json!({
            "asset":{"version":"2.0"}, "scenes":[{"nodes":[0,1]}],
            "nodes":[{"name":"A"},{"name":"B"}],
            "animations":[{"channels":[{"target":{"node":0,"path":"rotation"}},
                                       {"target":{"node":1,"path":"rotation"}}]}]
        })).unwrap();
        let mut world = World::new();
        let body = world.spawn_empty().id();
        let mut work = Work::default();
        capture(&world, body, &mut work).unwrap();
        let mut clip = AnimationClip::default();
        for name in ["A", "B"] {
            let id: AnimationTargetId = [name].into_iter().collect();
            let player = world.spawn((Name::new(name), AnimationPlayer::default(),
                ChildOf(body), rig.clone(), id)).id();
            world.entity_mut(player).insert(AnimatedBy(player));
            capture(&world, player, &mut work).unwrap();
            clip.add_curve_to_target(id, AnimatableCurve::new(
                animated_field!(Transform::rotation), ConstantCurve::new(Interval::EVERYWHERE, Quat::IDENTITY),
            ));
        }
        let prepared = build(Arc::new(work.nodes), body, clip, rig, None).unwrap();
        assert_eq!(prepared.players.len(), 2);
        assert_eq!(prepared.clip.curves().len(), 2);
    }
}
