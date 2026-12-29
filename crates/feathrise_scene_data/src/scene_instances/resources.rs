//! 实例图的作者输入与共享发布值，加载时继续保留上一完整有效树。

use super::{ExpandedSceneInstance, SceneInstancePlacement};
use crate::SceneId;
use bevy::prelude::Resource;
use std::sync::Arc;

/// 场景明确登记当前父世界；SceneId仍表示来源文件，不表示某个子实例。
#[derive(Resource, Clone, Debug, Default)]
pub struct SceneInstanceRootRequest {
    pub scene_id: Option<SceneId>,
}

/// 只有当前父图自己的未保存引用参与预览；其他来源始终读取已保存正式内容。
#[derive(Resource, Default)]
pub struct SceneInstanceAuthorPreview {
    pub scene_id: Option<SceneId>,
    pub revision: u64,
    pub instances: Arc<[SceneInstancePlacement]>,
    pub terrains: Option<Arc<[crate::SceneTerrainObject]>>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SceneInstanceGraphPhase {
    #[default]
    Waiting,
    Building,
    Ready,
    Failed,
}

/// 来源链全部完成才发布；内容各域的GPU/碰撞就绪由场景后续门负责。
#[derive(Resource, Default)]
pub struct SceneInstanceGraph {
    pub root_scene_id: Option<SceneId>,
    pub revision: u64,
    pub structural_revision: u64, // 姿态预览不推进结构身份，避免连续拖动使每个后台姿态结果都失效。
    pub instances: Arc<[ExpandedSceneInstance]>,
    pub phase: SceneInstanceGraphPhase,
    pub last_error: Option<String>,
}
