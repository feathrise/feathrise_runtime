//! 稀疏高度的资产身份、路径解析与页面校验。
//!
//! 加载器在资产 IO 任务中限制字节数、验证路径身份和内容；主世界只接收完整资产。

use std::io::{Error, ErrorKind}; // 坏作者文件以 AssetLoadFailedEvent 返回明确原因。
use std::path::Path; // LoadContext 提供的是相对资产路径。
use std::sync::Arc; // 运行时碰撞和GPU页任务共享只读页，不在主线程深拷贝约264KiB。

use bevy::prelude::*; // Asset 与 TypePath 派生。

use super::spec::{SPARSE_HEIGHT_MAX_MIP_LEVEL, SparseHeightTileKey}; // 文件名块坐标、层级上限与二进制头共享身份。
use super::tile::{
    SparseHeightManifest, SparseHeightMipTileRef, SparseHeightTile, SparseHeightTileRef,
    maximum_tile_file_bytes, valid_sha256,
}; // 清单和受检单块。
use crate::{SceneId, TerrainId}; // 场景目录标识不能包含路径语义。

/// 已验证结构、场景 ID 和资产路径的稀疏清单资产。
#[derive(Asset, TypePath, Clone, Debug)]
#[type_path = "feathrise_scene_content::sparse_height::assets"]
pub struct SparseHeightManifestAsset {
    pub manifest: SparseHeightManifest, // 唯一持久作者索引，空白块缺席。
}

/// 已验证路径哈希、文件头和局部尺寸的二进制高度块资产。
#[derive(Asset, TypePath, Clone, Debug)]
#[type_path = "feathrise_scene_content::sparse_height::assets"]
pub struct SparseHeightTileAsset {
    pub scene_id: SceneId,               // 从受检资产路径取得的场景身份。
    pub terrain_id: Option<crate::TerrainId>, // 同图相同块号不能被另一块地形误用。
    pub mip_level: u8,               // 零是作者页，其余是清单声明的派生父页。
    pub sha256: String,              // 文件名与真实内容一致的摘要。
    pub tile: Arc<SparseHeightTile>, // 最多 257 × 257 个世界固定格点，多消费者只克隆 Arc。
}

impl SparseHeightTileAsset {
    /// 运行时统一页表可用同一入口核对基础作者页和任意派生父页。
    pub fn validate_page_against(
        &self,
        manifest: &SparseHeightManifest,
        level: u8,
        key: SparseHeightTileKey,
        sha256: &str,
    ) -> Result<(), String> {
        let indexed_hash = if level == 0 {
            manifest
                .tile_ref(key)
                .map(|reference| reference.sha256.as_str())
        } else {
            manifest
                .mip_tile_ref(level, key)
                .map(|reference| reference.sha256.as_str())
        };
        if self.scene_id != manifest.scene_id || self.terrain_id != manifest.terrain_id
            || self.mip_level != level
            || self.tile.key != key
            || self.sha256 != sha256
            || indexed_hash != Some(sha256)
            || manifest.spec.mip_tile_shape(level, key) != Some(self.tile.shape)
        {
            return Err("高度页与当前清单场景、层级、摘要或边缘形状不一致".into());
        }
        Ok(())
    }

    /// 清单和块可异步独立到达，正式采用前必须再次绑定同一版本与末块形状。
    pub fn validate_against(
        &self,
        manifest: &SparseHeightManifest, // 当前已采用清单，而非旧场景清单。
        reference: &SparseHeightTileRef, // 此次需求冻结的块引用。
    ) -> Result<(), String> {
        if self.scene_id != manifest.scene_id || self.terrain_id != manifest.terrain_id
            || self.mip_level != 0
            || self.tile.key != reference.key
            || self.sha256 != reference.sha256
            || manifest.tile_ref(reference.key) != Some(reference)
            || manifest.spec.tile_shape(reference.key) != Some(self.tile.shape)
        {
            return Err("高度块与当前清单场景、摘要或边缘形状不一致".into());
        }
        Ok(())
    }

