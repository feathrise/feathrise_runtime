//! 工程的窗口/任务池/设备参数；嵌入模式显式启用原作者视图所需设备能力。

use bevy::{
    app::{PluginGroupBuilder, TaskPoolThreadAssignmentPolicy},
    asset::AssetPlugin,
    prelude::*,
    render::{
        RenderPlugin,
        settings::{RenderCreation, WgpuSettings},
    },
    tasks::available_parallelism,
    window::{MonitorSelection, PresentMode, WindowMode, WindowPosition, WindowResolution},
};
use feathrise_settings::{StartupDisplayPreferences, StartupWindowPolicy};

/// 显式的预览进程各自接管管道，不能继承保存后试玩的启动场景、窗口或退出策略。
pub(super) enum Launch {
    Standalone,
    SavedPlay,
    Embedded(super::embedded::Configuration),
    AuthorPreview { session: u64, read: usize, write: usize },
}

impl Launch {
    pub(super) fn parse(project_id: &str, args: &[String], saved_play: bool) -> Result<Self, String> {
        // 两种协议使用同一对继承句柄，接管之前必须只有一个明确的收发方。
        let mut modes = args.iter().map(String::as_str)
            .filter(|arg| matches!(*arg, "--feathrise-author-preview" | "--feathrise-embedded"));
        let Some(mode) = modes.next() else {
            return Ok(if saved_play { Self::SavedPlay } else { Self::Standalone });
        };
        if let Some(other) = modes.next() {
            return Err(if mode == other {
                format!("工程预览模式 {mode} 重复")
            } else {
                "工程不能同时启用嵌入和作者预览".into()
            });
        }
        let number = |key: &str| -> Result<u64, String> {
            let mut positions = args.iter().enumerate().filter(|(_, value)| value.as_str() == key);
            let value = positions.next()
                .and_then(|(index, _)| args.get(index + 1))
                .and_then(|value| value.parse().ok())
                .filter(|v: &u64| *v > 0)
                .ok_or_else(|| format!("工程预览参数 {key} 缺少或无效"))?;
            if positions.next().is_some() {
                return Err(format!("工程预览参数 {key} 重复"));
            }
            Ok(value)
        };
        let read = usize::try_from(number("--ipc-read")?).map_err(|e| e.to_string())?;
        let write = usize::try_from(number("--ipc-write")?).map_err(|e| e.to_string())?;
        if read == write || read == usize::MAX || write == usize::MAX {
            return Err("控制管道需要两个有效且不同的继承句柄".into());
        }
        if mode == "--feathrise-author-preview" {
            return Ok(Self::AuthorPreview { session: number("--preview-session")?, read, write });
        }
        Ok(Self::Embedded(super::embedded::Configuration {
            identity: feathrise_editor_protocol::SessionIdentity {
                project_id: project_id.into(),
                session: number("--session")?,
                generation: number("--generation")?,
            },
            parent: usize::try_from(number("--parent-window")?).map_err(|e| e.to_string())?,
            parent_pid: u32::try_from(number("--parent-pid")?).map_err(|e| e.to_string())?,
            read,
            write,
        }))
    }
}

fn pool_policy(threads: usize) -> TaskPoolThreadAssignmentPolicy {
    TaskPoolThreadAssignmentPolicy {
        min_threads: threads,
        max_threads: threads,
        percent: 1.0,
        on_thread_spawn: None,
        on_thread_destroy: None,
    }
}

fn task_pool_options() -> TaskPoolOptions {
    let threads = available_parallelism().max(1);
    let io = (threads.saturating_add(2) / 4).clamp(1, 4);
    let asynchronous = (threads.saturating_sub(io) / 2).max(1);
    let compute = threads
        .saturating_sub(io)
        .saturating_sub(asynchronous)
        .max(1);
    TaskPoolOptions {
        min_total_threads: threads,
        max_total_threads: threads,
        io: pool_policy(io),
        async_compute: pool_policy(asynchronous),
        compute: pool_policy(compute),
    }
}

fn render_settings(embedded: bool) -> WgpuSettings {
    let mut settings = WgpuSettings::default();
    if embedded {
        let author_features = bevy::render::render_resource::WgpuFeatures::POLYGON_MODE_LINE
            | bevy::render::render_resource::WgpuFeatures::IMMEDIATES;
        settings.features |= author_features;
        if let Some(disabled) = settings.disabled_features.as_mut() { disabled.remove(author_features); }
    }
    #[cfg(any(
        feature = "raytracing",
        feature = "rtx_rendering",
        feature = "fsr3_upscaling",
        feature = "fsr3_frame_generation"
    ))]
    {
        settings.backends = Some(bevy::render::settings::Backends::VULKAN);
    }
    #[cfg(all(debug_assertions, target_os = "windows"))]
    if std::env::var_os("WGPU_VALIDATION").is_none() {
        settings
            .instance_flags
            .remove(bevy::render::settings::InstanceFlags::VALIDATION);
    }
    settings
}

