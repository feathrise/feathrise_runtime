//! 真实缩放、分层承托、跨实例与缺页回归。数据都来自正式发布侧。
use super::*;
use bevy::ecs::system::RunSystemOnce;
use feathrise_scene_content::SceneInstancePath;
use feathrise_scene_world::runtime_test_support;
mod ground_frame;
mod native_source;

pub(super) fn test_ground_snapshot() -> ClipmapGroundSnapshot {
    ClipmapGroundSnapshot::query_fixture()
}

#[test]
fn scaled_mesh_ray_keeps_world_distance_and_source_yaw() {
    let pose = Transform::from_translation(Vec3::new(10.,7.,-4.))
        .with_rotation(Quat::from_rotation_y(std::f32::consts::FRAC_PI_2)).with_scale(Vec3::new(2.,3.,4.));
    let query = TerrainObjectRaySnapshot::Mesh(Collider::cuboid(2.,2.,2.), SceneSourceFrame::from_transform(pose));
    let point = query.ray(Vec3::new(10.,30.,-4.), Vec3::NEG_Y).unwrap();
    assert!((point - Vec3::new(10.,10.,-4.)).length() < 0.001);
    let side = query.ray(Vec3::new(30.,7.,-4.), Vec3::NEG_X).unwrap();
    assert!((side.x - 14.).abs() < 0.001);
}

#[test]
fn mesh_ray_distinguishes_invalid_pose_and_ray_from_a_true_miss() {
    let shape = Collider::cuboid(2., 2., 2.);
    let valid = TerrainObjectRaySnapshot::Mesh(shape.clone(), SceneSourceFrame::default());
    let origin = Vec3::Y * 3.;
    assert_eq!(valid.ray_status(origin, Vec3::NEG_Y * 4.), ClipmapGroundHit::Hit(Vec3::Y));
    assert_eq!(valid.ray_status(origin, Vec3::Y), ClipmapGroundHit::Miss);
    assert_eq!(valid.ray_status(origin, Vec3::ZERO), ClipmapGroundHit::Failed);
    let invalid = TerrainObjectRaySnapshot::Mesh(shape, SceneSourceFrame { source_to_world: Mat4::NAN, ..default() });
    assert_eq!(invalid.ray_status(origin, Vec3::NEG_Y), ClipmapGroundHit::Failed);
}

#[test]
fn object_surface_snap_preserves_layers_under_translation_rotation_and_nonuniform_scale() {
    let frame = SceneSourceFrame::from_transform(Transform::from_translation(Vec3::new(22.0, -4.0, 12.0))
        .with_rotation(Quat::from_rotation_y(0.6)).with_scale(Vec3::new(2.0, 3.0, 0.5)));
    let mut vertices = Vec::new();
    let mut triangles = Vec::new();
    for offset in [0.0, 0.25] {
        let base = vertices.len() as u32;
        vertices.extend([Vec3::new(0.0, offset, 0.0), Vec3::new(0.0, offset, 2.0),
            Vec3::new(2.0, 2.0 + offset, 2.0), Vec3::new(2.0, 2.0 + offset, 0.0)]);
        triangles.extend([[base, base + 1, base + 2], [base, base + 2, base + 3]]);
    }
    let collider = Collider::trimesh(vertices, triangles);
    let mut ground = test_ground_snapshot();
    ground.set_query_mesh(TerrainMeshQuery::new(collider.clone(), Mat4::IDENTITY).unwrap());
    let queries = [TerrainObjectRaySnapshot::Mesh(collider, frame), TerrainObjectRaySnapshot::Clipmap(ground, frame)];
    for query in queries {
        for offset in [0.0, 0.25] {
            for (from, to) in [(0.2, 1.5), (1.5, 0.2)] {
                let start = frame.to_world(Vec3::new(from, from + offset, 1.0));
                let expected = frame.to_world(Vec3::new(to, to + offset, 1.0));
                let ClipmapGroundHit::Hit(actual) = query.sample_support_along_surface(start, expected.xz()) else {
                    panic!("实际对象的连续坡面应保持原承托层");
                };
                assert!(actual.distance(expected) < 0.0001, "实际 {actual:?}，预期 {expected:?}");
            }
        } // 平移、绕Y旋转及非均匀缩放后，世界上下坡超过0.5米仍不能改选相邻层。
        let start = frame.to_world(Vec3::new(1.8, 1.8, 1.0));
        let outside = frame.to_world(Vec3::new(3.0, 3.0, 1.0));
        assert_eq!(query.sample_support_along_surface(start, outside.xz()), ClipmapGroundHit::Miss);
    }
    // 纯基础Clipmap也必须按源坐标取得同代作者面；显示或基础页缺失均保持等待。
    let mut ground = test_ground_snapshot();
    let ClipmapGroundHit::Hit(start) = ground.sample_authoritative_surface(Vec2::new(20.0, 20.0)) else { panic!("作者页夹具应就绪"); };
    let ClipmapGroundHit::Hit(target) = ground.sample_authoritative_surface(Vec2::new(30.0, 25.0)) else { panic!("作者页夹具应就绪"); };
    let start = frame.to_world(start);
    let target = frame.to_world(target);
    let query = TerrainObjectRaySnapshot::Clipmap(ground.clone(), frame);
    let ClipmapGroundHit::Hit(actual) = query.sample_support_along_surface(start, target.xz()) else { panic!("纯基础高度应保留源坐标桥"); };
    assert!(actual.distance(target) < 0.0001);
    ground.missing_pages[0] = UVec4::new(1, 0, 0, 0);
    let query = TerrainObjectRaySnapshot::Clipmap(ground.clone(), frame);
    assert_eq!(query.sample_support_along_surface(start, target.xz()), ClipmapGroundHit::WaitingForHeight);
    ground.ready = false;
    let query = TerrainObjectRaySnapshot::Clipmap(ground, frame);
    assert_eq!(query.sample_support_along_surface(start, target.xz()), ClipmapGroundHit::WaitingForHeight);
}


