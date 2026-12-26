//! 控制器只通知动作时间边界；音效、特效和战斗逻辑由工程决定。

use super::{AnimationEventMarker, ClipRef, LayerKind};
use bevy::prelude::*;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnimationEventPhase {
    Point,
    Begin,
    End,
    /// 仍处于区间内时停播、丢失姿势贡献、换绑或被其他系统接管。
    Interrupted,
}

/// 在 PostUpdate 的 ControllerSet 后读取。反向穿过区间终点时也表示进入区间。
#[derive(Message, Clone, Debug)]
pub struct AnimationEventNotification {
    pub actor: Entity,
    pub player: Entity,
    pub layer: LayerKind,
    pub state: Arc<str>,
    pub clip: Arc<ClipRef>,
    pub window_id: Option<u64>,
    /// 作者数组下标，同名、同秒的通知也可以区分。
    pub marker_index: usize,
    pub marker: Arc<AnimationEventMarker>,
    pub phase: AnimationEventPhase,
    pub reverse: bool,
    /// 从零计数的播放轮次。一次跃过多个完整循环时，相同的中间轮次合并投递。
    pub cycle: u64,
    pub repetitions: u64,
}
