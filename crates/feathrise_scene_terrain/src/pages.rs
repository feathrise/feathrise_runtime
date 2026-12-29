//! 共享的 Clipmap 页规划和整组编码，主场景和驻留子场景使用同一个任务入口。
use bevy::prelude::{Entity, UVec2};
use feathrise_scene_content::{
    CompiledDisplayLodPlan, DISPLAY_LOD_RESIDENCY_GUARD_CELLS, SparseCraterTiles,
    SparseHeightLiveOverride, SparseHeightLiveSnapshot, SparseHeightManifest,
    SparseHeightSessionCrater, SparseHeightSpec, SparseHeightTile, SparseHeightTileKey,
    sample_crater_height,
};
use feathrise_scene_model::pages::{
    BuiltPageSet, CLIPMAP_TILE_CELLS, ClipmapHeightPageError, GroundPageBytes, HeightPageJobs,
    PAGE_POINTS, PageDemand, PageDependency, PageSetIdentity, ResidentPageKey,
};
use std::{collections::{BTreeMap, BTreeSet}, sync::Arc};

mod display;
pub use display::{compile_view_plan, view_choice};
#[cfg(test)]
mod refresh_tests;

pub const HEIGHT_PAGE_JOBS: HeightPageJobs = HeightPageJobs {
    authored: display::authored_plan,
    refresh: display::refresh,
    needs_pages,
    plan: desired_identity,
    build: build_page_set_with_live,
};

pub const MAX_PAGE_UPLOAD_BYTES: usize = 8 * 1024 * 1024; // 设计预算：一次采用的高度数组加页表不超过八 MiB。

/// 构造 RGBA32_UINT 页表的一个驻留项，调用方写入 tile 对应的 texel。
pub fn encode_page_table_entry(
    layer: u32,
    min_height: f32,
    max_height: f32,
) -> Result<[u32; 4], ClipmapHeightPageError> {
    if layer == u32::MAX {
        return Err(ClipmapHeightPageError::InvalidLayerIndex); // 零哨兵要求 layer+1 不溢出。
    }
    let height_span = max_height - min_height; // 两个有限端点相减仍可能因极端输入溢出。
    if !min_height.is_finite()
        || !max_height.is_finite()
        || max_height < min_height
        || !height_span.is_finite()
    {
        return Err(ClipmapHeightPageError::InvalidHeightRange); // 不允许把非有限浮点位写进页表。
    }
    Ok([layer + 1, min_height.to_bits(), height_span.to_bits(), 0]) // x 为驻留层加一；y/z 按位保存解码范围。
}

/// 查询一个层级页在当前清单中的正式内容地址；缺席表示整页为隐式平地。
pub fn manifest_page_hash(manifest: &SparseHeightManifest, page: ResidentPageKey) -> Option<&str> {
    if page.level == 0 {
        manifest
            .tile_ref(page.key)
            .map(|entry| entry.sha256.as_str())
    } else {
        manifest
            .mip_tile_ref(page.level, page.key)
            .map(|entry| entry.sha256.as_str())
    }
}

/// 同一份来源和计划下，焦点跨过任一 Mip 的实际页边才重建依赖。
/// 边界计算失败须回到原规划器报错，不能把两个错误当作相同窗口。
fn needs_pages(
    spec: &SparseHeightSpec,
    plan: &CompiledDisplayLodPlan,
    old: PageDemand,
    next: PageDemand,
) -> bool {
    if old.display_revision != next.display_revision || old.manifest_revision != next.manifest_revision
        || old.live_revision != next.live_revision
        || old.crater_revision != next.crater_revision
    {
        return true;
    }
    old.focus != next.focus && plan.sample_ranges.iter().any(|range| {
        let bounds = |focus| level_window_bounds(spec, focus, range.mip_level, range.half_cells);
        !matches!((bounds(old.focus), bounds(next.focus)), (Ok(old), Ok(next)) if old == next)
    })
}

