//! 运行时水面身份、GPU 预热与原子安装。CPU 网格构建由宿主独立装配。
use bevy::prelude::*;
use feathrise_scene_content::SceneId;
pub use feathrise_scene_model::water::{
    PreparedWaterSurface, WaterSurfaceDescriptor, WaterSurfaceKind,
};
pub(super) use feathrise_scene_model::water::{legacy_macro_waves, legacy_micro_normals};

#[cfg(test)]
use super::footprint::WaterInteractionFootprint; // 子模块回归继续通过父作用域构造真实互动足迹。
mod spawn; // 主线程候选资产登记、GPU预热承接与真实互动实体生成。
pub use spawn::{
    PaintedWaterSurfaceSpawn, StagedWaterSurface, advance_water_surface_material,
    create_water_surface_material, spawn_painted_water_surface, spawn_staged_water_surface,
    spawn_staged_water_warmup, spawn_water_surface, stage_water_surface_assets,
    stage_water_surface_chunk,
}; // 保持编辑器与运行时既有公开路径，同时把ECS安装职责隔离到独立子模块。

/// 绘制水面实体用途；编辑器据此隐藏同层旧运行时水面，避免透明重叠。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaintedWaterPurpose {
    /// 从已保存KTX2热加载生成的正式动态场景水面。
    Runtime,
    /// F12尚未保存或等待热更新期间显示的作者预览。
    EditorPreview,
}

/// 一张已安装绘制水面的稳定身份。
#[derive(Component, Clone, Debug)]
pub struct PaintedWaterSurface {
    /// 所属场景ID。
    pub scene_id: SceneId,
    /// 所属水域层ID。
    pub layer_id: String,
    /// 湖、河或瀑布类别；同一marker覆盖全部正式与作者预览水体。
    pub kind: WaterSurfaceKind,
    /// 正式运行时或编辑器预览用途。
    pub purpose: PaintedWaterPurpose,
}

#[cfg(test)]
mod tests; // 真实动态水面与角色波纹的联合回归。
