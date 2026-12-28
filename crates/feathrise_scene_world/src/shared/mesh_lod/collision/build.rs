//! 共享原形状弱票据在后台提取真实三角、减面和烘焙，保持缩放与内边缘约束。
use super::super::resources::{CACHE_BYTES, SOURCE_BYTES};
use super::types::{Built, Level};
use crate::shared::placement_data::StaticTerrainShape;
use avian3d::{
    parry::shape::{SharedShape, TriMesh},
    prelude::*,
};
use feathrise_scene_model::collision::CollisionLodCook;
use std::sync::Arc;
pub(super) fn source_mesh(collider: &Collider) -> Option<&TriMesh> {
    collider.shape().as_trimesh().or_else(|| {
        collider
            .shape()
            .as_shape::<StaticTerrainShape>()
            .map(StaticTerrainShape::mesh)
    })
}

pub(super) fn cook(original: Collider, generate: CollisionLodCook<TriMesh>) -> Result<Built, String> {
    let lease = Arc::downgrade(&original.shape().0); // 弱租约阻止地址ABA，不强留已卸载场景的原始BVH。
    let source =
        source_mesh(&original).ok_or("碰撞LOD只适配真实静态Trimesh；其他形状继续原始碰撞")?;
    let scale = original.scale();
    let (meshes, bytes) = generate(source, scale, SOURCE_BYTES, CACHE_BYTES)?;
    // 静态形状由原世界统一封装。缩放和包围球仍在该 worker 完成，采用帧只读缓存。
    let levels = meshes.into_iter().map(|(mesh, error)| {
        let mut collider = Collider::from(SharedShape::new(StaticTerrainShape::new(mesh)));
        collider.set_scale(scale, 10);
        Level { collider, error }
    }).collect();
    Ok(Built { levels, bytes, source: lease })
}
