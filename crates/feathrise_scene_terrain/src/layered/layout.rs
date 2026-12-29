//! 后台碰撞布局按完整块身份复用拓扑。只有能证明整批几何预算足够时，才交给世界并行构建。
use super::{geometry::world_point, layout_chunk_with_holes, planning};
use bevy::prelude::Vec2;
use feathrise_environment::vegetation::blade::GpuBladeClipmapStitches;
use feathrise_scene_content::{
    SceneCollisionLod, SceneTerrainCutout, SparseHeightSpec, authoring_io::bytes_hash,
};
use feathrise_scene_model::layered::{
    ChunkPlan, Layout, LayoutPreparation, Plan, PlanCache, chunk_bounds,
};
use std::{collections::BTreeMap, sync::Arc};

pub(super) fn prepare(
    spec: &SparseHeightSpec,
    lods: &[SceneCollisionLod],
    anchor: Vec2,
    holes: &[SceneTerrainCutout],
    stitches: &GpuBladeClipmapStitches,
    previous: Option<&Layout>,
) -> Result<LayoutPreparation, String> {
    let (plan, cache) = planning::plan_cached(
        spec,
        lods,
        anchor,
        previous.and_then(|layout| layout.planning_cache.as_ref()),
    )?;
    prepare_plan(spec, holes, stitches, previous, plan, Some(cache))
}

/// 世界回归用独立冷规划和逐块精确预算对照生产缓存与多 worker 输出。
/// 调用方只可传入同场景、同根、同格点规格的已采用布局。
pub fn prepare_serial(
    spec: &SparseHeightSpec,
    lods: &[SceneCollisionLod],
    anchor: Vec2,
    holes: &[SceneTerrainCutout],
    stitches: &GpuBladeClipmapStitches,
    previous: Option<&Layout>,
) -> Result<Layout, String> {
    let plan = planning::plan(spec, lods, anchor)?;
    Ok(prepare_plan(spec, holes, stitches, previous, plan, None)?.layout)
}

fn prepare_plan(
    spec: &SparseHeightSpec,
    holes: &[SceneTerrainCutout],
    stitches: &GpuBladeClipmapStitches,
    previous: Option<&Layout>,
    mut plan: Plan,
    planning_cache: Option<Arc<PlanCache>>,
) -> Result<LayoutPreparation, String> {
    // 只修改本次候选的签名，不污染同位置复用的径向规划快照。
    apply_surface_signatures(spec, &mut plan, holes, stitches)?;
    let mut chunks = BTreeMap::new();
    let mut changes = Vec::new();
    let mut vertices = 0;
    let mut triangles = 0;
    for (key, chunk) in plan.chunks {
        if let Some(old) = previous
            .and_then(|layout| layout.chunks.get(&key))
            .filter(|old| old.plan == chunk)
        {
            // 已采用块只共享零高网格和页依赖，几何仍须计入整批预算。
            vertices += old.geometry.vertices.len();
            triangles += old.geometry.triangles.len();
            chunks.insert(key, Arc::clone(old));
        } else {
            changes.push(chunk);
        }
    }
    let reused_blocks = chunks.len();
    if !within_budget(vertices, triangles) {
        return Err(BUDGET_ERROR.into());
    }
    // 洞口裁切、拼接加密和保守估计超限均沿用逐块精确预算，不能因此拒绝可用的配置。
    // 串行对照不生成规划缓存。生产回退保留本次快照，不重复规划窗口。
    if planning_cache.is_none()
        || !holes.is_empty()
        || stitches.active()
        || !parallel_fits(&changes, vertices, triangles)
    {
        for plan in changes.drain(..) {
            let Some(chunk) = layout_chunk_with_holes(spec, plan, holes, stitches)? else {
                continue; // 洞口覆盖整块时不构造空形状。
            };
            vertices += chunk.geometry.vertices.len();
            triangles += chunk.geometry.triangles.len();
            if !within_budget(vertices, triangles) {
                return Err(BUDGET_ERROR.into());
            }
            chunks.insert(chunk.plan.key, chunk);
        }
    }
    let layout = Layout {
        planning_cache,
        tiles: chunks
            .values()
            .flat_map(|chunk| chunk.tiles.iter().copied())
            .collect(),
        rebuilt_blocks: chunks.len() - reused_blocks,
        reused_blocks,
        chunks,
        supported_polygon: plan.outer_boundary,
        supported_rows: plan.supported_rows,
        elapsed_ms: 0.0, // 世界协调器在所有 worker 归并后记录整段耗时。
    };
    Ok(LayoutPreparation { layout, changes })
}

const BUDGET_ERROR: &str = "圆形碰撞整批几何超过顶点/三角面预算，请调整距离或倍率";

fn within_budget(vertices: usize, triangles: usize) -> bool {
    vertices <= 1_048_576 && triangles <= 2_097_152
}

