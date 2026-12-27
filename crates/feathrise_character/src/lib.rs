//! 编辑器与游戏共用的角色动画、重定向和穿戴能力。宿主可独立安装控制器或穿戴插件。

pub mod animation_retarget;
pub mod character_animation;
pub mod wearables;

// GLB 加载器与角色运行端必须识别同一组组件和事件类型，定义仍由共享内容库持有。
pub use feathrise_scene_content::{animation_events, humanoid, rig, sockets, stride, two_bone};
