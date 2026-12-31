//! 无角色/游戏状态的真实Avian回归：应用就绪门、来源代次、覆盖与禁用刚体层级。

use super::*;
use avian3d::prelude::*;
use feathrise_scene_core::residency::{InstanceResourceTable, SceneInstanceOwner};

fn physics_app() -> App {
    let mut app = App::new();
    app.add_plugins((
        MinimalPlugins,
        bevy::asset::AssetPlugin::default(),
        TransformPlugin,
        bevy::mesh::MeshPlugin,
        PhysicsPlugins::default(),
        crate::GroundingPlugin,
    ))
    .insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_secs_f64(1.0 / 60.0),
    ));
    app.finish();
    app
}

fn tick(app: &mut App) {
    for _ in 0..4 {
        app.update();
    }
}

fn assert_y(app: &App, entity: Entity, expected: f32) {
    assert!((app.world().get::<Transform>(entity).unwrap().translation.y - expected).abs() < 0.001);
    assert!(!app.world().get::<GroundSnap>(entity).unwrap().is_pending());
}

#[test]
fn static_anchor_waits_for_actual_physics_and_recovers_from_a_confirmed_gap() {
    let mut app = physics_app();
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(std::time::Duration::ZERO));
    let anchor = app.world_mut().spawn((
        Transform::from_xyz(0.0, 9.0, 0.0),
        GroundSnap::after_physics_step(0.04),
    )).id();
    let snap = |app: &App| *app.world().get::<GroundSnap>(anchor).unwrap();
    for _ in 0..32 {
        app.update();
    }
    assert!(snap(&app).is_pending() && !snap(&app).miss_reported());

    app.insert_resource(super::tests::region(Vec2::splat(50.0), 5.0));
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_secs_f64(1.0 / 60.0),
    ));
    tick(&mut app);
    assert!(!snap(&app).miss_reported()); // 物理已推进，当前坐标的地形页尚未覆盖。
    app.insert_resource(super::tests::region(Vec2::ZERO, 5.0));
    app.update();
    assert!(!snap(&app).miss_reported()); // 本帧刚发布覆盖，空间索引仍可能缺少新碰撞。
    tick(&mut app);
    assert!(snap(&app).is_pending() && snap(&app).miss_reported());
    assert_eq!(app.world().get::<Transform>(anchor).unwrap().translation.y, 9.0);

    app.world_mut().spawn((
        Transform::from_xyz(0.0, 2.5, 0.0),
        RigidBody::Static,
        Collider::cuboid(10.0, 1.0, 10.0),
    ));
    tick(&mut app);
    assert_y(&app, anchor, 3.04);
    assert!(!snap(&app).miss_reported());

    // 同一实体换地面时重新建立物理步屏障，禁止在旧索引里提前命中。
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(std::time::Duration::ZERO));
    app.world_mut().get_mut::<GroundSnap>(anchor).unwrap().request();
    tick(&mut app);
    assert!(snap(&app).is_pending() && snap(&app).snapped_y().is_none());
}

#[test]
fn both_anchors_follow_only_the_bound_terrain_through_overlapping_floors() {
    let mut app = physics_app();
    app.init_resource::<InstanceResourceTable<TerrainCollisionRegion>>();
    let [lower, upper] = [2.5, 8.5].map(|y| {
        let terrain = app.world_mut().spawn(Transform::IDENTITY).id();
        app.world_mut().resource_mut::<InstanceResourceTable<TerrainCollisionRegion>>()
            .values.insert(terrain, super::tests::region(Vec2::ZERO, 10.0));
        app.world_mut().spawn((
            Transform::from_xyz(0.0, y, 0.0),
            RigidBody::Static,
            Collider::cuboid(10.0, 1.0, 10.0),
            SceneInstanceOwner(terrain),
        ));
        terrain
    });
    app.world_mut().spawn((
        Transform::from_xyz(0.0, -0.5, 0.0),
        RigidBody::Static,
        Collider::cuboid(10.0, 1.0, 10.0),
    ));
    let legacy = app.world_mut().spawn((
        Transform::IDENTITY,
        GroundSnap::after_physics_step(0.04),
        GroundSnapFilter { source: GroundSnapSource::OwnScene, ..default() },
    )).id();
    let pair = [0.04, 2.2].map(|offset| app.world_mut().spawn((
        Transform::IDENTITY,
        GroundSnap::after_physics_step(offset),
        GroundSnapFilter { source: GroundSnapSource::Instance(lower), ..default() },
    )).id());
    tick(&mut app);
    assert_y(&app, legacy, 0.04);
    assert_y(&app, pair[0], 3.04);
    assert_y(&app, pair[1], 5.2);
    for entity in pair {
        app.world_mut().get_mut::<GroundSnapFilter>(entity).unwrap().source = GroundSnapSource::Instance(upper);
        app.world_mut().get_mut::<GroundSnap>(entity).unwrap().request();
    }
    tick(&mut app);
    assert_y(&app, pair[0], 9.04);
    assert_y(&app, pair[1], 11.2);
}

