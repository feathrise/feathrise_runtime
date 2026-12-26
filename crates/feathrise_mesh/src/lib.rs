//! 输出 Bevy 显示网格，并为 SDK 调用方保留原几何和蒙皮接口。
//! 大网格由调用方在原有后台任务中生成。

mod builtin;

pub use builtin::{ATTRIBUTE_AUTHORING_WIRE, editable_cuboid_mesh, editable_mesh_mesh};
pub use feathrise_mesh_core::*;
