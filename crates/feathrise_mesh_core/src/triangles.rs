//! GLB 保存和显示生成共用面角顺序、位置、法线与包围盒。

use crate::{EditableMeshGeometry, MAX_EDITABLE_MESH_FACE_VERTICES, author_position};
use bevy_math::DVec3;
use std::sync::LazyLock;

// 三、四边面保持首三角的历史朝向。更多边界点沿凸环排布，凹面耳切或共线边点也不会引入退化 UV。
static FACE_UV: LazyLock<Vec<Vec<[f32; 2]>>> = LazyLock::new(|| {
    (0..=MAX_EDITABLE_MESH_FACE_VERTICES).map(|count| (0..count).map(|i| {
        if count <= 4 { return [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]][i]; }
        let (sin, cos) = (std::f64::consts::TAU * i as f64 / count as f64).sin_cos();
        [(0.5 + 0.5 * cos) as f32, (0.5 + 0.5 * sin) as f32]
    }).collect()).collect()
});

/// 独立三角形用同一物体的包围盒及主轴投影。相邻同向面共用边上的 UV，平滑着色后仍能合面。
fn triangle_uv(geometry: &EditableMeshGeometry, triangle: [usize; 3]) -> [[f32; 2]; 3] {
    let points = triangle.map(|i| DVec3::from_array(geometry.vertices()[i].map(f64::from)));
    let normal = (points[1] - points[0]).cross(points[2] - points[0]);
    let axis = normal.abs().max_position();
    let u = (axis + 1) % 3;
    let v = (axis + 2) % 3;
    let axes = if normal[axis] > 0.0 { [u, v] } else { [v, u] };
    let (min, max) = geometry.bounds_half_mm();
    let uv = points.map(|point| axes.map(|i| {
        let origin = f64::from(min[i]);
        ((point[i] - origin) / (f64::from(max[i]) - origin)) as f32
    }));
    let [a, b, c] = uv;
    if (b[0]-a[0])*(c[1]-a[1]) > (b[1]-a[1])*(c[0]-a[0]) { uv }
    else { [[0., 0.], [1., 0.], [1., 1.]] } // 大坐标下极小三角的 f32 投影可能退化。
}

/// 标准 GLB 与显示共用 UV0。参数立方体保持 Bevy Cuboid 六面朝向，编辑网格按作者面的边界点分配。
pub fn builtin_uv0(geometry: &EditableMeshGeometry, parameter_cuboid: bool) -> impl Iterator<Item = [f32; 2]> + '_ {
    geometry.triangles_with_faces().iter().flat_map(move |&(face, triangle)| {
        if !parameter_cuboid {
            // 三角化对角线不是 UV 缝。即使四边面不共面，同一作者角在每个三角中也要完全相同。
            let boundary = geometry.faces()[face].indices();
            if boundary.len() == 3 { return triangle_uv(geometry, triangle); }
            let uv = &FACE_UV[boundary.len()];
            return triangle.map(|vertex| uv[boundary.iter().position(|&v| v as usize == vertex)
                .expect("受检作者三角只使用当前面的边界点")]);
        }
        triangle.map(|vertex| {
            let [x, y, z] = [(vertex & 1) as f32, ((vertex >> 1) & 1) as f32, ((vertex >> 2) & 1) as f32];
            match face {
                0 => [1.0 - y, 1.0 - z], // -X
                1 => [y, z],             // +X
                2 => [1.0 - x, 1.0 - z], // -Y
                3 => [x, z],             // +Y
                4 => [1.0 - x, 1.0 - y], // -Z
                5 => [x, y],             // +Z
                _ => unreachable!("参数立方体只有六个固定作者面"),
            }
        })
    })
}

/// GLB 与显示网格均按三角面角展开，同一个作者顶点在折角处可以有不同法线。
pub struct ExpandedTriangles {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub min: [f32; 3],
    pub max: [f32; 3],
}

impl ExpandedTriangles {
    /// 每个面角仅使用一次。GLB 可流式写入索引，只有 Bevy Mesh 需要持有数组。
    pub fn indices(&self) -> std::ops::Range<u32> {
        0..u32::try_from(self.positions.len()).expect("受检网格的面角数量在 u32 范围内")
    }
}

/// 只生成两端共用的数据。写 GLB 时无需创建 Bevy Mesh 或计算编辑器线框。
pub fn expand_triangles(geometry: &EditableMeshGeometry) -> ExpandedTriangles {
    let vertices: Vec<_> = geometry.vertices().iter().copied().map(author_position).collect();
    let count = geometry.triangles().len() * 3;
    let mut positions = Vec::with_capacity(count);
    let mut normals = Vec::with_capacity(count);
    for triangle in geometry.triangles() {
        let [a, b, c] = triangle.map(|index| vertices[index]);
        let normal = (b - a).cross(c - a).normalize_or_zero().to_array();
        positions.extend([a.to_array(), b.to_array(), c.to_array()]);
        normals.extend([normal; 3]);
    }
    // 校验已排除孤立点，作者包围盒与展开后的顶点范围一致，无需再扫描面角。
    let (min, max) = geometry.bounds_half_mm();
    ExpandedTriangles {
        positions, normals,
        min: author_position(min).to_array(),
        max: author_position(max).to_array(),
    }
}
