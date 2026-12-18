//! 可编辑立方体的固定共享拓扑与半毫米坐标转换。几何校验与普通编辑网格共用。

use crate::ScenePlacementAssetTarget;

/// 顶点索引按XYZ正向位排列：0---、1+--、2-+-、3++-、4--+、5+-+、6-++、7+++。
pub const EDITABLE_CUBOID_EDGES: [[usize; 2]; 12] = [
    [0, 1], [2, 3], [4, 5], [6, 7],
    [0, 2], [1, 3], [4, 6], [5, 7],
    [0, 4], [1, 5], [2, 6], [3, 7],
];

/// 六个外向四边面，依次为-X、+X、-Y、+Y、-Z、+Z；相邻面复用真实共享顶点。
pub const EDITABLE_CUBOID_FACES: [[usize; 4]; 6] = [
    [0, 4, 6, 2], [1, 3, 7, 5], [0, 1, 5, 4],
    [2, 6, 7, 3], [0, 2, 3, 1], [4, 5, 7, 6],
];

/// 每面固定沿0→2三角化，显示、碰撞和面选择必须消费完全相同的十二个三角形。
pub const EDITABLE_CUBOID_TRIANGLES: [[usize; 3]; 12] = [
    [0, 4, 6], [0, 6, 2], [1, 3, 7], [1, 7, 5],
    [0, 1, 5], [0, 5, 4], [2, 6, 7], [2, 7, 3],
    [0, 2, 3], [0, 3, 1], [4, 5, 7], [4, 7, 6],
];

impl ScenePlacementAssetTarget {
    /// 返回固定八顶点的本地半毫米坐标；参数立方体直接±全毫米尺寸，无中心漂移或奇数丢精度。
    pub fn editable_vertices_half_mm(&self) -> Option<[[i32; 3]; 8]> {
        match self {
            Self::Cuboid { size_mm, .. } => {
                let size = size_mm.map(i32::try_from);
                let [Ok(x), Ok(y), Ok(z)] = size else { return None; };
                Some(std::array::from_fn(|index| [
                    if index & 1 == 0 { -x } else { x },
                    if index & 2 == 0 { -y } else { y },
                    if index & 4 == 0 { -z } else { z },
                ]))
            }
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
    fn editable_fixed_topology_is_closed_outward_and_allows_warped_faces() {
        let mut target = ScenePlacementAssetTarget::DEFAULT_CUBOID.into_editable().unwrap();
        let ScenePlacementAssetTarget::EditableCuboid { ref mut vertices_half_mm, .. } = target else { unreachable!() };
        vertices_half_mm[7] = [2_500, 2_800, 1_700];
        assert!(target.validate().is_ok());
        // 内凹角仍是合法闭壳；不能把点编辑偷换成只允许凸包的尺寸调整。
        let ScenePlacementAssetTarget::EditableCuboid { ref mut vertices_half_mm, .. } = target else { unreachable!() };
        vertices_half_mm[7] = [500, 500, 500];
        assert!(target.validate().is_ok());
        for edge in EDITABLE_CUBOID_EDGES {
            assert_eq!(EDITABLE_CUBOID_FACES.iter().filter(|face| (0..4).any(|i| [face[i], face[(i+1)%4]] == edge || [face[(i+1)%4], face[i]] == edge)).count(), 2);
        }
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
