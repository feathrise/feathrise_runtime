//! 子场景加载中的单飞任务和事件缓存只由加载系统持有。

use crate::{ExpandedSceneInstance, SceneId, SceneInstancePlacement, SceneInstanceSource, SceneManifestAsset};
use bevy::{asset::{AssetId, AssetLoadError}, prelude::*, tasks::Task};
use std::{collections::{BTreeMap, BTreeSet}, sync::Arc};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct GraphIdentity {
    pub root: Option<SceneId>,
    pub revision: u64,
    pub author_revision: u64,
}

pub(super) struct GraphCompletion {
    pub identity: GraphIdentity,
    pub sources: BTreeMap<SceneId, Arc<SceneInstanceSource>>,
    pub result: Result<Option<Arc<[ExpandedSceneInstance]>>, String>, // None 表示可达来源仍在等待。
    pub blocked: BTreeMap<SceneId, SourceBlock>,
    pub root_references: Arc<[SceneInstancePlacement]>,
}

pub(super) enum SourceBlock { Pending, Failed(Arc<AssetLoadError>) }

pub(super) enum SourceUpdate { Ready(Arc<SceneInstanceSource>), Blocked(SourceBlock), Unavailable }

pub(super) struct ManifestLoadFailure {
    pub id: AssetId<SceneManifestAsset>,
    pub error: Arc<AssetLoadError>,
    pub replaced: bool, // AssetMut 采用新值后，Bevy 仍保留该次 IO 失败的 LoadState。
}

#[derive(Resource, Default)]
pub(super) struct SceneInstanceGraphWork {
    pub sources: BTreeMap<SceneId, Arc<SceneInstanceSource>>,
    pub handles: BTreeMap<AssetId<SceneManifestAsset>, SceneId>,
    pub manifest_failures: BTreeMap<SceneId, ManifestLoadFailure>,
    pub known_sources: BTreeSet<SceneId>,
    pub queued: BTreeSet<SceneId>,
    pub updates: BTreeMap<SceneId, SourceUpdate>,
    pub blocked: BTreeMap<SceneId, SourceBlock>,
    pub catalog_revision: Option<u64>,
    pub cursor: Option<SceneId>,
    pub scanning: bool,
    pub pruning: bool,
    pub prune_cursor: Option<SceneId>,
    pub revision: u64,
    pub desired: Option<GraphIdentity>,
    pub started: Option<GraphIdentity>,
    pub task: Option<Task<GraphCompletion>>,
    pub releasing: Option<Task<()>>, // 完整图的释放也占用同一个有界后台席位。
    pub published_sources_revision: u64,
    pub published_references: Arc<[SceneInstancePlacement]>,
}
