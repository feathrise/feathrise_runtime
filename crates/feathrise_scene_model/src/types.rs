//! 用正式运行阶段区分等待、准备、采用和失败。

/// 当前场景显式实例数据阶段。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScenePlacementRuntimePhase {
    /// 目录、清单或摆放文件仍在加载。
    #[default]
    Waiting,
    /// 场景依赖已加载，正在隐藏分帧生成候选实例树。
    Building,
    /// 完整文件已经校验并生成。
    Ready,
    /// 本次数据无效；继续保留上一份完整实例。
    Failed,
}

/// 动态场景植被运行阶段。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DynamicVegetationPhase {
    /// JSON、KTX2或场景资产仍在异步加载。
    #[default]
    Waiting,
    /// CPU在后台冻结当前Mesh密度与高度源。
    Building,
    /// 修订源与Blade窗口已经采用，Mesh按视野继续常驻完整空间块。
    Ready,
    /// 当前修订无效；首载保持空植被，热更保留上一完整修订。
    Failed,
}
