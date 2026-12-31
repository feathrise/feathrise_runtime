//! 场景与渲染的公共装配；相机控制、角色、战斗和具体内容由应用另行安装。

mod billboard_camera;
pub mod cinematics;
mod grounding;
mod interaction;
mod project_locations;
#[cfg(feature = "test_panel")]
mod wireframe_view_specialization;

use crate::app::scene_loading::SceneLoadingPlugin;
use bevy::prelude::*;
use feathrise_atmosphere::{WeatherPlugin, WorldTimePlugin};
use feathrise_grounding::GroundingPlugin;
use feathrise_scene::GameScenePlugin;
use feathrise_settings::GraphicsSettingsPlugin;

pub use feathrise_settings::{StartupDisplayPreferences, StartupWindowPolicy};
pub use feathrise_scene_core::state::{EditorStartup, ScenePhase};
pub use interaction::WorldInteractionPlugin;

/// 显式场景装配不创建玩家或原游戏内容；场景拥有视图生命周期，应用自行提供控制。
pub struct SceneRuntimePlugin;
impl Plugin for SceneRuntimePlugin {
    fn build(&self, app: &mut App) {
        #[cfg(feature = "default_font")]
        if !app.is_plugin_added::<crate::app::default_font::DefaultFontPlugin>() {
            app.add_plugins(crate::app::default_font::DefaultFontPlugin);
        }
        #[cfg(any(feature = "dlss_frame_generation", feature = "fsr3_frame_generation"))]
        let startup_frame_generation_mode = app.world()
            .get_resource::<StartupDisplayPreferences>()
            .map(|preferences| preferences.frame_generation_mode)
            .unwrap_or_default();

        #[cfg(feature = "fsr3_upscaling")]
        app.add_plugins(feathrise_fsr3::Fsr3Plugin);
        #[cfg(feature = "test_panel")]
        app.add_plugins((
            bevy::pbr::wireframe::WireframePlugin::default(),
            wireframe_view_specialization::WireframeViewSpecializationPlugin,
        ));
        if !app.world().contains_resource::<State<ScenePhase>>() {
            app.init_state::<ScenePhase>();
        }
        app.insert_resource(ClearColor(Color::srgb(0.5, 0.7, 1.0)));
        // 宿主可自行安装共享画质插件，场景装配沿用既有窗口和相机设置系统。
        if !app.is_plugin_added::<GraphicsSettingsPlugin>() {
            app.add_plugins(GraphicsSettingsPlugin);
        }
        app.add_plugins((cinematics::CinematicPresentationPlugin, crate::app::cinematic_runtime::CinematicRuntimePlugin));
        // 工程插件可以先安装通用世界文字；公共装配仍复用同一个烘焙池和材质注册。
        if !app.is_plugin_added::<feathrise_billboard_text::BillboardTextPlugin>() {
            app.add_plugins(feathrise_billboard_text::BillboardTextPlugin);
        }
        app.add_systems(Update, billboard_camera::attach)
            .add_systems(
                RunFixedMainLoop,
                project_locations::sync_scene_scope.in_set(RunFixedMainLoopSystems::BeforeFixedMainLoop),
            )
            .add_systems(PostUpdate, project_locations::observe
                .after(bevy::transform::TransformSystems::Propagate)
                .run_if(project_locations::configured)
                .run_if(feathrise_scene_core::state::in_active_scene())
                .run_if(feathrise_scene_core::state::scene_startup_ready))
            .add_plugins((WorldTimePlugin, WeatherPlugin, GroundingPlugin));
        grounding::install(app);
        // 自行组装的宿主可以先接入加载执行器或场景库。每个 App 只保留一套切场和驻留系统。
        if !app.is_plugin_added::<SceneLoadingPlugin>() {
            app.add_plugins(SceneLoadingPlugin);
        }
        if !app.is_plugin_added::<GameScenePlugin>() {
            app.add_plugins(GameScenePlugin);
        }
        app.add_plugins((feathrise_portal::PortalPlugin, WorldInteractionPlugin));
        #[cfg(any(feature = "test_panel", feature = "raytracing", feature = "rtx_rendering"))]
        app.add_plugins(feathrise_raytracing::RaytracingPlugin);
        #[cfg(feature = "dlss_frame_generation")]
        if startup_frame_generation_mode == feathrise_settings::FrameGenerationMode::Dlss2x {
            app.add_plugins(feathrise_frame_generation::FrameGenerationPlugin);
        }
        #[cfg(feature = "fsr3_frame_generation")]
        if startup_frame_generation_mode == feathrise_settings::FrameGenerationMode::Fsr3_2x {
            app.add_plugins(feathrise_fsr3_frame_generation::Fsr3FrameGenerationPlugin);
        }
    }
}
