//! 稀疏高度清单与页面通过 AssetServer 的原资产源读取。内容和路径校验沿用作者数据合同。

use std::io::{Error, ErrorKind};
use std::sync::Arc;
use bevy::asset::{AssetLoader, LoadContext, io::Reader};
use bevy::ecs::error::BevyError;
use bevy::prelude::*;

use crate::{SparseHeightManifest, SparseHeightManifestAsset, SparseHeightTile, SparseHeightTileAsset};
use crate::authoring_io::bytes_hash;
use crate::loaders::read_bounded;

const MAX_MANIFEST_BYTES: usize = 32 * 1024 * 1024; // 允许 65536 个非空块，但不能读取无界 JSON。

/// 新场景专用 `.scene_height_manifest.json` 资产加载器。
#[derive(Default, TypePath)]
#[type_path = "feathrise_scene_content::sparse_height::assets"]
pub(crate) struct SparseHeightManifestLoader;

impl AssetLoader for SparseHeightManifestLoader {
    type Asset = SparseHeightManifestAsset;
    type Settings = ();
    type Error = BevyError;

    async fn load(
        &self,
        reader: &mut dyn Reader,    // AssetServer 当前源的异步 Reader。
        _settings: &Self::Settings, // 版本和限额固定在作者格式中，不允许外部放宽。
        load_context: &mut LoadContext<'_>, // 路径用于验证场景目录身份。
    ) -> Result<Self::Asset, Self::Error> {
        let (path_scene_id, terrain_id) = SparseHeightManifestAsset::parse_path(load_context.path().path())?;
        let bytes = read_bounded(reader, MAX_MANIFEST_BYTES, "稀疏高度清单").await?;
        let json = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes); // 与作者 IO 一样接受 UTF-8 BOM。
        let manifest: SparseHeightManifest = serde_json::from_slice(json)?;
        manifest.validate().map_err(invalid_data)?;
        if manifest.scene_id != path_scene_id || manifest.terrain_id != terrain_id {
            return Err(invalid_data("高度清单场景 ID 与资产目录不一致").into());
        }
        Ok(SparseHeightManifestAsset { manifest }) // 完整验证后一次性交给资产世界。
    }

    fn extensions(&self) -> &[&str] {
        &["scene_height_manifest.json"] // 与普通 scene_manifest.json 不争夺扩展名。
    }
}

/// 新场景专用 `.r16tile` 内容寻址二进制块加载器。
#[derive(Default, TypePath)]
#[type_path = "feathrise_scene_content::sparse_height::assets"]
pub(crate) struct SparseHeightTileLoader;

impl AssetLoader for SparseHeightTileLoader {
    type Asset = SparseHeightTileAsset;
    type Settings = ();
    type Error = BevyError;

    async fn load(
        &self,
        reader: &mut dyn Reader,            // 单个二进制高度块的资产 Reader。
        _settings: &Self::Settings,         // 不允许调用者跳过摘要和边界校验。
        load_context: &mut LoadContext<'_>, // 文件名提供场景、块和内容哈希身份。
    ) -> Result<Self::Asset, Self::Error> {
        let (scene_id, terrain_id, mip_level, key, sha256) = SparseHeightTileAsset::parse_path(load_context.path().path())?;
        let bytes = read_bounded(reader, SparseHeightTileAsset::MAX_FILE_BYTES, "稀疏高度块").await?;
        if bytes_hash(&bytes) != sha256 {
            return Err(invalid_data("高度块文件名摘要与内容不一致").into());
        }
        let tile = SparseHeightTile::decode_asset_bytes(key, &bytes).map_err(invalid_data)?;
        Ok(SparseHeightTileAsset {
            scene_id,
            terrain_id,
            mip_level,
            sha256,
            tile: Arc::new(tile),
        }) // 清单绑定在使用该块时再核对。
    }

    fn extensions(&self) -> &[&str] {
        &["r16tile"] // 保留旧内容地址后缀；头部v2/v3决定u16或浮点，不能交给Image解码器。
    }
}

fn invalid_data(message: impl Into<String>) -> Error {
    Error::new(ErrorKind::InvalidData, message.into()) // Bevy 将其转成资产加载失败事件。
}
