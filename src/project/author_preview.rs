//! 工程自有作者预览的通用合同；领域解析与真实技能/角色执行由工程插件拥有。
use bevy::prelude::*;
mod service;
#[cfg(feature = "validation")]
pub mod validation;
pub use feathrise_editor_protocol::author_preview as wire;
pub(super) use service::run;

/// 预览独占层，不与场景、玩家及作者手柄共享可见性。
pub const AUTHOR_RUNTIME_PREVIEW_LAYER: usize = 30;

/// 工程在 PostUpdate 完成骨骼挂点等最终姿势采样后，再让 SDK 冻结本帧证据。
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AuthorRuntimePreviewCapture;

#[derive(Resource, Clone, Debug)]
pub struct AuthorRuntimePreview {
    pub revision: u64,
    pub kind: String,
    pub payload: serde_json::Value,
}

/// 时间轴只控制已提交的预览，编辑游标不创建新草稿、不重置模型和相机。
/// 编辑器暂停或拖动时按 cursor 定位。连续播放时以最新位置校正，不能累计加载耗时。
#[derive(Resource, Clone, Debug)]
pub struct AuthorRuntimePreviewClock {
    pub revision: u64,
    pub kind: String,
    pub sequence: u64,
    pub cursor: f32,
    pub playing: bool,
}

impl AuthorRuntimePreviewClock {
    /// 同一草稿内只有连续向前的播放可沿用旧采样；暂停、恢复和回跳都从新位置开始。
    pub fn continuous(previous_cursor: f32, previous_playing: bool, cursor: f32, playing: bool) -> bool {
        previous_playing && playing && cursor >= previous_cursor
    }
}

/// 只有同一请求的完整根才可发布；SDK相机只读取此根，不解释游戏结构。
#[derive(Resource, Clone, Debug)]
pub struct AuthorRuntimePreviewScene {
    pub revision: u64,
    pub kind: String,
    pub root: Entity,
}

#[derive(Resource, Default, Clone, Debug)]
pub struct AuthorRuntimePreviewStatus {
    pub revision: u64,
    pub kind: String,
    pub ready: bool,
    pub error: Option<String>,
}

/// 当前修订的真实执行证据；只允许4KiB内的小对象，不承载场景或领域目录。
/// timeline_sequence 为 SDK 截图回执保留字段，领域同名值不会传给宿主。
#[derive(Resource, Default, Clone, Debug)]
pub struct AuthorRuntimePreviewEvidence {
    pub revision: u64,
    pub kind: String,
    pub data: serde_json::Value,
}
