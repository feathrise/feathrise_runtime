//! 控制器与独立武器入口共用一个 PostUpdate 姿势事务。无动画插件时也按相同阶段运行。
mod components;
mod binding;
pub(super) use binding::Bindings;
mod resources;
mod systems;
#[cfg(test)]
mod tests;

use super::ControllerSet;
use bevy::prelude::*;
pub use components::{PoseInput, PoseRig, PoseTarget};
pub use resources::{PoseWrites, WorkingPose};

#[derive(SystemSet, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum PoseStep { Restore, Ground, Primary, Grip, Secondary, Commit }

pub fn install_pose(app: &mut App) {
    if !app.is_plugin_added::<PosePlugin>() { app.add_plugins(PosePlugin); }
}

struct PosePlugin;

impl Plugin for PosePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<PoseWrites>()
            .configure_sets(PostUpdate, (
                PoseStep::Restore.before(ControllerSet).before(bevy::animation::animate_targets),
                PoseStep::Ground.after(bevy::animation::animate_targets),
                PoseStep::Primary,
                PoseStep::Grip,
                PoseStep::Secondary,
                PoseStep::Commit.before(TransformSystems::Propagate),
            ).chain())
            .add_systems(PostUpdate, (
                resources::restore.in_set(PoseStep::Restore),
                systems::primary.in_set(PoseStep::Primary),
                systems::secondary.in_set(PoseStep::Secondary),
                resources::commit.in_set(PoseStep::Commit),
            ));
    }
}
