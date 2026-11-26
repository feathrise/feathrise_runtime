//! 角色动画控制器。应用写入玩法信号，公共插件据此驱动角色的 Bevy 播放器。

mod definition;
mod evaluate;
mod playback;
mod prepare;
mod rig_player;
mod runtime;

pub use definition::{
    ClipRef, Condition, ConditionTest, ControllerDefinition, Layer, LayerKind, Mask, Parameter,
    State, Transition, Value,
};
pub use evaluate::{ControllerInputs, LayerStatus};
pub use rig_player::resolve_controller_player;
pub use runtime::{
    ActionStatus, ActionWindow, AnimationControllerPlugin, ControllerAction, ControllerAsset,
    ControllerBinding, ControllerSet, ControllerStatus,
};
