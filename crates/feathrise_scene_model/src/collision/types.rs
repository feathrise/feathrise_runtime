//! 已完成烘焙的有界分组批次，不在共享定义中引入物理后端。
use bevy::prelude::*;
use feathrise_scene_content::CollisionLayerId;
use std::collections::VecDeque;

pub type CollisionMode = feathrise_scene_content::MeshLodMode<feathrise_scene_content::MeshCollisionLodSettings>;

// Parry 的 BvhNodeData 为子树叶数保留低 30 位，高两位用于变化标记。
pub const PARRY_BVH_MAX_LEAVES: usize = (1 << 30) - 1;

/// 从权威原始网格按帧捕获。仅显式指定碰撞 LOD 的节点有分组键，不能按共享 Mesh 句柄合并。
pub struct CapturedMesh {
    pub vertices: Vec<Vec3>,
    pub indices: Vec<u32>,
    pub matrix: Mat4,
    pub group: Option<(Entity, CollisionMode)>,
}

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
