//! 世界后台协调器只派发地形库确认可并行的变化块，全部完成后再交给源页与物理阶段。
use super::{build, parallel, resources::*};
use bevy::{prelude::Vec2, tasks::TaskPool};
use feathrise_scene_model::layered::{LayoutPreparation, chunk_bounds};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Instant,
}; // 快照共享及墙钟诊断。

pub(super) async fn prepare_layout_parallel(
    jobs: ChunkJobs,
    // 调用者必须位于后台CPU任务，主帧仅轮询父任务。
    request: Arc<Request>,                         // 完整冻结需求。
    previous: Option<(Arc<Request>, Arc<Layout>)>, // 只允许已经采用的缓存。
    pool: &TaskPool,                               // 复用项目计算池。
    worker_limit: usize,                           // 调用者上限还会由通用worker策略收紧。
) -> Result<Layout, String> {
    // 任何子任务失败都不交付半个布局。
    let start = Instant::now(); // 包含规划、排队及所有worker完成时间。
    let previous = build::matching_layout(
        &request,
        previous
            .as_ref()
            .map(|(old, layout)| (old.as_ref(), layout.as_ref())),
    );
    let LayoutPreparation {
        mut layout,
        changes,
    } = (jobs.prepare)(
        &request.spec,
        &request.lods,
        request.anchor,
        &request.holes,
        &request.stitches,
        previous,
    )?;
    // 精确预算回退已在后台完成，零变化也无需派发 worker。
    if !changes.is_empty() {
        let completed = parallel::map(pool, changes, worker_limit, move |plan| {
            (jobs.layout)(&request.spec, plan, &request.holes, &request.stitches)
        })
        .await?;
        for chunk in completed.into_iter().flatten() {
            layout.tiles.extend(chunk.tiles.iter().copied());
            layout.chunks.insert(chunk.plan.key, chunk);
            layout.rebuilt_blocks += 1;
        }
    }
    layout.elapsed_ms = start.elapsed().as_secs_f32() * 1000.0;
    Ok(layout)
}

pub(super) async fn cook_parallel(
    jobs: ChunkJobs,
    // 采样及Avian形状在有限worker中完成。
    request: Arc<Request>,                       // 冻结需求身份。
    layout: Layout,                              // 完整并且已通过几何预算的候选。
    mut stamps: BTreeMap<ChunkKey, SourceStamp>, // 每块源身份可移动给唯一构造任务。
    reusable: BTreeSet<ChunkKey>,                // 复用形状不重复采样。
    pages: PageBatch, // 全部后台任务共享同版正式、实时与浅坑源。
    pool: &TaskPool,                             // 项目后台计算池。
    worker_limit: usize,                         // 并行上限而非强制线程数。
) -> Result<Cooked, String> {
    // 失败保留旧完整物理版本。
    let start = Instant::now(); // 记录本阶段真实墙钟。
    let mut plans = BTreeMap::new(); // 包含保留块的完整目标集合。
    let mut bounds = Vec::new(); // 活动门完整覆盖。
    let mut changes = Vec::new(); // 只包含实际待cooking块。
    for (key, chunk) in &layout.chunks {
        // 在启动任何worker前校验所有边界与源身份。
        let (lo, hi) = chunk_bounds(&request.spec, *key); // 原固定场景边界。
        let a = request
            .spec
            .grid_point_world(lo[0], lo[1])
            .ok_or("碰撞下界无效")?; // 不允许坏元数据进入worker。
        let b = request
            .spec
            .grid_point_world(hi[0], hi[1])
            .ok_or("碰撞上界无效")?; // 与串行构造同一坐标。
        bounds.push((
            Vec2::new(a[0] as f32, a[1] as f32),
            Vec2::new(b[0] as f32, b[1] as f32),
        )); // 整批完整覆盖。
        plans.insert(*key, chunk.plan.clone()); // 计划大数组保持Arc共享。
        if !reusable.contains(key) {
            // 仅变脏块需要高度输出与新Avian结构。
            changes.push((
                Arc::clone(chunk),
                stamps.remove(key).ok_or("碰撞块缺少源身份")?,
            )); // stamp移动，不给每个worker复制整份映射。
        } // 保留块仍在目标plans内。
    } // 只有完整元数据通过后启动有限worker。
    let pages = Arc::new(pages);
    let worker_pages = Arc::clone(&pages);
    let shapes = parallel::map(pool, changes, worker_limit, move |(chunk, stamp)| {
        // 输出保持输入稳定键顺序。
        let collider = (jobs.cook)(
            &request.spec,
            &chunk,
            &worker_pages.sources,
            &worker_pages.craters,
            &request.stitches,
        )?;
        Ok((chunk.plan.clone(), stamp, collider)) // 完整块只放入后台结果。
    })
    .await?; // 全部结束才返回，包括其他worker失败的情况。
    let pages = Arc::try_unwrap(pages).map_err(|_| "碰撞任务未归还源页快照".to_string())?;
    Ok(Cooked {
        // 主世界继续执行原完整替换与身份校验。
        shapes,                                              // 仅变脏块的新物理形状。
        plans,                                               // 保留块与变脏块全集。
        pages,
        bounds,                                              // 完整覆盖边界。
        supported_polygon: layout.supported_polygon.clone(), // 兼容旧合同。
        supported_rows: layout.supported_rows.clone(),       // 同版覆盖Arc。
        elapsed_ms: start.elapsed().as_secs_f32() * 1000.0,  // 包含等待worker与归并。
        layout: Some(Arc::new(layout)),                      // 只有完整采用后才成为下次缓存。
    }) // 没有逐块提前发布路径。
} // 旧候选换代仍由父票据拒绝，实际CPU占槽直到本函数结束。