/// 当前采样Mip按真实可见环带和固定64格保护带选择矩形页窗口。
fn level_window_bounds(
    spec: &SparseHeightSpec,
    focus: [u64; 2],
    level: u8,
    visible_half_cells: [u64; 2], // 编译计划导出的当前Mip两轴可见半径。
) -> Result<([u32; 2], [u32; 2]), String> {
    let cells = spec.mip_cells(level).ok_or("Clipmap 请求了无效高度层级")?;
    let counts = spec
        .mip_tile_counts(level)
        .ok_or("Clipmap 高度层级缺少页数量")?;
    let scale = 1_u64 << level;
    let center = [focus[0] / scale, focus[1] / scale];
    let radius = [
        visible_half_cells[0]
            .checked_add(DISPLAY_LOD_RESIDENCY_GUARD_CELLS)
            .ok_or("Clipmap显示LOD X驻留范围溢出")?,
        visible_half_cells[1]
            .checked_add(DISPLAY_LOD_RESIDENCY_GUARD_CELLS)
            .ok_or("Clipmap显示LOD Z驻留范围溢出")?,
    ]; // 保护带包含可见边缘法线邻点，碰撞范围不读取该值。
    let minimum = [
        center[0].saturating_sub(radius[0]),
        center[1].saturating_sub(radius[1]),
    ];
    let maximum = [
        center[0].saturating_add(radius[0]).min(cells[0]),
        center[1].saturating_add(radius[1]).min(cells[1]),
    ];
    let page_min = [
        (minimum[0] / u64::from(CLIPMAP_TILE_CELLS)).min(u64::from(counts[0] - 1)) as u32,
        (minimum[1] / u64::from(CLIPMAP_TILE_CELLS)).min(u64::from(counts[1] - 1)) as u32,
    ];
    let page_max = [
        (maximum[0] / u64::from(CLIPMAP_TILE_CELLS)).min(u64::from(counts[0] - 1)) as u32,
        (maximum[1] / u64::from(CLIPMAP_TILE_CELLS)).min(u64::from(counts[1] - 1)) as u32,
    ];
    Ok((page_min, page_max))
}

pub fn level_window_pages(
    spec: &SparseHeightSpec,
    focus: [u64; 2],
    level: u8,
    visible_half_cells: [u64; 2],
) -> Result<Vec<SparseHeightTileKey>, String> {
    let (page_min, page_max) = level_window_bounds(spec, focus, level, visible_half_cells)?;
    let page_capacity = u64::from(page_max[0] - page_min[0] + 1)
        .checked_mul(u64::from(page_max[1] - page_min[1] + 1))
        .and_then(|value| usize::try_from(value).ok())
        .ok_or("Clipmap显示LOD页窗口数量无法由当前平台表达")?; // 保存预检已在8MiB门前限制该值。
    let mut pages = Vec::new(); // 主线程只枚举受检小页身份，不读取像素。
    pages
        .try_reserve_exact(page_capacity)
        .map_err(|_| "Clipmap显示LOD页窗口身份分配失败")?; // 运行时内存压力显式失败并保留旧页集。
    for z in page_min[1]..=page_max[1] {
        for x in page_min[0]..=page_max[0] {
            pages.push(SparseHeightTileKey { x, z });
        }
    }
    Ok(pages)
}

