//! 地形绘制读取实际几何和完整实例地址，独立于碰撞开关。

#[cfg(test)]
mod tests;

use bevy::prelude::*;
use feathrise_scene_content::SceneInstancePath;
use crate::{ClipmapGroundHit, TerrainObjectRaySnapshot};

/// 同一地形可在多个子场景实例中使用独立姿态。
#[derive(Clone)]
pub struct PaintSurfaceSnapshot {
    pub instance_path: SceneInstancePath,
    pub geometry_revision: [u8; 32],
    pub geometry: TerrainObjectRaySnapshot,
}

#[derive(Clone, Debug)]
pub struct PaintSurfaceHit {
    pub instance_path: SceneInstancePath,
    pub geometry_revision: [u8; 32],
    pub local_position: Vec3,
    pub local_normal: Vec3,
    pub position: Vec3,
    pub normal: Vec3,
}

impl From<feathrise_scene_world::terrain_ray::PaintSurface> for PaintSurfaceSnapshot {
    fn from(source: feathrise_scene_world::terrain_ray::PaintSurface) -> Self {
        Self {
            instance_path: source.instance_path,
            geometry_revision: source.geometry_revision,
            geometry: source.geometry.into(),
        }
    }
}

impl PaintSurfaceSnapshot {
    /// 二维密度只消费真正的高度外表面，洞内使用三维地形载体。
    /// 缺页与失败必须保留明确状态，不能在后台批次中被当作“没有面”跳过。
    pub fn height_density_surface(&self, origin: Vec3, maximum: f32) -> ClipmapGroundHit {
        let terrain = &self.geometry;
        let hit = match terrain.support_below_status(origin, maximum) {
            ClipmapGroundHit::Hit(hit) => hit,
            status => return status,
        };
        if let TerrainObjectRaySnapshot::Clipmap(snapshot, frame) = terrain {
            let local = frame.to_local(hit);
            if snapshot.is_three_dimensional_surface(local) { return ClipmapGroundHit::Miss; }
            return match snapshot.sample_authoritative_surface(local.xz()) {
                ClipmapGroundHit::Hit(point) if point.distance(local) < 0.05 => ClipmapGroundHit::Hit(hit),
                ClipmapGroundHit::Hit(_) => ClipmapGroundHit::Miss,
                status => status,
            };
        }
        ClipmapGroundHit::Hit(hit)
    }

    /// 种植射线读取作者几何，不依赖物理世界是否启用该对象的 Collider。
    pub fn ray_surface(&self, origin: Vec3, direction: Vec3, maximum: f32) -> Option<PaintSurfaceHit> {
        let (position, normal) = self.geometry.ray_surface(origin, direction, maximum)?;
        let frame = match &self.geometry {
            TerrainObjectRaySnapshot::Clipmap(_, frame) | TerrainObjectRaySnapshot::Mesh(_, frame) => frame,
        };
        let local_normal = frame.source_to_world.transpose().transform_vector3(normal).try_normalize()?;
        Some(PaintSurfaceHit { instance_path: self.instance_path.clone(), geometry_revision: self.geometry_revision,
            local_position: frame.to_local(position), local_normal, position, normal })
    }
}