#[test]
fn origin_request_uses_ray_height_instead_of_initial_y() {
    let mut app = physics_app();
    app.world_mut().spawn((
        Transform::from_xyz(0.0, 2.5, 0.0),
        RigidBody::Static,
        Collider::cuboid(10.0, 1.0, 10.0),
    )); // 原点正上方的真实地表顶面位于 Y=3，不能把玩家留在请求高度零。
    let actor = app.world_mut().spawn((Transform::IDENTITY, GroundSnap::new(0.5))).id();
    tick(&mut app);
    assert_y(&app, actor, 3.5); // 射线命中高度加上角色根的既有离地偏移。
}

#[test]
fn shared_plugin_needs_no_game_state_and_obeys_application_collision_readiness() {
    #[derive(Resource, Default)]
    struct CollisionReady(bool);
    let mut app = physics_app();
    app.init_resource::<CollisionReady>().configure_sets(
        Update,
        crate::GroundingSet::Snap.run_if(|ready: Res<CollisionReady>| ready.0),
    );
    app.world_mut().spawn((
        Transform::from_xyz(0.0, -0.5, 0.0),
        RigidBody::Static,
        Collider::cuboid(10.0, 1.0, 10.0),
    ));
    tick(&mut app);
    let actor = app
        .world_mut()
        .spawn((Transform::from_xyz(0.0, 9.0, 0.0), GroundSnap::new(0.5)))
        .id();
    tick(&mut app);
    assert!(app.world().get::<GroundSnap>(actor).unwrap().is_pending());
    assert_eq!(
        app.world().get::<Transform>(actor).unwrap().translation.y,
        9.0
    );
    app.world_mut().resource_mut::<CollisionReady>().0 = true;
    tick(&mut app);
    assert_y(&app, actor, 0.5); // 同一请求在应用真实放行后完成，不需要GameScene或角色资源。
}

