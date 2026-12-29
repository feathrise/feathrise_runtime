//! 稀疏高度作者文档。只驻留需要的块，跨文件发布由作者保存库执行。
//!
//! 所有文件 IO 都是同步函数，调用方必须把创建、载入和保存放进有界后台 IO 任务。

use std::collections::{BTreeMap, BTreeSet}; // 实际加载/修改过的块才进入内存集合。
use std::fs::File;
use std::io::Read; // 单块读取使用 take 防止损坏文件造成无界内存分配。
use std::path::{Path, PathBuf}; // 作者根路径与固定资产相对路径。
use std::sync::Arc; // 未保存实时覆盖与GPU/碰撞任务共享不可变块快照。

use super::spec::{SparseHeightSpec, SparseHeightTileKey}; // 全局格点和世界坐标换算。
use super::tile::{SparseHeightManifest, SparseHeightTile, maximum_tile_file_bytes};
use super::sparse_height_manifest_asset_path;
use crate::SceneId;
use crate::authoring_io::{bytes_hash, compare_content_hash, file_hash, safe_content_path};

/// 可在 F12 后台任务或未来独立编辑器中使用的局部高度作者会话。
pub struct SparseHeightDocument {
    asset_root: PathBuf, // canonical assets 根，所有块路径仍经 safe_content_path 校验。
    source_path: String,
    origin_guard: Option<(PathBuf, String)>, // 分支版本保存仍核对原源，不能掩盖并发作者冲突。
    manifest: SparseHeightManifest, // 上次成功发布或加载的唯一权威版本。
    disk_hash: String,   // 保存前比较磁盘原版本，拒绝覆盖另一作者的新清单。
    loaded: BTreeMap<SparseHeightTileKey, SparseHeightTile>, // 只保留调用方按需加载/编辑的块。
    dirty: BTreeSet<SparseHeightTileKey>, // 保存只重写受编辑影响的局部块。
    manifest_dirty: bool, // 新建空白场景必须写出清单，虽然没有任何块文件。
    height_bounds: [f32; 2], // 后台写入时保守扩界；主帧查询不扫描loaded或全图页索引。
}

/// 只在后台保存期间借用驻留页和脏集合，写端不持有可变会话，也不另复制全图。
#[doc(hidden)]
pub struct SparseHeightSaveInput<'a> {
    pub asset_root: &'a Path,
    pub source_path: &'a str,
    pub origin_guard: Option<&'a (PathBuf, String)>,
    pub manifest: &'a SparseHeightManifest,
    pub disk_hash: &'a str,
    pub loaded: &'a BTreeMap<SparseHeightTileKey, SparseHeightTile>,
    pub dirty: &'a BTreeSet<SparseHeightTileKey>,
    pub height_bounds: [f32; 2],
}

