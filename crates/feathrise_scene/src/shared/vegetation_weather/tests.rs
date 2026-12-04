//! 不启动渲染器，直接运行正式的天气植被风桥。

use std::time::Duration;

use bevy::prelude::*;
use feathrise_atmosphere::WeatherOutput;
use feathrise_environment::vegetation::{
    blade::GpuBladeView,
    wind::{LocalWindWeather, VegetationWindPreview},
    VegetationMeshBatchView,
};

use super::VegetationWeatherPlugin;

fn test_app() -> App {
    let mut app = App::new();
    app.insert_resource(Time::<()>::default())
        .add_plugins(VegetationWeatherPlugin);
    app
}

fn wind_seconds(world: &World) -> f32 {
    world.resource::<Time>().elapsed_secs_wrapped()
        + world.resource::<LocalWindWeather>().seconds_offset
}

#[test]
fn shared_wind_field_uses_weather_direction_and_normalized_speed() {
    let mut app = test_app();
    app.update();
    let clear = WeatherOutput::default();
    let wind = app.world().resource::<LocalWindWeather>();
    assert_eq!(wind.strength, clear.wind_strength());
    assert!(wind.direction.distance(clear.wind_direction) < 1e-6);

    let stronger = WeatherOutput {
        wind_direction: Vec2::new(3.0, 4.0),
        wind_grade: 7.0,
        ..clear
    };
    app.insert_resource(stronger);
    app.update();
    let wind = app.world().resource::<LocalWindWeather>();
    assert!(wind.direction.distance(Vec2::new(0.6, 0.8)) < 1e-6);
    assert_eq!(wind.strength, stronger.wind_strength());
    assert!(wind.strength > clear.wind_strength());

    app.world_mut().resource_mut::<WeatherOutput>().wind_grade = 0.0;
    app.update();
    assert_eq!(app.world().resource::<LocalWindWeather>().strength, 0.0);
}

#[test]
fn steady_weather_keeps_gpu_resource_unchanged() {
    let mut app = test_app();
    app.update();
    let changed_at = app.world().resource_ref::<LocalWindWeather>().last_changed();
    app.world_mut()
        .resource_mut::<Time>()
        .advance_by(Duration::from_millis(100));
    app.update();
    assert_eq!(
        app.world().resource_ref::<LocalWindWeather>().last_changed(),
        changed_at
    ); // 正常时钟已经由 Bevy 上传，稳定背景风无需每帧写风场。
}

#[test]
fn shared_clock_keeps_running_across_calm_and_time_wraps() {
    let mut app = test_app();
    app.insert_resource(WeatherOutput::default());
    let mut clock = app.world_mut().resource_mut::<Time>();
    clock.set_wrap_period(Duration::from_secs(20));
    clock.advance_by(Duration::from_secs(19));
    app.update();
    assert_eq!(wind_seconds(app.world()), 19.0);

    // 背景静风只清除风速，局部盒继续使用相同的连续时间。
    app.world_mut().resource_mut::<WeatherOutput>().wind_grade = 0.0;
    app.update();
    assert_eq!(wind_seconds(app.world()), 19.0);
    app.world_mut().resource_mut::<Time>().advance_by(Duration::from_secs(2));
    app.update();
    assert_eq!(app.world().resource::<LocalWindWeather>().seconds_offset, 20.0);
    assert_eq!(wind_seconds(app.world()), 21.0);

    // 一次跨过多个周期仍能从本帧时钟恢复，避免依赖恰好观测到每次回绕。
    app.world_mut().resource_mut::<Time>().advance_by(Duration::from_secs(42));
    app.update();
    assert_eq!(wind_seconds(app.world()), 63.0);
}

#[test]
fn editor_wind_preview_follows_the_active_vegetation_view_without_resuming_simulation() {
    let mut app = test_app();
    app.init_resource::<Time<Real>>().init_resource::<Time<Virtual>>();
    app.world_mut().resource_mut::<Time<Virtual>>().pause();
    let editor = app
        .world_mut()
        .spawn((Camera::default(), VegetationWindPreview { playing: true }))
        .id();
    let game = app
        .world_mut()
        .spawn((Camera { is_active: false, ..default() }, GpuBladeView::default()))
        .id();
    let step = Duration::from_millis(100);
    let frame = |app: &mut App, virtual_delta: Duration, expected_seconds: f32| {
        let mut clock = app.world_mut().resource_mut::<Time<Virtual>>();
        clock.advance_by(virtual_delta);
        let generic = clock.as_generic();
        app.insert_resource(generic);
        app.world_mut().resource_mut::<Time<Real>>().advance_by(step);
        app.update();
        let world = app.world();
        assert!((wind_seconds(world) - expected_seconds).abs() < 1e-6);
        assert_eq!(world.resource::<Time<Virtual>>().elapsed(), generic.elapsed());
        assert_eq!(world.resource::<Time<Virtual>>().delta(), virtual_delta);
        assert_eq!(world.resource::<Time>().elapsed(), generic.elapsed());
        assert_eq!(world.resource::<Time>().delta(), virtual_delta);
    };

    // 仅有开关无正式视图时不启动。Blade 接管后，预览只推进风场时钟。
    frame(&mut app, Duration::ZERO, 0.0);
    app.world_mut().entity_mut(editor).insert(GpuBladeView::default());
    frame(&mut app, Duration::ZERO, 0.1);
    app.world_mut().get_mut::<VegetationWindPreview>(editor).unwrap().playing = false;
    frame(&mut app, Duration::ZERO, 0.1);

    // 争用时停止。恢复唯一活动视口后，单独的 Mesh 植被视图也可接管同一时钟。
    app.world_mut().get_mut::<VegetationWindPreview>(editor).unwrap().playing = true;
    app.world_mut().get_mut::<Camera>(game).unwrap().is_active = true;
    frame(&mut app, Duration::ZERO, 0.1);
    app.world_mut().get_mut::<Camera>(game).unwrap().is_active = false;
    app.world_mut().entity_mut(editor).remove::<GpuBladeView>().insert(VegetationMeshBatchView);
    frame(&mut app, Duration::ZERO, 0.2);

    // 编辑视口收起后停止补偿。游戏恢复时接续最后显示的风摆时刻。
    app.world_mut().get_mut::<Camera>(editor).unwrap().is_active = false;
    app.world_mut().get_mut::<Camera>(game).unwrap().is_active = true;
    frame(&mut app, Duration::ZERO, 0.2);
    assert!(app.world().resource::<Time<Virtual>>().is_paused());
    app.world_mut().resource_mut::<Time<Virtual>>().unpause();
    frame(&mut app, step, 0.3);
}
