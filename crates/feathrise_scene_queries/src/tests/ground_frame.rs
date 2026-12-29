//! 真实倾斜与垂直坐标系下的查询回归。
use super::*;

#[test]
fn tilted_clipmap_support_uses_world_vertical_and_world_normal() {
    let ground = test_ground_snapshot();
    let ClipmapGroundHit::Hit(local) = ground.sample_authoritative_surface(Vec2::new(20.3, 15.7)) else { panic!("作者页应就绪"); };
    for rotation in [Quat::from_rotation_x(0.32), Quat::from_rotation_z(-0.29), Quat::from_euler(EulerRot::YXZ, 0.7, 0.25, -0.17)] {
        let frame = SceneSourceFrame::from_transform(Transform::from_xyz(12., -6., 8.)
            .with_rotation(rotation).with_scale(Vec3::new(1.2, 2., 0.8)));
        let expected = frame.to_world(local);
        let query = TerrainObjectRaySnapshot::Clipmap(ground.clone(), frame);
        let ClipmapGroundHit::Hit(actual) = query.support_below_status(expected + Vec3::Y * 6., 7.) else { panic!("倾斜基础作者面应有世界承托"); };
        assert!(actual.distance(expected) < 0.001, "实际{actual:?}，预期{expected:?}");
        assert_eq!(query.support_below_status(expected + Vec3::Y * 6., 5.), ClipmapGroundHit::Miss);
    }
    let frame = SceneSourceFrame::from_transform(Transform::from_rotation(Quat::from_rotation_x(std::f32::consts::PI)));
    let expected = frame.to_world(local);
    let query = TerrainObjectRaySnapshot::Clipmap(ground.clone(), frame);
    assert_eq!(query.support_below_status(expected + Vec3::Y * 6., 7.), ClipmapGroundHit::Miss);
    let mut unavailable = ground;
    unavailable.ready = false;
    let query = TerrainObjectRaySnapshot::Clipmap(unavailable, frame);
    assert_eq!(query.support_below_status(expected + Vec3::Y * 6., 7.), ClipmapGroundHit::WaitingForHeight);
}

#[test]
fn tilted_base_surface_snap_follows_actual_world_triangles() {
    let ground = test_ground_snapshot();
    let ClipmapGroundHit::Hit(start) = ground.sample_authoritative_surface(Vec2::new(20.3, 15.7)) else { panic!("作者页应就绪"); };
    let ClipmapGroundHit::Hit(target) = ground.sample_authoritative_surface(Vec2::new(23.7, 18.2)) else { panic!("作者页应就绪"); };
    let frame = SceneSourceFrame::from_transform(Transform::from_xyz(12., -6., 8.)
        .with_rotation(Quat::from_euler(EulerRot::YXZ, 0.7, 0.25, -0.17)).with_scale(Vec3::new(1.2, 2., 0.8)));
    let start = frame.to_world(start); let target = frame.to_world(target);
    let query = TerrainObjectRaySnapshot::Clipmap(ground.clone(), frame);
    let ClipmapGroundHit::Hit(actual) = query.sample_support_along_surface(start, target.xz()) else { panic!("世界XZ段应保留原倾斜作者面"); };
    assert!(actual.distance(target) < 0.001, "实际{actual:?}，预期{target:?}");
    drop(query); // 释放成功查询持有的页快照，之后才能独占修改夹具以模拟缺页。
    let mut waiting = ground;
    waiting.clear_authoritative_pages();
    let query = TerrainObjectRaySnapshot::Clipmap(waiting, frame);
    assert_eq!(query.sample_support_along_surface(start, target.xz()), ClipmapGroundHit::WaitingForHeight);
}

