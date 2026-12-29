//! 流送和原生体素都在原有席位内派生显示。实例采用及 GPU 上限检查留给世界。
mod chunks;
mod demand;
mod display;
mod jobs;

pub use demand::{block, window};
pub use display::build_volume_display;
use feathrise_scene_model::volume::VolumeJobs;
use feathrise_terrain::{
    TerrainMeshInput,
    volume::sparse::paged::{VolumeDisplayLod, VolumeFieldSnapshot},
};

pub const VOLUME_JOBS: VolumeJobs<VolumeDisplayLod, TerrainMeshInput, VolumeFieldSnapshot> =
    VolumeJobs {
        focus: demand::focus,
        demand: demand::demand,
        start: jobs::start,
        chunks: chunks::build_meshes,
    };
