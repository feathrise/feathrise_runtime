//! 稀疏高度写端。增量派生祖先页并以同一事务最后发布清单，旧快照继续按内容地址读取。

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{File, OpenOptions};
use std::io::Read;
use std::path::Path;
use std::sync::Arc;

use feathrise_scene_data::SceneId;
use feathrise_scene_data::authoring_io::{
    bytes_hash, compare_content_hash, edit_json_bytes, file_hash, safe_content_path,
};
use feathrise_scene_data::sparse_height::*;

use crate::authoring_transaction::{PreparedWrite, commit_prepared_writes_checked, encode_json_bytes};

/// 文档和作者会话共用的稀疏高度发布入口。同步 IO 必须在后台任务中执行。
pub trait SparseHeightSave {
    /// 文档成功时返回 ()，作者会话返回本次写入前的脏块数量。
    type Saved;

    fn save_dirty(&mut self) -> Result<Self::Saved, String>;
}

impl SparseHeightSave for SparseHeightDocument {
    type Saved = ();

    fn save_dirty(&mut self) -> Result<(), String> {
        self.save_dirty_with(publish)
    }
}

impl SparseHeightSave for SparseTerrainAuthorSession {
    type Saved = usize;

    fn save_dirty(&mut self) -> Result<usize, String> {
        self.save_dirty_with(publish)
    }
}

fn publish(input: SparseHeightSaveInput<'_>) -> Result<(SparseHeightManifest, String, File), String> {
    let write_lock = acquire_scene_write_lock(input.asset_root, &input.manifest.scene_id)?;
    let manifest_path = safe_content_path(input.asset_root, input.source_path)?;
    compare_content_hash(input.disk_hash, &file_hash(&manifest_path)?)?;
    if let Some((path, expected)) = input.origin_guard {
        compare_content_hash(expected, &file_hash(path)?)?;
    }
    let mut next_manifest = (*input.manifest).clone(); // 清单规模仅与实际非平地块数相关。
    next_manifest.schema_version = SPARSE_HEIGHT_SCHEMA_VERSION;
    next_manifest.height_bounds = Some(input.height_bounds); // 与本次页版本共同发布，旧量程及原页哈希不改。
    let mut indexed = next_manifest
        .tiles
        .iter()
        .map(|reference| (reference.key, reference.clone()))
        .collect::<BTreeMap<_, _>>();
    let mut writes = Vec::new(); // 只登记脏块，编码会延迟到各自 stage 创建时。
    for key in input.dirty {
        let tile = input.loaded.get(key).ok_or("脏高度块已经从内存丢失")?;
        if tile.is_flat(&input.manifest.spec) {
            indexed.remove(key); // 文件旧版本可保留给持有旧清单的读者，当前清单已视为平地。
            continue;
        }
        let sha256 = tile.sha256(); // 峰值只额外分配当前最多约264KiB页，不保存整图编码副本。
        let path = safe_content_path(
            input.asset_root,
            &input.manifest.tile_asset_path(*key, &sha256),
        )?;
        match file_hash(&path)?.as_str() {
            "missing" => writes.push(PreparedWrite::deferred(path, move || {
                Ok(tile.encode_bytes())
            })),
            actual if actual == sha256 => {} // 同一不可变内容已经存在，可直接复用。
            _ => {
                return Err(format!(
                    "内容寻址高度块已存在但摘要不符：{}",
                    path.display()
                ));
            }
        }
        indexed.insert(*key, SparseHeightTileRef { key: *key, sha256 });
    }
    next_manifest.tiles = indexed.values().cloned().collect(); // BTreeMap 确保稳定严格升序，并保留索引供父页派生读取。
    let mut indexed_mips = next_manifest
        .mip_tiles
        .iter()
        .map(|reference| ((reference.level, reference.key), reference.clone()))
        .collect::<BTreeMap<_, _>>(); // 父页也以稳定 `(level, key)` 身份更新。
    let mut derived = BTreeMap::<(u8, SparseHeightTileKey), Arc<SparseHeightTile>>::new();
    let mut source_cache =
        BTreeMap::<(u8, SparseHeightTileKey), Option<Arc<SparseHeightTile>>>::new();
    let mut dirty_children = (*input.dirty).clone(); // 每个脏作者页每层只传播到一个祖先。
    for level in 1..=next_manifest.spec.max_mip_level() {
        let parents = dirty_children
            .iter()
            .map(|key| SparseHeightTileKey {
                x: key.x / 2,
                z: key.z / 2,
            })
            .collect::<BTreeSet<_>>();
        for key in &parents {
            let tile = Arc::new(derive_mip_tile(
                input.asset_root,
                &next_manifest,
                &indexed,
                &indexed_mips,
                input.loaded,
                &derived,
                &mut source_cache,
                level,
                *key,
            )?); // 每个父页只从前一级受检页抽取全局偶数格点，不扫描更细整图。
            derived.insert((level, *key), Arc::clone(&tile)); // 下一层可直接复用本次新结果。
            source_cache.insert((level, *key), Some(Arc::clone(&tile))); // 同层相邻父页的共享边也复用同一快照。
            if tile.is_flat(&next_manifest.spec) {
                indexed_mips.remove(&(level, *key)); // 回平后父链继续传播隐式世界零高度。
                continue;
            }
            let sha256 = tile.sha256();
            let path = safe_content_path(
                input.asset_root,
                &next_manifest.mip_tile_asset_path(level, *key, &sha256),
            )?;
            match file_hash(&path)?.as_str() {
                "missing" => {
                    let frozen = Arc::clone(&tile);
                    writes.push(PreparedWrite::deferred(path, move || {
                        Ok(frozen.encode_bytes())
                    })); // 单页在自己的 stage 开始时编码，峰值仍受 257² 上限约束。
                }
                actual if actual == sha256 => {} // 同一派生内容已存在时直接复用不可变文件。
                _ => {
                    return Err(format!(
                        "内容寻址高度 Mip 页已存在但摘要不符：{}",
                        path.display()
                    ));
                }
            }
            indexed_mips.insert(
                (level, *key),
                SparseHeightMipTileRef {
                    level,
                    key: *key,
                    sha256,
                },
            );
        }
        dirty_children = parents; // 只把真正受影响的祖先继续传播到更粗层。
        derived.retain(|(cached_level, _), _| *cached_level == level); // 下一层只需要刚生成的直接子页。
        source_cache.retain(|(cached_level, _), _| *cached_level == level); // 释放更细只读页，避免保存峰值随层数叠加。
    }
    next_manifest.mip_tiles = indexed_mips.into_values().collect();
    next_manifest.validate()?;
    // 版本分支目标尚不存在。扩展取自本次实际加载的源，合并与校验使用同一份字节。
    let (source, expected) = input.origin_guard
        .map_or((&manifest_path, input.disk_hash), |(path, hash)| (path, hash.as_str()));
    let bytes = if expected == "missing" {
        encode_json_bytes(&manifest_path, &next_manifest)?
    } else {
        let original = std::fs::read(source)
            .map_err(|e| format!("读取高度清单{}失败：{e}", source.display()))?;
        compare_content_hash(expected, &bytes_hash(&original))?;
        edit_json_bytes(source, &original, &next_manifest)?
    };
    // 下一轮并发校验绑定真正提交的字节，包含保留下来的扩展。
    let next_hash = bytes_hash(&bytes);
    writes.push(PreparedWrite::new(manifest_path.clone(), bytes));
    commit_prepared_writes_checked(writes, |_, target| {
        if let Some((path, expected)) = input.origin_guard {
            compare_content_hash(expected, &file_hash(path)?)?;
        }
        compare_content_hash(input.disk_hash, &file_hash(&manifest_path)?)?;
        if target != manifest_path && file_hash(target)? != "missing" {
            return Err(format!(
                "高度块不可变路径已被其他写者占用：{}",
                target.display()
            ));
        }
        Ok(())
    })
    .map_err(|failure| failure.message().to_owned())?; // 版本变化或 IO 失败均回滚此前已发布候选。
    Ok((next_manifest, next_hash, write_lock))
}

