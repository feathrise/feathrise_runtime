//! 样条水面同源三角形索引、静止接触与雨花动态高度采样。

use bevy::math::Vec3Swizzles; // XZ投影保留有界查询坐标。
use bevy::prelude::{Vec2, Vec3}; // 纯几何构建与采样值。 // 近景高度复用实际GPU当前参数。

/// 一次斜河水平查询返回的真实局部水面高度和插值作者深度。
#[derive(Clone, Copy, Debug, PartialEq)] // 小型采样值只在玩家接触系统的当前帧栈上传递。
pub struct RibbonWaterSample {
    pub surface_local_y: f32, // 玩家局部XZ所在三角形插值得到的真实静止水面Y。
    pub author_depth: f32,    // 同一重心权重插值得到的作者水深。
} // 结束斜河足迹采样值定义。

/// 带状河流使用固定上限二维格索引定位实际渲染截面，不在稳定帧遍历完整样条。
#[derive(Clone, Debug)] // 完成值随水面组件只读持有，热更新时整批原子替换。
pub struct RibbonWaterFootprint {
    pub local_min: Vec2,                        // 全部实际带状顶点的局部XZ最小角。
    pub local_max: Vec2,                        // 全部实际带状顶点的局部XZ最大角。
    pub grid_size: [u32; 2], // 依据带状包围盒长宽比分配且每轴不超过一百二十八格。
    pub cell_offsets: std::sync::Arc<[u32]>, // CSR每格候选纵向段起点，长度固定为格数加一。
    pub segment_indices: std::sync::Arc<[u32]>, // CSR连续候选纵向段身份，同一格最多六十四项。
    pub vertex_width: usize, // 每个纵向截面的实际横向顶点数，与渲染索引行宽一致。
    pub vertices: std::sync::Arc<[Vec3]>, // 截面主序保存渲染网格的全部静止顶点，不以两岸四边形近似中间格。
    pub section_depths: std::sync::Arc<[f32]>, // 每个纵向截面的作者深度，按实际小三角插值。
    pub wave_sections: Option<std::sync::Arc<[Vec3]>>, // 每截面累计米、作者流速和解码样式；旧构造器可以不提供。
} // 结束带状河流互动足迹定义。

impl RibbonWaterFootprint {
    /// 按局部XZ只检查所在查询格的候选段，并返回最高可见斜河表面。
    pub fn sample(&self, local_xz: Vec2) -> Option<RibbonWaterSample> {
        self.sample_height(local_xz, |_, position| position.y) // 既有玩家接触继续使用静止表面。
    }

    /// 使用实际三角形的顶点索引读取同源截面，调用方只负责基于当前帧波形计算高度。
    pub fn sample_wave_height(
        &self,
        point: Vec2,
        height: impl Fn(Vec3, Vec3, f32) -> f32,
    ) -> Option<RibbonWaterSample> {
        let sections = self.wave_sections.as_ref()?;
        if sections.len() != self.section_depths.len() {
            return None;
        }
        self.sample_height(point, |index, position| {
            let section = sections[index / self.vertex_width];
            let lateral = (index % self.vertex_width) as f32 / (self.vertex_width - 1) as f32;
            height(position, section, lateral)
        })
    }

