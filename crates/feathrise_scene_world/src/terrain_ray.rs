//! 只借用发布时冻结的几何与坐标桥。计算库和编排端共享这个约定，世界不安装第二套求解器。

use crate::{ClipmapGroundHit, ClipmapGroundSnapshot, TerrainQueryGeometry};
use avian3d::prelude::Collider;
use bevy::prelude::*;
use feathrise_scene_core::residency::SceneSourceFrame;

pub enum Geometry<'a> {
    Clipmap(&'a ClipmapGroundSnapshot, &'a SceneSourceFrame),
    Mesh(&'a Collider, &'a SceneSourceFrame),
}

impl<'a> From<&'a TerrainQueryGeometry> for Geometry<'a> {
    #[inline]
    fn from(source: &'a TerrainQueryGeometry) -> Self {
        match source {
            TerrainQueryGeometry::Clipmap(ground, frame) => Self::Clipmap(ground, frame),
            TerrainQueryGeometry::Mesh(collider, frame) => Self::Mesh(collider, frame),
        }
    }
}

/// 后台批次按具体求解器静态编译。缺页、未命中和失败始终是不同结果。
pub trait TerrainSolver {
    fn mesh_bounds(source: Geometry<'_>) -> Option<(Vec3, Vec3)>;
    fn ray_status(source: Geometry<'_>, origin: Vec3, direction: Vec3) -> ClipmapGroundHit;
    fn ray_surface(source: Geometry<'_>, origin: Vec3, direction: Vec3, maximum: f32) -> Option<(Vec3, Vec3)>;
    fn support_below_status(source: Geometry<'_>, origin: Vec3, distance: f32) -> ClipmapGroundHit;
    fn sample_support_along_surface(source: Geometry<'_>, point: Vec3, target_xz: Vec2) -> ClipmapGroundHit;
}

/// 原始几何和绘制身份一起传入实际涂绘任务。密集射线循环直接使用同一个 SDK 求解器。
#[derive(Clone)]
pub struct PaintSurface {
    pub instance_path: feathrise_scene_content::SceneInstancePath,
    pub geometry_revision: [u8; 32],
    pub geometry: TerrainQueryGeometry,
}
