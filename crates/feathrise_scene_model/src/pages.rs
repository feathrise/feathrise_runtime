//! 高度页的冻结请求和编码结果。世界核对来源及代次，计算端不触碰当前可见资源。
use bevy::prelude::{Entity, Resource, UVec2, Vec2, Vec3};
use feathrise_scene_content::{
    CompiledDisplayLodPlan, SceneId, SceneTerrainDisplayLod, SparseCraterTiles, SparseHeightLiveOverride, SparseHeightLiveSnapshot,
    SparseHeightManifest, SparseHeightSessionCrater, SparseHeightSpec, SparseHeightTile, SparseHeightTileKey,
};
use std::{collections::BTreeMap, sync::Arc};

pub const CLIPMAP_TILE_CELLS: u32 = 256; // 一页覆盖 256×256 作者单元、257×257 个高度点。
pub const PAGE_POINTS: u32 = CLIPMAP_TILE_CELLS + 1; // 每层复制右、上共享边，始终为 257×257。

/// 坏页和非法格数必须在改写正式材质资产之前拒绝。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipmapHeightPageError {
    InvalidBounds,      // 有效页必须有有限非零世界面积。
    InvalidGrid,        // 逻辑格数必须位于受测上限内。
    InvalidHeightRange, // 高度解码不得包含 NaN、负跨度或无穷。
    InvalidMip,         // 持久父页层级只能位于格式支持的零至八级。
    InvalidLayerIndex,  // layer+1 必须保留零作缺页哨兵。
}

/// 一张 GPU 页的世界固定层级和页坐标；层级零是作者页，其余是持久父页。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ResidentPageKey {
    pub level: u8,                // Shader 按环带请求选择相同层级。
    pub key: SparseHeightTileKey, // 当前层页表坐标。
}

/// 一份正式内容地址依赖；文件路径只由受检身份重新构造。
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct PageDependency {
    pub page: ResidentPageKey, // 基础页或父页的完整身份。
    pub sha256: String,        // 清单当前修订声明的不可变内容。
}

/// 当前相机窗口的一份不可混用请求身份。
#[derive(Clone, Debug, PartialEq)]
pub struct PageSetIdentity {
    pub scene_id: SceneId,                        // 切换场景后旧任务必定失效。
    pub root: Entity,                         // 同图重建根也不复用旧结果。
    pub manifest_revision: u64,               // 清单热更、同号草稿替换均须刷新内容来源。
    pub live_revision: Option<u64>,           // F12 未保存块变化同样使迟到页任务失效。
    pub crater_revision: Option<u64>,         // 技能破坏与作者修订分别换代，不能复活旧GPU页。
    pub has_live_pages: bool,                 // 旧内容全图是否已有实时/浅坑页；只存标量，不持有旧高度或全图占用表。
    pub height_bounds: [f32; 2],              // 当前完整源的保守界随身份冻结；等待新页时不得借新高程修改旧显示。
    pub display_plan: CompiledDisplayLodPlan, // 网格、页范围和候选材质必须来自同一显示配置身份。
    pub pages: Vec<ResidentPageKey>,          // 各层正式非平地、边界邻域或显式实时页。
    pub dependencies: Vec<PageDependency>,    // 还包含每页右、上和右上共享边的正式所有者页。
}

/// 后台任务完成的纯 CPU 上传字节；主线程只登记两份 Image。
pub struct BuiltPageSet {
    pub identity: PageSetIdentity, // 采用前再次与当前 desired 精确比较。
    pub height_bytes: Vec<u8>,     // 逐层堆叠的 R16_UNORM 数据。
    pub layer_count: u32,          // texture_2d_array 的实际层数，至少二。
    pub page_table_bytes: Vec<u8>, // RGBA32_UINT，未驻留入口全零。
    pub table_size: UVec2,         // 各层纵向堆叠，最大场景为 256×511。
    pub max_mip: u32,              // 紧凑页表实际包含的最高父页层级。
    pub cpu: Arc<GroundPageBytes>, // 后台冻结同一量化字节，主线程和查询只共享Arc。
}

pub struct GroundPageBytes {
    // 后台冻结的GPU上传字节；Arc共享且无可变接口。
    pub heights: Vec<u8>, // R16_UNORM逐层257²。
    pub table: Vec<u8>,   // RGBA32_UINT紧凑页表。
    pub width: u32,       // 页表宽度。
    pub height_bounds: [f32; 2], // 同一worker实际采样界；新候选绝不改变旧CPU/GPU版本的包围范围。
} // 采用后通过 Arc 交给只读查询。

/// 固定大小的相机派生档位。平移没有越过覆盖包络时只移动焦点。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ViewLodKey {
    pub minimum_multiplier: u32,
    pub coverage_cells: [u64; 2],
}

/// 视口交接时沿用旧请求。只有首载或清单换代时才以作者计划托底。
pub enum DisplayRefresh {
    Hold,
    UseAuthored,
    Follow(Vec2),
    Rebuild {
        focus: Vec2,
        key: ViewLodKey,
        plan: Result<CompiledDisplayLodPlan, String>,
    },
}

/// 只用于跳过重复规划。场景和根换代由世界先撤销旧请求，采用仍核对完整 PageSetIdentity。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageDemand {
    pub focus: [u64; 2],
    pub display_revision: u64,
    pub manifest_revision: u64, // 含同号换稿和草稿修订回退。
    pub live_revision: Option<u64>,
    pub crater_revision: Option<u64>,
}

/// 每个显示请求只调一次规划，每个完整页组只派一次编码。内层采样与量化不经过函数指针。
#[derive(Resource, Clone, Copy)]
pub struct HeightPageJobs {
    pub authored: fn(&SparseHeightSpec, Option<&[SceneTerrainDisplayLod]>) -> Result<CompiledDisplayLodPlan, String>,
    pub refresh: fn(
        &SparseHeightSpec, &CompiledDisplayLodPlan, Option<Vec3>, [f32; 2], Option<ViewLodKey>, bool,
    ) -> DisplayRefresh,
    pub needs_pages: fn(&SparseHeightSpec, &CompiledDisplayLodPlan, PageDemand, PageDemand) -> bool,
    pub plan: fn(
        &SparseHeightManifest, Entity, u64, [u64; 2], &CompiledDisplayLodPlan,
        Option<&SparseHeightLiveOverride>, Option<&SparseHeightSessionCrater>,
    ) -> Result<PageSetIdentity, String>,
    pub build: fn(
        PageSetIdentity, SparseHeightSpec, BTreeMap<ResidentPageKey, Arc<SparseHeightTile>>,
        SparseHeightLiveSnapshot, SparseCraterTiles,
    ) -> Result<BuiltPageSet, String>,
}
