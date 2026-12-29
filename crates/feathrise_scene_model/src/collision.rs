//! 分组碰撞跨库身份、形状批次和装配入口。
mod components;
mod resources;
mod types;

pub use components::{
    PartitionColliderBody, PlacementColliderOwner, TerrainColliderProxy, TerrainPhysicsProxy,
};
pub use resources::{CollisionPreparation, GroupSourceMeshes};
pub use types::{
    CapturedMesh, CollisionLodCook, CollisionMode, PARRY_BVH_MAX_LEAVES, PartitionBatch,
};
