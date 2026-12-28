//! 启动时装配一次。按批次调用，不在逐形状循环里查资源或跨库派发。
use super::{CollisionLodCook, PartitionBatch};
use bevy::prelude::*;

#[derive(Resource)]
pub struct CollisionPreparation<C, T> {
    pub cook_lods: CollisionLodCook<T>,
    pub prepare: fn(&mut World, PartitionBatch<C>),
    pub replace: fn(&mut World, Entity, Entity, GlobalTransform, bool),
}
