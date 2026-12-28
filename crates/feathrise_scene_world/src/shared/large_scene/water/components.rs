//! 正式大场景动态水面的ECS组件。

use bevy::prelude::*; // Component和Vec2用于保存GPU水面的轻量玩家接触状态。

use crate::scenes::dynamic_scene::{ClipmapGroundSnapshot, ClipmapWaterSurface}; // Clipmap静水沿用相同固定八槽互动状态。

use super::footprint::WaterInteractionFootprint; // R8静水、斜河与禁用瀑布共用一个受检互动足迹枚举。
use super::types::PlayerWaterRipple; // 组件保存固定容量的统一玩家波源。

/// 只有需要CPU玩家互动与波纹历史的水面才带此标记。
///
/// 【功能设计】瀑布是纯视觉水面，动画时间直接读取
/// RenderWorld全局uniform；不把它们放进随内容规模增长的逐帧CPU材质更新查询。
#[derive(Component, Clone, Copy, Debug, Default)]
pub(crate) struct DynamicWaterCpuInteraction; // ECS筛选在查询入口排除纯视觉水面，而不是逐项进入循环后再判断。

/// 记录一次水中起跳从离地到重新落水或着底的完整周期。
#[derive(Clone, Copy, Default)] // 小型枚举随水面组件逐帧原地更新，不产生实体、资产或临时分配。
pub(super) enum WaterJumpCycle {
    #[default]
    Idle, // 当前没有等待结算的水中跳跃，普通入水和行走仍可生成各自波纹。
    Armed {
        left_surface: bool,     // 脚底是否已经穿出静止水位；再次入水时据此结算浅水落水波。
        was_falling_fast: bool, // 深水跳未穿出水面时，记录是否进入过明确下落段以识别着底。
    },
} // 结束水中跳跃周期状态定义。

/// 保存水面轮廓和玩家接触状态，逐顶点波形不再驻留或更新于CPU。
#[derive(Component)] // PostUpdate系统只查询已切换到GPU扩展材质的实际水面子实体。
pub(crate) struct DynamicWaterSurface {
    // 组件只保存玩家接触检测所需的静态轮廓与固定容量事件状态。
    pub(super) interaction_footprint: WaterInteractionFootprint, // 统一足迹返回水平静水或斜河实际表面，瀑布明确禁用。
    pub(super) rest_water_level: f32, // 保存静止水位，用玩家脚底深度判断是否正在接触这片无碰撞水域。
    pub(super) flow_direction: Vec2, // 湖面使用作者 XZ 流向，样条读取 UV1。
    pub(super) flow_speed: f32,      // 湖面基础流速与样条回退流速共同进入当前/历史GPU参数。
    pub(super) player_ripples: Vec<PlayerWaterRipple>, // 固定容量运行时池保存最近八个入水、走动、起跳或落水大波。
    pub(super) last_player_takeoff_sequence: Option<u64>, // 每张水面独立消费Tnua实际起跳序号，None表示玩家首次出现只建立基线。
    pub(super) previous_player_local_xz: Option<Vec2>, // 记录上一帧玩家局部位置，按真实移动距离发射新波圈。
    pub(super) previous_player_local_y: Option<f32>, // 记录上一帧脚底高度，只用于确认深水跳的下降与着底阶段。
    pub(super) distance_since_ripple: f32, // 累积上一次发波后的水中行走距离，避免依赖动画状态或按键。
    pub(super) player_was_in_water: bool,  // 记录接触状态边沿，使首次踏入水面只发射一圈入水波。
    pub(super) jump_cycle: WaterJumpCycle, // 起跳立即发强波并武装周期，落水或深水着底再追加同种强波。
} // 结束正式场景动态水面运行时数据定义。

impl DynamicWaterSurface {
    /// 洞内派生水面复用同源流向参数，但独立拥有固定八槽玩家接触历史。
    pub(crate) fn derived_for_surface(
        &self,
        surface: &ClipmapWaterSurface,
        ground: &ClipmapGroundSnapshot,
    ) -> Self {
        Self::from_clipmap(surface, ground, self.flow_direction, self.flow_speed)
    }
    /// Clipmap用世界坐标作为波源坐标；足迹同时冻结同代R8与已采用分页高度。
    pub(crate) fn from_clipmap(
        surface: &ClipmapWaterSurface,
        ground: &ClipmapGroundSnapshot,
        flow_direction: Vec2,
        flow_speed: f32,
    ) -> Self {
        Self {
            interaction_footprint: WaterInteractionFootprint::Clipmap {
                surface: surface.clone(),
                ground: ground.clone(),
            },
            rest_water_level: surface.water_level,
            flow_direction,
            flow_speed,
            player_ripples: Vec::with_capacity(super::constants::PLAYER_RIPPLE_CAPACITY),
            last_player_takeoff_sequence: None,
            previous_player_local_xz: None,
            previous_player_local_y: None,
            distance_since_ripple: 0.0,
            player_was_in_water: false,
            jump_cycle: WaterJumpCycle::Idle,
        }
    }

    /// 高度页或视图修订换代时只替换只读足迹绑定，既有水中接触和波源历史保持连续。
    pub(crate) fn sync_clipmap_footprint(
        &mut self,
        surface: &ClipmapWaterSurface,
        ground: &ClipmapGroundSnapshot,
    ) {
        self.rest_water_level = surface.water_level;
        self.interaction_footprint = WaterInteractionFootprint::Clipmap {
            surface: surface.clone(),
            ground: ground.clone(),
        };
    }
}

/// 仅参与水面渲染和雨水高度捕获的子块，不创建第二个CPU互动波源。
#[derive(Component)]
pub(crate) struct WaterRenderChunk;
