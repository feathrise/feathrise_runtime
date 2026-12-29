//! 在造面任务中验证所有截面并建立斜河的压缩行索引。逐点采样只读已完成的索引。

use bevy::math::Vec3Swizzles;
use bevy::prelude::{Vec2, Vec3};
use feathrise_scene_model::water::{RibbonWaterFootprint, footprint_cell};

const MAX_RIBBON_FOOTPRINT_GRID_AXIS: u32 = 128; // 单条河的稀疏查询格每轴固定上限，避免损坏样条创建无界索引。

/// 渲染网格与交互足迹按相同截面顺序发布，缺少波形参数时只授权静止接触。
pub fn build_ribbon_footprint(
    vertices: Vec<Vec3>,      // 与Mesh位置逐顶点相同的静止几何。
    section_depths: Vec<f32>, // 与纵向截面逐项相同的作者深度。
    vertex_width: usize,      // 与Mesh索引构建使用相同的横向行宽。
    wave_sections: Option<Vec<Vec3>>,
) -> Result<RibbonWaterFootprint, String> {
    if vertex_width < 2 || vertices.len() % vertex_width != 0 {
        return Err("带状水面互动顶点行宽或数量无效".to_owned()); // 不完整行无法复现渲染小三角。
    }
    let section_count = vertices.len() / vertex_width; // 完整行数就是实际纵向截面数。
    if section_count < 2 || section_depths.len() != section_count {
        return Err("带状水面互动截面或作者深度数量无效".to_owned()); // 至少两行且深度必须逐行对应。
    }
    if let Some(sections) = wave_sections.as_ref() {
        if sections.len() != section_count
            || !sections
                .iter()
                .all(|s| s.is_finite() && s.y >= 0.0 && (0.0..=1.0).contains(&s.z))
        {
            return Err("河流波形截面必须与实际Mesh对应且不得包含瀑布样式".to_owned()); // 错位或幕布不得授权雨花。
        }
    }
    if !section_depths
        .iter()
        .all(|depth| depth.is_finite() && *depth > 0.0)
        || !vertices.iter().all(|point| point.is_finite())
    {
        return Err("带状水面互动顶点包含无效坐标或深度".to_owned()); // 坏完成值不得进入玩法接触组件。
    }
    let mut local_min = Vec2::splat(f32::INFINITY); // 从正无穷开始收集全部实际顶点最小角。
    let mut local_max = Vec2::splat(f32::NEG_INFINITY); // 从负无穷开始收集全部实际顶点最大角。
    for point in &vertices {
        local_min = local_min.min(point.xz()); // XZ最小角覆盖实际每个横向格顶点。
        local_max = local_max.max(point.xz()); // XZ最大角覆盖实际每个横向格顶点。
    }
    let size = (local_max - local_min).max(Vec2::splat(0.001)); // 极窄河段仍保留有限映射分母。
    let segment_count = section_count - 1; // 相邻两行全部横向小格共同形成一个候选纵向段。
    let aspect = (size.x / size.y).clamp(1.0 / 128.0, 128.0); // 限制极端长宽比对另一轴格数的挤压。
    let grid_x = ((segment_count as f32 * aspect).sqrt().ceil() as u32)
        .clamp(1, MAX_RIBBON_FOOTPRINT_GRID_AXIS); // 长河优先沿主跨度获得更多查询格。
    let grid_z = ((segment_count as f32 / aspect).sqrt().ceil() as u32)
        .clamp(1, MAX_RIBBON_FOOTPRINT_GRID_AXIS); // 横向仍至少保留一个合法查询格。
    let grid_size = [grid_x, grid_z]; // 固定保存本次受检二维格尺寸。
    let cell_count = grid_x as usize * grid_z as usize; // 两轴硬上限保证乘积不会溢出或无界分配。
    let mut cells = vec![Vec::<u32>::new(); cell_count]; // 后台临时格只在纯构建任务中分配。
    for segment_index in 0..segment_count {
        let first_vertex = segment_index * vertex_width; // 当前候选段第一行在连续顶点中的起点。
        let end_vertex = first_vertex + vertex_width * 2; // 相邻两行完整覆盖所有实际横向小格。
        let segment_vertices = &vertices[first_vertex..end_vertex]; // 已由完整行校验保证切片合法。
        let segment_min = segment_vertices
            .iter()
            .fold(Vec2::splat(f32::INFINITY), |minimum, point| {
                minimum.min(point.xz())
            }); // 全部实际横向顶点共同确定投影包围盒最小角。
        let segment_max = segment_vertices
            .iter()
            .fold(Vec2::splat(f32::NEG_INFINITY), |maximum, point| {
                maximum.max(point.xz())
            }); // 全部实际横向顶点共同确定投影包围盒最大角。
        let min_cell = footprint_cell(segment_min, local_min, size, grid_size); // 包围盒最小角映射到合法格索引。
        let max_cell = footprint_cell(segment_max, local_min, size, grid_size); // 包围盒最大角映射到合法格索引。
        for z in min_cell[1]..=max_cell[1] {
            for x in min_cell[0]..=max_cell[0] {
                let cell_index = (z * grid_x + x) as usize; // 二维格使用确定的行主序身份。
                let cell = &mut cells[cell_index]; // 只修改当前后台临时候选表。
                cell.push(segment_index as u32); // 当前实际带状段进入所有相交查询格。
            }
        }
    }
    let mut cell_offsets = Vec::with_capacity(cell_count + 1); // CSR偏移一次性按最终格数预分配。
    let mut segment_indices = Vec::new(); // CSR段表仅移动已经受限的临时候选身份。
    cell_offsets.push(0); // 第一格从连续段表零位置开始。
    for cell in cells {
        segment_indices.extend(cell); // 保持格顺序和段顺序确定，便于测试复现。
        cell_offsets.push(
            u32::try_from(segment_indices.len())
                .map_err(|_| "河流互动空间索引无法由U32偏移表示".to_owned())?,
        ); // 真实格式边界，不能截断偏移。
    }
    Ok(RibbonWaterFootprint {
        local_min,                               // 发布完整带状包围盒最小角。
        local_max,                               // 发布完整带状包围盒最大角。
        grid_size,                               // 发布固定预算查询格尺寸。
        cell_offsets: cell_offsets.into(),       // 发布完整CSR偏移数组。
        segment_indices: segment_indices.into(), // 发布完整CSR候选段数组。
        vertex_width,                            // 发布与实际Mesh索引相同的横向行宽。
        vertices: vertices.into(),               // 发布与实际Mesh位置逐顶点相同的静止几何。
        section_depths: section_depths.into(),   // 发布逐纵向截面的作者深度。
        wave_sections: wave_sections.map(Into::into),
    })
}
