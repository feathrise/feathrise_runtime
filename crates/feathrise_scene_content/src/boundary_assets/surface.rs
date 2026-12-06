//! 旧空气墙路径转换为普通网格。新几何不含封边或厚度。

use super::SceneBoundaryPath;
use crate::{EditableMeshGeometry, MAX_SCENE_PLACEMENT_SCALE, MIN_SCENE_PLACEMENT_SCALE, MeshFace};
use bevy::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SceneBoundarySurface {
    /// 半毫米网格使用本地坐标。世界锚点使远离场景原点的墙保留编辑精度。
    pub origin: Vec3,
    /// 对象变换独立保存，旋转、缩放和改高度时共享原网格。
    pub yaw_degrees: f32,
    pub scale: Vec3,
    pub geometry: EditableMeshGeometry,
}

impl SceneBoundarySurface {
    pub fn validate(&self) -> Result<(), String> {
        if !self.origin.is_finite()
            || !self.yaw_degrees.is_finite()
            || !self.scale.to_array().into_iter().all(|scale| {
                (MIN_SCENE_PLACEMENT_SCALE..=MAX_SCENE_PLACEMENT_SCALE).contains(&scale)
            })
            || !self.bounds().into_iter().all(Vec3::is_finite)
        {
            return Err("空气墙的位置、旋转或缩放无效".into());
        }
        self.geometry.validate()
    }

    pub fn bounds(&self) -> [Vec3; 2] {
        let (min, max) = self.geometry.bounds_half_mm();
        let transform = self.transform();
        let center = (local_point(min) + local_point(max)) * 0.5;
        let half = (local_point(max) - local_point(min)) * 0.5 * self.scale;
        let axes = Mat3::from_quat(transform.rotation);
        let extent = axes.x_axis.abs() * half.x + axes.y_axis.abs() * half.y + axes.z_axis.abs() * half.z;
        let center = transform.transform_point(center);
        [center - extent, center + extent]
    }

    pub fn world_point(&self, index: usize) -> Vec3 {
        self.transform().transform_point(local_point(self.geometry.vertices()[index]))
    }

    pub fn transform(&self) -> Transform {
        Transform::from_translation(self.origin)
            .with_rotation(Quat::from_rotation_y(self.yaw_degrees.to_radians()))
            .with_scale(self.scale)
    }
}

impl SceneBoundaryPath {
    /// 直墙是一张四边面，折墙共享相邻面交界的上下顶点。只有旧文件需要由折线派生。
    pub fn editable_surface(&self) -> Result<SceneBoundarySurface, String> {
        if let Some(surface) = &self.surface {
            return Ok(surface.clone());
        }
        let first = *self.points.first().ok_or("空气墙尚未放置")?;
        let (min, max) = self.points.iter().copied().map(Vec2::from_array).fold(
            (Vec2::from_array(first), Vec2::from_array(first)),
            |(min, max), p| (min.min(p), max.max(p)),
        );
        let center = (min + max) * 0.5;
        let origin = Vec3::new(center.x, (self.bottom_y + self.top_y) * 0.5, center.y);
        let vertices = self.points.iter().flat_map(|&[x, z]| {
            [self.bottom_y, self.top_y].map(|y| {
                ((Vec3::new(x, y, z) - origin) * 2000.0).round().as_ivec3().to_array()
            })
        }).collect();
        let count = self.points.len() as u32;
        let face_count = count.saturating_sub(1) + u32::from(self.closed && count >= 3);
        let faces = (0..face_count).map(|a| {
            let b = (a + 1) % count;
            MeshFace::new(&[2 * a, 2 * b, 2 * b + 1, 2 * a + 1])
        }).collect::<Result<Vec<_>, _>>()?;
        Ok(SceneBoundarySurface {
            origin, yaw_degrees: 0.0, scale: Vec3::ONE,
            geometry: EditableMeshGeometry::from_open_surface(vertices, faces)?,
        })
    }
}

fn local_point(point: [i32; 3]) -> Vec3 {
    Vec3::from_array(point.map(|coordinate| coordinate as f32 * 0.0005))
}
