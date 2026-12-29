//! 场景植被的纯计算入口。父图、子图和独立地形共用同一张表，各自持有来源和采用状态。
mod build;
mod clearance;
mod residency;

use bevy::prelude::App;
use feathrise_environment::vegetation::VegetationMeshPrototypeRegistry;
use feathrise_scene_model::vegetation::VegetationJobs;

pub const VEGETATION_JOBS: VegetationJobs<VegetationMeshPrototypeRegistry> = VegetationJobs {
    density: build::freeze_densities,
    freeze: build::build_dynamic_vegetation,
    chunk: build::build_dynamic_mesh_chunk,
    mask: clearance::build_blade_clearance,
    desired: residency::desired_chunks,
};

/// 只登记计算入口，不重复安装植被系统、GPU 后端或实例日程。
pub fn install(app: &mut App) {
    app.insert_resource(VEGETATION_JOBS);
}
