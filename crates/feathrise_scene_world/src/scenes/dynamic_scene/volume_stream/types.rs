//! 流送身份、单飞任务句柄与系统集；组件及资源由各自文件定义。
use super::super::terrain_topology::TerrainVolumePreviewTarget;
use bevy::{prelude::*, tasks::Task};
use feathrise_scene_content::SceneId;
use feathrise_scene_model::volume::{VolumeBuilt, VolumeIdentity, VolumeJobs, VolumeWindow};
use feathrise_terrain::{
    TerrainMeshInput,
    volume::sparse::paged::{VolumeDisplayLod, VolumeFieldSnapshot},
};
use std::sync::{Arc, atomic::AtomicU64};

#[derive(SystemSet, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TerrainVolumeStreamSystems {
    Drive,
}

pub(super) type Identity = VolumeIdentity<VolumeDisplayLod>;
pub(super) type Built = VolumeBuilt<VolumeFieldSnapshot>;
pub(in crate::scenes::dynamic_scene) type Jobs =
    VolumeJobs<VolumeDisplayLod, TerrainMeshInput, VolumeFieldSnapshot>;

/// 每帧只借用正式修订或作者草稿。仅实际派发和接管作者窗口时才冻结来源。
pub(super) struct Desired<'a> {
    pub scene_id: &'a SceneId,
    pub root: Entity,
    pub window: VolumeWindow<'a>,
    pub lods: &'a Arc<[VolumeDisplayLod]>,
}
impl Desired<'_> {
    pub fn matches(&self, id: &Identity) -> bool {
        self.scene_id == &id.scene_id
            && self.root == id.root
            && self.window.center == id.center
            && self.window.physics_center == id.physics_center
            && self.lods == &id.lods
            && self.window.record == &id.record
    }

    pub fn freeze(&self) -> Identity {
        Identity {
            scene_id: self.scene_id.clone(),
            root: self.root,
            record: self.window.record.clone(),
            center: self.window.center,
            physics_center: self.window.physics_center,
            lods: self.lods.clone(),
        }
    }
}

pub(super) struct Work {
    // 一旦失效就只等归还计算槽；移开再移回同一块也不能复活旧任务。
    pub cancelled: bool,
    pub target: Option<(Entity, bool)>,
    pub identity: Identity,
    pub task: Task<Result<Built, String>>,
    pub started: f64,
    pub progress: Arc<AtomicU64>,
    pub observed: u64,
}
pub(super) struct Pending {
    pub removal: bool,
    pub identity: Identity,
    pub root: Entity,
    pub previous: Option<TerrainVolumePreviewTarget>,
    pub started: f64,
}
