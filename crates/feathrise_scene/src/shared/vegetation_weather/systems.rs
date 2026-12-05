//! 把本帧天空风速和作者预览时钟交给唯一植被风场。

use bevy::prelude::*;
use feathrise_atmosphere::WeatherOutput;
use feathrise_environment::vegetation::{
    blade::GpuBladeView,
    wind::{LocalWindWeather, VegetationWindPreview},
    VegetationMeshBatchView,
};

pub(super) fn sync_vegetation_weather_wind(
    weather: Option<Res<WeatherOutput>>,
    time: Option<Res<Time>>,
    real_time: Option<Res<Time<Real>>>,
    virtual_time: Option<Res<Time<Virtual>>>,
    vegetation_views: Query<
        (&Camera, Option<&VegetationWindPreview>),
        Or<(With<GpuBladeView>, With<VegetationMeshBatchView>)>,
    >,
    mut preview_seconds: Local<f32>,
    mut wind_weather: ResMut<LocalWindWeather>,
) {
    let weather = weather.as_deref().copied().unwrap_or_default();
    let mut active_views = vegetation_views.iter().filter(|(camera, _)| camera.is_active);
    if let (Some((_, Some(preview))), Some(real), Some(virtual_clock)) =
        (active_views.next(), real_time.as_deref(), virtual_time.as_deref())
        && preview.playing
        && active_views.next().is_none()
    {
        // 只有接管植被的唯一作者视口补足本帧真实秒数。暂停播放和交还相机时保留进度。
        let real_delta = real.delta().min(virtual_clock.max_delta()).as_secs_f32();
        *preview_seconds += real_delta - virtual_clock.delta_secs();
    }

    // Bevy Globals 上传回绕后的虚拟时间。用时长相减补回完整周期，并让各预设应用自己的频率。
    let wrap_offset = time.as_deref().map_or(0.0, |clock| {
        clock
            .elapsed()
            .saturating_sub(clock.elapsed_wrapped())
            .as_secs_f32()
    });
    wind_weather.set_if_neq(LocalWindWeather {
        direction: weather.wind_direction.try_normalize().unwrap_or(Vec2::X),
        strength: weather.wind_strength(),
        seconds_offset: wrap_offset + *preview_seconds,
    });
}