fn parallel_fits(changes: &[ChunkPlan], mut vertices: usize, mut triangles: usize) -> bool {
    for chunk in changes {
        let Some(cells) = &chunk.cells else {
            return false; // 旧完整块夹具没有逐格计划，只走精确路径。
        };
        for cell in cells.iter() {
            // 不依赖邻格顶点去重。过渡格至多八个边界点加中心，尾格只会更少。
            let seam = cell.finer_edges & 15 != 0;
            vertices += if seam { 9 } else { 4 };
            triangles += if seam { 8 } else { 2 };
        }
        if !within_budget(vertices, triangles) {
            return false;
        }
    }
    true
}

fn apply_surface_signatures(
    spec: &SparseHeightSpec,
    plan: &mut Plan,
    holes: &[SceneTerrainCutout],
    stitches: &GpuBladeClipmapStitches,
) -> Result<(), String> {
    // active 只识别至少两个样本的有效边，单点或非有限长度不能被当成未启用拼接。
    if !stitches.valid() {
        return Err("碰撞拼接曲线参数无效".into());
    }
    if holes.is_empty() && !stitches.active() {
        return Ok(());
    }
    // 曲线仅在后台按有效边各算一次。节点数和步幅影响拓扑，样本高度与混合宽度影响烘焙。
    let mut edges = Vec::new();
    let mut bytes = Vec::new();
    for (edge, info) in stitches.edges.iter().enumerate() {
        if info.x < 2.0 {
            continue;
        }
        bytes.clear();
        for value in info.to_array() {
            bytes.extend(value.to_le_bytes());
        }
        for i in 0..info.x as usize {
            let height = stitches.heights[edge][i / 4][i % 4];
            if !height.is_finite() {
                return Err("碰撞拼接曲线高度无效".into());
            }
            bytes.extend(height.to_le_bytes());
        }
        edges.push((edge, info.z, bytes_hash(&bytes)));
    }
    for chunk in plan.chunks.values_mut() {
        let (lo, hi) = chunk_bounds(spec, chunk.key);
        let a = world_point(spec, lo.map(|v| v as f64));
        let b = world_point(spec, hi.map(|v| v as f64));
        bytes.clear();
        for hole in holes.iter().filter(|hole| hole.intersects(a, b)) {
            for value in hole.min.into_iter().chain(hole.max) {
                bytes.extend(value.to_le_bytes());
            }
        }
        // 用裁过尾格的管理盒覆盖拼接混合带。只查地图最外一列会错过内侧受影响的形状。
        let distances = [
            a.x - spec.world_min[0],
            spec.world_max[0] - b.x,
            a.y - spec.world_min[1],
            spec.world_max[1] - b.y,
        ];
        let mut mask = 0_u8;
        for &(edge, width, ref signature) in &edges {
            if distances[edge] < width || distances[edge] <= 0.00001 {
                mask |= 1 << edge;
                bytes.extend_from_slice(signature.as_bytes());
            }
        }
        if !bytes.is_empty() {
            // 边掩码区分相同曲线的不同方向，并界定定长边摘要与洞口记录。
            bytes.push(mask);
            bytes.extend_from_slice(chunk.signature.as_bytes());
            chunk.signature = bytes_hash(&bytes);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::prelude::Vec4;
    use feathrise_scene_model::layered::{CellPlan, ChunkKey};

    #[test]
    fn invalid_stitch_is_not_treated_as_an_inactive_edge_without_holes() {
        let spec = SparseHeightSpec::new([0.; 2], [64.; 2], 1., 0., 32.).unwrap();
        let lods = [SceneCollisionLod {
            max_distance_meters: 2.,
            spacing_multiplier: 1,
        }];
        let mut stitches = GpuBladeClipmapStitches::default();
        for count in [1., f32::NAN] {
            stitches.edges[0] = Vec4::new(count, 1., 1., 1.);
            let error = prepare(&spec, &lods, Vec2::ZERO, &[], &stitches, None).err();
            assert_eq!(error.as_deref(), Some("碰撞拼接曲线参数无效"));
        }
        stitches.edges[0].x = 2.;
        stitches.heights[0][0].x = f32::NAN;
        let error = prepare(&spec, &lods, Vec2::ZERO, &[], &stitches, None).err();
        assert_eq!(error.as_deref(), Some("碰撞拼接曲线高度无效"));
    }

    #[test]
    fn parallel_budget_counts_reused_geometry_and_transition_cells() {
        let changes = [ChunkPlan {
            key: ChunkKey {
                level: 1,
                band: 0,
                cells_log2: 1,
                x: 0,
                z: 0,
            },
            finer_edges: 0,
            cells: Some(Arc::new(vec![
                CellPlan {
                    origin: [0, 0],
                    finer_edges: 0,
                },
                CellPlan {
                    origin: [2, 0],
                    finer_edges: 15,
                },
            ])),
            signature: String::new(),
        }];
        let (vertices, triangles) = (1_048_576, 2_097_152);
        assert!(within_budget(vertices, triangles));
        assert!(!within_budget(vertices + 1, triangles));
        assert!(!within_budget(vertices, triangles + 1));
        // 一个普通格加完整过渡格至多 4 + 9 点、2 + 8 面，复用块先扣除实际用量。
        assert!(parallel_fits(&changes, vertices - 13, triangles - 10));
        assert!(!parallel_fits(&changes, vertices - 12, triangles - 10));
        assert!(!parallel_fits(&changes, vertices - 13, triangles - 9));
    }
}