#[test]
fn clipmap_and_voxel_paint_queries_remain_available_without_physics_colliders() {
    let (mut world, owner) = runtime_test_support::paint_query_fixture();
    for (name, origin) in [("height", Vec3::new(20., 100., 20.)), ("volume", Vec3::new(0., 100., 0.))] {
        let scene = owner.clone(); let id = TerrainId::parse(name).unwrap();
        let path = SceneInstancePath::root(scene.clone()).terrain(id.clone());
        let snapshot = world.run_system_once(move |queries: TerrainObjectQueries| {
            assert!(!queries.collision_is_ready(&scene, &id));
            queries.paint_surface_snapshot(&path)
        }).unwrap().expect("关闭物理不撤销种植表面资格");
        assert!(snapshot.ray_surface(origin, Vec3::NEG_Y, 200.).is_some());
    }
}

#[test]
fn installed_solver_uses_frozen_geometry_without_claiming_the_retired_version() {
    use feathrise_scene_world::{SourceGroundNode, SourceGroundSolver, SourceMeshHeight};
    let mut app = App::new();
    install_ground_solver(&mut app);
    let solve = app.world().resource::<SourceGroundSolver>().0;
    let (mut world, owner) = runtime_test_support::paint_query_fixture();
    let scene = owner.clone();
    let (entity, geometry, version) = world.run_system_once(move |queries: TerrainObjectQueries| {
        // 保留原固有方法作为函数值，外部限定类型调用不能依赖自动解引用。
        let lookup = TerrainObjectQueries::instance;
        let entity = lookup(&queries, &scene, &TerrainId::parse("volume").unwrap()).unwrap();
        let (_, geometry, version) = queries.0.capture_versioned(entity, &scene).unwrap();
        assert!(queries.is_surface_current(&scene, &version));
        (entity, geometry, version)
    }).unwrap();
    let node = SourceGroundNode {
        entity: world.spawn_empty().id(), parent: None,
        local: Transform::from_xyz(0., 10., 0.), height: Some(SourceMeshHeight::SnapToGround),
    };
    world.entity_mut(entity).despawn();
    let result = solve(Mat4::IDENTITY, &[node], vec![geometry]).unwrap();
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].0, node.entity);
    assert!(result[0].1.abs_diff_eq(Vec3::Y, 0.0001));
    world.run_system_once(move |queries: TerrainObjectQueries| {
        assert!(!queries.is_surface_current(&owner, &version));
    }).unwrap();
}

#[test]
fn query_versions_reject_a_retired_instance_without_mutating_a_frozen_surface() {
    let (mut world, owner) = runtime_test_support::paint_query_fixture();
    let id = TerrainId::parse("height").unwrap();
    let scene = owner.clone();
    let (entity, frozen, version) = world.run_system_once(move |queries: TerrainObjectQueries| {
        let entity = queries.instance(&scene, &id).unwrap();
        let (_, snapshot, version) = queries.snapshot_versioned(entity, &scene).unwrap();
        assert!(queries.is_surface_current(&scene, &version));
        (entity, snapshot, version)
    }).unwrap();
    let origin = Vec3::new(20., 100., 20.);
    assert!(frozen.ray(origin, Vec3::NEG_Y).is_some());
    world.entity_mut(entity).despawn();
    world.run_system_once(move |queries: TerrainObjectQueries| {
        assert!(!queries.is_surface_current(&owner, &version));
        assert!(queries.snapshot_versioned(entity, &owner).is_none());
    }).unwrap();
    // 迟到任务仍可读其共享的原始页，但不再具有写回新实例的资格。
    assert!(frozen.ray(origin, Vec3::NEG_Y).is_some());
}
