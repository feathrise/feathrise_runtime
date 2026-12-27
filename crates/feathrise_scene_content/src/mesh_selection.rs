//! 编辑器与场景运行库共用描边资格判断。仅传递选择的相机和输入组件无需依赖网格算法。
use bevy::{
    mesh::{PrimitiveTopology, VertexAttributeValues},
    prelude::*,
};

/// 遮罩复用静态、不裁切的三角表面，其他材质和变形源继续使用原有选择表现。
pub fn supports_selection_outline(mesh: &Mesh, material: &StandardMaterial) -> bool {
    material.alpha_mode == AlphaMode::Opaque
        && mesh.primitive_topology() == PrimitiveTopology::TriangleList
        && matches!(
            mesh.try_attribute(Mesh::ATTRIBUTE_POSITION),
            Ok(VertexAttributeValues::Float32x3(_))
        )
        && !feathrise_mesh_core::has_skin_or_morph_targets(mesh).unwrap_or(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outline_requires_an_opaque_static_triangle_surface() {
        let mut mesh = Mesh::from(Cuboid::default());
        let mut material = StandardMaterial::default();
        assert!(supports_selection_outline(&mesh, &material));
        material.alpha_mode = AlphaMode::Blend;
        assert!(!supports_selection_outline(&mesh, &material));
        material.alpha_mode = AlphaMode::Opaque;
        mesh.remove_attribute(Mesh::ATTRIBUTE_POSITION);
        assert!(!supports_selection_outline(&mesh, &material));
    }
}
