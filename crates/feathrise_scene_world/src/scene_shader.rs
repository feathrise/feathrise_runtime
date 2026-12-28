//! 作者视图与水面的嵌入资产共用原场景路径，WESL 导入名不随编译包迁移。

use bevy::{
    asset::{AssetPath, io::embedded::EmbeddedAssetRegistry},
    prelude::{App, AssetServer, Handle, Shader},
};
use std::path::Path;

#[derive(Clone, Copy)]
pub(crate) struct SceneShader {
    source: &'static str,
    key: &'static str,
    bytes: &'static [u8],
}

// 登记和加载都使用同一键。磁盘监听仍跟随实际源文件，不再由 module_path! 推导逻辑包名。
macro_rules! shader {
    ($name:ident, $source:literal) => {
        pub(crate) const $name: SceneShader = SceneShader {
            source: $source,
            key: concat!("feathrise_scene/", $source),
            bytes: include_bytes!($source),
        };
    };
}

shader!(GRID, "author_view/grid_render/infinite.wesl");
shader!(SOLID, "author_view/solid.wesl");
shader!(FACE_WIRE, "author_view/face_wire.wesl");
shader!(MATERIAL, "author_view/material_preview.wesl");
shader!(PREPASS, "author_view/material_prepass.wesl");
shader!(OUTLINE, "author_view/selection_outline.wesl");
shader!(WATER, "shared/large_scene/water/shaders/water.wesl");
shader!(REFLECTION, "shared/large_scene/water/shaders/reflection.wesl");

impl SceneShader {
    pub(crate) fn register(self, app: &App) {
        let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("src").join(self.source);
        app.world().resource::<EmbeddedAssetRegistry>().insert_asset(file, Path::new(self.key), self.bytes);
    }

    pub(crate) fn load(self, server: &AssetServer) -> Handle<Shader> {
        server.load(AssetPath::from(self.key).with_source("embedded"))
    }

    pub(crate) fn install_library(self, app: &App) {
        self.register(app);
        // 与 Bevy 的 load_shader_library! 一样常驻，导入它的 WESL 不持有库的强句柄。
        std::mem::forget(self.load(app.world().resource()));
    }
}
