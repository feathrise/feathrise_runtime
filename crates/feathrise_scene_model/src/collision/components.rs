//! 分组代理和单体代理共用的组件。LOD 及世界回收仍查询原实体。
use bevy::prelude::*;

#[derive(Component)]
/// 已烘焙世界缩放的独立物理根；共享LOD仅识别精确单位尺度采用，生命周期仍由地形域拥有。
pub struct TerrainPhysicsProxy;

/// 独立物理实体不挂在 GLB World 树下，LOD 仍须沿真实摆放读取继承策略。
#[derive(Component)]
pub struct PlacementColliderOwner {
    pub placement: Entity,
    pub lod: Option<super::types::CollisionMode>,
}

/// 分组代理共享单位缩放刚体，记录当前整组是否已在物理树采用。
#[derive(Component, Default)]
pub struct PartitionColliderBody(pub bool);

/// 独立物理根不会被GLB热重建删除；作者根拥有其唯一生命期。
#[derive(Component)]
pub struct TerrainColliderProxy(
    pub Entity,
    pub Mat4, // 上次已安装作者位姿；只变平移/朝向时复用同一后台形状。
);
