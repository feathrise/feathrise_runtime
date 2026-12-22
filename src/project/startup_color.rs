//! 独立运行和保存后试玩的首屏。深度先完成时，前向着色仍在编译的物体会留下清屏色轮廓。
//! 保持真实主视图渲染，只跳过不完整帧的窗口输出。首屏完成后不再检查。
use super::startup::SavedGameStartup;
use bevy::{
    camera::CameraOutputMode,
    core_pipeline::{
        core_3d::{AlphaMask3d, Opaque3d},
        schedule::Core3d,
        upscaling::upscaling,
    },
    prelude::*,
    render::{
        Extract, ExtractSchedule, RenderApp,
        camera::ExtractedCamera,
        render_phase::{BinnedPhaseItem, BinnedRenderPhase, ViewBinnedRenderPhases},
        render_resource::PipelineCache,
        renderer::ViewQuery,
        sync_world::RenderEntity,
        view::ExtractedView,
    },
};
use feathrise_scene::{ScenePlacementRuntimePhase, ScenePlacementRuntimeStatus};
use feathrise_scene_core::{
    state::{LoadingProgress, ScenePhase},
    view::PrimarySceneView,
};

#[derive(Resource, Default)]
struct OpeningView {
    camera: Option<Entity>,
    revision: Option<u64>,
    submitted: bool,
    #[cfg(feature = "validation")]
    withheld: u32,
}

pub(super) fn install(app: &mut App) {
    let Some(render) = app.get_sub_app_mut(RenderApp) else {
        return;
    };
    render
        .init_resource::<OpeningView>()
        .add_systems(
            ExtractSchedule,
            select.run_if(resource_exists::<OpeningView>),
        )
        .add_systems(
            Core3d,
            present
                .before(upscaling)
                .run_if(resource_exists::<OpeningView>),
        );
}

fn select(
    mut opening: ResMut<OpeningView>,
    primary: Extract<
        Query<(&RenderEntity, &Camera, &bevy::camera::RenderTarget), With<PrimarySceneView>>,
    >,
    startup: Extract<Res<SavedGameStartup>>,
    phase: Extract<Res<State<ScenePhase>>>,
    loading: Extract<Option<Res<LoadingProgress>>>,
    placements: Extract<Option<Res<ScenePlacementRuntimeStatus>>>,
) {
    let camera = primary.single().ok().and_then(|(entity, camera, target)| {
        (camera.is_active && matches!(target, bevy::camera::RenderTarget::Window(_)))
            .then(|| entity.id())
    });
    // 加载相机和过渡画面不代表目标首屏。只在正式场景与本次摆放修订稳定后退出。
    let revision = placements
        .as_ref()
        .filter(|p| {
            *phase.get() == ScenePhase::Active
                && loading.is_none()
                && p.scene_id.as_ref() == Some(&startup.scene_id)
                && p.phase == ScenePlacementRuntimePhase::Ready
        })
        .map(|p| p.revision);
    opening.select(camera, revision);
}

impl OpeningView {
    fn select(&mut self, camera: Option<Entity>, revision: Option<u64>) {
        if (self.camera, self.revision) != (camera, revision) {
            self.camera = camera;
            self.revision = revision;
            self.submitted = false;
        }
    }

    /// 当前帧绘制可能才登记新的变体，下一次同一相机和摆放修订仍完整才撤销保护。
    fn finished(&mut self, ready: bool) -> bool {
        let previous = self.submitted;
        self.submitted = ready && self.revision.is_some() && self.camera.is_some();
        previous && self.submitted
    }
}

/// Bevy 在 PhaseSort 按键排序。两个颜色阶段都以 pipeline 为首个排序字段，
/// 因此只需在已排序的批次中二分查找待编译 ID，无需遍历场景或逐实体收集材质。
fn contains<P: BinnedPhaseItem>(
    phase: Option<&BinnedRenderPhase<P>>,
    id: usize,
    pipeline: impl Fn(&P::BatchSetKey) -> usize,
) -> bool {
    phase.is_some_and(|p| {
        p.multidrawable_meshes
            .binary_search_by_key(&id, |k, _| pipeline(k))
            .is_ok()
            || p.batchable_meshes
                .binary_search_by_key(&id, |(k, _), _| pipeline(k))
                .is_ok()
            || p.unbatchable_meshes
                .binary_search_by_key(&id, |(k, _), _| pipeline(k))
                .is_ok()
    })
}

fn present(
    mut commands: Commands,
    mut opening: ResMut<OpeningView>,
    view: ViewQuery<(&ExtractedView, &mut ExtractedCamera)>,
    opaque: Res<ViewBinnedRenderPhases<Opaque3d>>,
    mask: Res<ViewBinnedRenderPhases<AlphaMask3d>>,
    cache: Res<PipelineCache>,
) {
    if opening.camera != Some(view.entity()) || opening.revision.is_none() {
        return;
    }
    let (view, mut camera) = view.into_inner();
    let id = &view.retained_view_entity;
    // Core3d 在本轮管线队列处理后执行。其他相机和计算着色器不能阻断主窗口。
    let compiling = cache.waiting_pipelines().any(|pending| {
        contains(opaque.get(id), pending, |k| k.pipeline.id())
            || contains(mask.get(id), pending, |k| k.pipeline.id())
    });
    if compiling {
        // 只改本帧的提取副本。下次提取会恢复原有输出设置，场景更新和输入照常运行。
        camera.output_mode = CameraOutputMode::Skip;
        #[cfg(feature = "validation")]
        {
            opening.withheld += 1;
        }
    }
    // 材质重试队列还会保留未参与这个颜色阶段的实体，不能用它是否为空决定首屏。
    if opening.finished(!compiling) {
        #[cfg(feature = "validation")]
        if std::env::var_os("NEW_EDITOR_GAME_SMOKE_DIR").is_some() {
            eprintln!(
                "首屏主视图颜色管线就绪，跳过 {} 帧未完成的窗口输出",
                opening.withheld
            );
        }
        commands.remove_resource::<OpeningView>();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_color_requires_consecutive_submissions_for_the_same_scene_view() {
        let mut opening = OpeningView::default();
        let camera = Some(Entity::PLACEHOLDER);
        opening.select(camera, None);
        assert!(!opening.finished(true));
        opening.select(camera, Some(1));
        assert!(!opening.finished(true));
        assert!(!opening.finished(false));
        assert!(!opening.finished(true));
        opening.select(camera, Some(2));
        assert!(!opening.finished(true));
        opening.select(None, Some(2));
        assert!(!opening.finished(true));
        opening.select(camera, Some(2));
        assert!(!opening.finished(true));
        assert!(opening.finished(true));
    }
}
