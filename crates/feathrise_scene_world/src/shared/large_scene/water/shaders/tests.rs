//! 无窗口加载真实的作者与水面着色器，核对旧工程路径和跨模块 WESL 导入名。

use crate::{author_view::{GridRenderPlugin, ShadingRenderPlugin}, scene_shader};
use bevy::{
    asset::{AssetPlugin, LoadState},
    prelude::*,
    shader::{ShaderImport, ShaderLoader},
};
use std::time::{Duration, Instant};

#[test]
fn embedded_scene_shaders_keep_original_imports() {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default()))
        .init_asset::<Shader>()
        .register_asset_loader(ShaderLoader)
        .add_plugins((GridRenderPlugin, ShadingRenderPlugin));
    super::register_dynamic_water_shaders(&mut app);
    app.finish();
    app.cleanup();

    // 水面库由正式入口常驻，测试不能自行另行发起加载来掩盖注册遗漏。
    let server = app.world().resource::<AssetServer>();
    let water = "embedded://feathrise_scene/shared/large_scene/water/shaders/water.wesl";
    let reflection = "embedded://feathrise_scene/shared/large_scene/water/shaders/reflection.wesl";
    let shaders = [
        (server.get_handle::<Shader>(water).expect("应常驻水面库"), water),
        (server.get_handle::<Shader>(reflection).expect("应常驻反射库"), reflection),
        (scene_shader::GRID.load(server), "embedded://feathrise_scene/author_view/grid_render/infinite.wesl"),
        (scene_shader::SOLID.load(server), "embedded://feathrise_scene/author_view/solid.wesl"),
        (scene_shader::FACE_WIRE.load(server), "embedded://feathrise_scene/author_view/face_wire.wesl"),
        (scene_shader::MATERIAL.load(server), "embedded://feathrise_scene/author_view/material_preview.wesl"),
        (scene_shader::PREPASS.load(server), "embedded://feathrise_scene/author_view/material_prepass.wesl"),
        (scene_shader::OUTLINE.load(server), "embedded://feathrise_scene/author_view/selection_outline.wesl"),
        (super::DYNAMIC_WATER_FRAGMENT_SHADER_HANDLE, "embedded://feathrise_scene/shared/large_scene/water/shaders/fragment.wesl"),
    ];

    let deadline = Instant::now() + Duration::from_secs(20);
    for (handle, path) in shaders {
        loop {
            if let Some(shader) = app.world().resource::<Assets<Shader>>().get(&handle) {
                assert_eq!(shader.path, path);
                let module = path.trim_start_matches("embedded://").trim_end_matches(".wesl").replace('/', "::");
                assert_eq!(shader.import_path, ShaderImport::Custom(module));
                break;
            }
            if let LoadState::Failed(error) = app.world().resource::<AssetServer>().load_state(handle.id()) {
                panic!("{path} 加载失败 {error}");
            }
            assert!(Instant::now() < deadline, "等待 {path} 超时");
            app.update();
            std::thread::yield_now();
        }
    }
}
