//! 工程场景与渲染装配；工程插件负责玩法，不隐式创建原RPG玩家。

use crate::project::{ProjectContext, assets, config, startup};
use crate::project::config::Launch;
#[cfg(feature = "validation")]
use crate::project::smoke;
use avian3d::{
    PhysicsPlugins,
    prelude::{ColliderCachePlugin, PhysicsSchedulePlugin},
};
use bevy::{
    asset::{AssetPlugin, AssetServer},
    prelude::*,
    window::{CursorGrabMode, CursorOptions, PrimaryWindow},
};
use crate::app::game_plugins::SceneRuntimePlugin;
use feathrise_settings::{HostManagedPresentMode, StartupDisplayPreferences, StartupWindowPolicy};
use feathrise_scene_core::state::{ScenePhase, PendingSceneTransition};
use bevy_framepace::FramepacePlugin;
use bevy_hanabi::HanabiPlugin;

/// 在宿主的 App 中准备独立工程。请在安装 AssetPlugin 之前调用，
/// 将返回值交给 `DefaultPlugins.set(...)`，再添加 [`ProjectRuntimePlugin`]。
/// 文件校验在启动阶段完成，工程路径和资产源绑定到本 App。
pub fn prepare_project(app: &mut App, project: &ProjectContext) -> Result<AssetPlugin, String> {
    let startup = startup::load_optional(project, false)?;
    let assets = prepare_project_app(app, project, startup)?;
    // 宿主选择的呈现模式归自己的窗口配置和系统管理。
    app.insert_resource(HostManagedPresentMode);
    Ok(assets)
}

/// 在已经装配 Bevy 基础插件的 App 上安装工程的场景生命周期和资产系统。
/// 宿主应先调用 [`prepare_project`]，并在自己的入口决定何时运行 App。
pub struct ProjectRuntimePlugin;

impl Plugin for ProjectRuntimePlugin {
    fn build(&self, app: &mut App) {
        assert!(
            app.world().contains_resource::<ProjectContext>()
                && app.world().contains_resource::<AssetServer>(),
            "请先准备 Feathrise 工程并安装返回的 AssetPlugin",
        );
        install_physics_and_effects(app);
        // 复用公共场景加载执行器，工程资产由独立的准备系统提供。
        install_scene_runtime(app);
        if !app.is_plugin_added::<crate::app::scene_loading::ProjectSceneAssetsPlugin>() {
            app.add_plugins(crate::app::scene_loading::ProjectSceneAssetsPlugin);
        }
        if app.world().contains_resource::<startup::SavedGameStartup>() {
            super::startup_color::install(app);
            app.add_systems(Startup, enter_saved_scene);
        }
    }
}

