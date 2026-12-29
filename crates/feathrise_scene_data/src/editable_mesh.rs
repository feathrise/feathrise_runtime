//! 在场景摆放记录与共享作者网格间转换，保留材质、碰撞及旧八点配方的身份。

use crate::{EditableMeshGeometry, ScenePlacementAssetTarget};

#[cfg(test)]
mod tests;

impl ScenePlacementAssetTarget {
    /// 元素变换只改变坐标时保留旧八点来源；已拓扑编辑的对象继续使用完整网格来源。
    pub fn with_editable_geometry(&self, geometry: EditableMeshGeometry) -> Result<Self, String> {
        let (color_srgb, roughness_milli, collision) = match *self {
            Self::Cuboid { color_srgb, roughness_milli, collision, .. }
            | Self::EditableCuboid { color_srgb, roughness_milli, collision, .. }
            | Self::EditableMesh { color_srgb, roughness_milli, collision, .. } => (color_srgb, roughness_milli, collision),
            _ => return Err("当前对象不支持网格编辑".into()),
        };
        let target = if !matches!(self, Self::EditableMesh { .. })
            && let Some(vertices_half_mm) = geometry.cuboid_vertices()
        {
            Self::EditableCuboid { vertices_half_mm, color_srgb, roughness_milli, collision }
        } else {
            Self::EditableMesh { geometry, color_srgb, roughness_milli, collision }
        };
        target.validate()?;
        Ok(target)
    }

    pub fn editable_geometry(&self) -> Option<EditableMeshGeometry> {
        if let Self::EditableMesh { geometry, .. } = self {
            return Some(geometry.clone());
        }
        self.validate().ok()?;
        EditableMeshGeometry::checked_cuboid(self.editable_vertices_half_mm()?).ok()
    }
}
