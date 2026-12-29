//! 同一套几何、洞口、跨对象边界和高度烘焙供并行与精确预算回退路径使用。
mod geometry;
mod layout;
mod planning;
mod stitches;
#[cfg(test)]
mod tests;

use avian3d::prelude::{Collider, TrimeshFlags};
use bevy::prelude::Vec2;
use feathrise_environment::vegetation::blade::GpuBladeClipmapStitches;
use feathrise_scene_model::layered::{ChunkPlan, LayeredChunkJobs, LayoutChunk};
use feathrise_scene_content::SparseHeightSpec;
use feathrise_scene_content::sparse_height::{
    SparseCraterTiles, SparseHeightTile, SparseHeightTileKey, sample_crater_height,
};
use std::{collections::{BTreeMap, BTreeSet}, sync::Arc};

// 世界中的接缝回归用非平整源检查共享边。生产路径的采样全部在本库内完成。
pub use geometry::build_chunk_grid;
pub use layout::prepare_serial;
pub use planning::{plan, validate_layered_collision_settings};
pub const CHUNK_JOBS: LayeredChunkJobs<GpuBladeClipmapStitches, Collider> =
    LayeredChunkJobs { prepare: layout::prepare, layout: layout_chunk_with_holes, cook: cook_chunk };

pub fn sample_corners(spec: &SparseHeightSpec, grid: [f64; 2]) -> [[u64; 2]; 4] {
    // 原始格点的唯一所有者。
    let a = [
        grid[0].floor().clamp(0.0, spec.cells[0] as f64) as u64,
        grid[1].floor().clamp(0.0, spec.cells[1] as f64) as u64,
    ]; // 下侧格点。
    let b = [(a[0] + 1).min(spec.cells[0]), (a[1] + 1).min(spec.cells[1])]; // 有限尾格裁剪。
    [a, [b[0], a[1]], [a[0], b[1]], b] // a,b,c,d与作者三角剖分一致。
} // 每个顶点最多四个源点。

fn layout_chunk_with_holes(
    spec: &SparseHeightSpec,
    plan: ChunkPlan,
    holes: &[feathrise_scene_content::SceneTerrainCutout],
    stitches: &GpuBladeClipmapStitches,
) -> Result<Option<Arc<LayoutChunk>>, String> {
    // 单块独立任务，不借用其他块输出。
    let mut geometry = build_chunk_grid(spec, &plan, |_| Some(0.0))?; // 高度加载后才烘焙。
    geometry::cut_holes(spec, &mut geometry, holes)?;
    stitches::refine(spec,&mut geometry,stitches)?;
    if geometry.triangles.is_empty() {
        return Ok(None);
    } // 不生成空Collider或伪承托块。
    let mut required = BTreeSet::new(); // 本块局部源签名。
    for grid in &geometry.base_grid_points {
        // 不扫描未被采样的中间区域。
        for point in sample_corners(spec, *grid) {
            // 也覆盖有限尾格扇形中心。
            let (tile, _) = spec
                .tile_for_grid_point(point[0], point[1])
                .ok_or("碰撞顶点越过场景")?; // 唯一归属。
            required.insert(tile); // 跨作者块边界保留双方。
        } // 当前顶点全部源点。
    } // 精确依赖完整就绪。
    Ok(Some(Arc::new(LayoutChunk {
        plan,
        geometry,
        tiles: required,
    }))) // 不可变零高度网格由后续候选共享。
} // 串行对照及worker共同使用。

pub fn sample_height(
    spec: &SparseHeightSpec,
    tiles: &BTreeMap<SparseHeightTileKey, Arc<SparseHeightTile>>,
    craters: &SparseCraterTiles,
    grid: [f64; 2],
) -> Result<f32, String> {
    // 同源原始三角面采样。
    let points = sample_corners(spec, grid); // 四个源格点有唯一权威。
    let mut heights = [0.0; 4]; // 固定栈空间。
    for (index, point) in points.into_iter().enumerate() {
        // 每点合成作者与会话破坏。
        let (key, local) = spec
            .tile_for_grid_point(point[0], point[1])
            .ok_or("碰撞采样超出场景")?; // 受检归属。
        let code = match tiles.get(&key) {
            Some(tile) => tile.get_height(spec, local).ok_or("碰撞高度页缺少格点")?,
            None => spec.flat_height_code(),
        }; // 非平页缺失在调度层阻止派发。
        heights[index] = sample_crater_height(spec, craters, point, spec.decode_height(code)); // 相同边界永远采同一源。
    } // 三角内线性插值不使用会改变鞍面高度的双线性。
    let x = (grid[0] - points[0][0] as f64) as f32; // 有限尾格内横坐标。
    let z = (grid[1] - points[0][1] as f64) as f32; // 有限尾格内纵坐标。
    Ok(if x + z <= 1.0 {
        heights[0] + x * (heights[1] - heights[0]) + z * (heights[2] - heights[0])
    } else {
        heights[3] + (1.0 - z) * (heights[1] - heights[3]) + (1.0 - x) * (heights[2] - heights[3])
    }) // 共享作者对角线。
} // 不修改显示精度。

pub fn cook_chunk(
    // 单块采样与形状构造仅写独占输出。
    spec: &SparseHeightSpec, // 当前冻结格点合同。
    chunk: &LayoutChunk,     // 不可变缓存拓扑。
    sources: &BTreeMap<SparseHeightTileKey, Arc<SparseHeightTile>>, // 全worker共享源快照。
    craters: &SparseCraterTiles, // 全worker共享浅坑快照。
    stitches: &GpuBladeClipmapStitches,
) -> Result<Collider, String> {
    // 不发布部分物理结果。
    let mut vertices = chunk.geometry.vertices.clone(); // 只有真正变脏形状才复制待写高度，缓存始终保持零高度。
    for (vertex, grid) in vertices.iter_mut().zip(&chunk.geometry.base_grid_points) {
        // 全部高度在后台填充。
        let min=Vec2::from_array(spec.world_min);let max=Vec2::from_array(spec.world_max);
        let point=Vec2::new(vertex.x,vertex.z);
        let on_edge=stitches.edges.iter().enumerate().any(|(e,info)|info.x>=2.0 &&
            (point[if e<2 {0}else{1}]-if e%2==0 {min[if e<2 {0}else{1}]}else{max[if e<2 {0}else{1}]}).abs()<0.00001);
        let base=if on_edge {0.0}else{sample_height(spec,sources,craters,*grid)?};
        vertex.y=stitches.height(point,base,min,max);
    } // 顶点高度完整后才构造形状。
    let triangles=chunk.geometry.triangles.iter().copied().filter(|t|{
        let [a,b,c]=t.map(|i|vertices[i as usize]);(b-a).cross(c-a).length_squared()>1.0e-16
    }).collect();
    Collider::try_trimesh_with_config(
        // 内部边修复不能替代跨块接缝。
        vertices,                         // 独占高度输出交给物理形状。
        triangles, // 收敛后的零面积边面不进入物理；有效边仍使用共同端点。
        TrimeshFlags::FIX_INTERNAL_EDGES, // 保持既有Avian构造配置。
    )
    .map_err(|error| format!("地形洞口碰撞烘焙失败：{error}")) // 损坏拓扑返回可回退错误，不能使后台任务panic。
} // 串行对照及worker共同使用。
