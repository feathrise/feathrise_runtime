//! 在场景摆放记录间转换参数立方体与可编辑八点配方。

use crate::ScenePlacementAssetTarget;

impl ScenePlacementAssetTarget {
    /// 返回固定八顶点的本地半毫米坐标；参数立方体直接±全毫米尺寸，无中心漂移或奇数丢精度。
    pub fn editable_vertices_half_mm(&self) -> Option<[[i32; 3]; 8]> {
        match self {
            Self::Cuboid { size_mm, .. } => feathrise_mesh::cuboid_vertices_half_mm(*size_mm),
            Self::EditableCuboid { vertices_half_mm, .. } => Some(*vertices_half_mm),
            _ => None,
        }
    }

    /// 首次真实几何修改才转换正式记录；只进入编辑模式不制造历史和保存差异。
    pub fn into_editable(self) -> Option<Self> {
        match self {
            Self::Cuboid { color_srgb, roughness_milli, collision, .. } => Some(Self::EditableCuboid {
                vertices_half_mm: self.editable_vertices_half_mm()?, color_srgb, roughness_milli, collision,
            }),
            Self::EditableCuboid { .. } | Self::EditableMesh { .. } => Some(self),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{EDITABLE_CUBOID_FACES, EDITABLE_CUBOID_TRIANGLES};

    #[test]
    fn editable_conversion_preserves_odd_millimeter_dimensions_center_and_material() {
        let target = ScenePlacementAssetTarget::Cuboid {
            size_mm: [1, 3, 9_999_999], color_srgb: [1, 70, 200], roughness_milli: 321, collision: false,
        };
        let editable = target.into_editable().unwrap();
        let vertices = editable.editable_vertices_half_mm().unwrap();
        assert_eq!(vertices[0], [-1, -3, -9_999_999]);
        assert_eq!(vertices[7], [1, 3, 9_999_999]);
        assert!(editable.validate().is_ok());
        assert_eq!(editable.clone().into_editable(), Some(editable.clone()));
        let json = serde_json::to_string(&editable).unwrap();
        assert_eq!(serde_json::from_str::<ScenePlacementAssetTarget>(&json).unwrap(), editable);
        assert!(editable.is_builtin());
        assert!(editable.mesh_reference("").is_none());
        assert!(ScenePlacementAssetTarget::Scene0.into_editable().is_none());
    }

    #[test]
    fn editable_validation_rejects_degenerate_out_of_range_and_bad_material() {
        let target = ScenePlacementAssetTarget::DEFAULT_CUBOID.into_editable().unwrap();
        let original = target.editable_vertices_half_mm().unwrap();
        let invalid = |vertices_half_mm, roughness_milli| ScenePlacementAssetTarget::EditableCuboid {
            vertices_half_mm, color_srgb: [160; 3], roughness_milli, collision: true,
        };
        let mut duplicate = original;
        duplicate[7] = duplicate[6];
        assert!(invalid(duplicate, 700).validate().is_err());
        let mut far = original;
        far[7][0] = 20_000_001;
        assert!(invalid(far, 700).validate().is_err());
        let mut flat = original;
        for point in &mut flat { point[1] = 0; }
        assert!(invalid(flat, 700).validate().is_err());
        let mut collinear = original;
        collinear[6] = [-2_000, -2_000, 0];
        assert!(invalid(collinear, 700).validate().unwrap_err().contains("退化"));
        let mut precision_loss = original;
        for point in &mut precision_loss { point[0] = if point[0] < 0 { 19_999_999 } else { 20_000_000 }; }
        assert!(invalid(precision_loss, 700).validate().unwrap_err().contains("精度"));
        assert!(invalid(original, 1_001).validate().is_err());
    }

    #[test]
    fn editable_cuboid_allows_a_face_to_move_beyond_its_opposite() {
        let mut target = ScenePlacementAssetTarget::DEFAULT_CUBOID.into_editable().unwrap();
        let ScenePlacementAssetTarget::EditableCuboid { vertices_half_mm, .. } = &mut target else { unreachable!() };
        for i in EDITABLE_CUBOID_FACES[1] { vertices_half_mm[i][0] = -3000; }
        target.validate().unwrap();
        let mesh = target.editable_geometry().unwrap();
        assert_eq!(mesh.triangles(), EDITABLE_CUBOID_TRIANGLES);
        assert_eq!(mesh.bounds_half_mm(), ([-3000, -2000, -2000], [-2000, 2000, 2000]));
    }
}
