//! 作者会话内的地形预览开关。场景运行库按原有特性注册资源、同步材质并发布恢复进度。

use bevy::prelude::*;

/// F12 当前地形真实三角拓扑的进程内显示状态；切换场景恢复由编辑器会话负责。
#[derive(Resource, Default, Clone, Copy, Debug, PartialEq, Eq)] // 默认关闭使每次重启都从无网格开始。
pub struct TerrainGridPreview {
    pub visible: bool, // 关闭F12后继续用于玩法视角，菜单和加载页由会话强制清零。
} // 该资源不参与settings、场景清单或存档序列化。

/// 场景页地形着色选择只在本次运行生效，不写入settings.json或地形作者文件。
#[derive(Resource, Default)]
pub struct TerrainShadingPreview {
    pub flat: bool, // 关闭F12仍用于玩家视角；切换场景由当前场景的临时选择决定。
}

/// 编辑器与玩法视图共享显示意图；仅关闭开关时分帧恢复各源材质显示。
#[derive(Resource, Default)]
pub struct TerrainBackfacesPreview {
    pub enabled: bool,
    active_targets: usize,
}

impl TerrainBackfacesPreview {
    pub fn active_targets(&self) -> usize {
        self.active_targets
    }

    /// 只有运行库汇总各材质的覆盖数。稳定帧不写资源，避免把相同进度当成新显示请求。
    #[doc(hidden)]
    pub fn publish_active_targets(mut preview: ResMut<Self>, active: usize) {
        if preview.active_targets != active {
            preview.active_targets = active;
        }
    }

    pub fn is_restoring(&self) -> bool {
        !self.enabled && self.active_targets != 0
    }
}
