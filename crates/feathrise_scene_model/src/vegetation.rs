//! 场景植被的冻结输入、后台结果与调用契约。任务槽、地表修订和 ECS 采用由场景实例持有。
use bevy::prelude::{Handle, Image, Resource, Vec2, Vec3};
use feathrise_scene_content::{
    BuildingWorldQuad, SceneVegetationAsset, SceneVegetationInstanceTransform, SceneVegetationLayer,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

#[derive(Clone)]
pub struct DynamicBladeDraftSnapshot {
    pub source_revision: u64, // 作者编译修订；用于追踪完整快照来源，不阻塞F12关闭。
    pub sources: BTreeMap<String, Arc<[u8]>>, // 后台冻结的原始密度供建筑净空共享，帧线程不复制整图。
    pub definition: SceneVegetationAsset, // 包含当前草稿全部Blade与Mesh正式输出，包括合法空列表。
    pub densities: BTreeMap<String, Handle<Image>>, // 全部图片登记完成后才发布。
    pub nonzero_layers: BTreeSet<String>, // 同一worker批次扫描所得，不参与磁盘协议。
}

/// 输入顺序就是作者层编号。无室外密度的模型层仍可用于三维种植。
pub enum VegetationLayerInput {
    Mesh(SceneVegetationLayer, Option<Arc<[u8]>>),
    Blade(DynamicBladeLayerBuild),
}

pub struct DynamicVegetationBuildJob {
    pub generation: u32,
    pub revision: u32,
    pub layers: Vec<VegetationLayerInput>,
    pub ground: DynamicVegetationGroundSource,
    pub world_min: [f32; 2],
    pub world_max: [f32; 2],
}

/// 一层Mesh资产的不可变散布源；每个空间分块任务只浅克隆这些CPU快照。
#[derive(Clone, Debug)]
pub struct DynamicMeshLayerBuild {
    pub layer_index: usize,
    pub layer: SceneVegetationLayer, // 作者格距、稳定种子和姿态范围始终来自完整正式层。
    pub density: Arc<[u8]>,          // R8基础级在当前修订内只保存一份，不随常驻块数量增长。
}

/// 一层 Blade 的原始基础级 R8；建筑净空每次都从该不可变作者值重新派生。
#[derive(Clone, Debug)]
pub struct DynamicBladeLayerBuild {
    pub runtime_layer_id: u64, // 四个LOD窗口通过正式层身份共同切换密度句柄。
    pub resolution: [u32; 2],  // 派生单Mip图片严格保持作者基础级尺寸。
    pub density: Arc<[u8]>,    // 原始R8只冻结一次，净空任务只浅克隆。
}

/// Mesh 分块的高度后端；Clipmap 只标记能力，实际局部页快照在提交单块任务时取得。
#[derive(Clone, Debug)]
pub enum DynamicVegetationGroundSource {
    Heightfield {
        heights: Arc<[u16]>,
        resolution: [u32; 2],
        base_height: f32,
        height_scale: f32,
    },
    Clipmap,
}

/// 当前完整修订的不可变Mesh散布源；它不预生成全图逐株数组。
#[derive(Clone, Debug)]
pub struct DynamicVegetationBuild {
    pub volume_mesh_layers: Arc<[SceneVegetationLayer]>, // 三维种植保留完整正式定义，不能因室外R8为空丢掉原型来源。
    pub generation: u32,
    pub revision: u32,
    pub mesh_layers: Vec<DynamicMeshLayerBuild>,
    pub blade_layers: Vec<DynamicBladeLayerBuild>, // 不改写原KTX2的Blade基础级快照。
    pub ground: DynamicVegetationGroundSource,     // GLB整图或Clipmap局部页二选一。
    pub world_min: [f32; 2],                       // 全图最小角也是所有分块共用的稳定候选原点。
    pub world_max: [f32; 2],                       // 分块边界在此范围内钳制，最外块独占闭边界。
}

/// 一层已经在后台完成建筑净空栅格化的临时 Blade 密度。
pub struct DynamicBladeClearanceLayerBuild {
    pub runtime_layer_id: u64, // 主线程只替换同一正式层的四个窗口。
    pub resolution: [u32; 2],  // 创建内存Image所需的完整二维尺寸。
    pub density: Vec<u8>,      // 从原始R8复制并清零净空纹素的完成值。
}

/// 一次 Blade 建筑净空后台任务的完整原子结果。
pub struct DynamicBladeClearanceBuild {
    pub generation: u32,             // 切换场景后的迟到结果不得采用。
    pub revision: u32,               // 植被热更后的迟到结果不得采用。
    pub clearance_revision: u64,     // 建筑移动、删除或撤销后的旧结果不得采用。
    pub draft_revision: Option<u64>, // 最新完整密度即使没有建筑变化也必须更新全部草窗。
    pub layers: Vec<DynamicBladeClearanceLayerBuild>, // 全部Blade层共同完成后才替换窗口。
}

/// 后台遮罩任务的纯值输入；大数组全部通过Arc共享。
pub struct DynamicBladeClearanceJob {
    pub source: Arc<DynamicVegetationBuild>, // 共享同一修订的层、原始密度与世界范围，提交帧不遍历图层。
    pub clearance_revision: u64,
    pub clearances: Arc<[BuildingWorldQuad]>,
    pub draft: Option<Arc<DynamicBladeDraftSnapshot>>, // 共享最新完整作者R8，避免旧根缓存覆盖刚刷的新草。
    pub draft_revision: Option<u64>, // 同一布局允许完整中间密度采用，下一任务继续追最新修订。
}

/// 一个Mesh层空间块的稳定身份；层索引和全图块坐标共同决定唯一内容。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct DynamicMeshChunkKey {
    pub layer_index: usize, // 同一坐标的树木、灌木和岩石分别拥有独立常驻生命周期。
    pub x: i32,             // 以场景世界原点对齐的固定块列，不随相机移动改变散布。
    pub z: i32,             // 以场景世界原点对齐的固定块行，不随相机移动改变散布。
}

