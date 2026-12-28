//! 子场景根的公开实例身份与整批候选隔离；来源ID始终保持原值。

use bevy::prelude::*;
pub use feathrise_scene_model::{SubsceneActive, SubsceneInstance};

#[derive(Component)]
pub(super) struct SubsceneBatch;

/// 已撤回的批次可能仍在分帧回收，其迟到资产回执不能再请求发布。
#[derive(Component)]
pub(crate) struct SubsceneRetiring;
