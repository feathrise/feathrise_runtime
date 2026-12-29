//! 体积需求借用当前修订的记录；只有实际启动流送才冻结身份和完整输入。
use crate::planning::TerrainPlacementFilter;
use bevy::{
    prelude::{Entity, Mesh, Resource, Vec2, Vec3},
    render::storage::ShaderBuffer,
    tasks::{Task, TaskPool},
};
use feathrise_scene_content::{RuntimeAssetRoot, SceneId, ScenePlacementRecord};
use std::sync::{Arc, Mutex, atomic::AtomicU64};

/// 世界按场景根和正式摆放修订整体重置。下标只引用这一版流送作者层。
#[derive(Default)]
pub struct VolumeCandidates {
    // 水平位置和排除项相同即可沿用选层；高度与玩家移动仍须重算各自的块坐标。
    pub last_xz: Option<Vec2>,
    pub excluded: Option<String>,
    pub nearest: Option<usize>,
}

/// 视角、锚点和玩家使用世界坐标。雕刻落笔来自作者根，已经是地形本地坐标。
#[derive(Default)]
pub struct VolumeFocusInput {
    pub author: Option<Vec3>,
    pub player: Option<Vec3>,
    pub camera: Option<Vec3>,
    pub focus_override: Option<Vec3>,
    pub focus_anchor: Option<Vec3>,
}

pub struct VolumeFocus {
    pub focus: Vec3,
    /// 存在时直接使用该笔触，避免正逆变换让落在块边界的坐标跨块。
    pub local_override: Option<Vec3>,
    pub physics_focus: Option<Vec3>,
    pub clear_override: bool,
}

pub struct VolumeDemand<'a> {
    pub scene_id: &'a SceneId,
    pub filter: &'a TerrainPlacementFilter,
    /// 正式摆放已按地形域和参与状态筛选，沿原始顺序一次性交付。仅草稿另验归属。
    pub records: &'a [ScenePlacementRecord],
    pub draft: Option<&'a (SceneId, ScenePlacementRecord)>,
    pub excluded: Option<&'a str>,
    /// 观察和物理位置均已转换到同一地形本地空间。
    pub focus: Vec3,
    pub local_override: Option<Vec3>,
    pub physics_focus: Option<Vec3>,
}

pub struct VolumeWindow<'a> {
    pub record: &'a ScenePlacementRecord,
    pub center: [i32; 3],
    pub physics_center: Option<[i32; 3]>,
}

#[derive(Clone, PartialEq)]
pub struct VolumeIdentity<Lod> {
    pub scene_id: SceneId,
    pub root: Entity,
    pub record: ScenePlacementRecord,
    pub center: [i32; 3],
    pub physics_center: Option<[i32; 3]>,
    pub lods: Arc<[Lod]>,
}

/// 同一份字段和上传缓冲由候选、已采用组件共享。世界拥有组件移除钩子与后台退役策略。
pub type VolumePayload<S> = (Arc<S>, Arc<Mutex<Option<ShaderBuffer>>>);

pub struct VolumeDisplayBuild<Fields> {
    pub meshes: Vec<Mesh>,
    pub footprint: Vec<[[f32; 2]; 2]>,
    pub fields: Fields,
}

pub struct VolumeBuilt<Snapshot> {
    pub record: ScenePlacementRecord,
    pub meshes: Vec<Mesh>,
    pub fields: VolumePayload<Snapshot>,
}

#[derive(Resource)]
pub struct VolumeJobs<Lod, Input, Snapshot> {
    pub focus: fn(VolumeFocusInput) -> VolumeFocus,
    pub demand: for<'a> fn(&mut VolumeCandidates, VolumeDemand<'a>) -> Option<VolumeWindow<'a>>,
    // 世界按单飞与退役额度分配已有 IO 池，返回的仍是原任务句柄。
    pub start: fn(&TaskPool, RuntimeAssetRoot, VolumeIdentity<Lod>, Arc<AtomicU64>)
        -> Task<Result<VolumeBuilt<Snapshot>, String>>,
    // 原生体素与流送显示共用整面法线和切块，不能每个块分别算一套边界。
    pub chunks: fn(Input, &Snapshot) -> Result<Vec<Mesh>, String>,
}
