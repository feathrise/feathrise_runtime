//! 从目录的有效修订捕获来源，后台展开并在同一日程发布完整子场景树。

mod resources;
mod systems;
#[cfg(test)]
mod tests;

use crate::{
    SceneInstanceAuthorPreview, SceneInstanceGraph, SceneInstanceGraphPhase, SceneInstanceGraphPublishSet,
    SceneInstancePlacement, SceneInstanceRootRequest, SceneInstanceSource, expand_scene_instances,
};
#[cfg(test)]
use crate::{
    ExpandedSceneInstance, MAX_SCENE_INSTANCE_DEPTH, SceneInstanceId, SceneInstanceTransform,
    validate_saved_scene_instances, validate_scene_instances,
};

pub(crate) fn install(app: &mut bevy::prelude::App) {
    use bevy::prelude::*;
    app.init_resource::<SceneInstanceRootRequest>()
        .init_resource::<SceneInstanceAuthorPreview>()
        .init_resource::<SceneInstanceGraph>()
        .init_resource::<resources::SceneInstanceGraphWork>()
        .add_systems(Update, systems::drive_instance_graph.in_set(SceneInstanceGraphPublishSet).after(crate::systems::apply_scene_catalog));
}
