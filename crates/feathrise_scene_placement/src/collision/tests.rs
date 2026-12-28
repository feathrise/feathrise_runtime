//! 用装配后的入口验证作者位姿、真实碰撞层、初始禁用和同刚体换位。

use super::*;
use avian3d::prelude::{ColliderDisabled, ColliderOf};
use bevy_tnua::TnuaNotPlatform;
use feathrise_scene_content::CollisionLayerId;
use feathrise_scene_model::collision::{
    PartitionBatch, PartitionColliderBody, PlacementColliderOwner, TerrainColliderProxy,
    TerrainPhysicsProxy,
};

#[test]
fn registered_batch_defers_participation_and_reuses_the_unit_scale_body() {
    let mut app = App::new();
    install(&mut app);
    let world = app.world_mut();
    let entry = world.resource::<CollisionPreparation<Collider, TriMesh>>();
    let (prepare, replace) = (entry.prepare, entry.replace);
    let root = world.spawn_empty().id();
    let body = world.spawn_empty().id();
    let layer = CollisionLayerId(17);
    let global = GlobalTransform::from(Transform::from_xyz(2., 3., 4.).with_scale(Vec3::splat(2.)));
    prepare(
        world,
        PartitionBatch {
            root,
            body,
            first: true,
            global,
            layer,
            shapes: [(Collider::sphere(0.5), None), (Collider::sphere(1.), None)].into(),
        },
    );
    assert!(world.get::<TerrainColliderProxy>(root).is_none());
    assert!(!world.get::<PartitionColliderBody>(body).unwrap().0);
    assert!(world.get::<TnuaNotPlatform>(body).is_some());
    assert_eq!(world.get::<Transform>(body).unwrap().scale, Vec3::ONE);
    let children = world.get::<Children>(body).unwrap();
    assert_eq!(children.len(), 2);
    for child in children.iter() {
        assert_eq!(world.get::<CollisionLayerId>(child), Some(&layer));
        assert!(world.get::<TerrainPhysicsProxy>(child).is_some());
        assert!(world.get::<ColliderDisabled>(child).is_some());
        assert_eq!(world.get::<ColliderOf>(child).unwrap().body, body);
        let owner = world.get::<PlacementColliderOwner>(child).unwrap();
        assert_eq!(owner.placement, root);
        assert!(owner.lod.is_none());
    }
    replace(world, root, body, global, false);
    let moved = GlobalTransform::from(Transform::from_xyz(4., 2., 3.));
    replace(world, root, body, moved, true);
    let proxy = world.get::<TerrainColliderProxy>(root).unwrap();
    assert_eq!((proxy.0, proxy.1), (body, moved.to_matrix()));
    assert_eq!(world.get::<Transform>(body).unwrap().translation, moved.translation());
    assert_eq!(world.get::<Children>(body).unwrap().len(), 2);
}
