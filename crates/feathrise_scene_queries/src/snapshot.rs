//! 保留 SDK 的固有方法与枚举构造方式。借用快照不克隆碰撞体、页表或转换矩阵。

use super::{Geometry, TerrainObjectRaySnapshot, TerrainSolver};
use bevy::prelude::*;
use feathrise_scene_world::ClipmapGroundHit;

impl<'a> From<&'a TerrainObjectRaySnapshot> for Geometry<'a> {
    #[inline]
    fn from(source: &'a TerrainObjectRaySnapshot) -> Self {
        match source {
            TerrainObjectRaySnapshot::Clipmap(ground, frame) => Self::Clipmap(ground, frame),
            TerrainObjectRaySnapshot::Mesh(collider, frame) => Self::Mesh(collider, frame),
        }
    }
}

impl TerrainObjectRaySnapshot {
    #[inline]
    pub fn mesh_bounds(&self) -> Option<(Vec3, Vec3)> {
        <Self as TerrainSolver>::mesh_bounds(self.into())
    }

    #[inline]
    pub fn ray_status(&self, origin: Vec3, direction: Vec3) -> ClipmapGroundHit {
        <Self as TerrainSolver>::ray_status(self.into(), origin, direction)
    }

    #[inline]
    pub fn ray_surface(&self, origin: Vec3, direction: Vec3, maximum: f32) -> Option<(Vec3, Vec3)> {
        <Self as TerrainSolver>::ray_surface(self.into(), origin, direction, maximum)
    }

    #[inline]
    pub fn support_below_status(&self, origin: Vec3, distance: f32) -> ClipmapGroundHit {
        <Self as TerrainSolver>::support_below_status(self.into(), origin, distance)
    }

    #[inline]
    pub fn sample_support_along_surface(&self, point: Vec3, target_xz: Vec2) -> ClipmapGroundHit {
        <Self as TerrainSolver>::sample_support_along_surface(self.into(), point, target_xz)
    }
}
