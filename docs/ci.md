# SDK Windows CI

[Windows 工作流](../.github/workflows/windows-check.yml)在推送、Pull Request 或手动触发时，用 Rust/MSVC 检查默认和 `validation` 两种组合。

默认只检出 SDK，按公开锁使用 Bevy 0.20.1 的配套补丁。要联调其他提交，将仓库变量 `FEATHRISE_PATCH_REV` 设为完整的 40 位提交号并手动运行。工作流核对补丁提交，复制公开锁作为独立联调锁，再加载补丁仓的 Cargo 配置。

两组作业共享下载缓存，按工具链、补丁来源、特性和依赖清单缓存编译产物。CI 关闭增量编译、调试符号和第三方依赖优化，开发与发布保留原 profile。清单与公开锁同步后，可在 SDK 根目录复现。

```powershell
$env:CARGO_INCREMENTAL = '0'
$env:CARGO_PROFILE_DEV_DEBUG = '0'
$ciProfile = @('--config', 'profile.dev.package."*".opt-level=0')
cargo @ciProfile check --locked -p feathrise_runtime -p feathrise_scene_core `
    -p feathrise_scene_content -p feathrise_scene_data -p feathrise_scene_glb `
    -p feathrise_scene_save -p feathrise_scene_vegetation -p feathrise_scene_water `
    -p feathrise_scene -p feathrise_environment -p feathrise_fps_display -p feathrise_plugin_api `
    -p feathrise_sdk_workspace_tests -p minimal_project -p minimal_project_plugin --tests --examples
cargo @ciProfile test --locked -p feathrise_plugin_api -p feathrise_editor_protocol `
    -p feathrise_scene_content -p feathrise_scene_data -p feathrise_scene_glb `
    -p feathrise_scene_save -p feathrise_scene_vegetation -p feathrise_scene_water `
    -p feathrise_scene_core --all-features --lib
cargo @ciProfile test --locked -p feathrise_scene_content --test authoring_boundary
cargo @ciProfile test --locked -p feathrise_sdk_workspace_tests --lib
cargo build --manifest-path examples/native_plugin/Cargo.toml --target-dir target --lib
```

默认作业执行全部命令，涵盖库契约、场景作者兼容性、事务回滚、跨包着色器和独立插件构建。`validation` 作业只运行 `check` 并追加 `--features feathrise_runtime/validation`。两组都检查公开 `Cargo.lock` 未被改写。

使用[同级补丁](../README.md#使用本地源码)时，在 `check` 和 `test` 的 `@ciProfile` 后加 `@localCargo`。独立插件仍用自己的清单。FSR 需另备 [Windows 原生包](../crates/feathrise_fsr3_frame_generation/prebuilt/README.md)。
