//! 多层碰撞的不可变规划快照。地形库在后台生成，世界库只随完整布局持有、发布和退役。
use super::{ChunkKey, ChunkPlan, TerrainSupportRows};
use bevy::prelude::Vec2;
use feathrise_scene_content::{SceneCollisionLod, SparseHeightSpec};
use std::{collections::BTreeMap, sync::Arc};

const CHUNK_CELLS: u64 = 32; // 通常每边32单元，小范围按实际带宽缩小。
pub const MAX_CHUNKS: usize = 512; // 后台规划和物理步采用遵守同一管理块预算。
pub type CellKey = (u8, u64, u64); // 精度级、基础格X、Z。

#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    pub chunks: BTreeMap<ChunkKey, ChunkPlan>, // 无重叠的四叉树叶，包含必要的2:1过渡。
    pub outer_boundary: Vec<Vec2>,             // 旧发布字段兼容，新完整格路径恒为空，不再生成凸包。
    pub supported_rows: Option<Arc<TerrainSupportRows>>, // 最粗完整格覆盖的逐行区间。
}

/// 仅从上一完整采用布局读取。高度源不改变拓扑，形状复用另验源身份。
#[derive(Debug)]
pub struct PlanCache {
    pub spec: SparseHeightSpec,
    pub lods: Vec<SceneCollisionLod>, // 距离、倍率及管理带均纳入身份。
    pub center: Vec2,                 // 平衡新增叶的管理带也依赖位置，移动后不可直接复用整份计划。
    pub groups: BTreeMap<(i64, i64), Arc<RadialGroup>>, // 只留当前窗口的固定世界组，不链接历史缓存。
    pub plan: Plan,
}

/// 一组共享的未平衡径向叶及其复用证书。保留原锚点，避免连续移动累计漂移。
#[derive(Debug)]
pub struct RadialGroup {
    pub ranges: [(i64, i64); 2], // 实际最粗枚举边界变化时必须重判。
    pub anchor: Vec2,
    pub margin: f64, // 所有径向判定到阈值的最小距离，已扣浮点保守误差。
    pub leaves: Vec<(CellKey, usize)>, // 连续存储本组叶和所属管理带。
    pub rows: BTreeMap<i64, [i64; 2]>, // 实际最粗选中格的局部覆盖区间。
}

/// 刷新阈值和保存预检共用近场管理粒度，最多检查五级，不改变作者精度。
pub fn chunk_cells_log2(spec: &SparseHeightSpec, lods: &[SceneCollisionLod]) -> u8 {
    lods.first()
        .map_or(CHUNK_CELLS.trailing_zeros() as u8, |lod| {
            layer_chunk_cells_log2(spec, lod, 0.0)
        })
}

/// 各层独立按带宽分组，远层不继承近层小块。
pub fn layer_chunk_cells_log2(
    spec: &SparseHeightSpec,
    lod: &SceneCollisionLod,
    previous: f32,
) -> u8 {
    let spacing = spec.actual_spacing_meters[0].max(spec.actual_spacing_meters[1]);
    let mut log2 = CHUNK_CELLS.trailing_zeros() as u8;
    let width = f64::from(lod.max_distance_meters) - f64::from(previous);
    while log2 > 0 && spacing * f64::from(lod.spacing_multiplier) * (1_u64 << log2) as f64 > width {
        log2 -= 1; // 保持固定世界格点对齐。
    }
    log2
}
