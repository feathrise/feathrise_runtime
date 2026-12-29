//! 主场景 GLB 运动注册与旧旁档加载。标准 GLB 标签和正式摆放共用同一片段读取器。

use bevy::asset::{AssetLoader, LoadContext, ReadAssetBytesError, io::{AssetReaderError, Reader}};
use bevy::gltf::{Gltf, GltfLoaderSettings, extensions::{
    ErasedGltfExtensionHandler, GltfExtensionHandler, GltfExtensionHandlers,
}, gltf};
use bevy::prelude::*;
use crate::SceneMotionAsset;
use std::io::{Error, ErrorKind};

const FILE_NAME: &str = "motion.scene_motion.json";

#[cfg(test)]
mod tests;

/// 动画使用标准 GLB 载入器已解码的文档和缓冲，不为动画另读整份场景几何。
pub(crate) fn install_gltf_motion(app: &mut App) {
    app.init_resource::<GltfExtensionHandlers>();
    app.world().resource::<GltfExtensionHandlers>().0.try_write()
        .expect("GLB 载入器启动前登记场景动画")
        .push(Box::new(SceneGltfAnimation));
}

struct SceneGltfAnimation;
impl GltfExtensionHandler for SceneGltfAnimation {
    fn dyn_clone(&self) -> Box<dyn ErasedGltfExtensionHandler> {
        Box::new(Self)
    }

    fn on_root(&mut self, context: &mut LoadContext<'_>, file: &gltf::Gltf, _: &GltfLoaderSettings) {
        if context.path().path().file_name().and_then(|name| name.to_str())
            != Some(crate::SCENE_PLACEMENTS_GLB_FILE_NAME)
        {
            return;
        }
        let source = context.path().clone_owned();
        let result: Result<_, std::convert::Infallible> = context.labeled_asset_scope(SceneMotionAsset::ASSET_LABEL, |child| {
            // 父 GLB 已由同一次载入在途。子资产持有其句柄，父资产不回持有本标签。
            Ok(SceneMotionAsset::from_standard_glb(file, child.load::<Gltf>(source)))
        });
        let _ = result.unwrap();
    }
}

/// 使用指定类型读取正式 GLB。普通 GLB 的网格、材质和标签仍走标准加载器。
#[derive(Default, TypePath)]
pub(crate) struct SceneGlbMotionLoader;

impl AssetLoader for SceneGlbMotionLoader {
    type Asset = SceneMotionAsset;
    type Settings = ();
    type Error = bevy::ecs::error::BevyError;

    async fn load(
        &self, reader: &mut dyn Reader, _: &Self::Settings, context: &mut LoadContext<'_>,
    ) -> Result<Self::Asset, Self::Error> {
        let bytes = crate::loaders::read_bounded(reader, usize::MAX, "主场景 GLB").await?;
        let path = crate::loaders::normalized_placement_path(context)?;
        let placements = crate::read_scene_placements(&bytes, &path)
            .map_err(|error| Error::new(ErrorKind::InvalidData, error))?;
        let file = gltf::Gltf::from_slice(&bytes)?;
        Ok(SceneMotionAsset::from_scene_glb(&file, placements))
    }
}

/// 通过原资产源定位兄弟文件，兼容项目自定义资产根和资产包。
pub(crate) async fn load_with_manifest(context: &mut LoadContext<'_>, scene: &crate::SceneId) {
    let bytes = match context.path().resolve_embed_str(FILE_NAME) {
        Ok(path) => match context.read_asset_bytes(path).await {
            Ok(bytes) => Ok(Some(bytes)),
            Err(ReadAssetBytesError::AssetReaderError(AssetReaderError::NotFound(_))) => Ok(None),
            Err(error) => Err(error.to_string()),
        },
        Err(error) => Err(error.to_string()),
    };
    context.add_labeled_asset(SceneMotionAsset::ASSET_LABEL, SceneMotionAsset::from_sidecar(bytes, scene));
}