    /// 派生父页采用前还要核对层级、摘要和当前层尾页形状。
    pub fn validate_mip_against(
        &self,
        manifest: &SparseHeightManifest,
        reference: &SparseHeightMipTileRef,
    ) -> Result<(), String> {
        if self.scene_id != manifest.scene_id || self.terrain_id != manifest.terrain_id
            || self.mip_level != reference.level
            || self.tile.key != reference.key
            || self.sha256 != reference.sha256
            || manifest.mip_tile_ref(reference.level, reference.key) != Some(reference)
            || manifest.spec.mip_tile_shape(reference.level, reference.key) != Some(self.tile.shape)
        {
            return Err("高度 Mip 页与当前清单场景、层级、摘要或边缘形状不一致".into());
        }
        Ok(())
    }
}

fn invalid_data(message: impl Into<String>) -> Error {
    Error::new(ErrorKind::InvalidData, message.into()) // Bevy 将其转成资产加载失败事件。
}

impl SparseHeightManifestAsset {
    /// 先核对主地形或独立地形的清单路径，再由加载器读取文件并匹配相同身份。
    pub fn parse_path(path: &Path) -> Result<(SceneId, Option<TerrainId>), Error> {
        let (scene_id, terrain_id, suffix) = parse_source_asset_path(path)?;
        if !super::valid_manifest_suffix(&suffix) {
            return Err(invalid_data("稀疏高度清单资产路径无效"));
        }
        Ok((scene_id, terrain_id))
    }
}

/// 只接受旧主地形或明确的独立对象目录；不允许自由相对路径绕过地形身份。
fn parse_source_asset_path(path: &Path) -> Result<(SceneId, Option<crate::TerrainId>, String), Error> {
    let portable = path.to_string_lossy().replace('\\', "/");
    let parts = portable.split('/').collect::<Vec<_>>();
    if parts.len() < 4 || parts[0] != "scenes" { return Err(invalid_data("高度源路径无效")); }
    let scene_id = SceneId::parse(parts[1]).map_err(invalid_data)?;
    let (terrain_id, offset) = match parts[2] {
        "terrain" => (None, 3),
        "terrains" if parts.len() >= 5 => (Some(crate::TerrainId::parse(parts[3]).map_err(invalid_data)?), 4),
        _ => return Err(invalid_data("高度源目录无效")),
    };
    Ok((scene_id, terrain_id, parts[offset..].join("/")))
}

impl SparseHeightTileAsset {
    /// 在分配和读取之前沿用页格式的固定长度上限。
    pub const MAX_FILE_BYTES: usize = maximum_tile_file_bytes();

    /// 块文件名只能由受检块坐标与 64 位小写哈希生成。
    pub fn parse_path(path: &Path) -> Result<(SceneId, Option<TerrainId>, u8, SparseHeightTileKey, String), Error> {
        let (scene_id, terrain_id, suffix) = parse_source_asset_path(path)?;
        let parts = suffix.split('/').collect::<Vec<_>>();
        let (mip_level, file_name) = match parts.as_slice() {
            ["height_tiles", file_name] => (0_u8, *file_name),
            ["height_mips", level, file_name]
                if level.len() == 2
                    && level.bytes().all(|byte| byte.is_ascii_digit())
                    && level
                        .parse::<u8>()
                        .is_ok_and(|level| (1..=SPARSE_HEIGHT_MAX_MIP_LEVEL).contains(&level)) =>
            {
                (level.parse::<u8>().expect("守卫已验证层级"), *file_name)
            }
            _ => return Err(invalid_data("稀疏高度块资产路径无效")),
        };
        let stem = file_name
            .strip_suffix(".r16tile")
            .ok_or_else(|| invalid_data("高度块扩展名无效"))?;
        let fields = stem.split('_').collect::<Vec<_>>();
        if fields.len() != 3 || !valid_sha256(fields[2]) {
            return Err(invalid_data("高度块文件名缺少受检 SHA-256"));
        }
        let x = fields[0]
            .parse::<u32>()
            .map_err(|_| invalid_data("高度块 X 坐标无效"))?;
        let z = fields[1]
            .parse::<u32>()
            .map_err(|_| invalid_data("高度块 Z 坐标无效"))?;
        if x >= 256 || z >= 256 || fields[0] != format!("{x:04}") || fields[1] != format!("{z:04}") {
            return Err(invalid_data("高度块文件名坐标超出版本一场景预算"));
        }
        Ok((
            scene_id,
            terrain_id,
            mip_level,
            SparseHeightTileKey { x, z },
            fields[2].to_owned(),
        ))
    }
}