#[test]
fn tilted_three_dimensional_snap_preserves_nearby_layers() {
    let mut vertices = Vec::new(); let mut indices = Vec::new();
    for y in [0., 0.25] {
        let base = vertices.len() as u32;
        vertices.extend([Vec3::new(0., y, 0.), Vec3::new(0., y, 2.), Vec3::new(2., y + 1., 2.), Vec3::new(2., y + 1., 0.)]);
        indices.extend([[base, base + 1, base + 3], [base + 3, base + 1, base + 2]]);
    }
    let collider = Collider::trimesh(vertices, indices);
    let mut ground = test_ground_snapshot();
    ground.set_query_mesh(TerrainMeshQuery::new(collider.clone(), Mat4::IDENTITY).unwrap());
    let frame = SceneSourceFrame::from_transform(Transform::from_xyz(12., -6., 8.)
        .with_rotation(Quat::from_euler(EulerRot::YXZ, 0.6, 0.23, -0.19)).with_scale(Vec3::new(2., 3., 0.8)));
    for query in [TerrainObjectRaySnapshot::Mesh(collider, frame), TerrainObjectRaySnapshot::Clipmap(ground, frame)] {
        for offset in [0., 0.25] {
            let start = frame.to_world(Vec3::new(0.3, 0.15 + offset, 1.));
            let target = frame.to_world(Vec3::new(1.7, 0.85 + offset, 1.));
            let ClipmapGroundHit::Hit(actual) = query.sample_support_along_surface(start, target.xz()) else { panic!("倾斜洞层不应改选相邻面"); };
            assert!(actual.distance(target) < 0.001);
            let ClipmapGroundHit::Hit(actual) = query.support_below_status(target + Vec3::Y * 0.05, 0.1) else { panic!("世界下方应命中原洞层"); };
            assert!(actual.distance(target) < 0.001);
        }
    }
}

#[test]
fn ninety_degree_clipmap_keeps_ray_pick_and_refuses_vertical_wall_support() {
    let ground = test_ground_snapshot();
    let ClipmapGroundHit::Hit(local) = ground.sample_surface(Vec2::new(20.3, 15.7)) else { panic!("正式显示页应就绪"); };
    for rotation in [Quat::from_rotation_x(std::f32::consts::FRAC_PI_2), Quat::from_rotation_z(std::f32::consts::FRAC_PI_2)] {
        let frame = SceneSourceFrame::from_transform(Transform::from_xyz(30., 40., -20.)
            .with_rotation(rotation).with_scale(Vec3::new(2., 3., 0.5)));
        let expected = frame.to_world(local);
        let up = frame.source_to_world.transform_vector3(Vec3::Y).normalize();
        let query = TerrainObjectRaySnapshot::Clipmap(ground.clone(), frame);
        let actual = query.ray(expected + up * 10., -up).expect("90度Clipmap仍可用真实射线选中");
        assert!(actual.distance(expected) < 0.001);
    }
    // 用真正平地隔离几何倾角：90度平面是墙，不能把源朝上规则冒充世界承托。
    let wall = ground.flat_wall_fixture();
    let frame = SceneSourceFrame::from_transform(Transform::from_rotation(Quat::from_rotation_x(std::f32::consts::FRAC_PI_2)));
    let expected = frame.to_world(Vec3::new(20., 0., 15.));
    let query = TerrainObjectRaySnapshot::Clipmap(wall, frame);
    assert_eq!(query.support_below_status(expected + Vec3::Y, 2.), ClipmapGroundHit::Miss);
}

#[test]
fn tilted_meter_height_bounds_include_values_outside_creation_range() {
    let ground = ClipmapGroundSnapshot::elevated_fixture();
    let frame = SceneSourceFrame::from_transform(Transform::from_xyz(30., 40., -20.)
        .with_rotation(Quat::from_euler(EulerRot::YXZ, 0.3, 0.4, -0.2)).with_scale(Vec3::new(2., 3., 0.5)));
    let expected = frame.to_world(Vec3::new(20.3, 800., 15.7));
    let query = TerrainObjectRaySnapshot::Clipmap(ground, frame);
    let (min, max) = query.mesh_bounds().unwrap();
    assert!(expected.cmpge(min).all() && expected.cmple(max).all());
    let ClipmapGroundHit::Hit(actual) = query.support_below_status(expected + Vec3::Y * 4., 5.) else { panic!("超出创建量程的米制高度仍应有承托"); };
    assert!(actual.distance(expected) < 0.001, "实际{actual:?}，预期{expected:?}");
}

