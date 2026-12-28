//! `WorldAsset`到显式根的固定容量反向索引、临时Modified判定与有界失效游标。

use std::collections::{HashMap, HashSet, VecDeque};

use bevy::asset::AssetId;
use bevy::prelude::*;
use bevy::world_serialization::{InstanceId, WorldAsset};

/// 摆放与地形共用换绑规则。只在替换根后、Spawner 更新实例前保留旧票据。
#[derive(Resource, Default)]
pub(crate) struct WorldAssetInstanceGuard {
    blocked_instances: HashMap<Entity, InstanceId>,
}

impl WorldAssetInstanceGuard {
    pub(crate) fn block(&mut self, entity: Entity, instance_id: InstanceId) {
        self.blocked_instances.insert(entity, instance_id);
    }

    pub(crate) fn accept_ready(&mut self, entity: Entity, instance_id: InstanceId) -> bool {
        let Some(blocked) = self.blocked_instances.get(&entity).copied() else {
            return true; // 同句柄热重载会复用 InstanceId，不能一概拒绝。
        };
        if blocked == instance_id {
            return false;
        }
        self.clear(entity);
        true
    }

    pub(crate) fn clear(&mut self, entity: Entity) {
        self.blocked_instances.remove(&entity);
    }
}

#[derive(Clone, Copy, Debug, Default)]
enum AssetSweepMode {
    /// 先撤销旧信用；积压期已经见到的新Ready可直接追授当前epoch。
    #[default]
    Invalidate,
    /// Bevy没有为这条Modified发WorldReady，说明事件被其debounce抑制；恢复此前Ready信用。
    RestorePreviousReady,
}

#[derive(Debug, Default)]
struct AssetRootBucket {
    roots: Vec<Entity>, // 交换删除保持登记/移除O(1)，游标按环形槽位容忍换位。
    epoch: u64,         // 每条待确认Modified或确定Removed推进一次。
    confirmed_epoch: u64, // 最近真实换代或移除；被抑制的修改不能恢复这之前的旧根。
    sweep_serial: u64,  // 同epoch也可能先失效、后恢复，独立序号避免第二轮被误判已处理。
    sweep_cursor: usize,
    sweep_remaining: usize,
    sweep_mode: AssetSweepMode,
    confirmed_message: Option<usize>, // 积压消息已由原生重生确认，根扫描可能仍未完成。
    ready_through: usize,
    provisional_frame: Option<u32>,
}

#[derive(Clone, Copy, Debug)]
struct IndexedRoot {
    asset_id: AssetId<WorldAsset>,
    bucket_index: usize,
    ready_epoch: Option<u64>, // 只有当前epoch的WorldInstanceReady才能给运行时授信。
    ready_through: usize,
    settled_sweep_serial: u64,
}

/// 一次固定预算根失效步骤；`sweep_complete`允许候选解除全局采用阻断。
#[derive(Clone, Copy, Debug)]
pub(crate) struct WorldAssetRootInvalidation {
    pub(crate) entity: Entity,
    pub(crate) asset_id: AssetId<WorldAsset>,
    pub(crate) epoch: u64,
    /// 已见到新WorldReady，或Bevy明确抑制Modified而恢复旧Scene信用。
    pub(crate) ready_after_event: bool,
    pub(crate) sweep_complete: bool,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum WorldAssetInvalidationStep {
    Root(WorldAssetRootInvalidation),
    Complete {
        asset_id: AssetId<WorldAsset>,
        epoch: u64,
    },
    Skipped,
}

/// 生命周期observer维护的唯一索引；稳定帧只检查固定队首，不枚举`WorldAssetRoot`。
#[derive(Resource)]
pub(crate) struct WorldAssetLifecycleIndex {
    pub(super) terrain_replacements: WorldAssetInstanceGuard,
    roots: HashMap<Entity, IndexedRoot>,
    assets: HashMap<AssetId<WorldAsset>, AssetRootBucket>,
    pending_assets: VecDeque<AssetId<WorldAsset>>,
    queued_assets: HashSet<AssetId<WorldAsset>>,
    pending_resolutions: VecDeque<AssetId<WorldAsset>>,
    queued_resolutions: HashSet<AssetId<WorldAsset>>,
    events_caught_up: bool,
    backlog_through: usize, // 原生消息序号加一，零表示没有等待分发的消息。
    missed_message_count: usize, // 双缓冲淘汰后无法恢复资产ID，必须永久失败关闭到应用重启。
}

impl Default for WorldAssetLifecycleIndex {
    fn default() -> Self {
        Self {
            terrain_replacements: WorldAssetInstanceGuard::default(),
            roots: HashMap::new(),
            assets: HashMap::new(),
            pending_assets: VecDeque::new(),
            queued_assets: HashSet::new(),
            pending_resolutions: VecDeque::new(),
            queued_resolutions: HashSet::new(),
            events_caught_up: true,
            backlog_through: 0,
            missed_message_count: 0,
        }
    }
}

impl WorldAssetLifecycleIndex {
    /// 每个活着的根只占一个登记项，根的失效分帧处理。
    pub(crate) fn register(&mut self, entity: Entity, asset_id: AssetId<WorldAsset>) {
        if let Some(existing) = self.roots.get(&entity).copied() {
            if existing.asset_id == asset_id {
                return;
            }
            self.unregister(entity);
        }
        let bucket = self.assets.entry(asset_id).or_default();
        let bucket_index = bucket.roots.len();
        bucket.roots.push(entity);
        self.roots.insert(
            entity,
            IndexedRoot {
                asset_id,
                bucket_index,
                ready_epoch: None,
                ready_through: 0,
                settled_sweep_serial: bucket.sweep_serial,
            },
        );
    }

