//! `WorldAsset`热重载的定向根epoch、固定容量索引与有界失效分发。
//!
//! 【功能设计】Bevy 0.19原地热重载会复用`InstanceId`，因此本域在`Update`
//! （严格早于`SpawnScene`）先推进资产epoch。旧版隐藏候选立即失去采用资格；
//! 根级Pending/Ready集合再按固定预算定向撤销，新`WorldInstanceReady`必须携当前epoch重新授信。

mod index;

use bevy::asset::{AssetEvent, AssetId};
use bevy::diagnostic::FrameCount;
use bevy::ecs::entity_disabling::Disabled;
use bevy::ecs::message::{MessageCursor, Messages};
use bevy::ecs::query::Allow;
use bevy::ecs::schedule::ApplyDeferred;
use bevy::prelude::*;
use bevy::world_serialization::{WorldAsset, WorldAssetRoot, WorldInstance, WorldInstanceReady};
use std::collections::VecDeque;

use crate::scenes::dynamic_scene::DynamicSceneTerrainRoot;
use crate::shared::placement_data::{
    PlacementPendingInstance, ScenePlacementInstance, ScenePlacementRuntimeState,
    ScenePlacementRuntimeStatus, complete_world_asset_invalidation,
    observe_world_asset_event, world_asset_event_is_relevant,
};

use index::WorldAssetInvalidationStep;
pub(crate) use index::{WorldAssetInstanceGuard, WorldAssetLifecycleIndex};

/// 单帧最多分发的精确根失效数；与placement生成/结算预算一致。
pub(crate) const WORLD_ASSET_ROOT_INVALIDATION_BUDGET_PER_FRAME: usize = 128;
/// 单帧最多结算的 Scene 资产消息。尚未结算的事件继续阻止旧工作采用。
pub(crate) const WORLD_ASSET_EVENT_BUDGET_PER_FRAME: usize = 128;
/// 单帧最多确认的临时Modified资产数；以真实WorldReady而非消息读取帧镜像Bevy debounce。
pub(crate) const WORLD_ASSET_MODIFICATION_RESOLUTION_BUDGET_PER_FRAME: usize = 128;

/// 相关Scene资产epoch已经推进、但该根尚未取得新WorldReady。
#[derive(Clone, Copy, Debug, EntityEvent)]
pub(crate) struct WorldAssetRootEpochInvalidated {
    pub(crate) entity: Entity,
    pub(crate) asset_id: AssetId<WorldAsset>,
    pub(crate) epoch: u64,
    pub(crate) ready_after_event: bool,
}

/// 供摆放候选结算建立显式调度依赖。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, SystemSet)]
pub(crate) enum WorldAssetLifecycleSystems {
    CollectEvents,
    InvalidateRoots,
}

fn event_asset_id(event: &AssetEvent<WorldAsset>) -> AssetId<WorldAsset> {
    match event {
        AssetEvent::Added { id }
        | AssetEvent::Modified { id }
        | AssetEvent::Removed { id }
        | AssetEvent::LoadedWithDependencies { id }
        | AssetEvent::Unused { id } => *id,
    }
}

fn synchronize_placement_message_gate(
    index: &WorldAssetLifecycleIndex,
    state: &mut ScenePlacementRuntimeState,
) -> bool {
    let safe_caught_up = index.events_caught_up();
    let changed = state.world_asset_events_caught_up != safe_caught_up;
    state.world_asset_events_caught_up = safe_caught_up;
    changed
}