/// 动态Mesh固定使用一百二十八米空间块；它决定工作粒度，不限制场景或作者实例总数。
pub const DYNAMIC_MESH_CHUNK_SIZE_METERS: f32 = 128.0;

/// 返回一个相对场景最小角对齐块的世界半开边界。
pub fn chunk_bounds(
    source: &DynamicVegetationBuild,
    key: DynamicMeshChunkKey,
) -> ([f32; 2], [f32; 2]) {
    let minimum = [
        source.world_min[0] + key.x as f32 * DYNAMIC_MESH_CHUNK_SIZE_METERS, // 列坐标只影响当前请求范围。
        source.world_min[1] + key.z as f32 * DYNAMIC_MESH_CHUNK_SIZE_METERS, // 行坐标只影响当前请求范围。
    ];
    let maximum = [
        (minimum[0] + DYNAMIC_MESH_CHUNK_SIZE_METERS).min(source.world_max[0]), // 最东块钳到场景闭边界。
        (minimum[1] + DYNAMIC_MESH_CHUNK_SIZE_METERS).min(source.world_max[1]), // 最南块钳到场景闭边界。
    ];
    (minimum, maximum) // 核心散布入口负责相邻半开块无重复拼接。
}

/// 单块共享整份只读修订；区域与高度页预请求使用同一半开边界。
pub struct DynamicMeshChunkJob {
    pub source: Arc<DynamicVegetationBuild>,
    pub key: DynamicMeshChunkKey,
    pub clearances: Arc<[BuildingWorldQuad]>,
    pub region_min: [f32; 2],
    pub region_max: [f32; 2],
}

pub struct MeshChunkInstances {
    pub transforms: Vec<SceneVegetationInstanceTransform>,
    pub source_root_bounds: Option<[Vec3; 2]>,
}

/// Clipmap 在原工作线程整块投影一次。缺页返回 false，已投影部分必须随整块丢弃。
pub type ProjectChunk<'a> =
    &'a dyn Fn(&mut Vec<SceneVegetationInstanceTransform>) -> Result<bool, String>;
pub type MeshChunkBuilder =
    fn(&DynamicMeshChunkJob, ProjectChunk<'_>) -> Result<Option<MeshChunkInstances>, String>;

/// 已按字节预算捕获的基础 Mip。Blade 不带 Mesh 原型名。
#[derive(Clone)]
pub struct CapturedDensity {
    pub mesh_profile: Option<String>,
    pub pixels: Vec<u8>,
}

pub struct FrozenDensities {
    pub required_mesh_profiles: BTreeSet<String>,
    pub layers: Vec<Option<Arc<[u8]>>>,
}

/// 用实际原型表选择可见块，避免共享模型库反向依赖渲染实现。
#[derive(Resource)]
pub struct VegetationJobs<Registry> {
    pub density: fn(Vec<CapturedDensity>) -> FrozenDensities,
    pub freeze: fn(DynamicVegetationBuildJob) -> Result<DynamicVegetationBuild, String>,
    pub mask: fn(DynamicBladeClearanceJob) -> Result<DynamicBladeClearanceBuild, String>,
    pub chunk: MeshChunkBuilder,
    pub desired: fn(
        &DynamicVegetationBuild,
        &Registry,
        Vec2,
        f32,
    ) -> Result<BTreeSet<DynamicMeshChunkKey>, String>,
}
