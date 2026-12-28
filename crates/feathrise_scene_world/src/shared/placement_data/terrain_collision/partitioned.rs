//! 源 GLB 多形状代理相关的分帧登记、整体切换和清理。

use super::{
    components::{PartitionColliderBody, PartitionColliderPreparing, PartitionColliderReady},
    types::PartitionInstall,
    *,
};
use avian3d::parry::shape::TriMesh;
use bevy_tnua::TnuaNotPlatform;
use feathrise_scene_model::collision::{CollisionPreparation, PartitionBatch};

// 同一帧最多登记或回收少量已烘焙形状；不随模型节点数扩大主线程工作批次。
const SHAPES_PER_FRAME: usize = 32;

fn request_current(world: &World, root: Entity, generation: u64) -> bool {
    world
        .get::<TerrainPatchCollisionRequest>(root)
        .is_some_and(|request| request.generation == generation)
        && world.get::<SourceSceneCollision>(root).is_none_or(|source| !source.superseded)
}

pub(super) fn stage(
    install: &mut PartitionInstall,
    commands: &mut Commands,
    global: GlobalTransform,
) -> Option<PartitionColliderReady> {
    if !install.shapes.is_empty() {
        let root = install.root;
        let generation = install.generation;
        let first = install.body.is_none();
        let body = *install.body.get_or_insert_with(|| commands.spawn_empty().id());
        // 每帧一个有界命令，一次派发整批；最后一批直接交接原队列。
        let shapes = if install.shapes.len() <= SHAPES_PER_FRAME {
            std::mem::take(&mut install.shapes)
        } else {
            install.shapes.drain(..SHAPES_PER_FRAME).collect()
        };
        commands.queue(move |world: &mut World| {
            // 排队后可能已热更或撤销。续批也须重新确认同一刚体和来源代次。
            let current = request_current(world, root, generation)
                && if first {
                    world.get_entity(body).is_ok()
                } else {
                    world.get::<PartitionColliderBody>(body).is_some()
                };
            if !current {
                if first && world.get_entity(body).is_ok() {
                    world.despawn(body);
                }
                let mut garbage = world.resource_mut::<TerrainCollisionGarbage>();
                for (collider, _) in shapes {
                    garbage.retain_shape(&collider);
                }
                return;
            }
            if first {
                source_proxy::tag_source_proxy(world, root, body);
            }
            let layer = world
                .get::<ScenePlacementInstance>(root)
                .map(|p| p.collision_layer)
                .unwrap_or_default();
            let prepare = world.resource::<CollisionPreparation<Collider, TriMesh>>().prepare;
            prepare(world, PartitionBatch { root, body, first, global, layer, shapes });
            if first {
                world.entity_mut(root).insert(PartitionColliderPreparing(body));
            }
        });
    }
    install.shapes.is_empty().then_some(PartitionColliderReady {
        body: install.body,
        generation: install.generation,
        scale: install.scale,
    })
}

fn ready_current(world: &World, root: Entity, ready: PartitionColliderReady) -> bool {
    request_current(world, root, ready.generation)
        && ready.body.is_none_or(|body| world.get::<PartitionColliderBody>(body).is_some())
}

/// 完成记录和完成事件也只能由当前请求发布。失效时只撤销自己那一代的准备标记。
pub(super) fn publish(
    commands: &mut Commands,
    root: Entity,
    global: GlobalTransform,
    ready: PartitionColliderReady,
    active: bool,
) {
    commands.queue(move |world: &mut World| {
        if !ready_current(world, root, ready) {
            if world.get::<PartitionColliderPreparing>(root).is_some_and(|p| Some(p.0) == ready.body) {
                world.entity_mut(root).remove::<PartitionColliderPreparing>();
            }
            return;
        }
        world.entity_mut(root)
            .remove::<(TerrainPatchColliderFailure, TerrainPatchColliderReady)>()
            .insert(ready)
            .remove::<PartitionColliderPreparing>();
        if active {
            activate(world, root, global, ready);
        }
        world.trigger(ColliderConstructorHierarchyReady { entity: root });
    });
}

