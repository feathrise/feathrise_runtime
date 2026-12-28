//! 流送身份、单飞任务句柄与系统集；组件及资源由各自文件定义。
use super::super::terrain_topology::TerrainVolumePreviewTarget;
use bevy::{prelude::*, tasks::Task};
use feathrise_scene_model::volume::{VolumeBuilt, VolumeIdentity, VolumeJobs};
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

pub(super) struct Work {
    pub identity: Identity,
    pub task: Task<Result<Built, String>>,
    pub started: f64,
    pub progress: Arc<AtomicU64>,
    pub observed: u64,
}
pub(super) struct Pending {
    pub identity: Identity,
    pub root: Entity,
    pub previous: Option<TerrainVolumePreviewTarget>,
    pub started: f64,
}