/// 同一 WorldAsset 消息游标驱动资产版本与候选场景的加载状态。
fn collect_world_asset_lifecycle_events(
    mut cursor: Local<MessageCursor<AssetEvent<WorldAsset>>>,
    mut pending: Local<VecDeque<(AssetEvent<WorldAsset>, usize)>>,
    messages: Res<Messages<AssetEvent<WorldAsset>>>,
    frame_count: Res<FrameCount>,
    mut index: ResMut<WorldAssetLifecycleIndex>,
    mut placement_state: Option<ResMut<ScenePlacementRuntimeState>>,
    mut placement_status: Option<ResMut<ScenePlacementRuntimeStatus>>,
) {
    let missed = cursor.missed_messages(&messages);
    if missed != 0 && index.record_missed_messages(missed) {
        error!(
            "WorldAsset生命周期消息丢失{missed}条：在接收入队前已被 Bevy 回收"
        );
        if let Some(state) = placement_state.as_deref_mut() {
            state.world_asset_events_caught_up = false;
        }
        if let Some(status) = placement_status.as_deref_mut() {
            status.phase = crate::shared::placement_data::ScenePlacementRuntimePhase::Failed;
            status.detail = format!(
                "WorldAsset生命周期消息丢失{missed}条，无法确认当前实例版本。请重新打开工程"
            );
            status.advance_progress();
        }
    }
    // Bevy 只短期保留消息。先转移实际相关的事件，再分帧推进资产代次，避免突发加载丢事件。
    pending.extend(cursor.read_with_id(&messages).filter_map(|(event, message)| {
        let asset_id = event_asset_id(event);
        (index.contains_asset(asset_id)
            || placement_state.as_deref().is_some_and(|state| world_asset_event_is_relevant(state, asset_id)))
            .then_some((*event, message.id + 1))
    }));
    index.begin_event_collection(
        pending.len(), WORLD_ASSET_EVENT_BUDGET_PER_FRAME, messages.oldest_message_count() + messages.len(),
    );
    if let Some(state) = placement_state.as_deref_mut()
        && !index.events_caught_up()
    {
        state.world_asset_events_caught_up = false; // 必须早于本帧候选采用关闭全局门。
    }
    let count = pending.len().min(WORLD_ASSET_EVENT_BUDGET_PER_FRAME);
    for (event, message) in pending.drain(..count) {
        let event = &event;
        let asset_id = event_asset_id(event);
        let placement_relevant = placement_state
            .as_deref()
            .is_some_and(|state| world_asset_event_is_relevant(state, asset_id));
        let indexed = index.contains_asset(asset_id);
        let invalidation = match event {
            AssetEvent::Added { .. } => {
                None // 初载尚无旧WorldReady；Bevy也不会用Added重生既有实例。
            }
            AssetEvent::Modified { .. } => {
                (indexed || placement_relevant).then(|| {
                    index.begin_modified_invalidation(asset_id, message, frame_count.0)
                }) // 是否真重生由下一Update观察WorldReady精确确认，不按续读帧猜Bevy debounce。
            }
            AssetEvent::Removed { .. } => {
                (indexed || placement_relevant).then(|| index.invalidate_removed_asset(asset_id))
            }
            AssetEvent::LoadedWithDependencies { .. } | AssetEvent::Unused { .. } => None,
        };
        if let (Some(state), Some(status)) = (
            placement_state.as_deref_mut(),
            placement_status.as_deref_mut(),
        ) {
            observe_world_asset_event(event, asset_id, invalidation, state, status);
        }
    }
    let caught_up = pending.is_empty();
    index.finish_event_collection(caught_up);
    if let Some(state) = placement_state.as_deref_mut() {
        let changed = synchronize_placement_message_gate(&index, state); // missed即使游标已空也保持false。
        if changed && let Some(status) = placement_status.as_deref_mut() {
            status.advance_progress(); // 全局采用门开合属于真实生命周期进展，等待证据不会假停滞。
        }
    }
}