    pub(crate) fn unregister(&mut self, entity: Entity) {
        let Some(removed) = self.roots.remove(&entity) else {
            return;
        };
        self.terrain_replacements.clear(entity);
        let mut remove_bucket = false;
        if let Some(bucket) = self.assets.get_mut(&removed.asset_id) {
            if removed.settled_sweep_serial != bucket.sweep_serial {
                bucket.sweep_remaining = bucket.sweep_remaining.saturating_sub(1);
            }
            let removed_entity = bucket.roots.swap_remove(removed.bucket_index);
            debug_assert_eq!(removed_entity, entity);
            if removed.bucket_index < bucket.roots.len() {
                let moved = bucket.roots[removed.bucket_index];
                if let Some(entry) = self.roots.get_mut(&moved) {
                    entry.bucket_index = removed.bucket_index;
                }
            }
            if bucket.roots.is_empty() {
                // 最后一根退役后，正在排队的撤销仍要把原代次回执交给摆放候选。
                remove_bucket = bucket.provisional_frame.is_none()
                    && !self.queued_assets.contains(&removed.asset_id);
            } else {
                bucket.sweep_cursor %= bucket.roots.len();
            }
        }
        if remove_bucket {
            self.assets.remove(&removed.asset_id);
        }
    }

    pub(crate) fn contains_asset(&self, asset_id: AssetId<WorldAsset>) -> bool {
        self.assets
            .get(&asset_id)
            .is_some_and(|bucket| !bucket.roots.is_empty())
    }

    pub(crate) fn begin_event_collection(&mut self, unread: usize, budget: usize, received_through: usize) {
        // 同一次积压可能跨过多次保存，Ready 只能确认其发生前已收到的消息。
        self.backlog_through = if unread > budget { received_through } else { 0 };
        self.events_caught_up = unread <= budget && self.missed_message_count == 0;
    }

    pub(crate) fn finish_event_collection(&mut self, caught_up: bool) {
        self.events_caught_up = caught_up && self.missed_message_count == 0;
        if self.events_caught_up {
            self.backlog_through = 0;
        }
    }

    pub(crate) fn events_caught_up(&self) -> bool {
        self.events_caught_up
    }

    /// `Messages`双缓冲已经淘汰未读项时，未知AssetId不允许静默恢复为caught-up。
    pub(crate) fn record_missed_messages(&mut self, count: usize) -> bool {
        let first = self.missed_message_count == 0;
        self.missed_message_count = self.missed_message_count.saturating_add(count);
        self.events_caught_up = false;
        first
    }

    #[cfg(test)]
    pub(crate) fn missed_message_count(&self) -> usize {
        self.missed_message_count
    }