/// 工程显式提供自己的身份与插件，并以自身目录作为路径解析根。
pub fn run(project: ProjectContext, project_plugin: impl Plugin) -> Result<(), String> {
    let launch = Launch::parse(
        &project.id,
        &std::env::args().collect::<Vec<_>>(),
        std::env::var_os("EDITOR_SAVED_PLAY").is_some_and(|value| value == "1"),
    )?;
    // 既有设置使用相对路径；在任务池/窗口创建前绑定本工程，之后终生不换根。
    std::env::set_current_dir(&project.root)
        .map_err(|error| format!("工程目录不可用：{error}"))?;
    let (saved_play, embedded, preview) = match launch {
        Launch::Standalone => (false, None, None),
        Launch::SavedPlay => (true, None, None),
        Launch::Embedded(config) => (false, Some(config), None),
        Launch::AuthorPreview { session, read, write } => (false, None, Some((session, read, write))),
    };
    let is_embedded = embedded.is_some();
    // 常驻视口只采用宿主完整快照，作者离屏服务由领域插件提供预览根。
    let startup = if is_embedded || preview.is_some() { None } else { startup::load_optional(&project, saved_play)? };
    crate::app::prepare_vulkan_environment();
    let mut app = App::new();
    #[cfg(feature = "function_hotpatch")]
    app.init_resource::<bevy::ecs::HotPatchChanges>().add_message::<bevy::ecs::HotPatched>();
    if let Some(config) = embedded {
        // 默认资产源在准备时捕获本次会话的草稿覆盖表，必须先绑定常驻会话。
        crate::project::embedded::prepare(&mut app, config, &project)?;
    }
    // 工程拥有自己的设置策略；公共启动不读取原游戏的 settings.json 聚合文件。
    let display = StartupDisplayPreferences::default();
    let policy = StartupWindowPolicy {
        // 嵌入只是作者临时租用窗口，不能压掉工程PostStartup表达的玩家全屏偏好。
        // SDK窗口租约会先保存工程请求，再在编辑态临时窗口化；预览归还同一原生窗口。
        force_windowed: saved_play || preview.is_some(),
    };
    app.insert_resource(display).insert_resource(policy);
    let assets = prepare_project_app(&mut app, &project, startup)?;
    let plugins = config::default_plugins(policy, display, assets, is_embedded);
    if let Some((session, read, write)) = preview {
        return super::author_preview::run(app, plugins, project_plugin, project.id, session, read, write);
    }
    app.add_plugins(plugins);
    // 保留便捷入口的装配顺序，工程插件可在 build 中使用既有的物理和粒子资源。
    install_physics_and_effects(&mut app);
    app.add_plugins(FramepacePlugin)
        // 项目自有资源先于公共插件登记；玩法由调用方提供，SDK不补原游戏默认玩家。
        .add_plugins(project_plugin)
        .add_plugins(ProjectRuntimePlugin);
    crate::app::install_vulkan_surface_guard(&mut app);
    crate::project::embedded::install(&mut app);
    #[cfg(feature = "validation")]
    if !is_embedded { smoke::install(&mut app, &project, saved_play)?; }
    if saved_play {
        app.add_systems(Update, exit_saved_play);
    }
    println!(
        "NEW_EDITOR_SAVED_GAME_START {}",
        serde_json::json!({
            "root":project.root, "project_id":project.id, "saved_play":saved_play,
            "scene_id":app.world().get_resource::<startup::SavedGameStartup>().map(|startup| startup.scene_id.0.clone()),
            "runtime":"production-SceneRuntimePlugin",
        })
    );
    match app.run() {
        AppExit::Success => Ok(()),
        exit => Err(format!("工程实例退出失败：{exit:?}")),
    }
}

fn prepare_project_app(
    app: &mut App,
    project: &ProjectContext,
    startup: Option<startup::SavedGameStartup>,
) -> Result<AssetPlugin, String> {
    if app.world().contains_resource::<AssetServer>() {
        return Err("请在 AssetPlugin 初始化前准备工程资产源".into());
    }
    if app.world().contains_resource::<ProjectContext>() {
        return Err("当前 App 已绑定 Feathrise 工程".into());
    }
    let first = project.asset_roots.first().ok_or("工程未登记默认资产根")?;
    let runtime_root = feathrise_scene_content::RuntimeAssetRoot::new(first)?;
    let assets = assets::install(app, project)?;
    app.insert_resource(runtime_root)
        .insert_resource(project.clone())
        .init_resource::<StartupDisplayPreferences>()
        .init_resource::<StartupWindowPolicy>()
        .insert_resource(crate::project::ProjectViewOrigin(Vec3::ZERO)); // 工程视口从场景原点观察。
    if let Some(startup) = startup {
        app.insert_resource(startup);
    } else {
        // 空工程不采用其它工程的默认场景或菜单。
        app.insert_resource(feathrise_scene_core::state::EditorStartup);
    }
    #[cfg(feature = "rtx_rendering")]
    if !app.world().contains_resource::<bevy::anti_alias::dlss::DlssProjectId>() {
        app.insert_resource(bevy::anti_alias::dlss::DlssProjectId(
            bevy::asset::uuid::uuid!("14b34155-a529-4df8-8d57-b4a76b98807d"),
        ));
    }
    // 帧生成启动插件须先于 RenderPlugin，宿主可在准备工程前设置显示偏好。
    #[cfg(all(
        target_os = "windows",
        any(feature = "dlss_frame_generation", feature = "fsr3_frame_generation")
    ))]
    let mode = app.world().resource::<StartupDisplayPreferences>().frame_generation_mode;
    #[cfg(all(feature = "dlss_frame_generation", target_os = "windows"))]
    if mode == feathrise_settings::FrameGenerationMode::Dlss2x {
        app.add_plugins(feathrise_frame_generation::StreamlineBootstrapPlugin);
    }
    #[cfg(all(feature = "fsr3_frame_generation", target_os = "windows"))]
    if mode == feathrise_settings::FrameGenerationMode::Fsr3_2x {
        app.add_plugins(feathrise_fsr3_frame_generation::Fsr3FrameGenerationBootstrapPlugin);
    }
    Ok(assets)
}