#[cfg(test)] // 路径解析和清单绑定无需启动图形 App 即可验证。
mod tests {
    use super::*;
    use crate::SparseHeightSpec;

    #[test]
    fn loader_paths_require_safe_scene_identity_and_canonical_tile_name() {
        let (map, terrain) = SparseHeightManifestAsset::parse_path(Path::new(
            "scenes/MAP-safe/terrain/height_tiles.scene_height_manifest.json",
        ))
        .unwrap();
        assert_eq!(map.as_str(), "MAP-safe");
        assert!(terrain.is_none());
        assert!(
            SparseHeightManifestAsset::parse_path(Path::new(
                "scenes/../terrain/height_tiles.scene_height_manifest.json"
            ))
            .is_err()
        );
        let digest = "a".repeat(64);
        let path = format!("scenes/MAP-safe/terrain/height_tiles/0001_0255_{digest}.r16tile");
        let (map, terrain, level, key, hash) = SparseHeightTileAsset::parse_path(Path::new(&path)).unwrap();
        assert_eq!(map.as_str(), "MAP-safe");
        assert!(terrain.is_none());
        assert_eq!(level, 0);
        assert_eq!(key, SparseHeightTileKey { x: 1, z: 255 });
        assert_eq!(hash, digest);
        let mip_path = format!("scenes/MAP-safe/terrain/height_mips/08/0000_0000_{digest}.r16tile");
        let (_, _, level, key, _) = SparseHeightTileAsset::parse_path(Path::new(&mip_path)).unwrap();
        assert_eq!(level, 8);
        let terrain_path = mip_path.replace("/terrain/", "/terrains/tile-a/");
        let (_, terrain, _, _, _) = SparseHeightTileAsset::parse_path(Path::new(&terrain_path)).unwrap();
        assert_eq!(terrain.unwrap().as_str(), "tile-a");
        assert_eq!(key, SparseHeightTileKey { x: 0, z: 0 });
        assert!(SparseHeightTileAsset::parse_path(Path::new(&mip_path.replace("/08/", "/09/"))).is_err());
        assert!(SparseHeightTileAsset::parse_path(Path::new(&path.replace("0255", "0256"))).is_err());
        assert!(SparseHeightTileAsset::parse_path(Path::new(&path.replace(&digest, &"A".repeat(64)))).is_err());
    }

    #[test]
    fn tile_asset_must_match_current_manifest_and_edge_shape() {
        let scene_id = SceneId::parse("MAP-safe").unwrap();
        let spec =
            SparseHeightSpec::new([-32.0, -32.0], [32.0, 32.0], 0.125, -80.0, 160.0).unwrap();
        let key = SparseHeightTileKey { x: 1, z: 1 }; // 512 格场景的尾块应包含末端格点。
        let tile = SparseHeightTile::blank(&spec, key).unwrap();
        let reference = SparseHeightTileRef {
            key,
            sha256: tile.sha256(),
        };
        let manifest = SparseHeightManifest {
            terrain_id: None,
            schema_version: super::super::SPARSE_HEIGHT_SCHEMA_VERSION,
            scene_id: scene_id.clone(),
            spec,
            height_bounds: None,
            tiles: vec![reference.clone()],
            mip_tiles: Vec::new(),
        };
        let asset = SparseHeightTileAsset {
            terrain_id: None,
            scene_id,
            mip_level: 0,
            sha256: reference.sha256.clone(),
            tile: Arc::new(tile.clone()),
        };
        assert!(asset.validate_against(&manifest, &reference).is_ok());
        let mut wrong = asset.clone();
        Arc::make_mut(&mut wrong.tile).shape = [256, 256]; // 文件本身可能有界，但不能冒充当前清单的场景尾块。
        assert!(wrong.validate_against(&manifest, &reference).is_err());
        let mut other_reference = reference.clone();
        other_reference.sha256 = "b".repeat(64); // 同块旧修订不等于当前清单采用版本。
        assert!(asset.validate_against(&manifest, &other_reference).is_err());
    }
}
