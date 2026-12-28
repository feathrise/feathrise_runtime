//! 体积任务只交换冻结身份、整窗结果和不可变网格输入。模型不读取资产、不调度任务，也不持有实例状态。
use bevy::{
    prelude::{Entity, Mesh, Resource},
    render::storage::ShaderBuffer,
    tasks::{Task, TaskPool},
};
use feathrise_scene_content::{RuntimeAssetRoot, SceneId, ScenePlacementRecord};
use std::sync::{Arc, Mutex, atomic::AtomicU64};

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
    // 世界按单飞与退役额度分配已有 IO 池，返回的仍是原任务句柄。
    pub start: fn(&TaskPool, RuntimeAssetRoot, VolumeIdentity<Lod>, Arc<AtomicU64>)
        -> Task<Result<VolumeBuilt<Snapshot>, String>>,
    // 原生体素与流送显示共用整面法线和切块，不能每个块分别算一套边界。
    pub chunks: fn(Input, &Snapshot) -> Result<Vec<Mesh>, String>,
}
