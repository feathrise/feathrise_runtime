//! 冻结玩家碰撞请求，只把同一场景、根和规格下完整采用的布局交给后台复用。
pub(super) use super::build_parallel::{cook_parallel, prepare_layout_parallel};
#[cfg(test)]
use super::resources::{ChunkKey, Cooked, PageBatch, SourceStamp};
use super::resources::{Layout, Request};
use bevy::prelude::Vec2;
#[cfg(test)]
use feathrise_scene_content::sparse_height::{
    SparseCraterTiles, SparseHeightTile, SparseHeightTileKey,
};
#[cfg(test)]
use feathrise_scene_model::layered::chunk_bounds;
use feathrise_scene_model::layered::chunk_cells_log2;
#[cfg(test)]
pub(super) use feathrise_scene_terrain::layered::{cook_chunk, sample_corners, sample_height};
#[cfg(test)]
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Instant,
};

pub(super) fn matching_layout<'a>(
    request: &Request,
    previous: Option<(&Request, &'a Layout)>,
) -> Option<&'a Layout> {
    let (old, layout) = previous?;
    // 高度只影响采样，洞口和拼接按局部签名失效。场景、根或格点变化则整批冷建。
    (old.scene_id == request.scene_id && old.root == request.root && old.spec == request.spec)
        .then_some(layout)
}

pub(super) fn select_request_anchor(
    current: &Request,
    previous: Option<&Request>,
    center: Vec2,
    preparing: bool,
    last_player_center: Option<Vec2>, // 上帧真实位置只用于识别跨覆盖跳转，不以累计走路距离取消候选。
) -> Vec2 {
    // 普通移动合并最新位置，但不取消同内容在途候选；覆盖大小和格距均不变。
    let multiplier = current.lods.first().map_or(1, |lod| lod.spacing_multiplier) as f32; // 调用前已经完成配置校验。
    let step = Vec2::new(
        current.spec.actual_spacing_meters[0] as f32,
        current.spec.actual_spacing_meters[1] as f32,
    ) * ((1_u64 << chunk_cells_log2(&current.spec, &current.lods)) as f32 * multiplier); // 使用实际自适应固定块跨度。
    if let Some(old) = previous.filter(|old| old.same_input(current)) {
        // 不放宽场景、根、地形、配置和覆盖修订合同。
        let delta = center - old.anchor; // 相对候选真正冻结的中心，不相对不断移动的相机。
        let trigger = (step.min_element() * 0.25).min(current.lods[0].max_distance_meters * 0.25); // 在细块与近场范围内提前更新。
        let jumped_outside = last_player_center.is_some_and(|last| {
            // 普通累计移动不等于传送；只检查本帧跨越整个配置覆盖的跳变。
            let radius = current
                .lods
                .last()
                .expect("已校验非空LOD")
                .max_distance_meters; // 不增加预取半径。
            center.distance_squared(last) > radius * radius // 覆盖外跳转直接准备落点，旧任务仍占槽直到完成。
        }); // 覆盖内传送沿用当前完整候选，随后追赶；缺少实际承托仍由活动门保护。
        if !jumped_outside && (preparing || delta.length() <= trigger) {
            return old.anchor;
        } // 同内容在途任务必须获得完成机会，不能由LOD0半径决定有效期限。
    } // 跨覆盖跳转或内容变化立即换代；普通移动等待当前批次完成再追赶。
    center // 新候选围绕真实玩家落点，固定作者格点只约束采样，不移动圆心。
} // 不扩大任务并发、不接纳旧内容、不改变显示焦点。

#[cfg(test)] // 独立冷规划对照，不复用之前的拓扑。
pub(super) fn prepare_layout(request: &Request) -> Result<Layout, String> {
    prepare_layout_cached(request, None) // 测试显式禁用复用，核对完整几何与依赖。
} // 运行时移动优先传入上一完整采用版本。

#[cfg(test)]
pub(super) fn prepare_layout_cached(
    request: &Request,
    previous: Option<(&Request, &Layout)>,
) -> Result<Layout, String> {
    let start = Instant::now();
    let mut layout = feathrise_scene_terrain::layered::prepare_serial(
        &request.spec,
        &request.lods,
        request.anchor,
        &request.holes,
        &request.stitches,
        matching_layout(request, previous),
    )?;
    layout.elapsed_ms = start.elapsed().as_secs_f32() * 1000.0;
    Ok(layout)
}

#[cfg(test)] // 保留逐块串行基准；正式运行统一走同构造器的有界并行入口。
pub(super) fn cook(
    request: &Request,
    layout: Layout,
    stamps: BTreeMap<ChunkKey, SourceStamp>,
    reusable: BTreeSet<ChunkKey>,
    sources: BTreeMap<SparseHeightTileKey, Arc<SparseHeightTile>>,
    craters: SparseCraterTiles,
) -> Result<Cooked, String> {
    // CPU任务阶段二。
    let start = Instant::now(); // 墙钟仅在构建时采集。
    let mut shapes = Vec::new(); // 仅缺失或变脏块产生新形状。
    let mut plans = BTreeMap::new(); // 全部目标用于完整替换校验。
    let mut bounds = Vec::new(); // 活动门只读取已采用几何覆盖。
    for (key, chunk) in &layout.chunks {
        // 最大512叶。
        let (lo, hi) = chunk_bounds(&request.spec, *key); // 场景内固定边界。
        let a = request
            .spec
            .grid_point_world(lo[0], lo[1])
            .ok_or("碰撞下界无效")?; // 格点换算。
        let b = request
            .spec
            .grid_point_world(hi[0], hi[1])
            .ok_or("碰撞上界无效")?; // 格点换算。
        bounds.push((
            Vec2::new(a[0] as f32, a[1] as f32),
            Vec2::new(b[0] as f32, b[1] as f32),
        )); // 无重叠叶覆盖。
        plans.insert(*key, chunk.plan.clone()); // 保留块也进入完整集合，圆形裁切身份共享不可变数据。
        if reusable.contains(key) {
            continue;
        } // 未变块不重采样、不重新cooking。
        let collider = cook_chunk(&request.spec, chunk, &sources, &craters, &request.stitches)?;
        shapes.push((
            chunk.plan.clone(), // 布局缓存继续持有相同身份。
            stamps.get(key).ok_or("碰撞块缺少源身份")?.clone(),
            collider,
        )); // 绑定局部源身份。
    } // 任一块失败则整个候选不发布。
    Ok(Cooked {
        shapes,
        plans,
        pages: PageBatch { sources, craters, ..Default::default() },
        bounds,
        supported_polygon: layout.supported_polygon.clone(), // 小型兼容轮廓，新规则格路径为空。
        supported_rows: layout.supported_rows.clone(),       // 共享同版真实覆盖。
        elapsed_ms: start.elapsed().as_secs_f32() * 1000.0,
        layout: Some(Arc::new(layout)), // 成功返回仍不是发布，只有adopt才能成为缓存基线。
    }) // 主线程仅采用完整结果。
} // 不借用World或Assets。