pub(super) fn install(
    commands: &mut Commands,
    root: Entity,
    global: GlobalTransform,
    ready: PartitionColliderReady,
) {
    commands.queue(move |world: &mut World| {
        if ready_current(world, root, ready)
            && world.get::<PartitionColliderReady>(root).is_some_and(|current| {
                current.body == ready.body && current.generation == ready.generation
            })
        {
            activate(world, root, global, ready);
        }
    });
}

fn activate(world: &mut World, root: Entity, global: GlobalTransform, ready: PartitionColliderReady) {
    let previous = world.get::<TerrainColliderProxy>(root).map(|proxy| proxy.0);
    if previous != ready.body {
        if let Some(previous) = previous {
            sync_proxy_participation(world, previous, false);
        }
        world.entity_mut(root).remove::<TerrainColliderProxy>();
    }
    if let Some(body) = ready.body {
        let replace = world.resource::<CollisionPreparation<Collider, TriMesh>>().replace;
        replace(world, root, body, global, previous == Some(body));
        source_proxy::refresh_source_proxy(world, root);
    }
}

pub(super) fn set_enabled(world: &mut World, body: Entity, enabled: bool) {
    let Some(mut participation) = world.get_mut::<PartitionColliderBody>(body) else { return; };
    if participation.0 == enabled { return; }
    participation.0 = enabled;

    // 真正独立的档位只能在整组采用时登记或撤销，不重复触发刚体门的逐形状遍历。
    let mut index = 0;
    while let Some(child) = world.get::<Children>(body).and_then(|children| children.get(index)).copied() {
        let mut child = world.entity_mut(child);
        if enabled {
            child.remove::<ColliderDisabled>();
        } else {
            child.insert(ColliderDisabled);
        }
        index += 1;
    }
    if enabled {
        world.entity_mut(body).remove::<TnuaNotPlatform>();
    } else {
        world.entity_mut(body).insert(TnuaNotPlatform);
    }
}

pub(super) fn retire(commands: &mut Commands, body: Entity) {
    commands.queue(move |world: &mut World| retire_body(world, body));
}

fn retire_body(world: &mut World, body: Entity) {
    if world.get::<PartitionColliderBody>(body).is_none() {
        return;
    }
    set_enabled(world, body, false); // 退役帧立即归还承托，之后可慢慢清理形状。
    world.entity_mut(body).remove::<PartitionColliderBody>(); // 去重重复丢弃通知。
    world
        .resource_mut::<TerrainCollisionGarbage>()
        .bodies
        .push_back(body);
}

pub(super) fn cleanup(
    commands: &mut Commands,
    garbage: &mut TerrainCollisionGarbage,
    children: &Query<&Children, Allow<Disabled>>,
) {
    let mut remaining = SHAPES_PER_FRAME;
    while remaining != 0 {
        let Some(body) = garbage.bodies.front().copied() else {
            return;
        };
        if let Ok(children) = children.get(body)
            && !children.is_empty()
        {
            for child in children.iter().rev().take(remaining) {
                commands.entity(child).try_despawn();
            }
            return; // 要等删除命令真正落地才可回收父刚体，避免链接组件一次性递归删除。
        }
        garbage.bodies.pop_front();
        commands.entity(body).try_despawn();
        remaining -= 1;
    }
}

pub(in crate::shared::placement_data) fn discard_ready(
    event: On<Discard<PartitionColliderReady>>,
    ready: Query<(&PartitionColliderReady, Option<&TerrainColliderProxy>), Allow<Disabled>>,
    mut commands: Commands,
) {
    if let Ok((ready, active)) = ready.get(event.entity)
        && let Some(body) = ready.body
        && active.is_none_or(|proxy| proxy.0 != body)
    {
        retire(&mut commands, body); // 已装入物理世界的那一代由 TerrainColliderProxy 负责回收。
    }
}

pub(in crate::shared::placement_data) fn discard_preparing(
    event: On<Discard<PartitionColliderPreparing>>,
    roots: Query<(&PartitionColliderPreparing, Option<&PartitionColliderReady>), Allow<Disabled>>,
    mut commands: Commands,
) {
    if let Ok((preparing, ready)) = roots.get(event.entity)
        && ready.is_none_or(|ready| ready.body != Some(preparing.0))
    {
        retire(&mut commands, preparing.0);
    }
}
