//! 跨场景域共享子场景身份、发布状态和准备任务的数据契约。
pub mod collision;
mod components;
mod messages;
pub mod planning;
pub mod source_mesh_properties;
mod resources;
mod types;

pub use components::{SubsceneActive, SubsceneInstance};
pub use messages::ScenePlacementRebuildRequest;
pub use resources::{DynamicVegetationStatus, ScenePlacementRuntimeStatus, SubsceneRuntimeStatus};
pub use types::{DynamicVegetationPhase, ScenePlacementRuntimePhase};

pub mod pages;
pub mod volume;
pub mod layered;
pub mod vegetation;
pub mod water;
