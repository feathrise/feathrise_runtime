//! 源 GLB 与所有摆放实例共用的节点策略。资产只保存作者覆盖，不写入某个实例的默认值。

use bevy::prelude::*;
use feathrise_scene_content::{MeshDisplayLodSettings, MeshLodMode, MeshLodPolicy};
use serde::Deserialize;

use crate::collision::CollisionMode;

#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum SourceMeshHeight {
    FollowTerrain { offset: f32 },
    FixedHeight,
    SnapToGround,
}

/// 每个缺省项在当前摆放上独立继承。显式 Inherit 表示该通道直接读取全局 LOD。
#[derive(Component, Clone, Copy, Debug, Default, PartialEq, Reflect, Deserialize)]
#[type_path = "feathrise_scene::shared::placement_data::source_mesh_properties"]
#[reflect(opaque)]
#[reflect(Component, Clone)]
#[serde(default)]
pub struct SourceMeshProperties {
    pub height: Option<SourceMeshHeight>,
    pub collision: Option<bool>,
    pub display_lod: Option<MeshLodMode<MeshDisplayLodSettings>>,
    pub collision_lod: Option<CollisionMode>,
}

/// 仅缺省通道继承当前摆放。显式 Inherit 交给 MeshLodPolicy 按当前全局开关解析。
pub fn placement_lod(
    instance: MeshLodPolicy,
    display: Option<MeshLodMode<MeshDisplayLodSettings>>,
    collision: Option<CollisionMode>,
) -> MeshLodPolicy {
    MeshLodPolicy {
        display: display.unwrap_or(instance.display),
        collision: collision.unwrap_or(instance.collision),
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SourceMeshCollisionSummary {
    pub has_overrides: bool,
    pub any_enabled: bool,
}

/// 每个载入场景只有一个摘要。后续实例只克隆节点策略，避免拷贝或遍历目录。
#[derive(Component, Clone, Copy, Debug, Default, PartialEq)]
#[component(clone_behavior = Ignore)]
pub struct SourceMeshSummary {
    pub ground: bool,
    pub collision: SourceMeshCollisionSummary,
}