    /// 每条Modified先保守推进epoch；下一Update以是否真实收到WorldReady精确判定Bevy debounce。
    pub(crate) fn begin_modified_invalidation(
        &mut self,
        asset_id: AssetId<WorldAsset>,
        message: usize,
        frame: u32,
    ) -> (u64, bool) {
        let (epoch, needs_resolution) = {
            let Some(bucket) = self.assets.get_mut(&asset_id)
                .filter(|bucket| !bucket.roots.is_empty()) else {
                return (0, false); // 空桶只保留原撤销回执，本次只需重查摆放资源依赖。
            };
            // 只有同一帧、同一批 SpawnScene 之前的重复消息可以合并。
            // 下一帧先收消息后结算，不能让上一帧的 Ready 提前放行新碰撞。
            if bucket.provisional_frame == Some(frame) {
                return (bucket.epoch, true);
            }
            bucket.epoch = bucket.epoch.wrapping_add(1).max(1);
            let epoch = bucket.epoch;
            let confirmed_by_world_ready = bucket.ready_through >= message;
            if confirmed_by_world_ready {
                bucket.confirmed_epoch = epoch;
                bucket.confirmed_message = Some(message);
            }
            bucket.provisional_frame = (!confirmed_by_world_ready).then_some(frame);
            Self::start_sweep(bucket, AssetSweepMode::Invalidate);
            (epoch, bucket.provisional_frame.is_some())
        };
        self.requeue_asset(asset_id);
        if needs_resolution {
            self.requeue_resolution(asset_id);
        }
        (epoch, true)
    }

    /// Removed没有后续Ready，直接永久撤销旧Scene信用。
    pub(crate) fn invalidate_removed_asset(
        &mut self,
        asset_id: AssetId<WorldAsset>,
    ) -> (u64, bool) {
        let Some(bucket) = self.assets.get_mut(&asset_id)
            .filter(|bucket| !bucket.roots.is_empty()) else {
            return (0, false);
        };
        bucket.epoch = bucket.epoch.wrapping_add(1).max(1);
        bucket.confirmed_epoch = bucket.epoch;
        bucket.provisional_frame = None;
        bucket.ready_through = 0;
        bucket.confirmed_message = None;
        Self::start_sweep(bucket, AssetSweepMode::Invalidate);
        let epoch = bucket.epoch;
        self.requeue_asset(asset_id);
        (epoch, true)
    }

    /// 下一帧最多判定固定数量资产；没收到WorldReady的Modified按Bevy真实抑制结果恢复旧信用。
    pub(crate) fn resolve_provisional_modifications(&mut self, frame: u32, budget: usize) {
        // 本帧才登记的项需要等 SpawnScene，一轮中不重复出队。
        for _ in 0..budget.min(self.pending_resolutions.len()) {
            let Some(asset_id) = self.pending_resolutions.pop_front() else {
                return;
            };
            self.queued_resolutions.remove(&asset_id);
            let Some(bucket) = self.assets.get_mut(&asset_id) else {
                continue;
            };
            let Some(observed_frame) = bucket.provisional_frame else {
                continue;
            };
            if frame == observed_frame {
                self.requeue_resolution(asset_id);
                continue;
            }
            bucket.provisional_frame = None;
            if bucket.confirmed_epoch != bucket.epoch {
                Self::start_sweep(bucket, AssetSweepMode::RestorePreviousReady);
            }
            self.requeue_asset(asset_id);
        }
    }

    /// `WorldInstanceReady`即使复用相同InstanceId，也会把根授信推进到当前资产epoch。
    pub(crate) fn mark_world_ready(&mut self, entity: Entity, asset_id: AssetId<WorldAsset>) -> u64 {
        self.register(entity, asset_id);
        let entry = self.roots.get_mut(&entity).expect("根登记成功后必须存在");
        let bucket = self
            .assets
            .get_mut(&asset_id)
            .expect("根登记成功后资产桶必须存在");
        if entry.settled_sweep_serial != bucket.sweep_serial {
            entry.settled_sweep_serial = bucket.sweep_serial;
            bucket.sweep_remaining = bucket.sweep_remaining.saturating_sub(1);
        }
        entry.ready_epoch = Some(bucket.epoch);
        entry.ready_through = self.backlog_through;
        bucket.ready_through = bucket.ready_through.max(self.backlog_through);
        if bucket.provisional_frame.is_some() {
            bucket.confirmed_epoch = bucket.epoch;
            bucket.confirmed_message = None;
        }
        bucket.epoch
    }