#[test]
fn explicit_source_and_published_collision_revision_never_borrow_parent_support() {
    let mut app = physics_app();
    app.init_resource::<InstanceResourceTable<TerrainCollisionRegion>>();
    let source = app.world_mut().spawn(Transform::IDENTITY).id();
    let replaced = app.world_mut().spawn(Transform::IDENTITY).id();
    app.world_mut().spawn((
        Transform::from_xyz(0.0, 5.5, 0.0),
        RigidBody::Static,
        Collider::cuboid(10.0, 1.0, 10.0),
        SceneInstanceOwner(source),
    ));
    app.world_mut().spawn((
        Transform::from_xyz(0.0, -0.5, 0.0),
        RigidBody::Static,
        Collider::cuboid(10.0, 1.0, 10.0),
    ));
    let mut region = super::tests::region(Vec2::ZERO, 10.0);
    region.revision = 1;
    app.world_mut()
        .resource_mut::<InstanceResourceTable<TerrainCollisionRegion>>()
        .values
        .insert(source, region);
    tick(&mut app);
    let actor = app
        .world_mut()
        .spawn((
            Transform::from_xyz(0.0, 9.0, 0.0),
            GroundSnap::new(0.5),
            GroundSnapFilter {
                source: GroundSnapSource::Unavailable,
                ..default()
            },
        ))
        .id();
    tick(&mut app);
    assert!(app.world().get::<GroundSnap>(actor).unwrap().is_pending());
    app.world_mut()
        .get_mut::<GroundSnapFilter>(actor)
        .unwrap()
        .source = GroundSnapSource::Instance(replaced);
    tick(&mut app);
    assert!(app.world().get::<GroundSnap>(actor).unwrap().is_pending()); // 同位置旧实例不能冒充当前来源。
    app.world_mut()
        .get_mut::<GroundSnapFilter>(actor)
        .unwrap()
        .source = GroundSnapSource::Instance(source);
    {
        let mut regions = app
            .world_mut()
            .resource_mut::<InstanceResourceTable<TerrainCollisionRegion>>();
        let region = regions.values.get_mut(&source).unwrap();
        region.revision = 2;
        region.supported_bounds.clear();
    }
    tick(&mut app);
    assert!(app.world().get::<GroundSnap>(actor).unwrap().is_pending());
    assert_eq!(
        app.world().get::<Transform>(actor).unwrap().translation.y,
        9.0
    ); // 不能穿过失去覆盖的最近子地表落到父图。
    {
        let mut regions = app
            .world_mut()
            .resource_mut::<InstanceResourceTable<TerrainCollisionRegion>>();
        let region = regions.values.get_mut(&source).unwrap();
        region.revision = 3;
        region
            .supported_bounds
            .push((Vec2::splat(-10.0), Vec2::splat(10.0)));
    }
    tick(&mut app);
    assert_y(&app, actor, 6.5);
}

#[test]
fn a_disabled_rigid_body_child_collider_cannot_become_the_ground() {
    let mut app = physics_app();
    app.world_mut().spawn((
        Transform::from_xyz(0.0, -0.5, 0.0),
        RigidBody::Static,
        Collider::cuboid(10.0, 1.0, 10.0),
    ));
    let body = app
        .world_mut()
        .spawn((Transform::from_xyz(0.0, 6.0, 0.0), RigidBody::Static))
        .id();
    app.world_mut().spawn((
        Transform::from_xyz(0.0, -0.5, 0.0),
        ChildOf(body),
        Collider::cuboid(10.0, 1.0, 10.0),
    ));
    tick(&mut app); // 先让高层Collider真实进入空间索引，再禁用其父刚体。
    app.world_mut().entity_mut(body).insert(RigidBodyDisabled);
    let actor = app
        .world_mut()
        .spawn((Transform::from_xyz(0.0, 9.0, 0.0), GroundSnap::new(0.5)))
        .id();
    tick(&mut app);
    assert_y(&app, actor, 0.5);
    app.world_mut()
        .entity_mut(body)
        .remove::<RigidBodyDisabled>();
    app.world_mut()
        .get_mut::<GroundSnap>(actor)
        .unwrap()
        .request();
    tick(&mut app);
    assert_y(&app, actor, 6.5); // 恢复后同一Collider重新可见，不永久排除合法地面。
}

#[test]
fn explicit_query_mask_works_without_any_game_entity_classification() {
    let mut app = physics_app();
    let high = LayerMask(1 << 12);
    let low = LayerMask(1 << 13);
    app.world_mut().spawn((
        Transform::from_xyz(0.0, 5.5, 0.0),
        RigidBody::Static,
        Collider::cuboid(10.0, 1.0, 10.0),
        CollisionLayers::new(high, LayerMask::ALL),
    ));
    app.world_mut().spawn((
        Transform::from_xyz(0.0, 0.5, 0.0),
        RigidBody::Static,
        Collider::cuboid(10.0, 1.0, 10.0),
        CollisionLayers::new(low, LayerMask::ALL),
    ));
    tick(&mut app);
    let actor = app
        .world_mut()
        .spawn((
            Transform::from_xyz(0.0, 9.0, 0.0),
            GroundSnap::new(0.5),
            GroundSnapFilter {
                mask: low,
                ..default()
            },
        ))
        .id();
    tick(&mut app);
    assert_y(&app, actor, 1.5);
}
