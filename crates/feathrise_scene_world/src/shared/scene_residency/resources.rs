//! 按SceneId拥有完整运行时与实体索引；没有超时或自动卸载，只有关闭文档才回收。

use bevy::{prelude::*, tasks::Task};
use feathrise_scene_content::SceneId;
use feathrise_scene_core::residency::{ResidentSceneToken, ResidentResourceSnapshot};
use feathrise_scene_core::state::{LoadingTransactionId, ScenePhase};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

pub(super) struct ResidentScene {
    pub token: ResidentSceneToken,
    pub scene: ScenePhase,
    pub document_open: bool,
    pub sleeping: bool,
    pub resources: Option<ResidentResourceSnapshot>,
    pub world_epoch: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResidentScenePreparation {
    Absent,
    Parking,
    Restoring,
    ColdReady,
    WarmReady,
}

pub(super) enum TransferPhase {
    Parking,
    Parked,
    Restoring,
    Ready,
    Armed,
}

pub(super) struct ResidentTransfer {
    pub source: Option<SceneId>,
    pub target: Option<(SceneId, ScenePhase)>,
    pub phase: TransferPhase,
    pub cursor: usize,
    pub warm: bool,
    pub deferred_next: Option<NextState<ScenePhase>>,
    pub transition_scene: Option<ScenePhase>, // 真正执行过StateTransition后才解除全图锁。
    pub loading_transaction: Option<LoadingTransactionId>, // Armed时捕获，完成时不能覆盖后来请求的进度。
}

/// 作者宿主只读取准备状态；资源快照和Entity归属由场景域唯一采用。
#[derive(Resource, Default)]
pub struct ResidentScenes {
    pub(super) scenes: BTreeMap<SceneId, ResidentScene>,
    pub(super) active: Option<SceneId>,
    pub(super) transfer: Option<ResidentTransfer>,
    pub(super) restored: Option<SceneId>,
    pub(super) serial: u64,
    pub(super) world_epoch: u64,
    pub(super) last_fresh_transaction: Option<LoadingTransactionId>,
    pub(super) retired_scenes: VecDeque<ResidentScene>, // 同SceneId新世代采用后，旧实体按原预算回收。
    pub(super) saved_schedules: Vec<Schedule>,
    pub(super) closing: VecDeque<SceneId>,
    pub(super) retirement: Option<Task<()>>,
    pub(super) retired_resources: VecDeque<Box<dyn Send + Sync>>, // 快照与资产通知表共用唯一后台析构槽。
}

impl ResidentScenes {
    /// 所选高度的旧实例已移除时，最后持久根也归还既有唯一后台析构槽；不能在交换作者身份的主帧递归释放。
    pub(crate) fn retire_sparse_height(&mut self, height: feathrise_scene_content::SparseHeightLiveOverride) {
        self.retired_resources.push_back(Box::new(height));
    }

    pub fn contains(&self, map: &SceneId) -> bool {
        self.scenes.contains_key(map)
    }
    /// 仅供明确开启的作者验收记录退出队首与实体归属，不扫描场景。
    #[cfg(feature = "test_panel")]
    pub fn retirement_diagnostic(&self, world: &World, map: &SceneId) -> String {
        let token = self.scenes.get(map).map(|s| s.token);
        let queue = self.closing.front();
        let head = self.retired_scenes.front().or_else(|| self.scenes.get(queue?));
        let Some(head) = head else {
            return format!("active={:?} target={token:?} closing={queue:?} detached={}", self.active, self.retired_scenes.len());
        };
        let (revision, entries) = world.resource::<ResidentEntityIndex>().snapshot(head.token);
        let tail = entries.last().copied();
        let children = tail.and_then(|id| world.get::<Children>(id));
        let last = children.and_then(|list| list.last()).copied();
        let owner = last.and_then(|id| world.get::<ChildOf>(id)).map(ChildOf::parent);
        let name = tail.and_then(|id| world.get::<Name>(id));
        format!("active={:?} target={token:?} closing={queue:?} detached={} head={:?} asleep={} r={revision} left={} tail={tail:?} name={name:?} children={} last={last:?} parent={owner:?}",
            self.active, self.retired_scenes.len(), head.token, head.sleeping, entries.len(), children.map_or(0, |c| c.len()))
    }

