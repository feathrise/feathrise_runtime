//! 天气风和已采用摆放的盒形局部风共用植被渲染入口。
//! 晴天保持原有风摆基线，局部风只收集变动的作者盒体，不遍历草株或树木。

mod local;
mod systems; // 纯映射、时间相位连续性与同帧资源同步。
#[cfg(test)] // 不启动RenderApp即可验证天气、设置与风相位契约。
mod tests; // 覆盖晴天兼容、雨天增强、无风和跨时间回绕。

use bevy::{camera::visibility::VisibilitySystems, prelude::*, transform::TransformSystems};
use feathrise_environment::vegetation::wind::{LocalWindPlugin, PublishLocalWind};

#[derive(Default)] // 桥只持有固定大小的上一时间和相位偏移。
pub(crate) struct VegetationWeatherPlugin; // 场景层拥有天气与植被两侧依赖。

impl Plugin for VegetationWeatherPlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<LocalWindPlugin>() {
            app.add_plugins(LocalWindPlugin);
        }
        app.init_resource::<systems::VegetationWindPhase>() // 无场景时也保留相位连续性。
            .add_systems(
                PostUpdate, // 先等本帧天气、模拟暂停与作者相机接管完成，再发出同一份植被风。
                systems::sync_vegetation_weather_wind
                    .after(TransformSystems::Propagate) // 工程作者相机在变换传播前取得风摆开关。
                    .before(PublishLocalWind),
            ) // 避免场景切换或test_panel关闭时出现第二个写入者。
            .add_systems(
                PostUpdate,
                local::sync_local_wind_zones
                    .after(TransformSystems::Propagate)
                    .after(VisibilitySystems::VisibilityPropagate)
                    .before(PublishLocalWind),
            );
    } // 完成唯一桥接插件装配。
} // 完成天气植被插件实现。