/// 冻结所有真实环带范围的页身份和正式依赖；页数只受8MiB保存预检预算约束。
pub fn desired_identity(
    manifest: &SparseHeightManifest,
    root: Entity,
    revision: u64,
    focus: [u64; 2],
    display_plan: &CompiledDisplayLodPlan, // 与候选Mesh完全相同的编译计划。
    live: Option<&SparseHeightLiveOverride>,
    craters: Option<&SparseHeightSessionCrater>, // 普通技能只在当前会话改变局部格点。
) -> Result<PageSetIdentity, String> {
    let live = live.filter(|live| live.scene_id() == Some(&manifest.scene_id));
    // 作者块数不设上限，祖先占用由发布侧增量维护；本帧只查受检窗口内的最多四个共享边邻点。
    let mut crater_ancestors = BTreeSet::new();
    let craters = craters.filter(|craters| {
        craters.scene_id() == Some(&manifest.scene_id) && !craters.tiles().is_empty()
    }); // 空会话沿用原有平地快速路径。
    if let Some(craters) = craters {
        for base_key in craters.tiles().keys() {
            for level in 0..=manifest.spec.max_mip_level() {
                if let Some(key) = manifest.spec.mip_ancestor_key(*base_key, level) {
                    crater_ancestors.insert(ResidentPageKey { level, key }); // 浅坑至多256块，固定上界；不跟随作者全图规模增长。
                }
            }
        }
    }
    let mut pages = BTreeSet::new();
    let mut dependencies = BTreeMap::<ResidentPageKey, PageDependency>::new();
    for range in &display_plan.sample_ranges {
        let level = range.mip_level; // 只为真实被几何或接缝采样的持久Mip选页。
        let counts = manifest
            .spec
            .mip_tile_counts(level)
            .ok_or("Clipmap 高度清单层级页数无效")?;
        for key in level_window_pages(&manifest.spec, focus, level, range.half_cells)? {
            let page = ResidentPageKey { level, key };
            let mut needed = false;
            for dz in 0..=1 {
                for dx in 0..=1 {
                    let neighbor = ResidentPageKey {
                        level,
                        key: SparseHeightTileKey {
                            x: key.x + dx,
                            z: key.z + dz,
                        },
                    };
                    if neighbor.key.x >= counts[0] || neighbor.key.z >= counts[1] {
                        continue;
                    }
                    needed |= live.is_some_and(|live| live.has_mip_tiles(level, neighbor.key))
                        || crater_ancestors.contains(&neighbor);
                    if let Some(sha256) = manifest_page_hash(manifest, neighbor) {
                        needed = true;
                        dependencies
                            .entry(neighbor)
                            .or_insert_with(|| PageDependency {
                                page: neighbor,
                                sha256: sha256.to_owned(),
                            });
                    }
                }
            }
            if needed {
                pages.insert(page); // 平地页只有在边界邻页或实时覆盖需要插值时才上传。
            }
        }
    }
    let mut height_bounds = manifest.height_bounds();
    if let Some(bounds) = live.and_then(SparseHeightLiveOverride::height_bounds) {
        height_bounds = [height_bounds[0].min(bounds[0]), height_bounds[1].max(bounds[1])];
    }
    if let Some(craters) = craters {
        height_bounds[0] = (f64::from(height_bounds[0]) - f64::from(craters.depth_bound()))
            .max(-f64::from(f32::MAX)) as f32;
    } // 只读取持久根缓存的标量，不在输入帧枚举作者全图；实际页界仍由worker核实。
    Ok(PageSetIdentity {
        scene_id: manifest.scene_id.clone(),
        root,
        manifest_revision: revision,
        live_revision: live.map(SparseHeightLiveOverride::revision),
        crater_revision: craters.map(SparseHeightSessionCrater::revision), // 每次施放独立失效旧任务。
        has_live_pages: live.is_some_and(|live| live.tile_count() > 0) || !crater_ancestors.is_empty(),
        height_bounds,
        display_plan: display_plan.clone(), // 页候选不得与旧范围Mesh混合采用。
        pages: pages.into_iter().collect(),
        dependencies: dependencies.into_values().collect(),
    })
}

/// 在原页编码worker内从持久快照收集实际相交块；主帧捕获根Arc，不枚举作者全图。
pub fn live_tiles_for_pages(
    spec: &SparseHeightSpec,
    identity: &PageSetIdentity,
    live: &SparseHeightLiveSnapshot,
) -> Result<BTreeMap<SparseHeightTileKey, Arc<SparseHeightTile>>, String> {
    if identity.live_revision.is_none() {
        return Ok(BTreeMap::new()); // 当前来源没有声明实时覆盖，全部依赖正式清单。
    }
    if live.scene_id() != Some(&identity.scene_id) || Some(live.revision()) != identity.live_revision {
        return Err("编辑器实时高度快照的场景或修订已变化".to_owned()); // 不能把错误代次的空集当作隐式平地。
    }
    let mut sampled_ancestors = BTreeSet::new();
    for page in &identity.pages {
        let counts = spec
            .mip_tile_counts(page.level)
            .ok_or("编辑器实时高度请求包含无效 Mip 层级")?;
        for dz in 0..=1 {
            for dx in 0..=1 {
                let key = SparseHeightTileKey {
                    x: page.key.x + dx,
                    z: page.key.z + dz,
                };
                if key.x < counts[0] && key.z < counts[1] {
                    sampled_ancestors.insert(ResidentPageKey {
                        level: page.level,
                        key,
                    });
                }
            }
        }
    }
    let mut tiles = BTreeMap::new();
    let mut invalid = false;
    for page in sampled_ancestors {
        live.visit_mip_tiles(page.level, page.key, |key, tile| {
            if tile.key != key || spec.tile_shape(key) != Some(tile.shape) {
                invalid = true;
                return;
            }
            tiles.entry(key).or_insert_with(|| Arc::clone(tile)); // 多级/共享边重叠只保留同一份不可变块句柄。
        });
    }
    if invalid { return Err("编辑器稀疏高度实时块身份或形状与当前场景不一致".to_owned()); }
    Ok(tiles)
}

