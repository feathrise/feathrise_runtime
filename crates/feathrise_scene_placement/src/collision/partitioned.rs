//! 为已确认代次的 GLB 摆放登记独立刚体和碰撞叶。失效判断及驻留票据仍由世界持有。

use avian3d::prelude::{Collider, ColliderDisabled, ColliderOf, Position, RigidBody, Rotation};
use bevy::prelude::*;
use bevy_tnua::TnuaNotPlatform;
use feathrise_scene_model::collision::{
    PartitionBatch, PartitionColliderBody, PlacementColliderOwner, TerrainColliderProxy,
    TerrainPhysicsProxy,
};

pub(super) fn prepare(world: &mut World, batch: PartitionBatch<Collider>) {
    let PartitionBatch {
        root: placement,
        body,
        first,
        global,
        layer,
        shapes,
    } = batch;
    let (_, rotation, translation) = global.to_scale_rotation_translation();
    if first {
        let pose = Transform::from_translation(translation).with_rotation(rotation);
        world.entity_mut(body).insert((
            Name::new("GLB 网格物理"),
            PartitionColliderBody::default(),
            RigidBody::Static,
            TnuaNotPlatform,
            pose,
            GlobalTransform::from(pose),
            Position(translation),
            Rotation(rotation),
        ));
    }
    for (collider, lod) in shapes {
        // 准备期间先禁用每个形状。只停用刚体仍可能产生射线命中和接触。
        // 形状已经烘焙世界缩放，给 Avian 单位尺度，再让 Transform 传播恢复世界位姿。
        world.spawn((
            layer,
            TerrainPhysicsProxy,
            PlacementColliderOwner { placement, lod },
            Transform::IDENTITY,
            GlobalTransform::IDENTITY,
            Position(translation),
            Rotation(rotation),
            ChildOf(body), // 叶随物理根取得真实地图驻留票据，暖切可及时离开物理树。
            ColliderOf { body },
            ColliderDisabled,
            collider,
        ));
    }
}

pub(super) fn replace(
    world: &mut World,
    root: Entity,
    body: Entity,
    global: GlobalTransform,
    same_body: bool,
) {
    let (_, rotation, translation) = global.to_scale_rotation_translation();
    let pose = Transform::from_translation(translation).with_rotation(rotation);
    // 位姿通常已在分帧登记时放好，重复写入会再触发整组子形状变换。
    if world.get::<Transform>(body) != Some(&pose) {
        world.entity_mut(body).insert((
            pose,
            GlobalTransform::from(pose),
            Position(translation),
            Rotation(rotation),
        ));
    }
    if same_body {
        world.get_mut::<TerrainColliderProxy>(root).unwrap().1 = global.to_matrix();
    } else {
        world
            .entity_mut(root)
            .insert(TerrainColliderProxy(body, global.to_matrix()));
    }
}
