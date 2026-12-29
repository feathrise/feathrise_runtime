//! 静水岸线、三维样条和网格编码。宿主并列装配造面与场景世界，不通过世界库重导实现。

use bevy::prelude::App;
use feathrise_scene_model::water::WaterJobs;

mod build;
mod painted;
mod prepare;
mod ribbon;

pub use build::{build_dynamic_spline_water_network, prepare_water_surfaces};
pub use painted::{
    BuiltWaterSurface, PaintedWaterMeshData, PaintedWaterTerrainInput, WaterSurfaceMeshData,
    build_painted_water_mesh, build_painted_water_mesh_with_depth, chunk_water_surfaces,
};
pub use ribbon::{
    MAX_RIVER_RIBBON_SECTIONS, MAX_SCENE_SPLINE_WATER_TRIANGLES, MAX_WATERFALL_RIBBON_SECTIONS,
    build_ribbon_footprint, build_river_water_surface, build_waterfall_water_surface,
    validate_spline_water_build_budget,
};

/// 根场景和实例使用相同的水面作业，不再安装一份 ECS 日程。
pub fn install(app: &mut App) {
    app.insert_resource(WaterJobs {
        prepare: prepare::prepare_dynamic_water,
        start: build::start,
        splines: build_dynamic_spline_water_network,
    });
}
