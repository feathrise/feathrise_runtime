use bevy::prelude::{Resource, Vec2, Vec4};
use bevy::render::extract_resource::ExtractResource;
use bevy::render::render_resource::ShaderType;

/// 顶点着色器每帧最多读取的局部草地交互源数量。
pub const GPU_GRASS_INTERACTION_SOURCE_CAPACITY: usize = 8; // 一个玩家当前压草源加七个短寿命足迹源，固定上限避免逐草或无限队列。

/// 单个世界空间草地交互源。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GpuBladeInteractionSource {
    pub position_xz: Vec2, // 世界X/Z中心决定哪些单根草进入局部弯曲范围。
    pub radius: f32,       // 米制影响半径，零或负值由上传接口过滤。
    pub strength: f32,     // 零至一弯曲强度，足迹可随寿命逐帧衰减。
}

impl GpuBladeInteractionSource {
    /// 构造一个会由全局uniform上传接口执行安全钳制的交互源。
    pub fn new(position_xz: Vec2, radius: f32, strength: f32) -> Self {
        Self {
            position_xz, // 保留调用方提供的世界X/Z位置，单根草根在GPU逐一计算距离。
            radius,      // 半径稍后统一钳制，便于场景层使用自然米制参数。
            strength,    // 强度稍后统一钳制，防止异常玩法值放大草叶位移。
        } // 完成轻量CPU交互源构造。
    }
}

/// 全部草窗共享的一份玩家踩踏和足迹 uniform。
///
/// 【功能设计】CPU 每帧只上传固定 144 字节；每根草对足迹的距离响应在顶点着色器完成，
/// 不创建逐草ECS实体、不保存逐草弯曲历史，也不随一千万候选规模增长CPU或上传成本。
#[derive(Resource, ExtractResource, Clone, Copy, Debug, PartialEq, ShaderType)]
#[extract_app(bevy::render::RenderApp)]
pub struct GpuBladeInteraction {
    pub(crate) interaction_bounds: Vec4, // xy为全部足迹包围圆中心，z为半径，w为有效源数量。
    pub(crate) sources: [Vec4; GPU_GRASS_INTERACTION_SOURCE_CAPACITY], // 每项xy为中心、z为半径、w为当前衰减强度。
}

impl Default for GpuBladeInteraction {
    fn default() -> Self {
        Self {
            interaction_bounds: Vec4::ZERO, // 没有玩家或不在草场景时让所有草株一次包围圆判断后快速跳过。
            sources: [Vec4::ZERO; GPU_GRASS_INTERACTION_SOURCE_CAPACITY], // 固定槽零初始化表示没有局部踩踏源。
        }
    }
}

impl GpuBladeInteraction {
    /// 清除全部局部踩踏源。
    pub fn clear_sources(&mut self) {
        self.interaction_bounds = Vec4::ZERO; // 零包围半径让绝大多数顶点在进入固定数组循环前返回。
        self.sources.fill(Vec4::ZERO); // 清除旧场景或旧玩家留下的足迹槽，避免重进场景后错误压草。
    }

    /// 用固定容量源替换本帧局部交互，超出八项的低优先级尾部源直接忽略。
    pub fn set_sources(&mut self, sources: &[GpuBladeInteractionSource]) {
        self.clear_sources(); // 每帧完整覆盖固定小数组，不让过期足迹残留在未写槽位。
        let mut bounds_min = Vec2::splat(f32::INFINITY); // 从首个合法源开始收集包含半径的世界最小角。
        let mut bounds_max = Vec2::splat(f32::NEG_INFINITY); // 同步收集全部合法源的世界最大角。
        let mut active_count = 0usize; // 只统计半径和强度均有效且真正写入GPU的源。
        for source in sources.iter().take(GPU_GRASS_INTERACTION_SOURCE_CAPACITY) {
            if !source.position_xz.x.is_finite() || !source.position_xz.y.is_finite() {
                continue; // 非有限世界中心会污染包围圆与全部命中草顶点，必须整项拒绝。
            } // 完成世界位置有限值校验。
            let safe_radius = if source.radius.is_finite() {
                source.radius.clamp(0.0, 8.0) // 单个角色交互半径限制在八码内，防止错误值拖累全景顶点。
            } else {
                0.0 // 非有限半径按无效源处理。
            }; // 完成半径有限值和范围钳制。
            let safe_strength = if source.strength.is_finite() {
                source.strength.clamp(0.0, 1.0) // 多源叠加强度由shader统一钳制，单源先保持标准范围。
            } else {
                0.0 // 非有限强度按无效源处理。
            }; // 完成强度有限值和范围钳制。
            if safe_radius <= 0.001 || safe_strength <= 0.001 {
                continue; // 已过期或无范围源不占有效槽，也不扩大局部循环包围圆。
            }
            self.sources[active_count] = Vec4::new(
                source.position_xz.x, // 当前源世界X中心。
                source.position_xz.y, // 当前源世界Z中心。
                safe_radius,          // shader使用平方距离与该米制半径比较。
                safe_strength,        // 当前足迹寿命已经折算成实际弯曲强度。
            ); // 完成一个连续有效槽写入。
            bounds_min = bounds_min.min(source.position_xz - Vec2::splat(safe_radius)); // 包含圆形源的最小外接矩形角。
            bounds_max = bounds_max.max(source.position_xz + Vec2::splat(safe_radius)); // 包含圆形源的最大外接矩形角。
            active_count += 1; // 仅在成功写槽后推进下一个固定位置。
        }
        if active_count == 0 {
            return; // 没有合法源时保持清零后的快速跳过状态。
        }
        let bounds_center = (bounds_min + bounds_max) * 0.5; // 用全部足迹外接矩形中心构造一次粗粒度GPU包围圆。
        let bounds_radius = (bounds_max - bounds_center).length(); // 半对角线覆盖所有源圆，宁可保守进入局部循环也不漏压草。
        self.interaction_bounds = Vec4::new(
            bounds_center.x,          // 包围圆世界X中心。
            bounds_center.y,          // 包围圆世界Z中心。
            bounds_radius.max(0.001), // 保持非零包围半径供shader平方比较。
            active_count as f32,      // WGSL转换为整数后只循环有效连续槽。
        ); // 完成本帧全部局部交互源的粗剔除信息。
    }

    /// 返回当前真正上传给GPU的有效玩家与足迹源数量。
    pub fn active_source_count(&self) -> usize {
        self.interaction_bounds.w.round() as usize // 数量由CPU以精确小整数写入f32，可无损还原零至八。
    }
}
