//! 为实际监听的资产记录独立代次和事件收口，网格与场景资产共用同一实现。

use std::collections::{BTreeMap, HashMap};
use bevy::{asset::{AssetEvent, AssetId}, ecs::{change_detection::{DetectChanges, Tick}, message::{MessageCursor, Messages}}, prelude::*};

/// 两个具体句柄各自的代次，以及事件积压时统一撤销信用的屏障代次。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MeshVersions {
    pub original: u64,
    pub candidate: u64,
    pub barrier: u64,
}

pub(super) const EVENTS_PER_FRAME: usize = 256;

pub(super) struct Watched {
    pub(super) users: usize,
    version: u64,
    content_version: u64,
    dependencies_loaded: bool,
    groups: HashMap<MeshWatchGroup, usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct MeshWatchGroup(u64);

/// 单次来源比较只监听自己的图元；全局屏障仍覆盖事件积压和未收口写入。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MeshGroupVersion { barrier: u64, generation: u64 }

#[derive(Default)]
struct Group { watches: usize, generation: u64 }

/// 仅跟踪实际在途比较使用的句柄；事件积压时先撤销所有既有证明。
///
/// 【功能设计】此索引反映已收口的 AssetEvent。调用方还必须约束目标资产的写入
/// 和事件屏障顺序，不能把一次历史事件查询当作对未来写入的所有权。
#[derive(Resource)]
pub struct AssetVersions<A: Asset> {
    // 分帧登记任意多份网格时，单次插入不能触发全部已监听资产的哈希表重排。
    pub(super) watched: BTreeMap<AssetId<A>, Watched>,
    groups: HashMap<MeshWatchGroup, Group>,
    next_group: u64,
    next: u64,
    barrier: u64,
    revision: u64,
    backlogged: bool,
    before_assets: Option<Tick>,
    before_events: Option<Tick>,
    flushed_tick: Option<Tick>,
    // 用消息序号而非 Messages 的变更 tick 检查迟到事件；空闲轮转不会改变序号。
    drained: MessageCursor<AssetEvent<A>>,
    #[cfg(feature = "validation")]
    collected: Option<(Tick, Tick, bool, bool)>,
    #[cfg(feature = "validation")]
    before_changed_by: Option<&'static std::panic::Location<'static>>,
    #[cfg(feature = "validation")]
    collected_changed_by: Option<&'static std::panic::Location<'static>>,
    #[cfg(feature = "validation")]
    barrier_history: std::collections::VecDeque<(u64, &'static str, Option<AssetId<A>>, Option<&'static str>)>,
}

impl<A: Asset> Default for AssetVersions<A> {
    fn default() -> Self {
        Self {
            watched: Default::default(), groups: Default::default(), next_group: 0, next: 0,
            barrier: 0, revision: 0, backlogged: false, before_assets: None,
            before_events: None, flushed_tick: None, drained: Default::default(),
            #[cfg(feature = "validation")]
            collected: None,
            #[cfg(feature = "validation")]
            before_changed_by: None,
            #[cfg(feature = "validation")]
            collected_changed_by: None,
            #[cfg(feature = "validation")]
            barrier_history: Default::default(),
        }
    }
}
impl<A: Asset> AssetVersions<A> {
    /// 只提示后台重查已登记来源；具体票据仍必须逐句柄核对。
    pub fn revision(&self) -> u64 { self.revision }

    fn next_version(&mut self) -> u64 {
        self.next = self.next.wrapping_add(1).max(1);
        self.next
    }

    pub fn watch(&mut self, id: AssetId<A>) {
        if self.watched.is_empty() {
            // 上一批监听已全部退役时不能继承旧帧的收口票据。
            self.before_assets = None;
            self.before_events = None;
            self.flushed_tick = None;
        }
        self.register_watch(id);
    }

    fn register_watch(&mut self, id: AssetId<A>) {
        if let Some(entry) = self.watched.get_mut(&id) {
            entry.users += 1;
        } else {
            let version = self.next_version();
            self.watched.insert(id, Watched { users: 1, version, content_version: version,
                dependencies_loaded: false, groups: HashMap::new() });
        }
    }

    /// 仅在同一资源 tick 已完成事件收口时登记；调用方须在独占访问中读取 tick。
    pub fn watch_caught_up(&mut self, id: AssetId<A>, assets_tick: Tick) -> Option<MeshVersions> {
        if !self.caught_up(assets_tick) { return None; }
        self.register_watch(id);
        self.pair(id, id)
    }

    pub fn unwatch(&mut self, id: AssetId<A>) {
        let Some(entry) = self.watched.get_mut(&id) else { return; };
        entry.users -= 1;
        if entry.users == 0 { self.watched.remove(&id); }
    }

    pub fn new_group(&mut self) -> MeshWatchGroup {
        loop {
            self.next_group = self.next_group.wrapping_add(1).max(1);
            let id = MeshWatchGroup(self.next_group);
            if let std::collections::hash_map::Entry::Vacant(entry) = self.groups.entry(id) {
                entry.insert(Group::default());
                return id;
            }
        }
    }

