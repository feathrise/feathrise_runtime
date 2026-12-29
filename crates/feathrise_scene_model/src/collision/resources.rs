//! 启动时装配一次。按批次调用，不在逐形状循环里查资源或跨库派发。
use super::{CapturedMesh, CollisionLodCook, CollisionMode, PartitionBatch};
use bevy::prelude::*;

#[derive(Resource)]
pub struct CollisionPreparation<C, T> {
    pub cook_lods: CollisionLodCook<T>,
    pub prepare: fn(&mut World, PartitionBatch<C>),
    pub replace: fn(&mut World, Entity, Entity, GlobalTransform, bool),
}

/// 同一后台任务整体移交捕获的图元、顶点总数及三角形总数，不复制几何。
#[derive(Resource, Clone, Copy)]
pub struct GroupSourceMeshes(
    pub fn(Vec<CapturedMesh>, usize, usize) -> Vec<(Option<CollisionMode>, Vec<CapturedMesh>)>,
);
