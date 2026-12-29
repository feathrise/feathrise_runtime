//! 绘制水面 R8/R16 联合核心、有限岸带和自由波输入回归。

use std::sync::Arc; // 测试按正式接口提供不可变R16快照。

use bevy::prelude::{Vec2, Vec3}; // 查询可见水面足迹并模拟玩家脚底三维位置。

use super::*; // 直接检查后台连续网格数据，测试不启动Bevy App或RenderApp。
use crate::shared::large_scene::water::components::{DynamicWaterSurface, WaterJumpCycle}; // 端到端回归直接使用正式接触状态组件。
use crate::shared::large_scene::water::constants::{
    PLAYER_RIPPLE_CAPACITY, PLAYER_RIPPLE_JUMP_AMPLITUDE,
}; // 锁定固定波源容量和浅滩起跳强度。
use crate::shared::large_scene::water::footprint::painted_water_footprint_contains; // 验证互动足迹与实际可见网格一致。
use crate::shared::large_scene::water::ripple::update_player_ripples as update_player_ripples_with_sequence; // 通过正式入水与跳跃状态机验证浅滩行为。
use feathrise_scene_water::{PaintedWaterTerrainInput, build_painted_water_mesh};

const BASE_HEIGHT: f32 = -10.0; // 测试R16零点。
const HEIGHT_SCALE: f32 = 20.0; // 测试R16完整米制跨度。

/// 把测试世界高度编码为与正式资产相同的线性R16。
fn encode_height(height: f32) -> u16 {
    ((height - BASE_HEIGHT) / HEIGHT_SCALE * u16::MAX as f32)
        .round()
        .clamp(0.0, u16::MAX as f32) as u16
}

/// 使用水面最近已消费的序号推进一帧，表示本帧没有新的Tnua实际起跳。
fn update_player_ripples(
    water_surface: &mut DynamicWaterSurface, // 接收绘制水测试中的完整运行时状态。
    player_local_foot_position: Option<Vec3>, // 传入当前玩家脚底局部位置或缺失状态。
    delta_seconds: f32,                      // 推进统一波源寿命与接触状态的帧长。
) -> Option<crate::shared::large_scene::water::types::PlayerWaterRipple> {
    let takeoff_sequence = water_surface.last_player_takeoff_sequence.unwrap_or(0); // 没有新ActionStarted时保持最近序号不变。
    update_player_ripples_with_sequence(
        water_surface,              // 调用正式纯逻辑更新同一测试状态。
        player_local_foot_position, // 传入当前可选脚底位置。
        Some(takeoff_sequence),     // 相同序号不能重复生成起跳波。
        delta_seconds,              // 使用调用方给出的真实帧长。
    ) // 返回本帧最后新增的统一波源。
}

/// 发布一个新的Tnua实际起跳序号并推进绘制水接触状态。
fn update_player_ripples_with_takeoff(
    water_surface: &mut DynamicWaterSurface, // 接收即将消费实际起跳身份的绘制水状态。
    player_local_foot_position: Option<Vec3>, // Tnua固定步完成后的玩家脚底局部位置。
    takeoff_sequence: u64,                   // 不同于上次已消费值的新ActionStarted序号。
    delta_seconds: f32,                      // 推进统一长期波的帧长。
) -> Option<crate::shared::large_scene::water::types::PlayerWaterRipple> {
    update_player_ripples_with_sequence(
        water_surface,              // 调用正式纯逻辑更新同一测试状态。
        player_local_foot_position, // 传递当前脚底位置。
        Some(takeoff_sequence),     // 发布不会被短按时序漏掉的权威起跳身份。
        delta_seconds,              // 使用调用方给出的真实帧长。
    ) // 返回本帧新增的完整起跳大波。
}

