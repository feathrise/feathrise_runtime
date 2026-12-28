//! 子场景身份和已采用标记共用同一批次根。
use bevy::prelude::*;
use feathrise_scene_content::{SceneId, SceneInstancePath};

#[derive(Component, Clone, Debug)]
pub struct SubsceneInstance {
    pub path: SceneInstancePath,
    pub source_scene_id: SceneId,
    pub generation: u64,
    pub batch: Entity,
}

/// 只有已原子采用的根才能参与游戏与编辑器命中，候选根不提供选择和承托信用。
#[derive(Component)]
pub struct SubsceneActive;
