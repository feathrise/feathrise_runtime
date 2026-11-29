//! 验证世界文字、相机和引导在本帧变换传播前同步姿态。
use crate::*;

fn pose_app() -> App {
    let mut app = App::new(); // 最小主世界。
    app.add_plugins(TransformPlugin)
        .init_resource::<Time>() // 使用实际GlobalTransform传播。
        .init_resource::<Assets<Image>>()
        .init_resource::<Assets<Mesh>>() // 文字生成需要的资产容器。
        .init_resource::<Assets<BillboardColorMaterial>>() // 可见文字材质。
        .init_resource::<Assets<BillboardTemporalGuideMaterial>>() // 子实体引导材质。
        .init_resource::<Assets<ColorMaterial>>()
        .init_resource::<BillboardBakePool>(); // 离屏请求容器，不运行烘焙。
    app.add_systems(Update, spawn_billboard_texts); // 创建真实文字及其引导子实体。
    super::configure_billboard_pose_update(&mut app); // 测试生产使用的排序，避免只测试手写测试排序。
    app
}

#[test] // 左右转动连续多帧，不能留下一帧朝向差。
fn billboard_pose_follows_current_update_camera_before_propagation() {
    let mut app = pose_app();
    let camera = app
        .world_mut()
        .spawn((BillboardCamera, Transform::from_xyz(0.0, 0.0, 5.0)))
        .id(); // 主相机。
    let owner = app
        .world_mut()
        .spawn((Transform::default(), BillboardText::default()))
        .id(); // 跟随宿主。
    app.update(); // 完成实体创建。
    let billboard = app.world().get::<BillboardTextHandle>(owner).unwrap().0; // 实际文字实体。
    let guide = app
        .world()
        .get::<BillboardTextLink>(billboard)
        .unwrap()
        .temporal_guide_entity; // 实际引导子实体。
    app.world_mut()
        .get_mut::<BillboardTextLink>(billboard)
        .unwrap()
        .bake_ready = true; // 跳过无关的GPU烘焙。
    app.add_systems(Update, move_camera); // 在Update改变朝向，PostUpdate必须读取这一帧的新值。
    for _ in 0..8 {
        // 重复转动避免仅验证初始默认姿态。
        app.update(); // 执行完整Update和PostUpdate。
        let expected = app.world().get::<Transform>(camera).unwrap().rotation; // 当前相机姿态。
        for entity in [billboard, guide] {
            // 文字和引导都必须同步，不能只检查局部Transform。
            let actual = app
                .world()
                .get::<GlobalTransform>(entity)
                .unwrap()
                .compute_transform()
                .rotation; // 渲染抽取的最终姿态。
            assert!(actual.abs_diff_eq(expected, 1e-5)); // 同帧误差只允许浮点传播误差。
        } // 两个网格共享当前相机朝向。
    } // 连续帧验证结束。
} // 回归测试结束。

#[test]
fn fixed_billboard_freezes_the_parented_anchor_world_position_on_first_frame() {
    let mut app = pose_app();
    let parent = app
        .world_mut()
        .spawn(Transform::from_xyz(20., 3., -5.))
        .id();
    let owner = app
        .world_mut()
        .spawn((
            Transform::from_xyz(2., 1., 0.),
            ChildOf(parent),
            BillboardText {
                follow: false,
                y_offset: 2.,
                ..default()
            },
        ))
        .id();
    // 首帧还没有GlobalTransform传播，固定文字必须一次记住真实世界落点。
    app.update();
    let billboard = app.world().get::<BillboardTextHandle>(owner).unwrap().0;
    assert_eq!(
        app.world().get::<Transform>(billboard).unwrap().translation,
        Vec3::new(22., 6., -5.)
    );
    app.world_mut()
        .get_mut::<BillboardTextLink>(billboard)
        .unwrap()
        .bake_ready = true;
    app.world_mut()
        .get_mut::<Transform>(parent)
        .unwrap()
        .translation = Vec3::ZERO;
    app.update();
    assert_eq!(
        app.world().get::<Transform>(billboard).unwrap().translation,
        Vec3::new(22., 6., -5.)
    );
}

#[derive(Component)]
struct MovingParent;

#[test]
fn following_billboard_uses_current_world_poses_for_parented_target_and_camera() {
    let mut app = pose_app();
    let rig = app
        .world_mut()
        .spawn((Transform::from_xyz(30., 1., 0.), MovingParent))
        .id();
    let camera = app
        .world_mut()
        .spawn((
            Transform::from_xyz(0., 0., 5.),
            ChildOf(rig),
            BillboardCamera,
        ))
        .id();
    let target = app
        .world_mut()
        .spawn((Transform::from_xyz(1., 0., 0.), ChildOf(rig)))
        .id();
    let requester = app
        .world_mut()
        .spawn((
            Transform::IDENTITY,
            BillboardText {
                follow_target: Some(target),
                y_offset: 2.,
                max_distance: 7.,
                ..default()
            },
        ))
        .id();
    app.update();
    let billboard = app.world().get::<BillboardTextHandle>(requester).unwrap().0;
    let mut link = app
        .world_mut()
        .get_mut::<BillboardTextLink>(billboard)
        .unwrap();
    let guide = link.temporal_guide_entity;
    link.bake_ready = true;
    app.add_systems(
        Update,
        |mut parents: Query<&mut Transform, With<MovingParent>>| {
            for mut parent in &mut parents {
                parent.translation.x += 1.0;
                parent.rotate_y(0.37);
            }
        },
    );

    for _ in 0..3 {
        app.update();
        let expected = app
            .world()
            .get::<GlobalTransform>(target)
            .unwrap()
            .translation()
            + Vec3::Y * 2.0;
        let rotation = app
            .world()
            .get::<GlobalTransform>(camera)
            .unwrap()
            .rotation();
        assert_eq!(
            app.world().get::<Visibility>(billboard),
            Some(&Visibility::Visible)
        );
        for entity in [billboard, guide] {
            let actual = app.world().get::<GlobalTransform>(entity).unwrap();
            assert!(
                actual.translation().abs_diff_eq(expected, 1e-5),
                "实际落点 {:?}，预期 {expected:?}",
                actual.translation()
            );
            assert!(actual.rotation().abs_diff_eq(rotation, 1e-5));
        }
    }
    // 仅移走相机的父层，保持两者局部Transform，验证裁剪使用世界距离。
    let distant = app.world_mut().spawn(Transform::from_xyz(80., 0., 0.)).id();
    app.world_mut().entity_mut(camera).insert(ChildOf(distant));
    app.update();
    assert_eq!(
        app.world().get::<Visibility>(billboard),
        Some(&Visibility::Hidden)
    );
}

fn move_camera(mut cameras: Query<&mut Transform, With<BillboardCamera>>) {
    // 模拟玩法Update相机旋转。
    for mut camera in &mut cameras {
        camera.rotate_y(0.17);
    } // 每帧改变朝向，使上一帧姿态不能通过断言。
} // 相机运动结束。
