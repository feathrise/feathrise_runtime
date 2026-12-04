//! 植被 GPU 风场。草叶和 Mesh 共用盒体索引、天气混合和形变输入历史。

mod bvh;
mod field;
mod upload;

use bevy::{
    asset::uuid_handle,
    prelude::*,
    render::{
        Render, RenderApp, RenderSystems, extract_resource::ExtractResourcePlugin,
        storage::ShaderBuffer,
    },
    shader::load_shader_library,
};

pub use bvh::WindBox;
pub use field::{LocalWindField, LocalWindWeather};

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
