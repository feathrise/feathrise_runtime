//! 世界拥有事务，规划器只借用本次推进的文档、建筑目录和有界前缀。
use bevy::{asset::AssetId, prelude::*, world_serialization::WorldAsset};
use feathrise_scene_content::{
    BuildingPresetRegistry, BuildingWorldQuad, SceneId, SceneManifestAsset, SceneMotionClips,
    SceneMotionPlacementTrack, SceneMotionTrack, ScenePlacementRecord, ScenePlacementsAsset,
    TerrainObjectTransform,
};
use std::{collections::{HashMap, HashSet, VecDeque}, sync::Arc};

/// 按批次装配。具体源读取和地形解析以泛型传入，规划库不访问 ECS 或应用私有状态。
pub trait PlacementPlanner {
    fn advance_planning_bound(
        planning: &mut PlacementPlanning,
        document: &ScenePlacementsAsset,
        building_registry: &BuildingPresetRegistry,
        load_assets: &mut impl FnMut(&ScenePlacementRecord) -> Handle<WorldAsset>,
        resolve_binding: &mut impl FnMut(&ScenePlacementRecord) -> Result<Option<TerrainObjectTransform>, String>,
    ) -> Result<PlacementPlanningAdvance, String>;
}

#[derive(Clone, Debug)]
pub enum PlacementMotion {
    Legacy(Arc<SceneMotionTrack>),
    Glb(Arc<[SceneMotionPlacementTrack]>),
}

impl PlacementMotion {
    pub fn transform_track(&self) -> Option<&SceneMotionTrack> {
        match self {
            Self::Legacy(track) => Some(track),
            Self::Glb(tracks) => tracks.iter().find(|binding| binding.track.has_transform()).map(|binding| binding.track.as_ref()),
        }
    }

    pub fn has_material(&self) -> bool {
        matches!(self, Self::Glb(tracks) if tracks.iter().any(|binding| binding.track.has_material()))
    }

    pub fn shares_definition(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Legacy(left), Self::Legacy(right)) => Arc::ptr_eq(left, right),
            (Self::Glb(left), Self::Glb(right)) => Arc::ptr_eq(left, right),
            _ => false,
        }
    }
}

impl From<Arc<SceneMotionTrack>> for PlacementMotion {
    fn from(track: Arc<SceneMotionTrack>) -> Self { Self::Legacy(track) }
}

/// 正式规划一次确定生成途径。灯光、风区随根就绪，内置网格还要核对可视子节点。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlacementSource {
    Scene,
    DirectMesh,
    BuiltinMesh,
    LightOrWind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlacementReuse {
    Rebuild,
    SameBuildingRevision,
    Allowed,
}

/// 与计划中的记录和运动快照一同冻结。实际实体、来源句柄和批次门仍须在交接时复核。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlacementRoute {
    pub source: PlacementSource,
    pub reuse: PlacementReuse,
    pub static_gltf_collision: bool,
}

impl PlacementRoute {
    pub fn allows_reuse(self, active_revision: u64, planned_revision: u64) -> bool {
        match self.reuse {
            PlacementReuse::Rebuild => false,
            PlacementReuse::SameBuildingRevision => active_revision == planned_revision,
            PlacementReuse::Allowed => true,
        }
    }
}

/// 完整校验后持有的一项场景或单primitive实例计划。
#[derive(Debug)]
pub struct PendingPlacementPlan {
    pub route: PlacementRoute,
    pub motion: Option<PlacementMotion>,
    pub record: ScenePlacementRecord, // 强句柄等待期保留文件内目标与原始变换的同一完整JSON快照。
    pub scene: Handle<WorldAsset>,  // Scene0继续作为同源GLTF解析与完整场景依赖的强句柄。
    pub rotation: Quat, // 保留已校验的四元数，避免从作者角度反算造成舍入差异。
}