/// 返回成功发布的索引、摘要和仍持有的写锁，内存状态确认后才释放锁。
#[doc(hidden)]
pub type SparseHeightWriter =
    fn(SparseHeightSaveInput<'_>) -> Result<(SparseHeightManifest, String, File), String>;

const MAX_MANIFEST_BYTES: u64 = 32 * 1024 * 1024; // 最多 65536 个作者块清单也不得造成无界读取。

impl SparseHeightDocument {
    /// 新建空白场景只建立清单元数据；调用 save_dirty 才写盘。
    pub fn create_empty(
        asset_root: &Path,      // 已存在的 assets 根目录。
        scene_id: SceneId,          // 新图安全目录 ID。
        spec: SparseHeightSpec, // 可接受最大 8192m 与最细 0.125m 的规格。
    ) -> Result<Self, String> {
        Self::create_for_terrain(asset_root, scene_id, None, spec)
    }

    /// 新对象与旧图共用同一持久化算法，只改变受检地形命名空间。
    pub fn create_for_terrain(asset_root: &Path, scene_id: SceneId, terrain_id: Option<crate::TerrainId>, spec: SparseHeightSpec) -> Result<Self, String> {
        let root = canonical_asset_root(asset_root)?;
        let mut manifest = SparseHeightManifest::empty(scene_id, spec)?;
        manifest.terrain_id = terrain_id;
        manifest.validate()?;
        let manifest_path =
            safe_content_path(&root, &manifest.asset_path())?; // 创建前仅检验目标路径，不创建与全图面积相关的文件。
        if file_hash(&manifest_path)? != "missing" {
            return Err(format!("稀疏地形清单已经存在：{}", manifest_path.display()));
        }
        Ok(Self {
            asset_root: root,            // 后续加载和保存不接受其他目录拼写。
            source_path: manifest.asset_path(),
            origin_guard: None,
            manifest,                    // 空 tiles 即整图世界 Y=0 平地。
            disk_hash: "missing".into(), // 首次保存只允许目标仍不存在。
            loaded: BTreeMap::new(),     // 不为 65537² 格点预分配内存。
            dirty: BTreeSet::new(),      // 空白场景没有块文件。
            manifest_dirty: true,        // 即使没有笔划也必须写清单。
            height_bounds: [0.0; 2],
        })
    }

    /// 载入清单而不载入任何高度块；此函数只在后台 IO 任务调用。
    pub fn load(asset_root: &Path, scene_id: &SceneId) -> Result<Self, String> {
        Self::load_for_terrain(asset_root, scene_id, None)
    }

    pub fn load_for_terrain(asset_root: &Path, scene_id: &SceneId, terrain_id: Option<&crate::TerrainId>) -> Result<Self, String> {
        let source_path = terrain_id.map_or_else(|| sparse_height_manifest_asset_path(scene_id),
            |id| format!("scenes/{scene_id}/terrains/{}/height_tiles.scene_height_manifest.json", id.as_str()));
        Self::load_source(asset_root, scene_id, terrain_id, &source_path)
    }

    /// 版本清单与基础清单使用相同的对象身份和页格式，不把版本目录变成新的块命名空间。
    pub fn load_source(asset_root: &Path, scene_id: &SceneId, terrain_id: Option<&crate::TerrainId>, source_path: &str) -> Result<Self, String> {
        SceneId::parse(scene_id.as_str())?;
        if super::sparse_height_manifest_terrain_id(scene_id, source_path)?.as_ref() != terrain_id { return Err("高度版本路径与地形身份不一致".into()); }
        let root = canonical_asset_root(asset_root)?;
        let path = safe_content_path(&root, &source_path)?;
        let file = File::open(&path)
            .map_err(|error| format!("读取高度清单{}失败：{error}", path.display()))?;
        let mut bytes = Vec::new();
        file.take(MAX_MANIFEST_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| format!("读取高度清单{}失败：{error}", path.display()))?;
        if bytes.len() as u64 > MAX_MANIFEST_BYTES {
            return Err("高度清单超过 32 MiB 读取预算".into());
        }
        let json = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes); // 与其他作者 JSON 一样接受 UTF-8 BOM。
        let manifest: SparseHeightManifest = serde_json::from_slice(json)
            .map_err(|error| format!("解析高度清单{}失败：{error}", path.display()))?;
        manifest.validate()?;
        if &manifest.scene_id != scene_id || manifest.terrain_id.as_ref() != terrain_id {
            return Err("稀疏高度清单场景 ID 与当前目录不一致".into());
        }
        let height_bounds = manifest.height_bounds();
        Ok(Self {
            asset_root: root,              // 块加载继续限定在同一个 assets 根。
            source_path: source_path.to_owned(),
            origin_guard: None,
            manifest,                      // 块引用来自已校验清单。
            disk_hash: bytes_hash(&bytes), // 解析与版本哈希来自同一次读取，不存在版本错配窗口。
            loaded: BTreeMap::new(),       // 编辑器打开大场景也不立即读全图块。
            dirty: BTreeSet::new(),        // 刚载入的块全部未修改。
            manifest_dirty: false,         // 未修改会话不得重新写盘。
            height_bounds,
        })
    }

    /// 当前唯一权威清单；GPU 高度页与碰撞可按索引请求局部块。
    pub fn manifest(&self) -> &SparseHeightManifest {
        &self.manifest
    }

    pub fn height_bounds(&self) -> [f32; 2] {
        self.height_bounds
    }

    /// 分支只写新的不可变清单；场景清单采用其路径才生效，撤销可立即恢复旧路径。
    pub fn fork_to(&mut self, path: &str) -> Result<(), String> {
        if super::sparse_height_manifest_terrain_id(&self.manifest.scene_id, path)? != self.manifest.terrain_id { return Err("高度分支不能跨场景或跨地形".into()); }
        let destination = safe_content_path(&self.asset_root, path)?;
        if file_hash(&destination)? != "missing" { return Err("高度分支版本已存在，未覆盖旧文件".into()); }
        self.verify_source_version()?;
        self.origin_guard = Some((safe_content_path(&self.asset_root, &self.source_path)?, self.disk_hash.clone()));
        self.source_path = path.to_owned(); self.disk_hash = "missing".into(); self.manifest_dirty = true;
        Ok(())
    }

    /// 当前驻留块数供后台缓存实施明确预算。
    pub fn loaded_tile_count(&self) -> usize {
        self.loaded.len()
    }

    /// 当前保存待提交块数供编辑器显示和后台队列限流。
    pub fn dirty_tile_count(&self) -> usize {
        self.dirty.len()
    }

    /// 当前已驻留但没有未保存修改的块数，供上层作者会话实施固定内存预算。
    pub fn clean_loaded_tile_count(&self) -> usize {
        self.loaded
            .keys()
            .filter(|key| !self.dirty.contains(key))
            .count() // 只扫描实际驻留块，不与整图块坐标数量相关。
    }

    /// 判断一个真实作者块是否已经驻留；隐式平地仍不算缓存占用。
    pub fn is_tile_loaded(&self, key: SparseHeightTileKey) -> bool {
        self.loaded.contains_key(&key) // O(log n) 查询只用于后台 IO 任务内的有界 LRU。
    }

    /// 按清单读取单个实际非平地块；缺席块仍是隐式平地且不分配。
    pub fn load_tile(&mut self, key: SparseHeightTileKey) -> Result<(), String> {
        if self.manifest.spec.tile_shape(key).is_none() {
            return Err("请求的高度块超出场景范围".into());
        }
        if self.loaded.contains_key(&key) {
            return Ok(()); // 已编辑的块不能被磁盘旧版本覆写。
        }
        let Some(reference) = self.manifest.tile_ref(key) else {
            return Ok(()); // 清单未列出的平地块不读取文件。
        };
        let path = safe_content_path(
            &self.asset_root,
            &self.manifest.tile_asset_path(key, &reference.sha256),
        )?;
        let file = File::open(&path)
            .map_err(|error| format!("读取高度块{}失败：{error}", path.display()))?;
        let mut bytes = Vec::new();
        file.take((maximum_tile_file_bytes() + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(|error| format!("读取高度块{}失败：{error}", path.display()))?; // 坏资产也只能短暂分配一块上限。
        if bytes.len() > maximum_tile_file_bytes()
            || crate::authoring_io::bytes_hash(&bytes) != reference.sha256
        {
            return Err(format!("高度块内容摘要无效：{}", path.display()));
        }
        let tile = SparseHeightTile::decode_bytes(&self.manifest.spec, key, &bytes)?;
        self.include_height_bounds(tile.height_bounds(&self.manifest.spec));
        self.loaded.insert(key, tile); // 校验完整后才使当前会话可查询这块。
        Ok(())
    }

    /// 干净块可卸载；脏块必须先保存或撤销，不能在内存预算淘汰时丢失笔划。
    pub fn unload_clean_tile(&mut self, key: SparseHeightTileKey) -> bool {
        !self.dirty.contains(&key) && self.loaded.remove(&key).is_some()
    }

    /// 为实时场景覆盖冻结一个已知局部块；隐式平地返回同形状的显式空白快照。
    pub fn tile_snapshot(&self, key: SparseHeightTileKey) -> Result<Arc<SparseHeightTile>, String> {
        if self.manifest.spec.tile_shape(key).is_none() {
            return Err("请求的高度块超出场景范围".into());
        }
        if let Some(tile) = self.loaded.get(&key) {
            return Ok(Arc::new(tile.clone())); // 单页上限约264KiB，冻结发生在有界计算任务。
        }
        if self.manifest.tile_ref(key).is_some() {
            return Err("真实非平地块尚未加载，不能发布未知实时覆盖".into());
        }
        Ok(Arc::new(SparseHeightTile::blank(&self.manifest.spec, key)?)) // 撤销到平地时显式块必须遮蔽场景仍持有的旧磁盘页。
    }

    /// 已驻留块返回高度码；清单中未加载的非平地块返回 None，不能伪装成平地。
    pub fn sample_grid_encoded(&self, x: u64, z: u64) -> Result<Option<u32>, String> {
        let (key, local) = self
            .manifest
            .spec
            .tile_for_grid_point(x, z)
            .ok_or("格点超出稀疏地形边界")?;
        if let Some(tile) = self.loaded.get(&key) {
            return Ok(tile.get_height(&self.manifest.spec, local)); // 旧页解码和格点归属都绑定该源规格。
        }
        if self.manifest.tile_ref(key).is_some() {
            Ok(None) // 异步加载尚未完成，调用方使用旧有效页或明确等待。
        } else {
            Ok(Some(self.manifest.spec.flat_height_code())) // 空白块不需要文件或驻留数组。
        }
    }

    /// 按全图格点取得世界米制高度，隐式平地精确返回 Y=0。
    pub fn sample_grid(&self, x: u64, z: u64) -> Result<Option<f32>, String> {
        Ok(self
            .sample_grid_encoded(x, z)?
            .map(|value| self.manifest.spec.decode_height(value)))
    }

    /// 按正式 `NW-NE-SW / SE-NE-SW` 两三角剖分采样世界 X/Z；缺少真实块时返回 None。
    pub fn sample_world_height(&self, world_x: f64, world_z: f64) -> Result<Option<f32>, String> {
        let spec = &self.manifest.spec;
        let world = [world_x, world_z];
        let mut low = [0_u64; 2];
        let mut high = [0_u64; 2];
        let mut fraction = [0.0_f64; 2];
        for axis in 0..2 {
            if !world[axis].is_finite()
                || world[axis] < f64::from(spec.world_min[axis])
                || world[axis] > f64::from(spec.world_max[axis])
            {
                return Err("世界采样坐标超出稀疏地形范围".into());
            }
            let grid = ((world[axis] - f64::from(spec.world_min[axis]))
                / spec.actual_spacing_meters[axis])
                .clamp(0.0, spec.cells[axis] as f64);
            low[axis] = grid.floor() as u64;
            high[axis] = (low[axis] + 1).min(spec.cells[axis]);
            fraction[axis] = grid - low[axis] as f64;
        }
        let Some(a) = self.sample_grid(low[0], low[1])? else {
            return Ok(None);
        };
        let Some(b) = self.sample_grid(high[0], low[1])? else {
            return Ok(None);
        };
        let Some(c) = self.sample_grid(low[0], high[1])? else {
            return Ok(None);
        };
        let Some(d) = self.sample_grid(high[0], high[1])? else {
            return Ok(None);
        };
        let x = fraction[0]; // 当前单元内从西到东的归一化位置。
        let z = fraction[1]; // 当前单元内从北到南的归一化位置。
        let height = if x + z <= 1.0 {
            f64::from(a) + x * (f64::from(b) - f64::from(a)) + z * (f64::from(c) - f64::from(a))
            // 西北三角使用 NW 原点及指向 NE、SW 的两条边。
        } else {
            f64::from(d) + (1.0 - z) * (f64::from(b) - f64::from(d))
                + (1.0 - x) * (f64::from(c) - f64::from(d))
            // 东南三角从 SE 反向插值到 NE、SW，共享同一对角线。
        };
        Ok(Some(height as f32)) // 与碰撞网格和旧正式高度场保持完全相同的片面语义。
    }

    /// 作者米制笔划只修改目标格点所在块；跨块笔划由上层命令聚合成一次事务。
    pub fn set_grid_height(&mut self, x: u64, z: u64, meters: f32) -> Result<(), String> {
        let code = self.manifest.spec.encode_height(meters)?;
        self.set_grid_encoded(x, z, code)
    }

    /// 低级编辑接口便于撤销差分和按原码无损恢复。
    pub fn set_grid_encoded(&mut self, x: u64, z: u64, code: u32) -> Result<(), String> {
        if !super::tile::valid_height_code(code) {
            return Err("作者高度位模式必须有限且使用规范零值".into());
        }
        let (key, local) = self
            .manifest
            .spec
            .tile_for_grid_point(x, z)
            .ok_or("编辑格点超出稀疏地形边界")?;
        if !self.loaded.contains_key(&key) {
            if self.manifest.tile_ref(key).is_some() {
                return Err("非平地块尚未加载，不能把未知作者高度当作零平地覆盖".into());
            }
            if code == self.manifest.spec.flat_height_code() {
                return Ok(()); // 对隐式平地写零既不分配内存也不产生脏文件。
            }
            self.loaded
                .insert(key, SparseHeightTile::blank(&self.manifest.spec, key)?);
        }
        let tile = self
            .loaded
            .get_mut(&key)
            .expect("块已加载或已由当前笔划创建");
        if tile.get(local) != Some(code) {
            tile.set(local, code)?;
            self.dirty.insert(key); // 后续高度页/碰撞可从这份精确脏块集合派生。
            self.include_height_bounds([f32::from_bits(code); 2]);
        }
        Ok(())
    }

    /// 后台局部候选先验证全部起点，再复制触及页；原文档始终不修改。
    pub(super) fn prepare_edit_tiles(
        &self,
        changes: &[super::SparseTerrainHeightChange],
        redo: bool,
    ) -> Result<Vec<SparseHeightTile>, String> {
        self.prepare_edit_tiles_with_limit(changes, redo, super::author::MAX_SPARSE_PREPARED_EDIT_TILES)
    }

    /// 整笔历史受调用方的历史字节预算约束，不能误用单次建筑平台的36页门截断长笔划。
    pub(super) fn prepare_history_edit_tiles(
        &self,
        changes: &[super::SparseTerrainHeightChange],
        redo: bool,
    ) -> Result<Vec<SparseHeightTile>, String> {
        self.prepare_edit_tiles_with_limit(changes, redo, usize::MAX)
    }

    fn prepare_edit_tiles_with_limit(
        &self,
        changes: &[super::SparseTerrainHeightChange],
        redo: bool,
        page_limit: usize,
    ) -> Result<Vec<SparseHeightTile>, String> {
        let mut tiles = BTreeMap::new();
        let mut points = BTreeSet::new();
        for change in changes {
            if !super::tile::valid_height_code(change.before) || !super::tile::valid_height_code(change.after) {
                return Err("稀疏局部候选包含非有限高度或非规范零值".into());
            }
            if !points.insert((change.x, change.z)) {
                return Err("稀疏局部候选包含重复格点".into());
            }
            let expected = if redo { change.before } else { change.after };
            if self.sample_grid_encoded(change.x, change.z)? != Some(expected) {
                return Err("稀疏局部候选的作者起点不一致".into());
            }
            let (key, _) = self
                .manifest
                .spec
                .tile_for_grid_point(change.x, change.z)
                .ok_or("局部候选格点越界")?;
            tiles.entry(key).or_insert_with(|| None);
            if tiles.len() > page_limit {
                return Err("局部候选超过36个作者页预算".into());
            }
        }
        for (key, value) in &mut tiles {
            *value = Some(match self.loaded.get(key) {
                Some(tile) => tile.clone(),
                None => SparseHeightTile::blank(&self.manifest.spec, *key)?,
            }); // 只复制已验证的有限局部页，不克隆清单或其他脏页。
        }
        for change in changes {
            let (key, local) = self
                .manifest
                .spec
                .tile_for_grid_point(change.x, change.z)
                .unwrap();
            tiles
                .get_mut(&key)
                .unwrap()
                .as_mut()
                .unwrap()
                .set(local, if redo { change.after } else { change.before })?;
        }
        Ok(tiles.into_values().map(Option::unwrap).collect())
    }

    /// 仅在IO阶段比较清单基线，拒绝把旧作者会话用于外部已经换代的磁盘版本。
    pub(super) fn verify_source_version(&self) -> Result<(), String> {
        let path = safe_content_path(
            &self.asset_root,
            &self.source_path,
        )?;
        compare_content_hash(&self.disk_hash, &file_hash(&path)?)
    }

    /// 候选来自同代受检输出；局部平台至多36页，完整历史的交换由调用方放入CPU后台槽。
    pub(super) fn install_edit_tiles(
        &mut self,
        tiles: Vec<SparseHeightTile>,
    ) -> Vec<(SparseHeightTileKey, Option<SparseHeightTile>, bool)> {
        tiles
            .into_iter()
            .map(|tile| {
                let key = tile.key;
                self.include_height_bounds(tile.height_bounds(&self.manifest.spec));
                let was_dirty = self.dirty.contains(&key);
                let previous = self.loaded.insert(key, tile);
                self.dirty.insert(key);
                (key, previous, was_dirty)
            })
            .collect()
    }

    pub(super) fn rollback_edit_tiles(
        &mut self,
        previous: Vec<(SparseHeightTileKey, Option<SparseHeightTile>, bool)>,
    ) {
        for (key, tile, was_dirty) in previous {
            if let Some(tile) = tile {
                self.loaded.insert(key, tile);
            } else {
                self.loaded.remove(&key);
            }
            if was_dirty {
                self.dirty.insert(key);
            } else {
                self.dirty.remove(&key);
            }
        }
    }

    fn include_height_bounds(&mut self, bounds: [f32; 2]) {
        self.height_bounds[0] = self.height_bounds[0].min(bounds[0]).min(0.0);
        self.height_bounds[1] = self.height_bounds[1].max(bounds[1]).max(0.0);
    }

    /// 由保存库提供唯一写端。失败保留原索引、脏块和并发基线，允许重试。
    #[doc(hidden)]
    pub fn save_dirty_with(&mut self, publish: SparseHeightWriter) -> Result<(), String> {
        if !self.manifest_dirty && self.dirty.is_empty() {
            return Ok(()); // 不触发无意义 IO 或热更新。
        }
        let (next_manifest, next_hash, _write_lock) = publish(SparseHeightSaveInput {
            asset_root: &self.asset_root,
            source_path: &self.source_path,
            origin_guard: self.origin_guard.as_ref(),
            manifest: &self.manifest,
            disk_hash: &self.disk_hash,
            loaded: &self.loaded,
            dirty: &self.dirty,
            height_bounds: self.height_bounds,
        })?;
        self.manifest = next_manifest; // 只有完整事务成功才能更新当前会话权威索引。
        self.disk_hash = next_hash; // 下一笔保存以这次完成清单为并发基线。
        self.dirty.clear(); // 磁盘与内存已采用同一修订。
        self.manifest_dirty = false; // 空图初始清单已存在。
        self.origin_guard = None;
        Ok(())
    }
}

fn canonical_asset_root(asset_root: &Path) -> Result<PathBuf, String> {
    asset_root
        .canonicalize()
        .map_err(|error| format!("资产根不可用：{error}")) // 共享作者路径校验需要真实根路径。
}