#[test]
fn cold_support_waits_for_the_real_page_and_keeps_the_original_residency() {
    use feathrise_scene_core::residency::{
        InstanceResourceTable, ResidentSceneToken, SceneResidencyActivity,
    };
    use feathrise_scene_world::DynamicClipmapGroundSurface;

    let (mut world, owner) = runtime_test_support::paint_query_fixture();
    world.insert_resource(SceneResidencyActivity {
        enabled: true,
        active: Some(ResidentSceneToken(11)),
        ..default()
    });
    let scene = owner.clone();
    let entity = world
        .run_system_once(move |queries: TerrainObjectQueries| {
            queries
                .instance(&scene, &TerrainId::parse("height").unwrap())
                .unwrap()
        })
        .unwrap();
    let publish = |world: &mut World, snapshot| {
        let mut table = world.resource_mut::<InstanceResourceTable<DynamicClipmapGroundSurface>>();
        table.values.get_mut(&entity).unwrap().snapshot = Some(snapshot);
    };
    let capture = |world: &mut World| {
        let scene = owner.clone();
        world
            .run_system_once(move |queries: TerrainObjectQueries| {
                let epoch = queries.ground_epoch(&scene).unwrap();
                let (_, frozen, version) = queries.snapshot_versioned(entity, &scene).unwrap();
                (epoch, frozen, version)
            })
            .unwrap()
    };
    let (cold, adopt) = runtime_test_support::cold_clipmap_height_query_fixture(owner.clone(), 1);
    publish(&mut world, cold);
    let (epoch, frozen, version) = capture(&mut world);
    let origin = Vec3::new(47., 100., 31.);
    assert_eq!(
        frozen.support_below_status(origin, 200.),
        ClipmapGroundHit::WaitingForHeight
    );

    // 跨驻留切换时保留相同实体，刻意让内容键相同。旧任务仍必须被活动票据拒绝。
    world.resource_mut::<SceneResidencyActivity>().switching = true;
    let scene = owner.clone();
    world
        .run_system_once(move |queries: TerrainObjectQueries| {
            assert!(queries.ground_epoch(&scene).is_none());
        })
        .unwrap();
    publish(&mut world, adopt()); // 只有真实查询发出缺页请求后，夹具才会交付这一页。
    world.insert_resource(SceneResidencyActivity {
        enabled: true,
        active: Some(ResidentSceneToken(12)),
        ..default()
    });
    let (new_epoch, current, ready) = capture(&mut world);
    assert!(epoch != new_epoch);
    assert!(version.same_content(&ready) && version != ready);
    assert!(matches!(
        current.support_below_status(origin, 200.),
        ClipmapGroundHit::Hit(_)
    ));
    assert_eq!(
        frozen.support_below_status(origin, 200.),
        ClipmapGroundHit::WaitingForHeight
    );
}

#[test]
fn published_geometry_and_sdk_snapshots_share_the_same_surface_solver() {
    type Solver = TerrainObjectRaySnapshot;
    let check = |geometry: TerrainQueryGeometry, origin: Vec3| {
        let snapshot = Solver::from(geometry.clone());
        let ray = || Geometry::from(&geometry);
        assert_eq!(<Solver as TerrainSolver>::mesh_bounds(ray()), snapshot.mesh_bounds());
        for direction in [Vec3::NEG_Y, Vec3::ZERO] {
            assert_eq!(<Solver as TerrainSolver>::ray_status(ray(), origin, direction), snapshot.ray_status(origin, direction));
            assert_eq!(<Solver as TerrainSolver>::ray_surface(ray(), origin, direction, 40.), snapshot.ray_surface(origin, direction, 40.));
        }
        for depth in [0.1, 40.] {
            assert_eq!(<Solver as TerrainSolver>::support_below_status(ray(), origin, depth),
                snapshot.support_below_status(origin, depth));
        }
        if let Some(point) = snapshot.support_below(origin, 40.) {
            let target = point.xz() + Vec2::splat(0.1);
            assert_eq!(<Solver as TerrainSolver>::sample_support_along_surface(ray(), point, target),
                snapshot.sample_support_along_surface(point, target));
        }
    };
    let frame = SceneSourceFrame::from_transform(Transform::from_xyz(3., 7., -2.)
        .with_rotation(Quat::from_rotation_z(-0.26)).with_scale(Vec3::new(0.7, 2., 1.3)));
    check(TerrainQueryGeometry::Mesh(Collider::cuboid(4., 2., 4.), frame), frame.to_world(Vec3::ZERO) + Vec3::Y * 10.);
    let mut ground = test_ground_snapshot();
    let ClipmapGroundHit::Hit(local) = ground.sample_authoritative_surface(Vec2::new(20.3, 15.7)) else { panic!("真实高度页应就绪") };
    let origin = frame.to_world(local) + Vec3::Y * 10.;
    check(TerrainQueryGeometry::Clipmap(ground.clone(), frame), origin);
    ground.ready = false;
    check(TerrainQueryGeometry::Clipmap(ground, frame), origin);
}
