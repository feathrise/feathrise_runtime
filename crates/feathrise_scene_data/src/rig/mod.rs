//! GLB 约束的唯一计划、关节投影和求解器。编辑器后台与运行时只适配输入和提交。
mod chain;
mod contact;
mod dynamics;
mod graph;
mod limits;
mod solve;
mod source;
mod transform;
mod types;
#[cfg(test)]
mod tests;

pub use contact::{ContactSolution, solve_contact};
pub use graph::{
    Plan, channels, channels_with_colliders, dependencies, dependencies_with_colliders, driven,
    preserve_chains, validate, validate_with_colliders,
};
pub use limits::{AXES, JointLimit, KEY as LIMIT_KEY, RotationLimit};
pub use solve::{History, Pose};
pub use source::{JointProjection, RigLayout, RigSource};
pub use transform::{checked_trs, decompose, pose_chain};
pub use types::{BodyCollider, Clock, Drive, Phase, RigConstraint, RigDefinition, RigKind, Rule};
