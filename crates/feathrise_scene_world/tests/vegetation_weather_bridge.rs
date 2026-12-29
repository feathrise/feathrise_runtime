//! 从宿主侧核对场景摆放与已发布的局部风场。天气映射由桥模块的库内测试覆盖。

use std::time::{Duration, Instant};

use bevy::prelude::*;
use feathrise_environment::vegetation::wind::{LocalWindField, LocalWindPlugin, LocalWindWeather, WindBox};
use feathrise_scene_content::{SceneId, ScenePlacementAssetTarget, ScenePlacementRecord};
use feathrise_scene_world::{ScenePlacementInstance, builtin_placement_visual_ready, spawn_builtin_placement_visual};

#[test]
fn published_calm_zone_overrides_background_only_inside_its_placement() {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, LocalWindPlugin));
    let scene = SceneId::parse("MAP-wind").unwrap();
    let record: ScenePlacementRecord = serde_json::from_value(serde_json::json!({
        "id": "calm", "asset_target": ScenePlacementAssetTarget::from_wind_zone(0.0, 1.0).unwrap(),
        "translation": [12, 0, 0], "yaw_degrees": 0, "scale": [10, 4, 10]
    }))
    .unwrap();
    let bounds = Rect::from_corners(Vec2::splat(-20.0), Vec2::splat(20.0));
    let transform = GlobalTransform::from(record.validated_transform(&scene, bounds).unwrap());
    let world = app.world_mut();
    let root =
        world.spawn((ScenePlacementInstance::new(&scene, &record), transform, InheritedVisibility::VISIBLE)).id();
    assert!(spawn_builtin_placement_visual(&mut world.commands(), root, record.asset_target));
    world.flush();
    assert!(builtin_placement_visual_ready(world, root));

    // 零级风区仍要发布完整索引，盒内应覆盖背景风。
    world.insert_resource(LocalWindWeather { direction: Vec2::X, strength: 0.5, ..default() });
    let calm = WindBox { transform, strength: 0.0, edge_fade: 1.0 };
    world.resource_mut::<LocalWindField>().set_box(root, Some(calm));
    #[cfg(feature = "test_panel")]
    let adopted =
        |world: &World| world.get::<ScenePlacementInstance>(root).unwrap().has_adopted_wind_zone(world, root);
    #[cfg(feature = "test_panel")]
    assert!(!adopted(world));
    let deadline = Instant::now() + Duration::from_secs(5);
    let snapshot = loop {
        app.update();
        let field = app.world().resource::<LocalWindField>();
        if let Some(snapshot) = field.sampling_snapshot() {
            assert!(field.has_adopted_box(root, calm));
            break snapshot;
        }
        assert!(Instant::now() < deadline, "局部风场未采用静风区");
        std::thread::yield_now();
    };
    let world = app.world_mut();
    let weather = world.resource::<LocalWindWeather>();
    assert_eq!(snapshot.sample(transform.translation()).strength(weather), 0.0);
    assert_eq!(snapshot.sample(Vec3::ZERO).strength(weather), 0.5);
    #[cfg(feature = "test_panel")]
    {
        assert!(adopted(world));
        // 传播隐藏后，即使旧索引还在，也不能把这个根计为已采用。
        world.entity_mut(root).insert(InheritedVisibility::HIDDEN);
        assert!(!adopted(world));
    }
}
