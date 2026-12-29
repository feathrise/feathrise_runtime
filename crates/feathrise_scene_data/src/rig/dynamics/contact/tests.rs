//! 只针对接触数学的边界值。业务场景另外通过 rig::solve 验证，避免测试复制积分器。
use super::*;

fn body(a: Vec3, b: Option<Vec3>, radius: f32, old: Option<&Body>, dt: f32) -> Body {
    let shape = BodyCollider { start: 0, end: b.map(|_| 1), radius };
    let world = [a, b.unwrap_or(a)].map(Mat4::from_translation);
    Body::sample(shape, &world, old, dt, None).unwrap()
}

#[test]
fn center_axis_cap_and_collapsed_capsule_have_a_finite_exit() {
    let up = Vec3::Y;
    for (end, input, hint, expected) in [
        (None, Vec3::ZERO, -up, -up),
        (Some(Vec3::ZERO), Vec3::ZERO, Vec3::ZERO, Vec3::X),
        (Some(2. * up), up, up + Vec3::Z, up + Vec3::Z),
        (Some(2. * up), 2.25 * up, Vec3::ZERO, 3. * up),
        (Some(2. * up), -0.25 * up, Vec3::ZERO, -up),
    ] {
        let shape = body(Vec3::ZERO, end, 1., None, 0.);
        let (p, v) = project(&[shape], input, Vec3::ZERO, hint).unwrap();
        assert!(p.abs_diff_eq(expected, 1e-6));
        assert_eq!(v, Vec3::ZERO);
    }
    let axis = body(Vec3::ZERO, Some(2. * up), 1., None, 0.);
    let (p, _) = project(&[axis], up, Vec3::ZERO, up).unwrap();
    assert!((p.y - 1.).abs() < 1e-6 && (p.distance(up) - 1.).abs() < 1e-6);
}

#[test]
fn rotating_capsule_cancels_only_inward_relative_speed_and_reset_discards_motion() {
    let old = body(Vec3::ZERO, Some(2. * Vec3::Y - Vec3::X), 0.5, None, 0.);
    let sample = |dt| body(Vec3::ZERO, Some(2. * Vec3::Y), 0.5, Some(&old), dt);
    // 上端点一秒移动 1 米，最近点在四分之一处。切向与已经离体的分量均应原样保留。
    let point = Vec3::new(0.25, 0.5, 0.);
    for (dt, vx, expected) in [(1., -2., 0.25), (1., 0.8, 0.8), (0., -2., 0.)] {
        let (p, v) = project(&[sample(dt)], point, Vec3::new(vx, -1., 3.), Vec3::ZERO).unwrap();
        assert_eq!(p, Vec3::new(0.5, 0.5, 0.));
        assert_eq!(v, Vec3::new(expected, -1., 3.));
    }
    let grazing = Vec3::new(0.5, 0.5, 0.);
    let (p, v) = project(&[sample(1.)], grazing, Vec3::ZERO, Vec3::ZERO).unwrap();
    assert_eq!((p, v), (grazing, 0.25 * Vec3::X));
}

#[test]
fn overlapping_shoulders_exit_locally_instead_of_jumping_to_the_end_of_the_spine() {
    let p = Vec3::new(0.09, 0.1, 0.);
    let sphere = Vec3::new(0.13, 0.06, 0.);
    for length in [1., 10.] {
        let bodies = [
            body(Vec3::ZERO, Some(length * Vec3::Y), 0.1, None, 0.),
            body(sphere, None, 0.06, None, 0.),
        ];
        let (q, _) = project(&bodies, p, Vec3::ZERO, p).unwrap();
        assert!(q.x >= 0.1 - 1e-6 && q.distance(sphere) >= 0.06 - 1e-6);
        // 两次径向投影后为 (0.094, 0.108)，沿法线角平分线回到 x=0.1、y=0.12。
        assert!(q.abs_diff_eq(Vec3::new(0.1, 0.12, 0.), 1e-5), "{q:?}");
    }
}

#[test]
fn exit_ray_handles_parallel_caps_and_a_sphere() {
    let capsule = body(Vec3::ZERO, Some(Vec3::Y), 0.5, None, 0.);
    let origin = 0.25 * DVec3::Y;
    assert_eq!(capsule.exit(origin, DVec3::Y), 1.5 * DVec3::Y);
    assert_eq!(capsule.exit(origin, DVec3::NEG_Y), -0.5 * DVec3::Y);
    let sphere = body(Vec3::ZERO, None, 0.5, None, 0.);
    assert_eq!(sphere.exit(origin, DVec3::Y), 0.5 * DVec3::Y);
}

