//! 植被 GPU 风场。草叶和 Mesh 共用盒体索引、天气混合和形变输入历史。

mod bvh;
mod field;
mod upload;

use bevy::{
    asset::uuid_handle,
    ecs::world::EntityRef,
    prelude::*,
    render::{
        Render, RenderApp, RenderSystems, extract_resource::ExtractResourcePlugin,
        storage::ShaderBuffer,
    },
    shader::load_shader_library,
};

pub use bvh::WindBox;
pub use field::{LocalWindField, LocalWindInfluence, LocalWindSnapshot, LocalWindWeather};

/// 场景编辑相机申请驱动植被风摆。只有正在使用的正式植被视图受理该申请。
#[derive(Component, Default)]
pub struct VegetationWindPreview {
    /// 开启时用真实时间补足风摆相位，关闭后由世界时钟继续接管。
    pub playing: bool,
}

impl crate::VegetationPlugin {
    /// 作者相机创建或切换时插入的播放请求，沿用正式植被视图的风摆时钟。
    pub fn author_wind_preview(playing: bool) -> impl Bundle {
        VegetationWindPreview { playing }
    }

    /// 读取相机的播放请求；没有标记的相机不参与作者风摆预览。
    pub fn author_wind_preview_playing(camera: EntityRef<'_>) -> Option<bool> {
        camera.get::<VegetationWindPreview>().map(|preview| preview.playing)
    }
}

/// 植被风场发布前，宿主收集本帧已传播的变换与可见性。
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, SystemSet)]
pub struct PublishLocalWind;

// 固定 ID 供所有草批次和共享 Mesh 材质绑定，双缓冲只替换空闲槽。
#[doc(hidden)]
pub const WIND_BOX_BUFFERS: [Handle<ShaderBuffer>; 2] = [
    uuid_handle!("beaa7230-e318-4d75-8d9b-b355815708f3"),
    uuid_handle!("f36955e2-d23b-46d2-a368-b2adc8680e2e"),
];
#[doc(hidden)]
pub const WIND_WEATHER_BUFFER: Handle<ShaderBuffer> =
    uuid_handle!("774ed1f6-7b72-4341-96ef-a7d7821e87d3");

/// 安装场景无关的局部风输入、异步索引和共享 Shader。
pub struct LocalWindPlugin;

impl Plugin for LocalWindPlugin {
    fn build(&self, app: &mut App) {
        let has_renderer = app.get_sub_app(RenderApp).is_some();
        if has_renderer {
            load_shader_library!(app, "field.wesl");
            app.add_plugins(ExtractResourcePlugin::<upload::LocalWindUpload>::default());
            app.get_sub_app_mut(RenderApp)
                .expect("植被渲染子应用")
                .add_systems(
                    Render,
                    upload::upload_wind_boxes.in_set(RenderSystems::PrepareResources),
                );
        }
        app.init_resource::<LocalWindField>()
            .init_resource::<LocalWindWeather>()
            .insert_resource(upload::LocalWindUpload {
                enabled: has_renderer,
                work: None,
            })
            .init_resource::<Assets<ShaderBuffer>>()
            .add_systems(
                PostUpdate,
                field::publish_wind_field.in_set(PublishLocalWind),
            );
        let mut buffers = app.world_mut().resource_mut::<Assets<ShaderBuffer>>();
        for handle in &WIND_BOX_BUFFERS {
            buffers
                .insert(
                    handle.id(),
                    ShaderBuffer::with_size(16, bevy::asset::RenderAssetUsages::RENDER_WORLD),
                )
                .expect("固定局部风场缓冲");
        }
        buffers
            .insert(WIND_WEATHER_BUFFER.id(), field::empty_weather())
            .expect("固定植被天气风缓冲");
    }
}