pub(super) fn install_physics_and_effects(app: &mut App) {
    // 自定义物理步进与粒子插件由宿主先安装，SDK 复用它们的资源。
    if !app.is_plugin_added::<PhysicsSchedulePlugin>() {
        app.add_plugins(PhysicsPlugins::default().build().disable::<ColliderCachePlugin>());
    }
    if !app.is_plugin_added::<HanabiPlugin>() {
        app.add_plugins(HanabiPlugin);
    }
}

pub(super) fn install_scene_runtime(app: &mut App) {
    if !app.is_plugin_added::<SceneRuntimePlugin>() {
        app.add_plugins(SceneRuntimePlugin);
    }
}

fn enter_saved_scene(world: &mut World) {
    let startup = world.resource::<startup::SavedGameStartup>();
    let (id, name) = (startup.scene_id.clone(), startup.name.clone());
    enter_project_scene(world, id, name);
}

/// 已保存场景与常驻视口的跨场景快照共用新世界事务。同场景草稿更新不重新进入加载。
pub(super) fn enter_project_scene(world: &mut World, id: feathrise_scene_content::SceneId, name: String) {
    world.resource_mut::<feathrise_scene_content::ActiveDynamicScene>().select(id.clone());
    let mut destination = world.resource_mut::<feathrise_portal::PortalDestination>();
    destination.dynamic_scene_id = Some(id.0);
    destination.spawn_pos = Some(Vec3::ZERO); // 玩家随后由统一地面射线求实际站立高度。
    world.insert_resource(PendingSceneTransition::named(ScenePhase::Active, name).with_fresh_world());
    world.resource_mut::<NextState<ScenePhase>>().set(ScenePhase::Loading);
}

fn exit_saved_play(
    keys: Res<ButtonInput<KeyCode>>,
    mut cursors: Query<&mut CursorOptions, With<PrimaryWindow>>,
    mut exit: MessageWriter<AppExit>,
) {
    if !keys.just_pressed(KeyCode::F12) {
        return;
    }
    for mut cursor in &mut cursors {
        release_cursor(&mut cursor);
    }
    exit.write(AppExit::Success);
}

