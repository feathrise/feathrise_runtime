//! 斜河飞溅使用本帧真实波形，足迹与建模阶段共享同一份截面。
use super::super::types::DynamicWaterGpuFrame;
use super::RibbonWaterFootprint;
use bevy::math::Vec3Swizzles; // XZ投影保留有界查询坐标。
use bevy::prelude::{Vec2, Vec3}; // 纯几何构建与采样值。 // 近景高度复用实际GPU当前参数。

/// 按实际GPU顶点波高恢复雨花发射面；河流仅Y位移，XZ索引始终与渲染相同。
pub(in super::super) fn ribbon_splash_position(
    footprint: &RibbonWaterFootprint,    // 已原子采用的实际河面索引。
    frame: &DynamicWaterGpuFrame,        // 当前水材质固定Uniform。
    elapsed: f32,                        // 与Render Globals相同的3600秒视觉时钟。
    point: Vec2,                         // 水体局部XZ候选落点。
    player_height: impl Fn(Vec2) -> f32, // 共用八槽玩家波已限幅高度，只读不修改波池。
) -> Option<Vec3> {
    let sample = footprint.sample_wave_height(point, |position, section, lateral| {
        let rapid = section.z.clamp(0.0, 1.0); // 构造校验已排除瀑布。
        let frequency = 0.105 + rapid * 0.055; // GPU主波沿程频率。
        let crossing_frequency = 0.045 + rapid * 0.035; // GPU次波沿程频率。
        let speed = frame.surface_settings.w.clamp(0.0, 8.0); // production相位使用uniform平均流速，非UV1局部速度。
        let primary = section.x * frequency - phase_offset(elapsed, speed * frequency); // 一小时整数圈量化主相位。
        let crossing = section.x * crossing_frequency
            - phase_offset(elapsed, speed * crossing_frequency)
            - (lateral - 0.5) * (3.0 + rapid * 2.0); // 横向次波与WGSL一致。
        let bank = (lateral.min(1.0 - lateral).max(0.0)
            / frame.surface_settings.x.max(f32::EPSILON))
        .clamp(0.0, 1.0); // 同源UV与材质岸宽。
        let fade = bank * bank * (3.0 - 2.0 * bank); // water_smoothstep_unit同一三次曲线。
        let background =
            primary.sin() * frame.wave_directions_amplitudes[0].z * (1.0 + rapid * 0.70)
                + crossing.sin() * frame.wave_directions_amplitudes[1].z * (1.0 + rapid * 0.80); // 样条实际两组沿程波；静水才使用四组。
        position.y + (background + player_height(position.xz())) * fade // 先变形真实顶点，再插值渲染三角片面。
    })?;
    let position = Vec3::new(point.x, sample.surface_local_y, point.y); // 保留已验证的原始水平落点。
    position.is_finite().then_some(position) // 坏Uniform不能发布NaN粒子变换。
}

/// 与water.wgsl同源的一小时整数圈相位，回绕时保持发射面连续。
fn phase_offset(elapsed: f32, angular_speed: f32) -> f32 {
    let tau = std::f32::consts::TAU; // 与WGSL同一f32圆周常量。
    let cycles = (angular_speed * 3600.0 / tau).round(); // 整小时相位量化成整数圈。
    let phase = elapsed / 3600.0 * cycles; // 先归一化圈数，顺序与GPU相同。
    (phase - phase.floor()) * tau // WGSL fract对负值也使用向下取整。
}

#[cfg(test)]
mod tests; // 动态三角面、岸边与同源截面约束回归。
