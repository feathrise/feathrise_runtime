//! 受检作者网格到显示和 GLB 面角数据的唯一转换，调用方负责后台调度和资产安装。

use bevy_math::Vec3;
use bevy_mesh::{Indices, Mesh, MeshVertexAttribute, PrimitiveTopology, VertexFormat};
use bevy_shape::Aabb3d;

use crate::{EditableMeshGeometry, author_position};

/// 声明UV1承载作者真实边编码；私有固定ID排在标准属性之后，不改变原属性偏移或正式Shader输入。
/// 额外Float32使完整顶点步长增加4字节，避免与普通UV1网格共用源管线/多重绘制批次；无需逐实体提取标记。
pub const ATTRIBUTE_AUTHORING_WIRE: MeshVertexAttribute = MeshVertexAttribute::new(
    "AuthoringWire", 0x4155_5448_5749_5245, VertexFormat::Float32,
);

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

/// 正式显示与编辑幽灵共用十二三角及逐三角法线，非平面四边面不会假装成单一平面。
/// 输入必须先通过目标validate；固定36顶点和36索引的构造预算与场景规模无关。
pub fn editable_cuboid_mesh(vertices_half_mm: [[i32; 3]; 8]) -> Mesh {
    editable_mesh_mesh(EditableMeshGeometry::from_cuboid_vertices(vertices_half_mm))
}

/// 显示与碰撞消费同一份已经验证并缓存的作者三角。大网格调用方在后台构造。
pub fn editable_mesh_mesh(geometry: EditableMeshGeometry) -> Mesh {
    let surface = expand_triangles(&geometry);
    let count = surface.positions.len();
    let indices = Indices::U32(surface.indices().collect());
    let mut uv = Vec::with_capacity(count);
    let mut authoring_wire = Vec::with_capacity(count);
    for (face_index, triangle) in geometry.triangles_with_faces() {
        uv.extend([[0.0, 0.0], [1.0, 0.0], [1.0, 1.0]]);
        // UV1只供作者线框使用：bit i对应顶点i的对边；必须查所属面的边界，不能把三角化对角线当真边。
        // 同一三角三点保存相同mask*4偏移，余下xy是重心坐标，z由1-x-y还原；原UV0保持不变。
        let face = geometry.faces()[*face_index].indices();
        let mut mask = 0_u8;
        for corner in 0..3 {
            let edge = [triangle[(corner + 1) % 3], triangle[(corner + 2) % 3]];
            if (0..face.len()).any(|side| {
                let boundary = [face[side] as usize, face[(side + 1) % face.len()] as usize];
                boundary == edge || boundary == [edge[1], edge[0]]
            }) {
                mask |= 1 << corner;
            }
        }
        let packed_mask = f32::from(mask) * 4.0;
        authoring_wire.extend([[packed_mask + 1.0, 0.0], [packed_mask, 1.0], [packed_mask, 0.0]]);
    }
    let mut mesh = Mesh::new(PrimitiveTopology::TriangleList, Default::default());
    mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, surface.positions);
    mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, surface.normals);
    mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, uv);
    mesh.insert_attribute(Mesh::ATTRIBUTE_UV_1, authoring_wire);
    // 标记只区分布局，实际边界数据仍在 UV1。
    mesh.insert_attribute(ATTRIBUTE_AUTHORING_WIRE, vec![0.0_f32; count]);
    mesh.insert_indices(indices);
    mesh.final_aabb = Some(Aabb3d::from_min_max(
        Vec3::from_array(surface.min), Vec3::from_array(surface.max),
    ));
    mesh
}

