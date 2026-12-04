//! 天气风和已采用摆放的盒形局部风共用植被渲染入口。
//! 局部风只收集变动的作者盒体，不遍历草株或树木。

mod local;
mod systems;
#[cfg(test)]
mod tests;

use bevy::{camera::visibility::VisibilitySystems, prelude::*, transform::TransformSystems};
use feathrise_environment::vegetation::wind::{LocalWindPlugin, PublishLocalWind};

#[derive(Default)]
pub(crate) struct VegetationWeatherPlugin; // 场景层拥有天气与植被两侧依赖。

impl Plugin for VegetationWeatherPlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<LocalWindPlugin>() {
            app.add_plugins(LocalWindPlugin);
        }
        // 相机接管和场景变换稳定后，共同发布本帧背景风与已采用的局部盒。
        app.add_systems(
            PostUpdate,
            (
                systems::sync_vegetation_weather_wind,
                local::sync_local_wind_zones.after(VisibilitySystems::VisibilityPropagate),
            )
                .after(TransformSystems::Propagate)
                .before(PublishLocalWind),
        );
    } // 完成唯一桥接插件装配。
} // 完成天气植被插件实现。