    /// 场景可能从未打开作者标签，或在关闭后才收到迟到的实体登记。
    /// 只补交无主场景给原分帧队列。调用方仍须等 contains 变为 false 才能操作文件。
    pub fn request_unused_retirement(&mut self, map: &SceneId) -> bool {
        if self.transfer.is_some() || self.active.as_ref() == Some(map)
            || self.scenes.get(map).is_some_and(|entry| entry.document_open)
        {
            return false;
        }
        if self.contains(map) && !self.closing.contains(map) {
            self.closing.push_back(map.clone());
        }
        true
    }

    /// 重开只能冷载。原场景可能已销毁部分实体，按旧 token 继续退役，
    /// 不让关闭队列里的同名请求指向新活动场景并堵住后面的关闭请求。
    pub(super) fn detach_closing_target(&mut self, map: &SceneId) {
        if self.active.as_ref() != Some(map)
            && let Some(index) = self.closing.iter().position(|id| id == map)
        {
            self.closing.remove(index);
            if let Some(old) = self.scenes.remove(map) {
                self.retired_scenes.push_back(old);
            }
        }
    }

    pub fn sleeping(&self, map: &SceneId) -> bool {
        self.scenes.get(map).is_some_and(|entry| {
            entry.world_epoch == self.world_epoch && entry.sleeping && entry.resources.is_some()
                && !self.closing.contains(map)
        })
    }
    pub fn active_is(&self, map: &SceneId) -> bool {
        self.active.as_ref() == Some(map) && self.transfer.is_none()
    }
    pub fn restored(&self, map: &SceneId) -> bool {
        self.restored.as_ref() == Some(map)
            && self.active.as_ref() == Some(map)
            && self.transfer.is_none()
    }
    /// 恢复期间快照已移出后台槽，但仍是同一次暖恢复，作者历史不能撤销其预览句柄。
    pub fn restoring(&self, map: &SceneId) -> bool {
        self.restored(map)
            || self.transfer.as_ref().is_some_and(|transfer| {
                transfer.warm
                    && transfer
                        .target
                        .as_ref()
                        .is_some_and(|(target, _)| target == map)
            })
    }
    pub fn source_ready(&self) -> bool {
        self.transfer
            .as_ref()
            .is_none_or(|t| !matches!(t.phase, TransferPhase::Parking))
    }
    pub fn preparation(&self, target: &SceneId) -> ResidentScenePreparation {
        let Some(transfer) = self.transfer.as_ref() else {
            return ResidentScenePreparation::Absent;
        };
        if transfer.target.as_ref().is_none_or(|(id, _)| id != target) {
            return ResidentScenePreparation::Absent;
        }
        match transfer.phase {
            TransferPhase::Parking => ResidentScenePreparation::Parking,
            TransferPhase::Restoring => ResidentScenePreparation::Restoring,
            TransferPhase::Parked if transfer.warm => ResidentScenePreparation::Restoring,
            TransferPhase::Parked | TransferPhase::Ready | TransferPhase::Armed => {
                if transfer.warm {
                    ResidentScenePreparation::WarmReady
                } else {
                    ResidentScenePreparation::ColdReady
                }
            }
        }
    }
    pub(super) fn ensure(&mut self, map: SceneId, scene: ScenePhase) -> ResidentSceneToken {
        if let Some(entry) = self.scenes.get(&map)
            && entry.scene == scene
            && entry.world_epoch == self.world_epoch
        {
            return entry.token;
        }
        let document_open = self.scenes.get(&map).is_some_and(|entry| entry.document_open);
        if let Some(old) = self.scenes.remove(&map) {
            self.retired_scenes.push_back(old);
        }
        self.serial = self.serial.wrapping_add(1).max(1);
        let token = ResidentSceneToken(self.serial);
        self.scenes.insert(
            map,
            ResidentScene {
                token,
                scene,
                document_open,
                sleeping: false,
                resources: None,
                world_epoch: self.world_epoch,
            },
        );
        token
    }
}

pub(super) struct DescendantCursor {
    pub parent: Entity,
    pub next: usize,
}

/// 新对象通过关系/归属观察器增量登记；切换不扫描整个World或复制整份Entity集合。
#[derive(Resource, Default)]
pub struct ResidentEntityIndex {
    pub(super) scenes: HashMap<ResidentSceneToken, Vec<Entity>>,
    pub(super) positions: HashMap<Entity, (ResidentSceneToken, usize)>,
    pub(super) descendants: VecDeque<DescendantCursor>,
    pub(super) cameras: HashMap<ResidentSceneToken, HashMap<Entity, bool>>, // 每图固定的玩法/F12视图在采用点一起开启。
    pub(super) parked: HashSet<Entity>,
    pub(super) parked_counts: HashMap<ResidentSceneToken, usize>, // 删除/热更改变索引时仍能O(1)证明整图暂停或恢复完整。
    revisions: HashMap<ResidentSceneToken, u64>, // 分帧只读遍历必须识别swap_remove/新增，不能采用半份旧索引。
}

impl ResidentEntityIndex {
    /// 后代登记尚未耗尽时，跨帧消费者不能把根已就绪误当完整内容已登记。
    pub fn registration_pending(&self) -> bool {
        !self.descendants.is_empty()
    }

