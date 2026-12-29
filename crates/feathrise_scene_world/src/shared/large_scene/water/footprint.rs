//! 正式大场景动态水面轮廓的纯几何提取与点内判断。
//! 本模块不访问 ECS 或渲染资源；样条水保存实际带状网格的每个横向顶点，保证玩法
//! 高度、作者深度与 GPU 渲染采用完全相同的三角剖分。

use bevy::prelude::Vec2; // 二维坐标索引水平足迹，三维截面同时保存斜河真实水面高度。

use crate::scenes::dynamic_scene::{ClipmapGroundSnapshot, ClipmapWaterSurface}; // 静水互动与渲染共享同一R8及已采用高度修订。

pub(super) use feathrise_scene_model::water::{
    PaintedWaterFootprint, RibbonWaterFootprint, painted_water_footprint_contains,
};
mod ribbon;
pub(super) use ribbon::ribbon_splash_position;

/// 统一描述R8静水、三维河流、Clipmap与禁用互动的瀑布幕布。
#[derive(Clone)] // 每张水体只持有一种完整足迹，运行时不分配临时几何。
pub(super) enum WaterInteractionFootprint {
    Painted(PaintedWaterFootprint), // R8湖泊与池塘继续使用实际规则网格顶点Alpha。
    Ribbon(RibbonWaterFootprint),   // 三维河流与急流按实际带状三角形返回局部表面Y和作者深度。
    Clipmap {
        surface: ClipmapWaterSurface,  // 原始R8、世界范围、水位和最低安全水深。
        ground: ClipmapGroundSnapshot, // 同代分页高度快照按正式三角拓扑执行固定复杂度采样。
    },
    Disabled, // 瀑布幕布和纯视觉水体明确不参与玩家八槽波纹。
} // 结束统一水体互动足迹定义。

/// 统一互动查询返回当前局部XZ的静止表面高度和作者有效深度。
#[derive(Clone, Copy, Debug, PartialEq)] // 小型值只在当前水体玩家接触判定中使用。
pub(super) struct WaterInteractionSample {
    pub(super) surface_local_y: f32, // 当前水体局部空间中的真实静止水面高度。
    pub(super) author_depth: f32,    // 当前作者水深；旧静水使用无穷并沿用既有三米玩法上限。
} // 结束统一互动采样定义。

/// 按局部XZ查询实际水面；瀑布禁用分支始终返回None且不会触碰玩家波源池。
pub(super) fn water_interaction_sample(
    footprint: &WaterInteractionFootprint, // 当前水体初始化或后台构建完成的唯一互动几何。
    rest_water_level: f32,                 // 水平GLB与R8静水继续复用标量局部水位。
    local_xz: Vec2,                        // 已由水体GlobalTransform逆变换得到的玩家局部XZ。
) -> Option<WaterInteractionSample> {
    match footprint {
        WaterInteractionFootprint::Painted(painted) => {
            painted_water_footprint_contains(painted, local_xz).then_some(WaterInteractionSample {
                surface_local_y: rest_water_level, // R8静水实体局部水位仍固定为零。
                author_depth: f32::INFINITY,       // 现有静水层尚未保存独立作者深度。
            })
        }
        WaterInteractionFootprint::Ribbon(ribbon) => ribbon.sample(local_xz).map(|sample| {
            WaterInteractionSample {
                surface_local_y: sample.surface_local_y, // 斜河直接采用同源三角形插值Y。
                author_depth: sample.author_depth,       // 斜河直接采用同源截面插值作者深度。
            }
        }),
        WaterInteractionFootprint::Clipmap { surface, ground } => surface
            .surface_depth_at(ground, local_xz)
            .map(|depth| WaterInteractionSample {
                surface_local_y: surface.water_level, // Clipmap波源直接使用稳定世界坐标与绝对世界Y。
                author_depth: depth, // 真实地形三角水深限制玩家互动，缺页和跨修订已在采样入口拒绝。
            }),
        WaterInteractionFootprint::Disabled => None, // 瀑布持续表现不能授权或淘汰任何玩家波槽。
    }
}

#[cfg(test)]
mod tests;
