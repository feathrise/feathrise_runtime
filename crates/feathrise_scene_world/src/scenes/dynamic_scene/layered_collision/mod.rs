//! 玩家中心、固定分块、按区域共享的可配置多层碰撞；与显示LOD完全独立。
mod activity;
mod activity_components; // 活动门独占的约束快照。
mod build; // 需求锚点与串行测试对照。
mod build_parallel; // 完整批次内按变化块有界并行，保留串行对照及原子发布。
mod driver; // 玩家需求身份和单飞阶段推进。
mod lifecycle; // 首载、离场与失败保留旧版。
mod loading; // 局部源页加载及复用身份。
mod parallel; // 后台独立块worker调度及全员完成屏障。
mod publication; // 完整候选预检和物理步前原子采用。
mod resources; // 单飞任务与完整采用状态。
mod retirement; // 大型规划缓存与布局以固定槽后台释放，避免主帧析构峰值。
mod systems; // 版本身份、资产租约及原子采用。
pub(super) use activity::{freeze_terrain_activity, update_terrain_activity};
pub(super) use resources::LayeredCollisionRuntime; // 由场景插件初始化。
pub(super) use systems::{
    clear_layered_collision, drive_layered_collision, reap_layered_collision,
}; // 统一注册运行时生命周期。 // Update及物理步的双重安全门。

#[derive(bevy::prelude::SystemSet, Clone, Debug, PartialEq, Eq, Hash)] // 只提供诊断读取顺序，不暴露碰撞写权限。
pub struct LayeredCollisionDiagnosticsSystemSet; // 已采用集合及活动状态发布边界。

#[cfg(test)] // 后台布局与局部复用回归。
mod runtime_tests;
#[cfg(test)] // 纯几何与有限规模回归。
mod tests; // 由同域测试覆盖接缝、预算和层级数量。 // 使用生产构建路径验证完整候选。
