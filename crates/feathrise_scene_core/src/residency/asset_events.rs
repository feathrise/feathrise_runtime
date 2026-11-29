//! 场景运行时专用的热更新回放；不向Bevy资产/GPU上传和WorldSpawner伪造再次修改。

use super::{ResidentSceneToken, SceneResidencyActivity};
use bevy::{
    ecs::{
        message::{MessageCursor, MessageId},
        system::SystemParam,
    },
    prelude::*,
};

/// 原资产身份和事件内容不变；独立通道让CPU派生缓存补收后台通知，GPU资产继续复用原分配。
#[derive(Message)]
pub struct ResidentAssetEvent<A: Asset>(pub AssetEvent<A>);

/// 暖采用时已纳入驻留记账的原生修改范围；该范围由本次场景回放交付。
#[derive(Resource)]
pub struct ResidentAssetReplayWatermark<A: Asset>(
    pub Option<(ResidentSceneToken, MessageId<AssetEvent<A>>)>,
);

impl<A: Asset> Default for ResidentAssetReplayWatermark<A> {
    fn default() -> Self {
        Self(None)
    }
}

/// 未装配驻留的独立插件/测试仍只读取原资产事件，可选回放通道不增加安装前提。
#[derive(SystemParam)]
pub struct ResidentAssetEventReader<'w, 's, A: Asset> {
    original: MessageReader<'w, 's, AssetEvent<A>>,
    replayed: Option<Res<'w, Messages<ResidentAssetEvent<A>>>>,
    cursor: Local<'s, MessageCursor<ResidentAssetEvent<A>>>,
    journal: Option<Res<'w, crate::residency::InstanceAssetJournal<A>>>,
    journal_cursor: Local<'s, u64>,
    scope: Option<Res<'w, crate::residency::SceneRuntimeScope>>,
    activity: Option<Res<'w, SceneResidencyActivity>>,
    watermark: Option<Res<'w, ResidentAssetReplayWatermark<A>>>,
}

impl<A: Asset> ResidentAssetEventReader<'_, '_, A> {
    pub fn read(&mut self) -> impl Iterator<Item = &AssetEvent<A>> {
        self.read_events(false, false)
    }

    /// 仅读取失效通知。子实例按独立日志游标消费，暖采用后的驻留回放不能再取消同一次构建。
    pub fn read_invalidations(&mut self) -> impl Iterator<Item = &AssetEvent<A>> {
        self.read_events(true, false).filter(|event| {
            matches!(event, AssetEvent::Modified { .. } | AssetEvent::Removed { .. })
        })
    }

    /// 资产值新增、修改和删除才需要重读内容。根场景沿用暖回放水位，子域用日志补收失效。
    pub fn read_changes(&mut self) -> impl Iterator<Item = &AssetEvent<A>> {
        self.read_events(true, true).filter(|event| {
            matches!(event, AssetEvent::Added { .. } | AssetEvent::Modified { .. } | AssetEvent::Removed { .. })
        })
    }

    fn read_events(
        &mut self, prefer_instance_journal: bool, include_native_additions: bool,
    ) -> impl Iterator<Item = &AssetEvent<A>> {
        let child = self.scope.as_deref().is_some_and(|scope| scope.instance.is_some());
        let journal = self.journal.as_deref().filter(|_| child);
        let native_cutoff = if prefer_instance_journal && !child {
            self.watermark.as_deref().and_then(|watermark| {
                let (token, cutoff) = watermark.0?;
                self.activity.as_deref().is_some_and(|activity| {
                    activity.enabled && activity.active == Some(token) && activity.restored == Some(token)
                })
                    .then_some(cutoff)
            })
        } else {
            None
        };
        let old_cursor = *self.journal_cursor;
        let notices = journal.into_iter().flat_map(move |journal|
            journal.records.range((std::ops::Bound::Excluded(old_cursor), std::ops::Bound::Unbounded)))
            .map(|(revision, event)| { *self.journal_cursor = *revision; event });
        let read_messages = !prefer_instance_journal || journal.is_none();
        let original = (read_messages || include_native_additions).then(|| {
            self.original.read_with_id().filter_map(move |(event, id)| {
                // 子域日志只保存失效边沿，原生 Added 仍可唤醒此前没有首次载入的失败。
                if !read_messages && !matches!(event, AssetEvent::Added { .. }) {
                    return None;
                }
                // Modified 总会登记到驻留修订；未登记过的无路径 Removed 仍须由原生通道交付。
                let captured = matches!(event, AssetEvent::Modified { .. })
                    && native_cutoff.is_some_and(|cutoff| id.id <= cutoff.id);
                (!captured).then_some(event)
            })
        });
        let replayed = self
            .replayed
            .as_deref()
            .filter(|_| read_messages)
            .map(|messages| self.cursor.read(messages));
        original.into_iter().flatten()
            .chain(replayed.into_iter().flatten().map(|event| &event.0))
            .chain(notices)
    }

    /// `read()` 的未读数量包括有界日志；轮转子图的记录可以比原通道保留更久。
    pub fn len(&self) -> usize {
        self.original.len()
            + self
                .replayed
                .as_deref()
                .map_or(0, |messages| self.cursor.len(messages))
            + self.journal.as_deref().filter(|_| self.scope.as_deref()
                .is_some_and(|scope| scope.instance.is_some())).map_or(0, |journal|
                journal.records.range((std::ops::Bound::Excluded(*self.journal_cursor),
                    std::ops::Bound::Unbounded)).count())
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn clear(&mut self) {
        self.original.clear();
        if let Some(messages) = self.replayed.as_deref() {
            self.cursor.clear(messages);
        }
        if let Some(journal) = self.journal.as_deref() { *self.journal_cursor = journal.revision; }
    }
}
