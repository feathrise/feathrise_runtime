//! 后台生成与实时接触查询共用的静水足迹。顶点透明度由同一块只读内存持有。

use bevy::prelude::Vec2;

mod painted;

/// 绘制水域在局部X/Z平面上的实际可见网格足迹。
///
/// 【功能设计】`0.20m`稳定深水核心只负责安全生成几何，不能再兼任玩法接触范围；
/// 这里保留渲染网格同一份顶点透明度，让浅滩与画面中的水面严格使用同一水平边界。
#[derive(Clone, Debug)]
pub struct PaintedWaterFootprint {
    cells: [u32; 2],                     // 与实际绘制水面完全相同的局部规则网格单元数。
    local_min: [f32; 2],                 // 活跃水面网格局部X/Z最小端点。
    local_max: [f32; 2],                 // 活跃水面网格局部X/Z最大端点。
    vertex_alpha: std::sync::Arc<[f32]>, // 上传块共享完整互动足迹，不能逐块深拷贝。
}

impl PaintedWaterFootprint {
    /// 从后台已经完成的可见水面网格建立只读玩法足迹。
    pub fn from_visible_mesh(
        cells: [u32; 2],        // 实际水面网格X/Z单元数。
        local_min: [f32; 2],    // 活跃网格局部X/Z最小端点。
        local_max: [f32; 2],    // 活跃网格局部X/Z最大端点。
        vertex_alpha: Vec<f32>, // 与Mesh顶点颜色逐顶点相同的透明度。
    ) -> Self {
        let expected_vertices = (cells[0] as usize + 1).saturating_mul(cells[1] as usize + 1); // 使用受检网格尺寸计算完整顶点数。
        debug_assert_eq!(
            vertex_alpha.len(),
            expected_vertices,
            "绘制水互动足迹必须与实际水面网格逐顶点一致"
        ); // 后台构建纯函数内部错误应在测试和调试构建立刻暴露。
        Self {
            cells,     // 保留实际渲染网格分辨率。
            local_min, // 保留活跃水面最小端点。
            local_max, // 保留活跃水面最大端点。
            vertex_alpha: vertex_alpha.into(),
        }
    }

    /// 为合法全零水层建立不会命中任何位置的空足迹。
    pub fn empty(local_min: [f32; 2], local_max: [f32; 2]) -> Self {
        Self {
            cells: [0, 0],                    // 零单元让运行时在任何除法和索引前直接拒绝。
            local_min,                        // 保留作者范围供诊断值结构完整。
            local_max,                        // 保留作者范围供诊断值结构完整。
            vertex_alpha: Default::default(), // 空水层不占用额外互动网格内存。
        }
    }

    /// 按水面Mesh相同的对角线，对脚下位置执行一次三角形顶点透明度插值。
    pub fn sample_visible_alpha(&self, local_xz: Vec2) -> Option<f32> {
        let size_x = self.local_max[0] - self.local_min[0]; // 取得活跃网格局部X跨度。
        let size_z = self.local_max[1] - self.local_min[1]; // 取得活跃网格局部Z跨度。
        if self.cells[0] == 0
            || self.cells[1] == 0
            || size_x <= f32::EPSILON
            || size_z <= f32::EPSILON
            || !local_xz.x.is_finite()
            || !local_xz.y.is_finite()
            || local_xz.x < self.local_min[0]
            || local_xz.x > self.local_max[0]
            || local_xz.y < self.local_min[1]
            || local_xz.y > self.local_max[1]
        {
            return None; // 空足迹、坏坐标与活跃网格外位置都不能授权玩家水波。
        }
        let grid_x = (local_xz.x - self.local_min[0]) / size_x * self.cells[0] as f32; // 映射到连续网格X坐标。
        let grid_z = (local_xz.y - self.local_min[1]) / size_z * self.cells[1] as f32; // 映射到连续网格Z坐标。
        let cell_x = grid_x
            .floor()
            .clamp(0.0, self.cells[0].saturating_sub(1) as f32) as u32; // 最大端点归入最后一个单元。
        let cell_z = grid_z
            .floor()
            .clamp(0.0, self.cells[1].saturating_sub(1) as f32) as u32; // 最大端点归入最后一个单元。
        let fraction_x = (grid_x - cell_x as f32).clamp(0.0, 1.0); // 取得单元内横向插值比例。
        let fraction_z = (grid_z - cell_z as f32).clamp(0.0, 1.0); // 取得单元内纵向插值比例。
        let vertex_width = self.cells[0] + 1; // 顶点行宽比单元数多一。
        let top_left = (cell_z * vertex_width + cell_x) as usize; // 当前单元左上顶点下标。
        let top_right = top_left + 1; // 当前单元右上顶点下标。
        let bottom_left = top_left + vertex_width as usize; // 当前单元左下顶点下标。
        let bottom_right = bottom_left + 1; // 当前单元右下顶点下标。
        let top_left_alpha = *self.vertex_alpha.get(top_left)?; // 损坏足迹安全退化为不命中。
        let top_right_alpha = *self.vertex_alpha.get(top_right)?; // 读取实际Mesh右上顶点透明度。
        let bottom_left_alpha = *self.vertex_alpha.get(bottom_left)?; // 读取实际Mesh左下顶点透明度。
        let bottom_right_alpha = *self.vertex_alpha.get(bottom_right)?; // 读取实际Mesh右下顶点透明度。
        let alpha = if fraction_z >= fraction_x {
            top_left_alpha * (1.0 - fraction_z)
                + bottom_left_alpha * (fraction_z - fraction_x)
                + bottom_right_alpha * fraction_x
            // 左下三角与Mesh索引`左上-左下-右下`使用完全相同的重心权重。
        } else {
            top_left_alpha * (1.0 - fraction_x)
                + bottom_right_alpha * fraction_z
                + top_right_alpha * (fraction_x - fraction_z)
            // 右上三角与Mesh索引`左上-右下-右上`使用完全相同的重心权重。
        };
        alpha.is_finite().then_some(alpha) // 非有限完成值不能授权玩家水波。
    }
}

/// 判断局部点是否落在绘制水域实际具有可见透明度的三角形内。
pub fn painted_water_footprint_contains(footprint: &PaintedWaterFootprint, local_xz: Vec2) -> bool {
    footprint
        .sample_visible_alpha(local_xz) // 常数次读取实际渲染网格的四个相邻顶点。
        .is_some_and(|alpha| alpha > f32::EPSILON) // 透明保护边和网格外区域都不属于互动水面。
}
