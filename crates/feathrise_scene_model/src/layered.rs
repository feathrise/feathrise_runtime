//! 分层碰撞按完整管理块交接，不在采样或三角化内逐格调用外部服务。
mod plan;

use bevy::prelude::{Resource, Vec2, Vec3};
use feathrise_scene_content::{SceneCollisionLod, SceneTerrainCutout, SparseHeightSpec};
use feathrise_scene_content::sparse_height::{SparseCraterTiles, SparseHeightTile, SparseHeightTileKey};
pub use feathrise_scene_core::residency::TerrainSupportRows;
pub use plan::*;
use std::{collections::{BTreeMap, BTreeSet}, sync::Arc};

#[derive(Resource, Clone)]
pub struct LayeredChunkJobs<Stitches, Shape> {
    // 每个后台窗口只规划一次。调用方只传同场景、同根、同作者规格下完整采用的布局。
    pub prepare: fn(
        &SparseHeightSpec, &[SceneCollisionLod], Vec2, &[SceneTerrainCutout], &Stitches, Option<&Layout>,
    ) -> Result<LayoutPreparation, String>,
    pub layout: fn(&SparseHeightSpec, ChunkPlan, &[SceneTerrainCutout], &Stitches)
        -> Result<Option<Arc<LayoutChunk>>, String>,
    pub cook: fn(&SparseHeightSpec, &LayoutChunk, &BTreeMap<SparseHeightTileKey, Arc<SparseHeightTile>>,
        &SparseCraterTiles, &Stitches) -> Result<Shape, String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)] // 世界固定块键。
pub struct ChunkKey {
    // level 表示作者格距的二次幂指数。
    pub level: u8,      // 当前采样层级。
    pub band: u32,      // 径向配置带决定独立管理粒度，同倍率远区不能继承近区小块。
    pub cells_log2: u8, // 每边单元数的二次幂指数；配置缩小管理块时禁止误复用旧大块。
    pub x: u32,         // 当前层固定块列。
    pub z: u32,         // 当前层固定块行。
} // 块身份不依赖相机。

#[derive(Clone, Debug)] // 后台内容签名避免主线程深比单元数组。
pub struct ChunkPlan {
    // 一块完整几何输入。
    pub key: ChunkKey,                     // 固定世界块。
    pub finer_edges: u8,                   // 西1、东2、南4、北8：粗边补入细层顶点。
    pub cells: Option<Arc<Vec<CellPlan>>>, // 显式完整单元；None仅用于旧完整块测试夹具。
    pub signature: String,                 // 后台SHA256内容摘要，主线程只比较固定64字符。
} // 接缝身份纳入块复用判定。

impl PartialEq for ChunkPlan {
    // 比较小身份，不遍历几何规模数据。
    fn eq(&self, other: &Self) -> bool {
        // 缓存和发布共用。
        self.key == other.key
            && self.finer_edges == other.finer_edges
            && self.signature == other.signature
            && self.cells.is_some() == other.cells.is_some() // 不比较Arc内部数组。
    } // 摘要在后台生成。
} // 无帧关键路径哈希。

#[derive(Clone, Copy, Debug, PartialEq, Eq)] // 不包含圆弧交点或任意剖分约束。
pub struct CellPlan {
    // 世界固定格子的唯一几何合同。
    pub origin: [u64; 2], // 作者基础格坐标；步长由所属块level决定。
    pub finer_edges: u8,  // 仅邻接细一级的边拆成两段。
} // 普通单元永远两个三角形。

pub struct ChunkGeometry {
    // 后台返回的纯网格。
    pub vertices: Vec<Vec3>, // 同边点通过相同采样器取得完全相同高度。
    pub base_grid_points: Vec<[f64; 2]>, // 精确基础格坐标，避免世界f32反投影造成页边界漂移。
    pub triangles: Vec<[u32; 3]>, // 朝上的三角面索引。
} // Collider cooking 由运行时后台调用方负责。

pub struct LayoutChunk {
    // 后台生成的零高度拓扑及精确采样需求。
    pub plan: ChunkPlan,                      // 接缝标识参与缓存判断。
    pub geometry: ChunkGeometry,              // 只在后台填高度和构造Collider。
    pub tiles: BTreeSet<SparseHeightTileKey>, // 仅当前块顶点真正需要的基础页。
} // 不枚举块范围内没有被采样的整图格点。

/// 已完成的窗口才随物理形状一起采用，并作为下一轮唯一可复用的快照。
pub struct Layout {
    pub planning_cache: Option<Arc<PlanCache>>,
    pub chunks: BTreeMap<ChunkKey, Arc<LayoutChunk>>,
    pub tiles: BTreeSet<SparseHeightTileKey>,
    pub supported_polygon: Vec<Vec2>,
    pub supported_rows: Option<Arc<TerrainSupportRows>>,
    pub elapsed_ms: f32,
    pub rebuilt_blocks: usize,
    pub reused_blocks: usize,
}

/// 无需并行的精确预算路径返回完整布局。其余窗口还需由后台协调器归并变化块。
pub struct LayoutPreparation {
    pub layout: Layout,
    pub changes: Vec<ChunkPlan>,
}

pub fn chunk_bounds(spec: &SparseHeightSpec, key: ChunkKey) -> ([u64; 2], [u64; 2]) {
    // 管理盒。
    let span = 1_u64 << (key.cells_log2 + key.level); // 基础格跨度。
    let lo = [u64::from(key.x) * span, u64::from(key.z) * span]; // 世界固定原点。
    let hi = [
        (lo[0] + span).min(spec.cells[0]),
        (lo[1] + span).min(spec.cells[1]),
    ]; // 场景尾边。
    (lo, hi) // 实际覆盖另有行索引。
} // 不冒充完整地面。