    /// 只对命中三角的真实顶点求高度，查询只访问该格的 CSR 分段。
    fn sample_height(
        &self,
        local_xz: Vec2,
        height: impl Fn(usize, Vec3) -> f32,
    ) -> Option<RibbonWaterSample> {
        if self.vertex_width < 2
            || !local_xz.is_finite()
            || local_xz.x < self.local_min.x
            || local_xz.x > self.local_max.x
            || local_xz.y < self.local_min.y
            || local_xz.y > self.local_max.y
        {
            return None; // 坏坐标与完整带状包围盒外位置不能授权玩家水波。
        }
        let size = (self.local_max - self.local_min).max(Vec2::splat(0.001)); // 使用与构建阶段相同的安全分母。
        let cell = footprint_cell(local_xz, self.local_min, size, self.grid_size); // 常数次映射到唯一查询格。
        let cell_index = (cell[1] * self.grid_size[0] + cell[0]) as usize; // 取得CSR行主序格身份。
        let start = *self.cell_offsets.get(cell_index)? as usize; // 损坏完成值安全退化为不命中。
        let end = *self.cell_offsets.get(cell_index + 1)? as usize; // 读取当前格候选段结束位置。
        let mut best = None; // 多段投影重叠时选择最高实际水面，避免下层河面穿透授权。
        for segment_index in self.segment_indices.get(start..end)? {
            let segment_index = *segment_index as usize; // CSR身份转换为受检连续行下标。
            let upstream_start = segment_index.checked_mul(self.vertex_width)?; // 当前上游行起点。
            let downstream_start = upstream_start.checked_add(self.vertex_width)?; // 当前下游行起点。
            let upstream_depth = *self.section_depths.get(segment_index)?; // 当前上游截面作者深度。
            let downstream_depth = *self.section_depths.get(segment_index + 1)?; // 当前下游截面作者深度。
            for lateral_index in 0..self.vertex_width - 1 {
                let upstream_first = *self.vertices.get(upstream_start + lateral_index)?; // 当前小格上游第一角。
                let upstream_second = *self.vertices.get(upstream_start + lateral_index + 1)?; // 当前小格上游第二角。
                let downstream_first = *self.vertices.get(downstream_start + lateral_index)?; // 当前小格下游第一角。
                let downstream_second = *self.vertices.get(downstream_start + lateral_index + 1)?; // 当前小格下游第二角。
                let triangles = [
                    [upstream_first, downstream_first, downstream_second], // 与Mesh第一片小三角的角点和绕序一致。
                    [upstream_first, downstream_second, upstream_second], // 与Mesh第二片小三角的对角线一致。
                ];
                let depths = [
                    [upstream_depth, downstream_depth, downstream_depth], // 第一片按角点所属纵向截面插值深度。
                    [upstream_depth, downstream_depth, upstream_depth], // 第二片保持完全相同的Mesh三角剖分。
                ];
                let vertex_indices = [
                    [
                        upstream_start + lateral_index,
                        downstream_start + lateral_index,
                        downstream_start + lateral_index + 1,
                    ], // 第一片复用Mesh角点。
                    [
                        upstream_start + lateral_index,
                        downstream_start + lateral_index + 1,
                        upstream_start + lateral_index + 1,
                    ], // 第二片复用Mesh对角线。
                ];
                for ((triangle, triangle_depths), indices) in
                    triangles.into_iter().zip(depths).zip(vertex_indices)
                {
                    let Some(weights) = barycentric_xz(local_xz, triangle) else {
                        continue; // 当前实际小三角不覆盖查询点时继续检查同一纵向段其余小格。
                    };
                    let surface_local_y = height(indices[0], triangle[0]) * weights[0]
                        + height(indices[1], triangle[1]) * weights[1]
                        + height(indices[2], triangle[2]) * weights[2]; // 先采样顶点再按GPU三角片面插值。
                    let author_depth = triangle_depths[0] * weights[0]
                        + triangle_depths[1] * weights[1]
                        + triangle_depths[2] * weights[2]; // 作者深度与水面高度严格使用相同小三角。
                    let sample = RibbonWaterSample {
                        surface_local_y, // 发布当前位置真实斜河表面高度。
                        author_depth,    // 发布当前位置插值作者水深。
                    };
                    if best.is_none_or(|current: RibbonWaterSample| {
                        sample.surface_local_y > current.surface_local_y
                    }) {
                        best = Some(sample); // 重叠投影选择最高表面作为玩家脚下可见水体。
                    }
                }
            }
        }
        best // 返回有界候选中实际命中的最高斜河采样。
    }
}

/// 把局部XZ映射到固定查询格，并把最大端点收敛到最后一个合法格。
#[doc(hidden)]
pub fn footprint_cell(point: Vec2, local_min: Vec2, size: Vec2, grid_size: [u32; 2]) -> [u32; 2] {
    let ratio = ((point - local_min) / size).clamp(Vec2::ZERO, Vec2::ONE); // 包围盒内坐标归一化到零至一。
    [
        (ratio.x * grid_size[0] as f32)
            .floor()
            .min(grid_size[0].saturating_sub(1) as f32) as u32, // 映射X并处理最大边界。
        (ratio.y * grid_size[1] as f32)
            .floor()
            .min(grid_size[1].saturating_sub(1) as f32) as u32, // 映射Z并处理最大边界。
    ]
}

/// 在XZ投影中计算点对三角形的重心权重；退化幕布投影不会被误当成可行走水面。
fn barycentric_xz(point: Vec2, triangle: [Vec3; 3]) -> Option<[f32; 3]> {
    let a = triangle[0].xz(); // 第一角点压到互动XZ平面。
    let b = triangle[1].xz(); // 第二角点压到互动XZ平面。
    let c = triangle[2].xz(); // 第三角点压到互动XZ平面。
    let denominator = (b.y - c.y) * (a.x - c.x) + (c.x - b.x) * (a.y - c.y); // 计算有向投影面积的两倍。
    if denominator.abs() <= 0.000001 {
        return None; // 近竖直瀑布的退化XZ投影绝不授权水平踏水。
    }
    let first = ((b.y - c.y) * (point.x - c.x) + (c.x - b.x) * (point.y - c.y)) / denominator; // 第一角重心权重。
    let second = ((c.y - a.y) * (point.x - c.x) + (a.x - c.x) * (point.y - c.y)) / denominator; // 第二角重心权重。
    let third = 1.0 - first - second; // 第三角权重由总和为一得到。
    (first >= -0.00001 && second >= -0.00001 && third >= -0.00001).then_some([first, second, third]) // 只接受三角形内部和浮点容差边界。
}
