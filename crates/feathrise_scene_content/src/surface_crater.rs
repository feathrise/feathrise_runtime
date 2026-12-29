//! 地表四槽作者源只在资产 IO 线程有界读取。

use std::io::{Error, ErrorKind};

use bevy::asset::{AssetLoader, LoadContext, io::Reader};
use bevy::ecs::error::BevyError;
use bevy::prelude::*;

use crate::{SceneSurfaceSourceAsset, loaders::read_bounded};

const MAX_SURFACE_SOURCE_BYTES: usize = 64 * 1024 * 1024; // 坏文件不能无界增长；正式画布目前为512²。

#[derive(Default, TypePath)]
pub struct SceneSurfaceSourceLoader;

impl AssetLoader for SceneSurfaceSourceLoader {
    type Asset = SceneSurfaceSourceAsset;
    type Settings = ();
    type Error = BevyError;

    async fn load(
        &self,
        reader: &mut dyn Reader,
        _settings: &Self::Settings,
        _load_context: &mut LoadContext<'_>,
    ) -> Result<Self::Asset, Self::Error> {
        let bytes = read_bounded(reader, MAX_SURFACE_SOURCE_BYTES, "地表四槽作者源").await?;
        if bytes.is_empty() {
            return Err(Error::new(ErrorKind::InvalidData, "地表作者源为空").into());
        }
        Ok(SceneSurfaceSourceAsset::from_bytes(bytes.into()))
    }

    fn extensions(&self) -> &[&str] {
        &["rgba8", "rgba32"] // 原始索引/权重仅用于CPU形变，不替换正式KTX2渲染。
    }
}
