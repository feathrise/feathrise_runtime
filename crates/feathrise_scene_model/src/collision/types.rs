//! 已完成烘焙的有界分组批次，不在共享定义中引入物理后端。
use bevy::prelude::*;
use feathrise_scene_content::CollisionLayerId;
use std::collections::VecDeque;

pub type CollisionMode = feathrise_scene_content::MeshLodMode<feathrise_scene_content::MeshCollisionLodSettings>;

pub struct PartitionBatch<C> {
    pub root: Entity,
    pub body: Entity,
    pub first: bool,
    pub global: GlobalTransform,
    pub layer: CollisionLayerId,
    pub shapes: VecDeque<(C, Option<CollisionMode>)>,
}

/// 后台整批简化一份真实静态三角源。两个额度依次限制捕获字节和派生缓存字节。
pub type CollisionLodCook<T> = fn(&T, Vec3, usize, usize) -> Result<(Vec<(T, f32)>, usize), String>;
