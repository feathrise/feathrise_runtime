//! Clipmap 统一取得实际观察相机。局部空间的档位和覆盖范围由高度页计算入口决策。

use super::sparse_runtime::DynamicClipmapAuthoringView;
use bevy::{ecs::system::SystemParam, prelude::*};
#[cfg(test)]
use feathrise_scene_content::{CompiledDisplayLodPlan, SparseHeightSpec};
#[cfg(test)]
use feathrise_scene_core::residency::SceneSourceFrame;
#[cfg(test)]
pub(super) use feathrise_scene_model::pages::ViewLodKey;
#[cfg(test)]
pub(super) use feathrise_scene_terrain::pages::compile_view_plan;

#[derive(Clone, Copy)]
pub(super) struct ClipmapView {
    pub position: Vec3,
}

#[derive(SystemParam)]
pub(super) struct ClipmapViews<'w, 's> {
    cameras: Query<
        'w,
        's,
        (
            &'static Camera,
            &'static GlobalTransform,
            &'static Projection,
            Option<&'static DynamicClipmapAuthoringView>,
        ),
        With<Camera3d>,
    >,
}

impl ClipmapViews<'_, '_> {
    pub fn resolve(&self, gameplay: Option<Entity>) -> Option<ClipmapView> {
        // 编辑器与游戏都从实际相机矩阵计算；不把缩略图、小场景或每个对象中心当观察点。
        let selected = self
            .cameras
            .iter()
            .find(|(camera, _, _, editor)| camera.is_active && editor.is_some())
            .or_else(|| {
                self.cameras
                    .get(gameplay?)
                    .ok()
                    .filter(|(camera, _, _, _)| camera.is_active)
            })?;
        let (camera, transform, projection, _) = selected;
        let viewport = camera.physical_viewport_size()?.as_vec2();
        ClipmapView::new(transform, projection, viewport)
    }
}

impl ClipmapView {
    pub(super) fn new(
        transform: &GlobalTransform,
        projection: &Projection,
        viewport: Vec2,
    ) -> Option<Self> {
        let clip = projection.get_clip_from_view() * transform.affine().inverse();
        if !clip.is_finite()
            || !viewport.is_finite()
            || viewport.min_element() <= 0.0
            || !clip.inverse().is_finite()
        {
            return None;
        }
        Some(Self {
            position: transform.translation(),
        })
    }

    #[cfg(test)]
    pub(super) fn choice(
        &self,
        spec: &SparseHeightSpec,
        frame: SceneSourceFrame,
        height_bounds: [f32; 2],
        previous: Option<ViewLodKey>,
        authored: &CompiledDisplayLodPlan,
    ) -> Option<(Vec2, ViewLodKey)> {
        feathrise_scene_terrain::pages::view_choice(
            spec, frame.to_local(self.position), height_bounds, previous, authored,
        )
    }
}

#[cfg(test)]
#[path = "sparse_lod_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "sparse_lod_lifecycle_tests.rs"]
mod lifecycle_tests;

#[cfg(test)]
#[path = "sparse_lod_authored_tests.rs"]
mod authored_tests;
