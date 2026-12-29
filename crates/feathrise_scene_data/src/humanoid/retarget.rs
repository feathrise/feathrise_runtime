//! 编辑器试播、适配粘贴、SDK 播放与 RPG 预检共用的骨架快照、映射、覆盖检查和采样。
pub mod contact;
#[cfg(test)]
mod contact_tests;
mod coverage;
mod mapping;
mod motion;
mod plan;
mod read;
mod snapshot;
mod step;
mod tracks;

pub use coverage::{ClipPlan, Property, Track, resolve_clip, validate_animation};
pub use mapping::{Coverage, JointPose, MappedJoint, Mapping, lateral, rotation_of};
pub use motion::{MotionAxes, RootChain};
pub use plan::{JointProfile, MAPPINGS_KEY, OPTIONAL, Pair, Plan, humanoid_key, humanoid_profile, mapped_parent};
pub use snapshot::{InvalidSkeleton, Joint, Skeleton, world_matrices_under};
pub(crate) use snapshot::SourceSkeleton;
pub use step::step_rotation_curve;
pub use tracks::{Interpolation, RotationKey, RotationTrack, hermite_weights, sample_rotation_segment};

#[cfg(test)]
mod step_tests;
#[cfg(test)]
mod tests;
