//! GLB 保存和显示生成共用面角顺序、位置、法线与包围盒。

use crate::{EditableMeshGeometry, author_position};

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