/// 固定预算把资产级O(1)失效投递到精确根observer；稳定空帧只检查一次队首。
fn process_world_asset_root_invalidations(
    mut commands: Commands,
    mut index: ResMut<WorldAssetLifecycleIndex>,
    mut placement_state: Option<ResMut<ScenePlacementRuntimeState>>,
    mut placement_status: Option<ResMut<ScenePlacementRuntimeStatus>>,
    frame_count: Res<FrameCount>,
) {
    index.resolve_provisional_modifications(
        frame_count.0,
        WORLD_ASSET_MODIFICATION_RESOLUTION_BUDGET_PER_FRAME,
    );
    for _ in 0..WORLD_ASSET_ROOT_INVALIDATION_BUDGET_PER_FRAME {
        let Some(step) = index.next_invalidation() else {
            break;
        };
        let completion = match step {
            WorldAssetInvalidationStep::Root(root) => {
                commands.trigger(WorldAssetRootEpochInvalidated {
                    entity: root.entity,
                    asset_id: root.asset_id,
                    epoch: root.epoch,
                    ready_after_event: root.ready_after_event,
                });
                root.sweep_complete.then_some((root.asset_id, root.epoch))
            }
            WorldAssetInvalidationStep::Complete { asset_id, epoch } => Some((asset_id, epoch)),
            WorldAssetInvalidationStep::Skipped => None,
        };
        if let (Some((asset_id, epoch)), Some(state), Some(status)) = (
            completion,
            placement_state.as_deref_mut(),
            placement_status.as_deref_mut(),
        ) {
            complete_world_asset_invalidation(state, status, asset_id, epoch);
        }
    }
}

/// 摆放和原始 GLB 地形共用资产桶。停放中的根仍须接收热重载和移除。
fn register_inserted_world_asset_root(
    insert: On<Insert<WorldAssetRoot>>,
    roots: Query<
        (&WorldAssetRoot, Option<&WorldInstance>, Has<DynamicSceneTerrainRoot>),
        (Or<(With<PlacementPendingInstance>, With<ScenePlacementInstance>, With<DynamicSceneTerrainRoot>)>, Allow<Disabled>),
    >,
    mut index: ResMut<WorldAssetLifecycleIndex>,
) {
    let Ok((root, previous, terrain)) = roots.get(insert.entity) else {
        return;
    };
    index.register(insert.entity, root.0.id());
    if terrain && let Some(previous) = previous {
        index.terrain_replacements.block(insert.entity, **previous);
    }
}

/// GLB 地形没有摆放候选。只有 SpawnScene 实际完成的当前实例才能开始捕获碰撞。
fn on_terrain_instance_ready(
    ready: On<WorldInstanceReady>,
    roots: Query<(&WorldAssetRoot, &WorldInstance), (With<DynamicSceneTerrainRoot>, Allow<Disabled>)>,
    mut index: ResMut<WorldAssetLifecycleIndex>,
) {
    if let Ok((asset, instance)) = roots.get(ready.entity)
        && **instance == ready.instance_id
        && index.terrain_replacements.accept_ready(ready.entity, ready.instance_id)
    {
        index.mark_world_ready(ready.entity, asset.0.id());
    }
}

fn unregister_discarded_world_asset_root(
    discard: On<Discard<WorldAssetRoot>>,
    mut index: ResMut<WorldAssetLifecycleIndex>,
) {
    // 关闭停放场景时根仍有 Disabled，且摆放标记可能已移除。以登记表为准幂等释放。
    index.unregister(discard.entity);
}

/// 复用同一个消息游标，防止重复安装。
pub(crate) fn install_world_asset_lifecycle(app: &mut App) {
    if app.world().contains_resource::<WorldAssetLifecycleIndex>() {
        return;
    }
    app.init_resource::<WorldAssetLifecycleIndex>()
        .configure_sets(
            Update,
            (
                WorldAssetLifecycleSystems::CollectEvents,
                WorldAssetLifecycleSystems::InvalidateRoots,
            )
                .chain(),
        )
        .add_systems(
            Update,
            collect_world_asset_lifecycle_events.in_set(WorldAssetLifecycleSystems::CollectEvents),
        )
        .add_systems(
            Update,
            (process_world_asset_root_invalidations, ApplyDeferred)
                .chain()
                .in_set(WorldAssetLifecycleSystems::InvalidateRoots), // 候选采用前先应用根换代命令。
        )
        .add_observer(register_inserted_world_asset_root)
        .add_observer(on_terrain_instance_ready)
        .add_observer(unregister_discarded_world_asset_root);
}

#[cfg(test)]
mod tests;