// 不启动 App 就能验证面角顺序、旧布局和包围盒。场景侧另测碰撞与材质安装。
#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MeshFace, cuboid_vertices_half_mm};
    use bevy_mesh::VertexAttributeValues;

    #[test]
    fn offset_warped_quad_preserves_face_order_and_distinct_normals() {
        let geometry = EditableMeshGeometry::from_open_surface(
            vec![[2000, -4000, 8000], [4000, -4000, 8000], [4000, -2000, 8000], [2000, -2000, 10000]],
            vec![MeshFace::new(&[0, 1, 2, 3]).unwrap()],
        ).unwrap();
        let mesh = editable_mesh_mesh(geometry);
        let [a, b, c, d] = [[1., -2., 4.], [2., -2., 4.], [2., -1., 4.], [1., -1., 5.]];
        assert_eq!(mesh.attribute(Mesh::ATTRIBUTE_POSITION),
            Some(&VertexAttributeValues::Float32x3(vec![a, b, c, a, c, d])));
        let flat = Vec3::Z.to_array();
        let tilted = Vec3::new(1., -1., 1.).normalize().to_array();
        assert_eq!(mesh.attribute(Mesh::ATTRIBUTE_NORMAL),
            Some(&VertexAttributeValues::Float32x3(vec![flat, flat, flat, tilted, tilted, tilted])));
        assert_eq!(mesh.indices().unwrap().iter().collect::<Vec<_>>(), [0, 1, 2, 3, 4, 5]);
        let bounds = mesh.final_aabb.unwrap();
        assert_eq!(bounds.min.to_array(), a);
        assert_eq!(bounds.max.to_array(), [2., -1., 5.]);
    }

    #[test]
    fn authoring_wire_layout_stays_distinct_from_plain_uv1_meshes_with_or_without_colors() {
        let geometry = EditableMeshGeometry::checked_cuboid(cuboid_vertices_half_mm([2000; 3]).unwrap()).unwrap();
        for with_colors in [false, true] {
            let mut authoring = editable_mesh_mesh(geometry.clone());
            if with_colors {
                authoring.insert_attribute(Mesh::ATTRIBUTE_COLOR, vec![[1.0_f32; 4]; 36]);
            } // 幽灵可额外带原顶点颜色，仍需与相同标准属性集合的普通网格隔离。
            let VertexAttributeValues::Float32(marker) = authoring.attribute(ATTRIBUTE_AUTHORING_WIRE).unwrap() else { panic!("布局标记必须是单精度标量") };
            assert_eq!(marker.as_slice(), &[0.0; 36]);
            let mut plain = authoring.clone();
            plain.remove_attribute(ATTRIBUTE_AUTHORING_WIRE).unwrap();
            let mut layouts = bevy_mesh::MeshVertexBufferLayouts::default();
            let authoring_layout = authoring.get_mesh_vertex_buffer_layout(&mut layouts);
            let plain_layout = plain.get_mesh_vertex_buffer_layout(&mut layouts);
            assert!(authoring_layout.0.contains(ATTRIBUTE_AUTHORING_WIRE));
            assert!(!plain_layout.0.contains(ATTRIBUTE_AUTHORING_WIRE));
            let mut inputs = vec![Mesh::ATTRIBUTE_POSITION.at_shader_location(0), Mesh::ATTRIBUTE_NORMAL.at_shader_location(1),
                Mesh::ATTRIBUTE_UV_0.at_shader_location(2), Mesh::ATTRIBUTE_UV_1.at_shader_location(3)];
            if with_colors { inputs.push(Mesh::ATTRIBUTE_COLOR.at_shader_location(4)); }
            let authoring_pipeline_layout = authoring_layout.0.get_layout(&inputs).unwrap();
            let plain_pipeline_layout = plain_layout.0.get_layout(&inputs).unwrap();
            assert_eq!(authoring_pipeline_layout.attributes, plain_pipeline_layout.attributes, "原属性偏移和Shader输入必须保留");
            assert_eq!(authoring_pipeline_layout.array_stride, plain_pipeline_layout.array_stride + 4);
            assert_eq!(authoring_pipeline_layout.array_stride, if with_colors { 60 } else { 44 });
            assert_ne!(authoring_pipeline_layout, plain_pipeline_layout,
                "Bevy会按最终VertexBufferLayout去重，不能仅靠未被Shader读取的属性ID隔离多重绘制批次");
        }
    }
}