impl PendingPlacementPlan {
    /// 平移和缩放已由规划器原样写入记录，生成根时只组装一次，不再解析地形绑定。
    #[inline]
    pub fn transform(&self) -> Transform {
        Transform {
            translation: Vec3::from_array(self.record.translation),
            rotation: self.rotation,
            scale: Vec3::from_array(self.record.scale),
        }
    }
}

/// 一次正式摆放文件的有界增量规划事务。
#[derive(Debug)]
pub struct PlacementPlanning {
    pub motion_tracks: Option<Arc<HashMap<String, Arc<SceneMotionTrack>>>>,
    pub motion_clips: Option<Arc<SceneMotionClips>>,
    /// 地形域只接管旧图的三维地形记录，场景容器只处理普通实例，防止迁移后重复生成。
    pub terrain_filter: TerrainPlacementFilter,
    /// 启用的三维根与真实洞口共用全图预算，地形域只向自己的拓扑交付命中部分。
    pub map_terrain_roots: usize,
    pub map_terrain_holes: usize,
    pub terrain_patch_count: usize,
    /// 与普通摆放共用来源、地形归属和全图三维根预算，完整修订采用前不对流送可见。
    pub streamed_volumes: Vec<ScenePlacementRecord>,
    pub terrain_holes: Vec<feathrise_scene_content::SceneTerrainCutout>,
    pub generation: u32,       // 切换场景代次与后续候选根严格对齐。
    pub revision: u32,         // 文件尝试修订防止迟到规划被采用。
    pub scene_id: SceneId,         // 同一DynamicSceneRoot内换SceneId也会取消本事务。
    pub catalog_revision: u64, // 目录句柄表换代后不再继续读取旧输入。
    pub building_preset_revision: u64, // 建筑净空参数换代后整份规划必须重启。
    pub manifest_id: AssetId<SceneManifestAsset>, // 冻结世界范围的清单资产身份。
    pub document_id: AssetId<ScenePlacementsAsset>, // 跨帧继续读取的摆放JSON资产身份。
    pub world_bounds: Rect,    // 轻量范围在开始时完整校验并冻结。
    pub total_records: usize,  // 与启动时文档长度一致，变化时失败关闭。
    pub next_record: usize,    // 下一条未启动校验的记录游标。
    pub ids: HashSet<String>,  // 增量拒绝重复placement ID，不再单帧建全表。
    pub plans: Vec<PendingPlacementPlan>, // 已完整校验的前缀，完成时O(1)移入候选修订。
    pub building_clearances: Vec<BuildingWorldQuad>, // 每条建筑记录完成时追加一个固定大小世界四边形。
    pub building_clearance_floor_heights: Vec<f32>,  // 固定小预算随该条记录一起追加。
    pub scene_ids: HashSet<AssetId<WorldAsset>>,     // 多个摆放复用同一GLB时仅跟踪一份依赖。
    pub queued_scene_ids: HashSet<AssetId<WorldAsset>>, // 与首轮队列同步增量构建，收尾帧不复制全表。
    pub scene_checks: VecDeque<AssetId<WorldAsset>>,    // 规划期同步建立首轮有界检查队列。
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum TerrainPlacementFilter {
    #[default]
    All,
    Container,
    Terrain(feathrise_scene_content::TerrainId),
}

impl TerrainPlacementFilter {
    pub fn accepts(&self, record: &feathrise_scene_content::ScenePlacementRecord) -> bool {
        match self {
            Self::All => true,
            Self::Container => record.terrain_patch.is_none(),
            Self::Terrain(id) => record.terrain_patch.as_ref().is_some_and(|patch| patch.terrain_id.as_ref()
                .map_or(*id == feathrise_scene_content::TerrainId::legacy(), |owner| owner == id)),
        }
    }
}

/// 本帧增量规划实际推进的小型证据。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PlacementPlanningAdvance {
    pub records_completed: usize,
    pub complete: bool,         // 只有全部记录变成强句柄计划时为true。
}

impl PlacementPlanningAdvance {
    /// 稳定轮询不得冒充保存交接的进度心跳。
    pub fn made_progress(self) -> bool {
        self.records_completed > 0
    }
}