#[test]
fn invalid_endpoints_and_unrepresentable_output_fail_before_publication() {
    let shape = BodyCollider { start: 0, end: None, radius: 1. };
    let world = [Mat4::from_translation(Vec3::splat(f32::NAN))];
    assert!(Body::sample(shape, &world, None, 0., None).is_err());
    let far = Vec3::X * 16_777_216.;
    let tiny = body(far, None, 0.25, None, 0.);
    assert!(project(&[tiny], far, Vec3::ZERO, far).is_err());
    let sphere = body(Vec3::X * f32::MAX, None, f32::MAX, None, 0.);
    assert!(project(&[sphere], Vec3::X * f32::MAX, Vec3::ZERO, Vec3::X * f32::MAX).is_err());
}

#[test]
fn two_contacts_do_not_push_velocity_back_into_the_first_surface() {
    let bodies = [-4., 4.].map(|x| body(x * Vec3::X, None, 5., None, 0.));
    let point = Vec3::Y * 3.;
    let (p, v) = project(&bodies, point, Vec3::new(0., -1., 2.), point).unwrap();
    assert_eq!(p, point);
    assert!(v.abs_diff_eq(Vec3::Z * 2., 1e-6), "{v:?}");
    for center in [-4., 4.] {
        assert!(v.dot(point - center * Vec3::X) >= -1e-6);
    }
}

#[test]
fn three_surfaces_respect_every_relative_normal_in_any_order() {
    let shapes = [(-Vec3::X, 1.), (-Vec3::Y, 1.), (Vec3::new(2., 2., -1.), 3.)];
    for speed in [Vec3::ZERO, Vec3::new(0.25, -0.5, 1.)] {
        for order in [[0,1,2], [0,2,1], [1,0,2], [1,2,0], [2,0,1], [2,1,0]] {
            let bodies = order.map(|i| {
                let (center, radius) = shapes[i];
                let old = body(center - speed, None, radius, None, 0.);
                body(center, None, radius, Some(&old), 1.)
            });
            let (point, v) = project(&bodies, Vec3::ZERO, speed - Vec3::Z, Vec3::ZERO).unwrap();
            assert_eq!(point, Vec3::ZERO);
            for (center, radius) in shapes {
                assert!((v - speed).dot(-center / radius) >= -1e-6, "{order:?} {v:?} {center:?}");
            }
            assert!(v.abs_diff_eq(speed, 1e-6), "{order:?} {v:?}");
        }
    }
}

#[test]
fn three_nearly_coplanar_normals_cannot_launch_the_spring_along_their_axis() {
    // X、Y 两面静止，斜面沿 -X 运动。逐对交线速度正常，三面交点却会沿 Z 跑到约 307 m/s。
    let delta = 1. / 1_048_576.;
    let center = Vec3::new(3. * (1. - delta), 4. * (1. - delta), -5. / 512.);
    let radius = 5. * (1. + delta);
    let old = body(center + Vec3::X, None, radius, None, 0.);
    let bodies = [
        body(center, None, radius, Some(&old), 1.),
        body(-Vec3::X, None, 1., None, 0.),
        body(-Vec3::Y, None, 1., None, 0.),
    ];
    let (_, v) = project(&bodies, Vec3::ZERO, Vec3::NEG_Y, Vec3::ZERO).unwrap();
    assert!(v.abs_diff_eq(Vec3::ZERO, 1e-6), "{v:?}");
}

#[test]
fn opposing_surfaces_cannot_launch_the_spring_at_intersection_speed() {
    // 半径和中心距之差使交点恰为 y=2^-10。表面各移动 1 m/s，交线瞬时速度约为 1024 m/s。
    let delta = 1. / 4_194_304.;
    let dt = 1. / 64.;
    let bodies = [-Vec3::X, Vec3::X].map(|side| {
        let old = body(side * (1. - delta + dt), None, 1. + delta, None, 0.);
        body(side * (1. - delta), None, 1. + delta, Some(&old), dt)
    });
    let p = Vec3::Y / 1024.;
    let (point, v) = project(&bodies, p, Vec3::Z, p).unwrap();
    assert_eq!(point, p);
    assert!(v.abs_diff_eq(Vec3::Z, 1e-6), "{v:?}");
}
