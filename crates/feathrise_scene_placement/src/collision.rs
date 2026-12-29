//! 分组碰撞由场景入口与裸 App 夹具通过同一函数装配。
use avian3d::{parry::shape::TriMesh, prelude::Collider};
use bevy::prelude::*;
use feathrise_scene_model::collision::{CollisionPreparation, GroupSourceMeshes};

mod partitioned;
#[cfg(test)]
mod tests;

pub fn install(app: &mut App) {
    app.insert_resource(GroupSourceMeshes(crate::source_lod::groups));
    app.insert_resource(CollisionPreparation::<Collider, TriMesh> {
        cook_lods: crate::mesh_lod::build_collision_levels,
        prepare: partitioned::prepare,
        replace: partitioned::replace,
    });
}