/// 从当前会话、同次新父页或正式内容地址文件取得一个前一级页；缺席表示隐式平地。
#[allow(clippy::too_many_arguments)]
fn load_derivation_source(
    asset_root: &Path,
    manifest: &SparseHeightManifest,
    base_index: &BTreeMap<SparseHeightTileKey, SparseHeightTileRef>,
    mip_index: &BTreeMap<(u8, SparseHeightTileKey), SparseHeightMipTileRef>,
    loaded: &BTreeMap<SparseHeightTileKey, SparseHeightTile>,
    derived: &BTreeMap<(u8, SparseHeightTileKey), Arc<SparseHeightTile>>,
    cache: &mut BTreeMap<(u8, SparseHeightTileKey), Option<Arc<SparseHeightTile>>>,
    level: u8,
    key: SparseHeightTileKey,
) -> Result<Option<Arc<SparseHeightTile>>, String> {
    if let Some(cached) = cache.get(&(level, key)) {
        return Ok(cached.clone()); // 相邻父页共享的边界源只读一次。
    }
    let tile = if level == 0 {
        if let Some(tile) = loaded.get(&key) {
            Some(Arc::new(tile.clone())) // 脏块必须优先于仍在磁盘上的旧内容地址版本。
        } else if let Some(reference) = base_index.get(&key) {
            Some(Arc::new(read_content_addressed_page(
                asset_root,
                manifest,
                0,
                key,
                &reference.sha256,
            )?))
        } else {
            None // 缺席基础作者页严格解释为世界 Y=0。
        }
    } else if let Some(tile) = derived.get(&(level, key)) {
        Some(Arc::clone(tile)) // 同次保存已经生成的新父页优先于旧清单引用。
    } else if let Some(reference) = mip_index.get(&(level, key)) {
        Some(Arc::new(read_content_addressed_page(
            asset_root,
            manifest,
            level,
            key,
            &reference.sha256,
        )?))
    } else {
        None // 没有父页文件的区域完全为平地。
    };
    cache.insert((level, key), tile.clone());
    Ok(tile)
}