    pub fn watch_group(&mut self, group: MeshWatchGroup, id: AssetId<A>) {
        self.groups.get_mut(&group).expect("来源监听组已失效").watches += 1;
        self.watch(id);
        *self.watched.get_mut(&id).expect("刚登记的网格必须存在").groups.entry(group).or_default() += 1;
    }

    /// 先确认全局收口，再在同一访问内登记本次预算范围的句柄并冻结组代次。
    pub fn watch_group_caught_up(&mut self, group: MeshWatchGroup, ids: &[AssetId<A>],
        assets_tick: Tick) -> Option<MeshGroupVersion> {
        if !self.caught_up(assets_tick) { return None; }
        for &id in ids {
            self.groups.get_mut(&group).expect("来源监听组已失效").watches += 1;
            self.register_watch(id);
            *self.watched.get_mut(&id).expect("刚登记的网格必须存在").groups.entry(group).or_default() += 1;
        }
        self.group_version(group)
    }

    pub fn unwatch_group(&mut self, group: MeshWatchGroup, id: AssetId<A>) {
        let watched = self.watched.get_mut(&id).expect("来源网格监听已失效");
        let count = watched.groups.get_mut(&group).expect("来源网格不属于该监听组");
        *count -= 1;
        if *count == 0 { watched.groups.remove(&group); }
        self.groups.get_mut(&group).expect("来源监听组已失效").watches -= 1;
        self.unwatch(id);
    }

    pub fn retire_group(&mut self, group: MeshWatchGroup) {
        let group = self.groups.remove(&group).expect("来源监听组已失效");
        assert_eq!(group.watches, 0, "来源监听组仍持有网格");
    }

    pub fn group_version(&self, group: MeshWatchGroup) -> Option<MeshGroupVersion> {
        self.groups.get(&group).map(|group| MeshGroupVersion { barrier: self.barrier, generation: group.generation })
    }

    /// 未登记的句柄或尚未处理完的事件不能取得显示票据。
    pub fn pair(&self, original: AssetId<A>, candidate: AssetId<A>) -> Option<MeshVersions> {
        if self.backlogged || self.flushed_tick.is_none() { return None; }
        Some(MeshVersions { original: self.watched.get(&original)?.version,
            candidate: self.watched.get(&candidate)?.version, barrier: self.barrier })
    }

    /// 不把依赖加载完成通知误认成资产内容写入；仍由普通代次撤销旧显示证明。
    pub fn content_pair(&self, original: AssetId<A>, candidate: AssetId<A>) -> Option<MeshVersions> {
        if self.backlogged || self.flushed_tick.is_none() { return None; }
        Some(MeshVersions { original: self.watched.get(&original)?.content_version,
            candidate: self.watched.get(&candidate)?.content_version, barrier: self.barrier })
    }

    pub fn dependencies_loaded(&self, id: AssetId<A>) -> bool {
        self.watched.get(&id).is_some_and(|watched| watched.dependencies_loaded)
    }

    /// 认领必须安排在本帧事件收口之后；收口后的任何写入都要求延迟到下一帧。
    /// 跨帧比较只看两个具体句柄的代次，不因其他资产的更新反复丢弃进度。
    pub fn caught_up(&self, assets_tick: Tick) -> bool {
        !self.backlogged && self.flushed_tick == Some(assets_tick)
    }

    /// 场景资产发布还必须确认收口后没有新消息或丢失的消息。
    pub fn caught_up_notified(&self, assets_tick: Tick, messages: &Messages<AssetEvent<A>>) -> bool {
        self.caught_up(assets_tick) && self.drained.is_empty(messages)
            && self.drained.missed_messages(messages) == 0
    }

    /// 只在显式验收诊断中读取屏障，不改变事件游标或来源信用。
    #[cfg(feature = "validation")]
    pub fn validation_status(&self, assets_tick: Option<Tick>) -> String {
        let tick = |value: Option<Tick>| value.map(|value| value.get());
        let collected = self.collected.map(|(assets, events, unchanged, flushed)|
            (assets.get(), events.get(), unchanged, flushed));
        format!("资产 {:?}，收口前资产 {:?}，收口前消息 {:?}，收口前写入 {:?}，收口时写入 {:?}，收口时(资产,消息,未变化,已冲刷) {:?}，已收口 {:?}，积压 {}，屏障 {}，监听 {}，已追平 {}，近期屏障 {:?}",
            tick(assets_tick), tick(self.before_assets), tick(self.before_events), self.before_changed_by, self.collected_changed_by, collected, tick(self.flushed_tick),
            self.backlogged, self.barrier, self.watched.len(), assets_tick.is_some_and(|tick| self.caught_up(tick)), self.barrier_history)
    }

    #[cfg(feature = "validation")]
    pub fn validation_barrier_history(&self) -> String { format!("{:?}", self.barrier_history) }