pub(super) fn release_cursor(cursor: &mut CursorOptions) {
    cursor.grab_mode = CursorGrabMode::None;
    cursor.visible = true;
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::{
        asset::io::AssetSourceBuilders,
        render::{RenderPlugin, pipelined_rendering::PipelinedRenderingPlugin, settings::WgpuSettings},
        winit::WinitPlugin,
    };
    use feathrise_settings::GraphicsSettingsPlugin;

    #[test]
    fn switching_projects_keeps_the_saved_startup_and_preview_roots_in_their_own_worlds() {
        use feathrise_scene_content::{ActiveDynamicScene, RuntimeAssetRoot};
        let first = startup::tests::Fixture::new();
        let mut second = startup::tests::Fixture::new();
        second.0.id = "second".into();
        let mut game = App::new();
        prepare_project(&mut game, &first.0).unwrap();
        assert!(prepare_project(&mut game, &second.0).is_err());
        game.init_resource::<ActiveDynamicScene>()
            .init_resource::<feathrise_portal::PortalDestination>()
            .init_resource::<NextState<ScenePhase>>()
            .add_systems(Startup, enter_saved_scene);
        game.update();
        let mut preview = App::new();
        prepare_project_app(&mut preview, &second.0, None).unwrap();

        for (app, project) in [(&game, &first.0), (&preview, &second.0)] {
            assert_eq!(app.world().resource::<ProjectContext>().id, project.id);
            assert_eq!(app.world().resource::<RuntimeAssetRoot>().asset_root(), project.asset_root());
        }
        let world = game.world();
        assert_eq!(world.resource::<ActiveDynamicScene>().scene_id.as_ref().unwrap().as_str(), "SELECTED");
        let destination = world.resource::<feathrise_portal::PortalDestination>();
        assert_eq!(destination.dynamic_scene_id.as_deref(), Some("SELECTED"));
        assert_eq!(destination.spawn_pos, Some(Vec3::ZERO));
        let transition = world.resource::<PendingSceneTransition>();
        assert!(transition.fresh_world);
        assert_eq!(transition.display_name(), "已保存图");
        assert!(matches!(world.resource::<NextState<ScenePhase>>(), NextState::Pending(ScenePhase::Loading)));
        assert!(preview.world().contains_resource::<feathrise_scene_core::state::EditorStartup>());
        assert!(!preview.world().contains_resource::<startup::SavedGameStartup>());
        assert!(!preview.world().contains_resource::<HostManagedPresentMode>());
    }

    #[test]
    fn saved_play_exits_on_f12_and_releases_only_the_primary_cursor() {
        let mut app = App::new();
        app.init_resource::<ButtonInput<KeyCode>>().add_systems(Update, exit_saved_play);
        let locked = || CursorOptions { grab_mode: CursorGrabMode::Locked, visible: false, ..default() };
        let primary = app.world_mut().spawn((PrimaryWindow, locked())).id();
        let other = app.world_mut().spawn(locked()).id();
        app.update();
        assert!(app.should_exit().is_none());
        app.world_mut().resource_mut::<ButtonInput<KeyCode>>().press(KeyCode::F12);
        app.update();
        assert_eq!(app.should_exit(), Some(AppExit::Success));
        let cursor = app.world().get::<CursorOptions>(primary).unwrap();
        assert!(cursor.visible && cursor.grab_mode == CursorGrabMode::None);
        assert_eq!(app.world().get::<CursorOptions>(other).unwrap().grab_mode, CursorGrabMode::Locked);
    }

    #[test]
    fn prepare_project_binds_assets_without_taking_over_the_host_app() {
        check_host_app(false);
    }

    #[test]
    fn project_reuses_the_hosts_scene_lifecycle() {
        check_host_app(true);
    }

    // 两种入口都保留真实的窗口配置和资产插件，只禁用原生窗口、设备与全局日志。
    fn add_headless_plugins(app: &mut App, plugins: bevy::app::PluginGroupBuilder) {
        app.add_plugins(
            plugins
                .set(RenderPlugin {
                    render_creation: WgpuSettings { backends: None, ..default() }.into(),
                    ..default()
                })
                .disable::<WinitPlugin>()
                .disable::<PipelinedRenderingPlugin>()
                .disable::<bevy::audio::AudioPlugin>()
                .disable::<bevy::log::LogPlugin>(),
        );
    }

    #[test]
    fn embedded_and_standalone_windows_keep_their_own_project_and_close_policy() {
        use bevy::window::WindowMode;
        let examples = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples");
        let packages = ["minimal_project", "minimal_project_plugin"];
        // 发布包不含工作区示例。源码版只要存在其中一个，就必须能按各自包名装入两份清单。
        if packages.iter().all(|name| !examples.join(name).try_exists().unwrap()) {
            return;
        }
        let [first, second] = packages.map(|name| {
            crate::ProjectContext::load(&examples.join(name), name).unwrap()
        });
        assert_ne!(first.id, second.id);
        for (project, embedded) in [(&first, true), (&second, false)] {
            let mut app = App::new();
            let display = StartupDisplayPreferences { fullscreen: true, ..default() };
            app.insert_resource(display);
            let assets = prepare_project_app(&mut app, project, None).unwrap();
            // 嵌入准备后，宿主入口即使在安装 AssetPlugin 前重试也不能改绑或接管窗口。
            if embedded {
                assert!(crate::prepare_project(&mut app, &second).is_err());
                assert!(!app.world().contains_resource::<HostManagedPresentMode>());
            }
            let plugins = config::default_plugins(default(), display, assets, embedded);
            add_headless_plugins(&mut app, plugins);
            assert_eq!(app.world().resource::<crate::ProjectContext>(), project);
            assert_eq!(crate::GameView::load(project).unwrap(), crate::project::GameView::ThirdPerson);
            let asset = app.get_added_plugins::<AssetPlugin>()[0];
            assert_eq!(std::path::Path::new(&asset.file_path), project.asset_root());
            let windows = app.get_added_plugins::<WindowPlugin>();
            assert_eq!(windows.len(), 1);
            assert_eq!(windows[0].close_when_requested, !embedded);
            let primary = windows[0].primary_window.as_ref().unwrap();
            assert_eq!(primary.visible, !embedded);
            // 嵌入时只租用窗口，工程请求的玩家全屏模式仍须保留。
            assert!(matches!(primary.mode, WindowMode::BorderlessFullscreen(_)));
        }
    }

    fn check_host_app(host_scene: bool) {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("examples/support")
            .canonicalize()
            .unwrap();
        let project = ProjectContext {
            asset_roots: vec![root.join("assets")],
            root,
            id: "hosted-project-test".into(),
            name: "宿主入口测试".into(),
        };
        let cwd = std::env::current_dir().unwrap();
        let mut app = App::new();
        let world_id = app.world().id();
        let preferences = StartupDisplayPreferences {
            vsync: true,
            ..default()
        };
        app.insert_resource(preferences);

        // 命名根必须是工程内目录。校验失败后，已经验证的默认源也不能登记。
        for invalid_root in [
            project.asset_root().join("scenes/catalog.scene_catalog.json"),
            project.root.parent().unwrap().to_path_buf(),
        ] {
            let mut invalid = project.clone();
            invalid.asset_roots.push(invalid_root);
            assert!(prepare_project(&mut app, &invalid).is_err());
            assert!(!app.world().contains_resource::<AssetSourceBuilders>());
            assert!(!app.world().contains_resource::<ProjectContext>());
        }

        let assets = prepare_project(&mut app, &project).unwrap();
        assert_eq!(app.world().id(), world_id);
        assert_eq!(std::env::current_dir().unwrap(), cwd);
        assert_eq!(
            *app.world().resource::<StartupDisplayPreferences>(),
            preferences,
        );
        assert_eq!(app.world().resource::<ProjectContext>().id, project.id);
        assert!(app.world().contains_resource::<HostManagedPresentMode>());
        assert!(!app.world().contains_resource::<AssetServer>());
        assert!(prepare_project(&mut app, &project).is_err());
        add_headless_plugins(&mut app, DefaultPlugins.set(assets));
        assert!(app.world().contains_resource::<AssetServer>());
        assert!(matches!(
            prepare_project(&mut app, &project),
            Err(error) if error.contains("AssetPlugin")
        ));

        // 宿主可先登记资产和加载器。工程入口应复用它们，且仍补齐唯一的场景和工程准备系统。
        use crate::app::scene_loading::{ProjectSceneAssetsPlugin, SceneLoadingPlugin};
        use feathrise_scene::GameScenePlugin;
        use feathrise_scene_content::SceneContentPlugin;
        app.add_plugins(GraphicsSettingsPlugin);
        if host_scene {
            // 宿主保留 Avian 的碰撞缓存。SDK 自装时才会关闭此插件。
            app.add_plugins((PhysicsPlugins::default(), HanabiPlugin));
            #[cfg(feature = "default_font")]
            app.add_plugins(crate::DefaultFontPlugin);
            app.init_state::<ScenePhase>()
                .add_plugins((SceneContentPlugin, SceneLoadingPlugin, GameScenePlugin))
                .add_plugins((crate::game_plugins::SceneRuntimePlugin, ProjectSceneAssetsPlugin));
        }
        app.add_plugins(crate::ProjectRuntimePlugin);
        assert_eq!(app.get_added_plugins::<crate::project::ProjectRuntimePlugin>().len(), 1);
        assert_eq!(app.get_added_plugins::<PhysicsSchedulePlugin>().len(), 1);
        assert_eq!(app.is_plugin_added::<ColliderCachePlugin>(), host_scene);
        assert_eq!(app.get_added_plugins::<HanabiPlugin>().len(), 1);
        assert_eq!(
            app.get_added_plugins::<crate::app::default_font::DefaultFontPlugin>().len(),
            usize::from(cfg!(feature = "default_font")),
        );
        assert_eq!(app.get_added_plugins::<GraphicsSettingsPlugin>().len(), 1);
        assert_eq!(app.get_added_plugins::<SceneContentPlugin>().len(), 1);
        assert_eq!(app.get_added_plugins::<SceneLoadingPlugin>().len(), 1);
        assert_eq!(app.get_added_plugins::<GameScenePlugin>().len(), 1);
        assert_eq!(app.get_added_plugins::<SceneRuntimePlugin>().len(), 1);
        assert_eq!(app.get_added_plugins::<ProjectSceneAssetsPlugin>().len(), 1);
        feathrise_scene::runtime_test_support::check_terrain_and_placement_services(app.world());
    }
}
