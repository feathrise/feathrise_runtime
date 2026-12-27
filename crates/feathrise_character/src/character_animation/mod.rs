//! 角色动画控制器。应用写入玩法信号，公共插件据此驱动角色的 Bevy 播放器。

mod blend_graph;
mod definition;
mod evaluate;
mod messages;
mod playback;
mod prepare;
mod pose;
pub use pose::{PoseInput, PoseRig, PoseStep, PoseTarget, PoseWrites, WorkingPose, install_pose};
mod rig_player;
mod runtime;

pub use blend_graph::{BlendBinding, BlendGraph, BlendLink, BlendNode, BlendOp, BlendPort};
pub use definition::{
    BlendSpace, BlendSpace1D, DirectionAxis, FootMarkers, FootSync,
    ClipRef, Condition, ConditionTest, ControllerDefinition, Layer, LayerKind, Mask, Parameter,
    State, StateGroup, GroupMember, GroupMask, GroupBlend, Transition, Value,
};
pub use evaluate::{ActionStateWindow, ControllerInputs, LayerStatus};
pub use feathrise_scene_content::animation_events::{AnimationEventMarker, AnimationEventTracks};
pub use messages::{AnimationEventNotification, AnimationEventPhase};
pub use prepare::events::Track as AnimationEventTrack;
pub use runtime::notifications::{Cursor as AnimationEventCursor, Source as AnimationEventSource};
pub use prepare::rig::{ControllerNodeView, ControllerRigNode, Rig as ControllerRig, assign_humanoid_masks};
pub use prepare::stride::{resolve_humanoid_leg_entities, resolve_humanoid_legs};
pub use rig_player::resolve_controller_player;
pub use runtime::{
    ActionStatus, ActionWindow, AnimationControllerPlugin, ControllerAction, ControllerAsset,
    BlendSampleStatus, ControllerBinding, ControllerSamplingSet, ControllerSet, ControllerStatus, MemberStatus,
    OverlayStatus, controller_playback_stopped, start_controller_playback, stop_controller_playback,
};