    pub(crate) fn current_ready_epoch(
        &self,
        entity: Entity,
        asset_id: AssetId<WorldAsset>,
    ) -> Option<u64> {
        let entry = self.roots.get(&entity)?;
        let bucket = self.assets.get(&asset_id)?;
        (entry.asset_id == asset_id && entry.ready_epoch == Some(bucket.epoch))
            .then_some(bucket.epoch)
    }

    pub(crate) fn request_epoch_is_current(
        &self,
        entity: Entity,
        asset_id: AssetId<WorldAsset>,
        ready_epoch: u64,
    ) -> bool {
        self.events_caught_up && self.current_ready_epoch(entity, asset_id) == Some(ready_epoch)
    }

    /// 每次只检查一个槽位；交换删除或同帧Ready最多产生一次有界空步。
    pub(crate) fn next_invalidation(&mut self) -> Option<WorldAssetInvalidationStep> {
        let asset_id = self.pending_assets.pop_front()?;
        self.queued_assets.remove(&asset_id);
        let Some(bucket) = self.assets.get_mut(&asset_id) else {
            return Some(WorldAssetInvalidationStep::Skipped);
        };
        let epoch = bucket.epoch;
        if bucket.sweep_remaining == 0 || bucket.roots.is_empty() {
            bucket.sweep_remaining = 0;
            if bucket.provisional_frame.is_some() {
                return Some(WorldAssetInvalidationStep::Skipped);
            }
            if bucket.roots.is_empty() {
                self.assets.remove(&asset_id); // 当前预算步骤用已保存的代次交付回执，同时释放空桶。
            }
            return Some(WorldAssetInvalidationStep::Complete { asset_id, epoch });
        }
        let index = bucket.sweep_cursor % bucket.roots.len();
        bucket.sweep_cursor = (index + 1) % bucket.roots.len();
        let entity = bucket.roots[index];
        let sweep_serial = bucket.sweep_serial;
        let mode = bucket.sweep_mode;
        let provisional = bucket.provisional_frame.is_some();
        let (step, should_requeue) = match self.roots.get_mut(&entity) {
            None => (WorldAssetInvalidationStep::Skipped, true),
            Some(entry) if entry.settled_sweep_serial == sweep_serial => {
                (WorldAssetInvalidationStep::Skipped, true)
            }
            Some(entry) => {
                entry.settled_sweep_serial = sweep_serial;
                // 积压修改和新保存同帧结算时，前者可能还未逐根追授。先阻断，待后者
                // 确认被抑制后才可恢复前者，不能让旧 Ready 证明它之后的保存已就绪。
                let confirmed = bucket.confirmed_message.is_some_and(|id| entry.ready_through >= id);
                let ready_after_event = match mode {
                    AssetSweepMode::Invalidate => !provisional && confirmed,
                    AssetSweepMode::RestorePreviousReady => confirmed || entry.ready_epoch.is_some_and(|ready| {
                        epoch.wrapping_sub(ready) <= epoch.wrapping_sub(bucket.confirmed_epoch)
                    }),
                };
                if ready_after_event {
                    entry.ready_epoch = Some(epoch);
                } else if !provisional {
                    entry.ready_epoch = None;
                }
                bucket.sweep_remaining = bucket.sweep_remaining.saturating_sub(1);
                let sweep_complete = bucket.sweep_remaining == 0 && !provisional;
                (
                    WorldAssetInvalidationStep::Root(WorldAssetRootInvalidation {
                        entity,
                        asset_id,
                        epoch,
                        ready_after_event,
                        sweep_complete,
                    }),
                    bucket.sweep_remaining != 0,
                )
            }
        };
        if should_requeue {
            self.requeue_asset(asset_id);
        }
        Some(step)
    }

    fn start_sweep(bucket: &mut AssetRootBucket, mode: AssetSweepMode) {
        bucket.sweep_serial = bucket.sweep_serial.wrapping_add(1).max(1);
        bucket.sweep_cursor = 0;
        bucket.sweep_remaining = bucket.roots.len();
        bucket.sweep_mode = mode;
    }

    fn requeue_asset(&mut self, asset_id: AssetId<WorldAsset>) {
        if self.queued_assets.insert(asset_id) {
            self.pending_assets.push_back(asset_id);
        }
    }

    fn requeue_resolution(&mut self, asset_id: AssetId<WorldAsset>) {
        if self.queued_resolutions.insert(asset_id) {
            self.pending_resolutions.push_back(asset_id);
        }
    }
}