/// 已有页worker的完整入口；持久根、选中块和编码临时值均在本worker内释放。
pub fn build_page_set_with_live(
    identity: PageSetIdentity,
    spec: SparseHeightSpec,
    formal_pages: BTreeMap<ResidentPageKey, Arc<SparseHeightTile>>,
    live: SparseHeightLiveSnapshot,
    crater_tiles: SparseCraterTiles,
) -> Result<BuiltPageSet, String> {
    let live_tiles = live_tiles_for_pages(&spec, &identity, &live)?;
    drop(live); // 完整旧索引不得随结果回到主线程；错误路径同样在worker归还快照。
    build_page_set(identity, spec, formal_pages, live_tiles, crater_tiles)
}

/// 读取一个层级格点；未保存基础页先覆盖正式父页，缺页严格解释为世界 Y=0。
pub fn sample_page_grid(
    spec: &SparseHeightSpec,
    formal_pages: &BTreeMap<ResidentPageKey, Arc<SparseHeightTile>>,
    live_tiles: &BTreeMap<SparseHeightTileKey, Arc<SparseHeightTile>>,
    crater_tiles: &SparseCraterTiles, // 和碰撞取同一会话笔印快照。
    level: u8,
    x: u64,
    z: u64,
) -> Result<f32, String> {
    let base = spec
        .mip_grid_point_to_base(level, x, z)
        .ok_or("GPU 高度页采样格点超出当前层场景")?;
    let (base_key, base_local) = spec
        .tile_for_grid_point(base[0], base[1])
        .ok_or("GPU 高度页无法映射回基础作者格点")?;
    let base_height = if let Some(tile) = live_tiles.get(&base_key) {
        tile.get_height(spec, base_local)
            .map(|code| spec.decode_height(code))
            .ok_or_else(|| "GPU 实时高度页块内坐标与清单形状不一致".to_owned())?
    } else {
        let (key, local) = spec
            .mip_tile_for_grid_point(level, x, z)
            .ok_or("GPU 高度页采样格点超出当前层页表")?;
        formal_pages
            .get(&ResidentPageKey { level, key })
            .map_or(Ok(0.0), |tile| {
                tile.get_height(spec, local)
                    .map(|code| spec.decode_height(code))
                    .ok_or_else(|| "GPU 高度父页块内坐标与清单形状不一致".to_owned())
            })?
    }; // 优先正式作者高度，再叠加独立会话层。
    Ok(sample_crater_height(spec, crater_tiles, base, base_height)) // 块边与物理读取相同世界格点。
}

/// 计算紧凑多层页表布局；每层只保留自身实际行数，不复制 256² 空表。
pub fn page_table_layout(spec: &SparseHeightSpec) -> Result<(UVec2, Vec<u32>), String> {
    let width = spec.tile_counts()[0];
    let mut offsets = Vec::with_capacity(usize::from(spec.max_mip_level()) + 1);
    let mut height = 0_u32;
    for level in 0..=spec.max_mip_level() {
        offsets.push(height);
        let rows = spec
            .mip_tile_counts(level)
            .ok_or("GPU 高度页表层级超出场景规格")?[1];
        height = height.checked_add(rows).ok_or("GPU 高度页表总行数溢出")?;
    }
    Ok((UVec2::new(width, height), offsets))
}

