//! Feathrise 公共 SDK：工程运行入口与公共运行装配。
//!
//! project 管理工程启动和运行协作，app 装配已有公共能力；具体能力由同仓子库提供。
//! 模块归并保持系统注册和功能开关，编辑器作者界面继续由编辑器拥有。

pub mod app;
pub mod project;
pub use project::editor_component::{EditorComponentAppExt, EditorAssetPath, EditorPlacementId};
pub use feathrise_scene::ScenePlacementInstance;
/// 工程通过已有角色控制器提交混合参数、读取实际权重，并指定通知系统的执行顺序。
pub use feathrise_scene::character_animation;
/// 工程只需依赖 SDK 即可读取角色关节、绑定服装和对齐武器。
pub use feathrise_scene::wearables;
pub use feathrise_scene_content::{humanoid, sockets, two_bone};
/// 工具可以直接操作作者几何与网格布局，无需注册场景插件。
pub use feathrise_scene_content::mesh;
/// 角色控制器的真实播放通知，工程可直接用 MessageReader 读取。
pub use feathrise_scene::character_animation::{AnimationEventMarker, AnimationEventNotification, AnimationEventPhase};
/// 实时玩法、作者时间轴和宣传片固定帧导出共享的场景演出契约。
pub use feathrise_cinematic as cinematic;
/// 工程变量与触发规则可以在没有任务系统或对白运行器的宿主中使用。
pub use feathrise_project_rules as project_rules;

#[cfg(feature = "default_font")]
pub use app::default_font::{DefaultFontPlugin, DEFAULT_FONT_BYTES, DEFAULT_FONT_LICENSE};

pub use app::{game_plugins, install_vulkan_surface_guard, prepare_vulkan_environment};
pub use project::{
    GameView, ProjectContext, ProjectRuntimePlugin, prepare_project, run, validate_saved_scene,
    validate_saved_scene_with_check, validate_saved_startup_with_check,
    AuthorRuntimePreview, AuthorRuntimePreviewClock, AuthorRuntimePreviewScene, AuthorRuntimePreviewStatus, AuthorRuntimePreviewEvidence,
    AuthorRuntimePreviewCapture, AUTHOR_RUNTIME_PREVIEW_LAYER,
};