pub(super) fn default_plugins(
    policy: StartupWindowPolicy,
    display: StartupDisplayPreferences,
    assets: AssetPlugin,
    embedded: bool,
) -> PluginGroupBuilder {
    let mode = if !policy.force_windowed && display.fullscreen {
        WindowMode::BorderlessFullscreen(MonitorSelection::Primary)
    } else {
        WindowMode::Windowed
    };
    let plugins = DefaultPlugins.build();
    // 编译好只形成候选；正式工程必须经过原管道的显式应用，不能由默认插件连接dx后立即换代码。
    #[cfg(feature = "function_hotpatch")]
    let plugins = plugins.disable::<bevy::app::hotpatch::HotPatchPlugin>();
    plugins
        .set(TaskPoolPlugin {
            task_pool_options: task_pool_options(),
        })
        .set(assets)
        .set(WindowPlugin {
            primary_window: Some(Window {
                title: "工程实例".into(),
                visible: !embedded,
                // 隐藏创建避免弹窗；装饰仍先保留工程原请求，由编辑租约临时移除。
                decorations: true,
                resolution: WindowResolution::new(1270, 720),
                position: WindowPosition::Centered(MonitorSelection::Primary),
                mode,
                present_mode: if display.vsync {
                    PresentMode::AutoVsync
                } else {
                    PresentMode::AutoNoVsync
                },
                ..default()
            }),
            // 独立预览的原生X/Alt+F4只请求返回编辑，窗口实体和World不能被默认系统销毁。
            close_when_requested: !embedded,
            ..default()
        })
        .set(RenderPlugin {
            render_creation: RenderCreation::Automatic(Box::new(render_settings(embedded))),
            ..default()
        })
}

#[cfg(test)]
mod tests {
    use super::Launch;

    fn parse(args: &str, saved_play: bool) -> Result<Launch, String> {
        let args: Vec<_> = args.split_whitespace().map(str::to_owned).collect();
        Launch::parse("fixture", &args, saved_play)
    }

    #[test]
    fn preview_channels_override_inherited_saved_play_without_changing_the_project() {
        assert!(matches!(parse("", false), Ok(Launch::Standalone)));
        assert!(matches!(parse("", true), Ok(Launch::SavedPlay)));
        let args = "--feathrise-embedded --session 7 --generation 3 --parent-window 1 --parent-pid 2 --ipc-read 4 --ipc-write 5";
        let Launch::Embedded(config) = parse(args, true).unwrap() else { panic!("应采用嵌入入口") };
        assert_eq!(config.identity.project_id, "fixture");
        assert_eq!((config.identity.session, config.identity.generation), (7, 3));
        assert_eq!((config.parent, config.parent_pid, config.read, config.write), (1, 2, 4, 5));
        assert!(matches!(
            parse("--feathrise-author-preview --preview-session 9 --ipc-read 4 --ipc-write 5", true),
            Ok(Launch::AuthorPreview { session: 9, read: 4, write: 5 })
        ));
    }

    #[test]
    fn preview_pipes_require_one_unambiguous_mode() {
        let author = "--feathrise-author-preview";
        let embedded = "--feathrise-embedded";
        let args = "--preview-session 9 --session 7 --generation 3 --parent-window 1 --parent-pid 2 --ipc-read 4 --ipc-write 5";
        for first in [author, embedded] {
            for second in [author, embedded] {
                assert!(parse(&format!("{first} {args} {second}"), false).is_err());
            }
        }
    }

    #[test]
    fn invalid_preview_arguments_never_fall_back_to_the_saved_scene() {
        for mode in [
            "--feathrise-author-preview --preview-session 7",
            "--feathrise-embedded --session 7 --generation 3 --parent-window 1 --parent-pid 2",
        ] {
            for invalid in ["", "--ipc-write 0", "--ipc-write 4", "--ipc-write 5 --ipc-read 6"] {
                assert!(parse(&format!("{mode} --ipc-read 4 {invalid}"), true).is_err());
            }
        }
    }
}