    fn remember(&mut self, reason: &'static str, id: Option<AssetId<A>>, event: Option<&'static str>) {
        #[cfg(feature = "validation")]
        {
            if self.barrier_history.len() == 8 { self.barrier_history.pop_front(); }
            self.barrier_history.push_back((self.barrier, reason, id, event));
        }
        #[cfg(not(feature = "validation"))]
        let _ = (reason, id, event);
    }

    fn bump(&mut self, reason: &'static str, id: Option<AssetId<A>>, event: Option<&'static str>) {
        self.barrier = self.barrier.wrapping_add(1);
        self.revision = self.revision.wrapping_add(1);
        self.remember(reason, id, event);
    }

    fn invalidate(&mut self, id: AssetId<A>, event: &'static str, content_changed: bool) {
        if !self.watched.contains_key(&id) { return; }
        self.revision = self.revision.wrapping_add(1);
        let version = self.next_version();
        let watched = self.watched.get_mut(&id).expect("刚核对的网格句柄仍存在");
        watched.version = version;
        if content_changed { watched.content_version = version; }
        else { watched.dependencies_loaded = true; }
        // 同一来源组内早期图元变化撤销整组；其他任务及独立候选不互相撤销。
        for group in watched.groups.keys() {
            let group = self.groups.get_mut(group).expect("监听网格的来源组必须存在");
            group.generation = group.generation.wrapping_add(1);
        }
        self.remember("监听网格事件", Some(id), Some(event));
    }
}

/// 收口前保存资源 tick，供收口后识别插入在两者之间的迟写。
pub(super) fn before_flush<A: Asset>(mut versions: ResMut<AssetVersions<A>>, assets: Res<Assets<A>>,
    events: Res<Messages<AssetEvent<A>>>) {
    versions.before_assets = Some(assets.last_changed());
    versions.before_events = Some(events.last_changed());
    // 专用诊断构建才启用 bevy/track_location；普通构建没有额外调用位置记录。
    #[cfg(feature = "validation")]
    { versions.before_changed_by = assets.changed_by().into_option(); }
}

/// 必须安排在 AssetEventSystems 后；溢出或收口后的迟写都会撤销旧证明。
pub(super) fn collect<A: Asset>(mut versions: ResMut<AssetVersions<A>>, assets: Res<Assets<A>>,
    messages: Res<Messages<AssetEvent<A>>>, mut events: MessageReader<AssetEvent<A>>,
    notified_writes: bool) {
    if versions.watched.is_empty() {
        // Bevy 的 clear 只移动消息游标；没有监听时无需逐条遍历历史资产事件。
        events.clear();
        versions.drained.clear(&messages);
        versions.backlogged = false;
    } else {
        if (events.len() > EVENTS_PER_FRAME
            || (notified_writes && versions.drained.missed_messages(&messages) != 0)) && !versions.backlogged {
            versions.bump("事件积压", None, None);
            versions.backlogged = true;
        }
        for event in events.read().take(EVENTS_PER_FRAME) {
            let (id, kind, content_changed) = match *event {
                AssetEvent::Added { id } => (id, "Added", true),
                AssetEvent::Modified { id } => (id, "Modified", true),
                AssetEvent::Removed { id } => (id, "Removed", true),
                AssetEvent::Unused { id } => (id, "Unused", true),
                AssetEvent::LoadedWithDependencies { id } => (id, "LoadedWithDependencies", false),
            };
            versions.invalidate(id, kind, content_changed);
        }
        if events.is_empty() {
            versions.backlogged = false;
            versions.drained.clear(&messages);
        }
    }
    let assets_tick = assets.last_changed();
    let events_tick = messages.last_changed();
    let unchanged = versions.before_assets == Some(assets_tick);
    // Bevy 的 asset_events 在同一个系统 tick 内取出队列并写消息；若资源 tick
    // 随后再次改变，说明有系统在 flush 和当前检查之间写入了尚未发布的事件。
    let flushed = versions.before_events != Some(events_tick) && events_tick == assets_tick;
    let clean = versions.before_assets.is_some() && (unchanged || flushed);
    #[cfg(feature = "validation")]
    {
        versions.collected = Some((assets_tick, events_tick, unchanged, flushed));
        versions.collected_changed_by = assets.changed_by().into_option();
    }
    if !clean && !notified_writes {
        // 发生未收口写入，或资源变了却没有对应事件：旧比较不能继续使用。
        versions.bump("资产事件未收口", None, None);
    } else if !notified_writes && unchanged && versions.flushed_tick.is_some_and(|previous| previous != assets_tick) {
        versions.bump("收口前资源变化但没有冲刷事件", None, None);
    }
    // WorldAsset 的写入遵守 Bevy 通知契约：未跟踪写必须显式发送同句柄事件。
    // 实例化的 resource_scope 也会改资源 tick，但并未改资产；迟写先等待下一次冲刷，
    // 已收口的具体句柄事件才换代。绕过通知的外部写入无法由该契约检测。
    versions.flushed_tick = clean.then_some(assets_tick);
}