#[test]
fn painted_shallow_water_jump_emits_matching_waves_but_coplanar_land_never_does() {
    let row = [-1.0, -1.0, -0.05, -0.05, 0.0, 0.0, 0.0]; // 一行同时包含深水核心、五厘米浅滩和齐平陆地。
    let heights = (0..3)
        .flat_map(|_| row.into_iter().map(encode_height))
        .collect::<Vec<_>>(); // 三行相同高度形成六乘二个规则地形单元。
    let terrain = PaintedWaterTerrainInput::new(
        Arc::<[u16]>::from(heights), // 端到端测试仍通过正式共享高度切片入口。
        [7, 3],                      // 六乘二个一米地形单元。
        [0.0, 0.0],                  // 测试场景世界最小X/Z。
        [6.0, 2.0],                  // 一米格距让两米视觉岸带范围可精确断言。
        BASE_HEIGHT,                 // 使用测试统一R16零点。
        HEIGHT_SCALE,                // 使用测试统一R16米制跨度。
    )
    .expect("浅滩测试地形输入必须有效");
    let mesh = build_painted_water_mesh(
        &[255; 12], // 全覆盖R8让测试只观察深水核心派生的真实可见浅滩足迹。
        [6, 2],     // 水面源单元与测试高度单元一一对应。
        [0.0, 0.0], // 使用地形输入西北角开始的局部测试范围。
        [6.0, 2.0], // 水面与一米格距测试地形严格覆盖相同范围。
        &terrain,   // 使用同一不可变R16测试快照。
        0.0,        // 静止水位为零，五厘米浅滩脚底位于负五厘米。
    )
    .expect("深水核心外的可见浅滩应正常构建");
    let mesh = feathrise_scene_model::water::PreparedWaterMesh::from(mesh);
    assert!(painted_water_footprint_contains(
        &mesh.footprint,
        Vec2::new(2.5, 0.5),
    )); // 第二个浅水高度区间位于实际可见岸带中，不能再被稳定核心门拒绝。
    assert!(!painted_water_footprint_contains(
        &mesh.footprint,
        Vec2::new(5.5, 0.5),
    )); // 活跃水面网格之外即使R8全覆盖也不能授权玩家水波。

    let mut water_surface = DynamicWaterSurface {
        interaction_footprint: WaterInteractionFootprint::Painted(mesh.footprint), // 移交真实后台构建足迹，避免手工点亮掩盖回归。
        rest_water_level: 0.0,   // 绘制水实体局部静止水位固定为零。
        flow_direction: Vec2::X, // 纯互动测试保持静水默认流向。
        flow_speed: 1.0,         // 纯互动测试保持静水默认流速。
        player_ripples: Vec::with_capacity(PLAYER_RIPPLE_CAPACITY), // 与正式实体使用相同固定池。
        last_player_takeoff_sequence: None, // 首帧只建立Tnua实际起跳序号基线。
        previous_player_local_xz: None, // 首帧尚未建立水中移动基准。
        previous_player_local_y: None, // 首帧尚未建立起跳速度基准。
        distance_since_ripple: 0.0, // 首帧没有累计水中步距。
        player_was_in_water: false, // 首次浅水接触应生成一圈入水波。
        jump_cycle: WaterJumpCycle::Idle, // 首次接触尚未开始等待落水的跳跃周期。
    };
    let frame_seconds = 1.0 / 60.0; // 使用固定六十帧步长构造可重复竖直速度。
    let shallow_position = Vec3::new(2.5, -0.05, 0.5); // 脚底低于静止水位五厘米且水平位于可见浅滩。
    assert!(
        update_player_ripples(&mut water_surface, Some(shallow_position), frame_seconds).is_some()
    ); // 可见浅滩必须首先进入正式水接触状态。
    assert!(
        update_player_ripples(&mut water_surface, Some(shallow_position), frame_seconds).is_none()
    ); // 原地站定不能持续追加水波。
    let ripple_count_before_takeoff = water_surface.player_ripples.len(); // 锁定实际起跳前仍在传播的普通入水圈。
    let shallow_takeoff = update_player_ripples_with_takeoff(
        &mut water_surface,
        Some(shallow_position + Vec3::Y * 0.03), // 三厘米单帧上升超过起跳速度且脚底仍有两厘米水深。
        1,                                       // 模拟Tnua在固定步真正接受本次短按跳跃。
        frame_seconds,
    );
    assert_eq!(
        shallow_takeoff.map(|ripple| ripple.amplitude),
        Some(PLAYER_RIPPLE_JUMP_AMPLITUDE)
    ); // 绘制浅滩的起跳必须立即得到与落水相同的完整九厘米大波。
    assert_eq!(
        water_surface.player_ripples.len(),
        ripple_count_before_takeoff + 1
    ); // 起跳大波必须进入统一八槽，并与旧入水圈同时传播。
    let ripple_count_before_landing = water_surface.player_ripples.len(); // 锁定起跳前仍在传播的旧波数量。
    assert!(
        update_player_ripples(
            &mut water_surface,
            Some(shallow_position + Vec3::Y * 0.08), // 脚底穿出静止水位三厘米，进入同一浅滩上空。
            frame_seconds,
        )
        .is_none()
    ); // 离水帧继续播放既有起跳大波，但不向统一池重复追加第二圈。
    let shallow_landing = update_player_ripples(
        &mut water_surface,
        Some(shallow_position), // 回到五厘米浅水时结算本周期唯一冲击。
        frame_seconds,
    );
    assert_eq!(
        shallow_landing.map(|ripple| ripple.amplitude),
        Some(PLAYER_RIPPLE_JUMP_AMPLITUDE)
    ); // 可见浅滩必须在真实落水边沿追加与深水相同的一圈强波。
    assert_eq!(
        water_surface.player_ripples.len(),
        ripple_count_before_landing + 1
    ); // 旧入水圈和新落水圈同时保留，不能重置波源池。
    let ripple_count_after_landing = water_surface.player_ripples.len(); // 锁定完整跳跃结算后的固定池数量。

    let _reset = update_player_ripples(&mut water_surface, None, frame_seconds); // 模拟离开当前接触并清除跳跃历史。
    let coplanar_position = Vec3::new(2.5, 0.0, 0.5); // 使用同一可见水平足迹，只把脚底放到与静止水位齐平。
    assert!(
        update_player_ripples(&mut water_surface, Some(coplanar_position), frame_seconds,)
            .is_none()
    ); // 齐平陆地不能因水平处于岸带而进入水接触。
    assert!(
        update_player_ripples_with_takeoff(
            &mut water_surface,
            Some(coplanar_position + Vec3::Y * 0.03),
            2, // 即使Tnua真正接受陆地起跳，水深门控也必须拒绝波源。
            frame_seconds,
        )
        .is_none()
    ); // 齐平陆地上的跳跃同样不能产生水波。
    assert_eq!(
        water_surface.player_ripples.len(),
        ripple_count_after_landing
    ); // 陆地两帧不得污染既有波源池。
}
