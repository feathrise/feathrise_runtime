//! 规划结果由当前场景持有，烘焙块的身份与后台计算共用。
pub(super) use feathrise_scene_model::layered::{CellPlan, ChunkKey, ChunkPlan};
use bevy::prelude::Vec2;
use std::{collections::BTreeMap, sync::Arc};

#[derive(Clone, Debug, PartialEq)] // 完整计划参与后台需求比较。
pub(super) struct Plan {
    // 无重叠的平衡四叉树叶集合。
    pub chunks: BTreeMap<ChunkKey, ChunkPlan>, // 包含必要的二倍过渡叶。
    pub outer_boundary: Vec<Vec2>,             // 旧发布字段兼容，新完整格路径恒为空，不再生成凸包。
    pub supported_rows: Option<Arc<feathrise_scene_core::residency::TerrainSupportRows>>, // 最粗完整格覆盖的逐行区间。
} // 所有叶共同原子发布。
