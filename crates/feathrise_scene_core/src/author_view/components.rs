//! 跨作者宿主与工程的固定相机Uniform；句柄、管线和实际GPU生命周期由原实现管理。
use bevy::{
    mesh::{PrimitiveTopology, VertexAttributeValues},
    prelude::*,
    render::{extract_component::ExtractComponent, render_resource::ShaderType},
};

#[derive(Component, Clone, Copy, PartialEq, ExtractComponent, ShaderType)]
#[extract_app(bevy::render::RenderApp)]
pub struct ShadingView {
    pub options: Vec4, // 线框/实体/材质/渲染、轮廓增强、法线颜色、显示背景。
    pub wire: Vec4,    // 穿透、工作室光源、纯三角线框；末字段低两位为平直及三角线叠加。
}

impl ShadingView {
    /// 关闭场景背景的作者视口使用工作区配色；试玩的模型三角线框有独立的显示合同。
    pub fn uses_work_background(&self) -> bool {
        self.wire.z < 0.5 && (self.options.x < 0.5 || self.options.w < 0.5)
    }

    /// 游戏预览检查真实模型三角网格；不隐藏作者多边形面内对角线，也不附加无限参考网格。
    pub fn mesh_triangles() -> Self {
        Self { options: Vec4::new(0.0, 1.0, 0.0, 1.0), wire: Vec4::new(0.0, 0.0, 1.0, 0.0) }
    }
}

#[derive(Component, Clone, Copy, PartialEq, ExtractComponent, ShaderType)]
#[extract_app(bevy::render::RenderApp)]
pub struct GridView {
    pub origin_stride: Vec4,
    pub plane: Vec4,
    pub axis_u: Vec4,
    pub axis_v: Vec4,
}

impl GridView {
    /// 固定世界y=0的水平参考面，不依赖当前资产、相对吸附原点或观察目标。
    pub fn horizontal_world(step: f32) -> Self {
        Self {
            origin_stride: Vec3::ZERO.extend(if step.is_finite() && step > 0.0 { step } else { 1.0 }),
            plane: Vec3::Y.extend(0.0),
            axis_u: Vec4::X,
            axis_v: Vec4::Z,
        }
    }

    /// 两种作者视口共用世界参考网格：相对吸附原点与手柄高度都不能移动网格或主轴。
    pub fn world_anchored(mut self) -> Self {
        self.origin_stride = Vec3::ZERO.extend(self.origin_stride.w);
        self.plane.w = 0.0;
        self
    }
}

/// 仅引用已有网格实体。提取时读取已经传播的世界变换，包括父级非均匀缩放和剪切。
#[derive(Component, PartialEq)]
pub struct SelectionOutline {
    entities: Vec<Entity>,
    color: LinearRgba,
}

impl SelectionOutline {
    pub const DEFAULT_COLOR: LinearRgba = LinearRgba::rgb(1.55, 0.46, 0.014);

    pub fn new(entities: Vec<Entity>) -> Self {
        debug_assert!(!entities.is_empty());
        Self { entities, color: Self::DEFAULT_COLOR }
    }

    /// 提取只借用原有选中列表，不为跨库读取复制实体。
    pub fn entities(&self) -> &[Entity] {
        &self.entities
    }

    pub fn color(&self) -> LinearRgba {
        self.color
    }

    /// 线性颜色由作者视口提供，描边宽度和遮罩继续共用。
    pub fn with_color(mut self, color: LinearRgba) -> Self {
        self.color = color;
        self
    }
}

/// 遮罩复用静态、不裁切的三角表面，其他材质和变形源继续使用原有选择表现。
pub fn supports_selection_outline(mesh: &Mesh, material: &StandardMaterial) -> bool {
    material.alpha_mode == AlphaMode::Opaque
        && mesh.primitive_topology() == PrimitiveTopology::TriangleList
        && matches!(
            mesh.try_attribute(Mesh::ATTRIBUTE_POSITION),
            Ok(VertexAttributeValues::Float32x3(_))
        )
        && !mesh
            .try_contains_attribute(Mesh::ATTRIBUTE_JOINT_INDEX)
            .unwrap_or(true)
        && !mesh.try_has_morph_targets().unwrap_or(true)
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

    #[test]
    fn world_grid_plane_and_main_axes_stay_at_the_world_origin_for_all_views() {
        for (normal, axis_u, axis_v) in [
            (Vec3::Y, Vec3::X, Vec3::Z),
            (Vec3::Z, Vec3::X, Vec3::Y),
            (Vec3::X, Vec3::Z, Vec3::Y),
        ] {
            let point = axis_u * 12.0 + axis_v * -3.0;
            for focus in [Vec3::new(0.3, 4.25, -0.7), Vec3::new(1000.2, -91.0, 207.8)] {
                let view = GridView {
                    origin_stride: focus.extend(0.5),
                    plane: normal.extend(focus.dot(normal)),
                    axis_u: axis_u.extend(0.0),
                    axis_v: axis_v.extend(0.0),
                }.world_anchored();
                // 用不同相机射线击中同一世界点；网格坐标及两条主轴均不得继承对象或观察目标偏移。
                let camera = focus + normal * 200.0;
                let ray = point - camera;
                let distance = (view.plane.w - camera.dot(normal)) / ray.dot(normal);
                let hit = camera + ray * distance;
                let offset = hit - view.origin_stride.truncate();
                let coordinate = Vec2::new(offset.dot(axis_u), offset.dot(axis_v)) / view.origin_stride.w;
                assert!(coordinate.distance(Vec2::new(24.0, -6.0)) < 0.001);
                assert_eq!(view.origin_stride, Vec4::new(0.0, 0.0, 0.0, 0.5));
                assert_eq!(view.plane, normal.extend(0.0));
                assert!(view.world_anchored() == view);
            }
        }
    }

    #[test]
    fn horizontal_world_fallback_keeps_valid_density_and_rejects_invalid_spacing() {
        for step in [0.1, 1.0, 100.0, 0.0, -1.0, f32::NAN, f32::INFINITY] {
            let grid = GridView::horizontal_world(step);
            assert_eq!(grid.origin_stride.truncate(), Vec3::ZERO);
            assert_eq!(grid.plane, Vec3::Y.extend(0.0));
            assert_eq!(grid.axis_u, Vec4::X);
            assert_eq!(grid.axis_v, Vec4::Z);
            assert_eq!(grid.origin_stride.w, if step.is_finite() && step > 0.0 { step } else { 1.0 });
        }
    }
}
