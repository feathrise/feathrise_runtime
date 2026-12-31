//! 作者、内嵌试玩和独立运行共用的内置摆放材质取证，仅在显式验收中编译。

use bevy::prelude::*;
use feathrise_scene::{ScenePlacementInstance, ScenePlacementPrimitiveVisual, builtin_placement_visual_ready};

/// 仅读取当前活动根的唯一可见图元。草稿配色可能已更新而网格仍在等待采用，不能用记录值补齐缺失的材质。
pub fn validation_placement_rgb(world: &World, root: Entity) -> Option<[u8; 3]> {
    let instance = world.get::<ScenePlacementInstance>(root)?;
    if !instance.is_active() || !instance.asset_target().is_builtin_mesh() || !builtin_placement_visual_ready(world, root) {
        return None;
    }
    let mut visuals = world.get::<Children>(root)?.iter()
        .filter(|child| world.get::<ScenePlacementPrimitiveVisual>(*child).is_some());
    let visual = visuals.next()?;
    if visuals.next().is_some() || !world.get::<InheritedVisibility>(visual)?.get() {
        return None;
    }
    let handle = world.get::<MeshMaterial3d<StandardMaterial>>(visual)?;
    let material = world.get_resource::<Assets<StandardMaterial>>()?.get(&handle.0)?;
    let [r, g, b, _] = material.base_color.to_srgba().to_u8_array();
    Some([r, g, b])
}