    /// 借用指定场景的已登记实体和结构修订；调用方按固定预算推进游标，禁止整表复制。
    pub fn snapshot(&self, token: ResidentSceneToken) -> (u64, &[Entity]) {
        (self.revisions.get(&token).copied().unwrap_or(0), self.scenes.get(&token).map_or(&[], Vec::as_slice))
    }

    /// 所有权登记入口；只由归属观察器更新，编辑器等消费者仅借用snapshot。
    pub fn insert(&mut self, entity: Entity, token: ResidentSceneToken) {
        if self
            .positions
            .get(&entity)
            .is_some_and(|(old, _)| *old == token)
        {
            return;
        }
        self.remove(entity);
        *self.revisions.entry(token).or_default() += 1;
        let values = self.scenes.entry(token).or_default();
        self.positions.insert(entity, (token, values.len()));
        values.push(entity);
        self.descendants.push_back(DescendantCursor {
            parent: entity,
            next: 0,
        });
    }
    pub fn remove(&mut self, entity: Entity) {
        let Some((token, index)) = self.positions.remove(&entity) else {
            return;
        };
        *self.revisions.entry(token).or_default() += 1;
        if self.parked.remove(&entity) {
            *self.parked_counts.entry(token).or_default() -= 1;
        }
        if let Some(cameras) = self.cameras.get_mut(&token) {
            cameras.remove(&entity);
        }
        let values = self.scenes.get_mut(&token).unwrap();
        values.swap_remove(index);
        if let Some(swapped) = values.get(index) {
            self.positions.get_mut(swapped).unwrap().1 = index;
        }
    }
    /// 临时空索引仍可接收新实体，只有完整退役的旧 token 才能丢弃结构修订。
    pub(super) fn finish_retirement(&mut self, token: ResidentSceneToken) {
        self.scenes.remove(&token);
        self.parked_counts.remove(&token);
        self.cameras.remove(&token);
        self.revisions.remove(&token);
    }

    pub fn mark_parked(&mut self, entity: Entity, parked: bool) {
        let Some(&(token, _)) = self.positions.get(&entity) else {
            return;
        };
        if parked {
            if self.parked.insert(entity) {
                *self.parked_counts.entry(token).or_default() += 1;
            }
        } else if self.parked.remove(&entity) {
            *self.parked_counts.entry(token).or_default() -= 1;
        }
    }
}
