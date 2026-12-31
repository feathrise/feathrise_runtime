//! 工程共享运行入口；复用场景与渲染及工程数据，可显式接入编辑器常驻视口，不包含作者界面。

mod app;
pub mod author_preview;
pub mod author_visuals;
mod assets;
mod config;
mod context;
pub mod editor_component;
#[cfg(feature = "asset_pak")]
mod delivery;
pub mod embedded;
// 运行验收需显式编译开启，普通工程不带截图/作者探测实现。
#[cfg(feature = "validation")]
mod smoke;
#[cfg(feature = "validation")]
mod validation_readiness;
#[cfg(feature = "validation")]
pub use validation_readiness::{ReadinessPlugin, poll_camera_readiness};
#[cfg(feature = "validation")]
mod validation_height_source;
#[cfg(feature = "validation")]
pub use validation_height_source::validation_height_fingerprint;
#[cfg(feature = "validation")]
mod validation_placement;
#[cfg(feature = "validation")]
pub use validation_placement::validation_placement_rgb;
mod startup;
mod startup_color;

pub use app::{ProjectRuntimePlugin, prepare_project, run};
pub use context::ProjectContext;
pub use author_preview::{AuthorRuntimePreview, AuthorRuntimePreviewClock, AuthorRuntimePreviewScene, AuthorRuntimePreviewEvidence,
    AuthorRuntimePreviewStatus, AuthorRuntimePreviewCapture, AUTHOR_RUNTIME_PREVIEW_LAYER};
pub use feathrise_scene_core::view::PrimarySceneView;
pub use feathrise_scene::SceneRuntimeObserver;

/// 工程视图以场景原点为初始参考点；观察角度由工程设置决定，不代表角色最终贴地高度。
#[derive(bevy::prelude::Resource)]
pub struct ProjectViewOrigin(pub bevy::prelude::Vec3);
/// 工程的初始观察角度；两者均为3D，后续导航由工程自己的相机控制器决定。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GameView {
    #[default]
    ThirdPerson,
    FixedTopDown,
}
impl GameView {
    pub fn label(self) -> &'static str {
        match self {
            Self::ThirdPerson => "斜向视角 3D",
            Self::FixedTopDown => "俯视视角 3D",
        }
    }
    pub fn load(project: &ProjectContext) -> Result<Self, String> {
        let value = ProjectContext::read_descriptor(&project.root)?.ok_or("工程根缺少工程清单")?;
        value
            .get("game_view")
            .map(|v| serde_json::from_value(v.clone()).map_err(|e| format!("工程视角无效：{e}")))
            .unwrap_or(Ok(Self::default()))
    }
}
pub use startup::{
    validate_saved_scene, validate_saved_scene_with_check, validate_saved_startup_with_check,
};
pub(crate) use context::checked_existing;
pub(crate) fn has_saved_scene(world: &bevy::prelude::World) -> bool {
    world.contains_resource::<startup::SavedGameStartup>()
}