/// 在后台把冻结的全层窗口编码为固定层数组和紧凑整数页表。
pub fn build_page_set(
    identity: PageSetIdentity,
    spec: SparseHeightSpec,
    formal_pages: BTreeMap<ResidentPageKey, Arc<SparseHeightTile>>,
    live_tiles: BTreeMap<SparseHeightTileKey, Arc<SparseHeightTile>>,
    crater_tiles: SparseCraterTiles, // 和碰撞构建读取同一会话修订。
) -> Result<BuiltPageSet, String> {
    encode_page_table_entry(0, identity.height_bounds[0], identity.height_bounds[1])
        .map_err(|error| format!("GPU 高度源范围无法有限表达：{error:?}"))?;
    let (table_size, table_offsets) = page_table_layout(&spec)?;
    let table_texels = usize::try_from(u64::from(table_size.x) * u64::from(table_size.y))
        .map_err(|_| "GPU 高度页表尺寸无法由当前平台表达")?;
    let mut page_table_bytes = vec![0_u8; table_texels * 16];
    let actual_layers = identity.pages.len();
    let layer_count = actual_layers.max(2) as u32; // 回退与正式数组都使用合法非空 array 绑定。
    let points_per_page = usize::try_from(u64::from(PAGE_POINTS) * u64::from(PAGE_POINTS))
        .expect("257² 在所有支持平台均可表达");
    let mut height_bytes = Vec::with_capacity(points_per_page * 2 * layer_count as usize);
    let mut decoded = Vec::with_capacity(points_per_page);
    let mut height_bounds = [0.0_f32; 2]; // 隐式平地也是当前地形的一部分。
    for (layer, page) in identity.pages.iter().enumerate() {
        decoded.clear();
        let level_cells = spec.mip_cells(page.level).ok_or("GPU 高度页包含无效层级")?;
        if spec.mip_tile_shape(page.level, page.key).is_none() {
            return Err("GPU 高度页坐标超出当前层场景".to_owned());
        }
        let start_x = u64::from(page.key.x) * u64::from(CLIPMAP_TILE_CELLS);
        let start_z = u64::from(page.key.z) * u64::from(CLIPMAP_TILE_CELLS);
        for local_z in 0..PAGE_POINTS {
            for local_x in 0..PAGE_POINTS {
                // GPU 数组每层固定为257²；有限场景和不整除的父层尾页用最外侧格点
                // 填满剩余 texel。Shader只会访问真实范围，复制边缘同时避免过滤读到未定义值。
                let sample_x = (start_x + u64::from(local_x)).min(level_cells[0]);
                let sample_z = (start_z + u64::from(local_z)).min(level_cells[1]);
                decoded.push(sample_page_grid(
                    &spec,
                    &formal_pages,
                    &live_tiles,
                    &crater_tiles,
                    page.level,
                    sample_x,
                    sample_z,
                )?);
            }
        }
        let min_height = decoded.iter().copied().fold(f32::INFINITY, f32::min);
        let max_height = decoded.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        let span = max_height - min_height;
        let entry = encode_page_table_entry(layer as u32, min_height, max_height)
            .map_err(|error| format!("GPU 高度页范围无效：{error:?}"))?;
        height_bounds = [height_bounds[0].min(min_height), height_bounds[1].max(max_height)];
        for height in &decoded {
            let encoded = if span <= f32::EPSILON {
                0_u16
            } else {
                (((*height - min_height) / span).clamp(0.0, 1.0) * 65535.0).round() as u16
            };
            height_bytes.extend_from_slice(&encoded.to_le_bytes());
        }
        let table_y = table_offsets[usize::from(page.level)] + page.key.z;
        let table_index = (table_y as usize * table_size.x as usize + page.key.x as usize) * 16;
        for (offset, value) in entry.into_iter().enumerate() {
            page_table_bytes[table_index + offset * 4..table_index + offset * 4 + 4]
                .copy_from_slice(&value.to_le_bytes());
        }
    }
    height_bytes.resize(points_per_page * 2 * layer_count as usize, 0); // 少于两页时追加空层。
    encode_page_table_entry(0, identity.height_bounds[0].min(height_bounds[0]),
        identity.height_bounds[1].max(height_bounds[1]))
        .map_err(|error| format!("GPU 完整高度页范围无法有限表达：{error:?}"))?;
    if height_bytes.len() + page_table_bytes.len() > MAX_PAGE_UPLOAD_BYTES {
        return Err("GPU 高度页窗口超过单次 8 MiB 上传预算".to_owned());
    }
    let max_mip = u32::from(spec.max_mip_level()); // CPU/GPU采样上限冻结成相同标量。
    let cpu = Arc::new(GroundPageBytes {
        heights: height_bytes.clone(),
        table: page_table_bytes.clone(),
        width: table_size.x,
        height_bounds,
    }); // 后台一次复制小于8MiB量化页，不在采用帧复制。
    Ok(BuiltPageSet {
        cpu, // CPU查询输入与GPU上传字节完全一致。
        identity,
        height_bytes,
        layer_count,
        page_table_bytes,
        table_size,
        max_mip,
    })
}