/// 由前一级页的全局偶数格点生成一个父页；共享边由同一所有者规则取得。
#[allow(clippy::too_many_arguments)]
fn derive_mip_tile(
    asset_root: &Path,
    manifest: &SparseHeightManifest,
    base_index: &BTreeMap<SparseHeightTileKey, SparseHeightTileRef>,
    mip_index: &BTreeMap<(u8, SparseHeightTileKey), SparseHeightMipTileRef>,
    loaded: &BTreeMap<SparseHeightTileKey, SparseHeightTile>,
    derived: &BTreeMap<(u8, SparseHeightTileKey), Arc<SparseHeightTile>>,
    cache: &mut BTreeMap<(u8, SparseHeightTileKey), Option<Arc<SparseHeightTile>>>,
    level: u8,
    key: SparseHeightTileKey,
) -> Result<SparseHeightTile, String> {
    let mut parent = SparseHeightTile::blank_at_level(&manifest.spec, level, key)?;
    let parent_start = [
        u64::from(key.x) * SPARSE_HEIGHT_TILE_CELLS,
        u64::from(key.z) * SPARSE_HEIGHT_TILE_CELLS,
    ];
    let child_level = level - 1; // 调用方只传一至最高层，因此减一安全。
    let child_cells = manifest
        .spec
        .mip_cells(child_level)
        .ok_or("派生高度父页的子层超出场景规格")?;
    let flat = manifest.spec.flat_height_code();
    for local_z in 0..parent.shape[1] {
        for local_x in 0..parent.shape[0] {
            let child_grid = [
                (parent_start[0] + u64::from(local_x))
                    .saturating_mul(2)
                    .min(child_cells[0]),
                (parent_start[1] + u64::from(local_z))
                    .saturating_mul(2)
                    .min(child_cells[1]),
            ]; // 最后一个不整除端点钳制到子层全图终点。
            let (child_key, child_local) = manifest
                .spec
                .mip_tile_for_grid_point(child_level, child_grid[0], child_grid[1])
                .ok_or("派生高度父页采样落在子层场景范围外")?;
            let value = load_derivation_source(
                asset_root,
                manifest,
                base_index,
                mip_index,
                loaded,
                derived,
                cache,
                child_level,
                child_key,
            )?
            .and_then(|tile| tile.get_height(&manifest.spec, child_local))
            .unwrap_or(flat);
            if value != flat {
                parent.set([local_x, local_z], value)?; // 平地默认值无需产生多余写操作。
            }
        }
    }
    Ok(parent)
}

/// 读取一个基础页或父页并同时验证哈希、头部、坐标和当前层尾页形状。
fn read_content_addressed_page(
    asset_root: &Path,
    manifest: &SparseHeightManifest,
    level: u8,
    key: SparseHeightTileKey,
    sha256: &str,
) -> Result<SparseHeightTile, String> {
    let relative = if level == 0 {
        manifest.tile_asset_path(key, sha256)
    } else {
        manifest.mip_tile_asset_path(level, key, sha256)
    };
    let path = safe_content_path(asset_root, &relative)?;
    let file =
        File::open(&path).map_err(|error| format!("读取高度页{}失败：{error}", path.display()))?;
    let mut bytes = Vec::new();
    file.take((maximum_tile_file_bytes() + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("读取高度页{}失败：{error}", path.display()))?;
    if bytes.len() > maximum_tile_file_bytes() || bytes_hash(&bytes) != sha256 {
        return Err(format!("高度页内容摘要无效：{}", path.display()));
    }
    SparseHeightTile::decode_bytes_at_level(&manifest.spec, level, key, &bytes)
}

/// 高度块专用锁不与建图已经持有的公共作者锁重入冲突。
fn acquire_scene_write_lock(asset_root: &Path, scene_id: &SceneId) -> Result<File, String> {
    let identity = format!("{}:{scene_id}", asset_root.display()); // 同资产根和场景 ID 共享一把锁。
    let path = std::env::temp_dir().join(format!(
        "bevy-sparse-height-{}.lock",
        bytes_hash(identity.as_bytes())
    ));
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .map_err(|error| format!("打开高度作者锁失败：{error}"))?;
    file.try_lock()
        .map_err(|error| format!("另一作者正在保存此场景高度，请稍后重试：{error}"))?;
    Ok(file) // 句柄在 save_dirty 事务完成后释放锁。
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod author_tests;
