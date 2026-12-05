# feathrise_runtime

**简体中文** · [English](README.en.md)

Feathrise（羽立）编辑器与 Rust 工程共用的 Bevy 运行库，提供场景、资源、渲染、地形、水域、植被、物理和公共数据格式。工程通过自己的插件提供玩法、角色、内容预设、界面和存档策略。

自有源码采用 [MIT](LICENSE-MIT) 或 [Apache-2.0](LICENSE-APACHE)，由使用者任选其一。第三方组件继续遵循 [各自原许可](THIRD_PARTY_NOTICES.md)。

## 使用与入口

工程可以通过 `cinematic.play` 播放四轨实时演出，工程的真实主相机也能使用同一时间轴供编辑器定帧摄影。[演出资产与工程接入](docs/cinematics.md)

独立游戏可通过工程变量保存玩家选择、配置地点和事件触发，并把规则动作交给自己的玩法插件。[工程变量与触发规则](docs/project-rules.md)

场景版源码沿用 Cargo 包版本 `0.2.0`，使用 Bevy 0.20.1、wgpu 30.0.1 和 Rust 1.97.1 或更新版本。 [快速开始](docs/quickstart.md) · [已发布版本接入](docs/crates-io.md)

作者插件开发见[独立插件接口与示例](docs/native-plugins.md)。`feathrise_plugin_api` 是本仓的独立发布包，默认只提供协议，不依赖编辑器或 Bevy；开发插件不需要编辑器源码。

进入 `examples/minimal_project/` 可查看 `run()` 接入，进入 `examples/minimal_project_plugin/` 可查看自建 Bevy App 的插件接入。每个目录都是一个 Cargo 工程，执行 `cargo run --locked` 即可启动。[示例用法](docs/quickstart.md)

本地开发可以通过路径依赖使用 SDK：

```toml
[dependencies]
feathrise_runtime = { version = "0.2.0", path = "../feathrise_runtime" }
```

外部工程按 SDK 版本配置配套补丁。本仓内部子库同时声明 `version` 与 `path`。本地使用源码，发布归档中的依赖转为 registry 版本。

渲染补丁必须在消费工程的根 `Cargo.toml` 或显式 Cargo 配置中提供，库包自己的 `[patch]` 不会向上传递。0.20.1 源码的补丁包括 `avian3d`、`bevy_anti_alias`、`bevy_render`、`bevy_core_pipeline`、`bevy_extract`、`wgpu-hal`、`dlss_wgpu` 和 `wgpu-ffx`。当前源码统一使用独立补丁仓的 `tag = "0.3.0"`，实际提交由 `Cargo.lock` 固定；使用 crates.io SDK 时选择与其发布版本配套的补丁。

Feathrise 的 `sdk-source.toml` 为场景工程选择配套源码。历史工程使用 registry 时，`version` 指定已发布的 SDK 版本，`git` 和 `rev` 指定配套补丁的仓库和修订。

编辑器的源码联调配置见 [SDK 本地开发](docs/crates-io.md#本地修改)。

工程可用 `prepare_project` 和 `ProjectRuntimePlugin` 接入自己创建的 Bevy `App`。先准备工程资产源，再安装返回的 `AssetPlugin` 和运行时插件。窗口、渲染设备、任务池和 `App::run` 由工程入口决定。`run(project, project_plugin)` 提供含编辑器预览支持的默认启动。见[最小工程](docs/quickstart.md)。

根入口也提供 `ProjectContext`、`GameView`、`validate_saved_scene` 和可取消的 `validate_saved_scene_with_check`。`game_plugins::SceneRuntimePlugin` 装配场景、环境与渲染，场景生命周期使用 `ScenePhase`。

- `project::ProjectViewOrigin`：本次已保存场景的出生参考点。
- `project::SceneRuntimeObserver`：附近物理与流送使用的观察锚点。
- `project::PrimarySceneView`：场景生命周期创建、供环境和画质系统使用的主相机标记。

这些契约不创建玩家或提供移动、跳跃和跟随相机。当前空工程加载已保存场景、呈现场景视图；第三人称和固定俯视的 `GameView` 都是 3D 元数据。具体控制方式由工程插件实现。编辑器与工程运行在各自的 World 中。

公共设置库通过 `RenderSettings`、`SceneDisplaySettings` 和 `EnvironmentPreviewSettings` 接收运行输入；工程管理自己的配置和持久化。FPS/F3 面板和 LOD 状态可共用，工程可通过报告接入自有统计。

## 场景工程格式

在主资产根的 `scenes/catalog.scene_catalog.json` 中按 `id` 查找 `scenes` 条目。条目的 `folder` 是相对资产根的路径，清单在 `<folder>/scene.scene_manifest.json`。清单的 `subscenes` 通过 `source_scene_id` 引用同一目录表里的场景。

新场景设置 `placements_glb: true`，摆放保存在 `<folder>/scene.glb`。该字段缺省或为 `false` 时，摆放保存在 `<folder>/placements.scene_placements.json`。场景目录、清单、旧摆放 JSON、传送、植被、水域和边界 JSON 使用格式 2，地表 JSON 使用格式 3。

工程根的 `startup.scene.json` 用格式 2 保存工程身份、修订和可选 `startup_scene_id`。未指定启动项时采用首个已发布场景，空目录可以启动空世界。

## 功能特性

| 特性 | 作用 |
| --- | --- |
| `raytracing`（默认） | 编入光追能力，实际启用取决于工程设置和设备支持 |
| `default_font`（默认） | 内嵌 Noto Sans CJK 默认字体与 OFL 文本 |
| `asset_pak` | 读取编辑器导出的 PAK 基础包及增量资产快照 |
| `embedded_assets` | 通过 `bevy_embedded_assets` 将本次导出资产编入程序，同时启用 `asset_pak` |
| `dlss`、`dlss_frame_generation`、`rtx_rendering` | DLSS、Vulkan 与光追集成组合，[构建前提](crates/feathrise_frame_generation/README.md)分别覆盖 NGX 与 Streamline |
| `fsr`、`fsr3_upscaling`、`fsr3_frame_generation` | FSR 超分和帧生成组合；帧生成需显式提供原生 ZIP，或用包内脚本显式源码准备 |
| `test_panel` | 供工程启用的调试特性 |
| `physics_debug`、`initial_items` | 兼容旧特性名 |
| `validation` | 启用工程验收及报告 |

需要验收报告的工程构建启用 `feathrise_runtime/validation`。工程启动和公共运行装配分别位于根包的 `project`、`app` 模块，沿用同一功能开关。

编辑器按导出选择启用 `feathrise_runtime/asset_pak` 或 `feathrise_runtime/embedded_assets`，普通外置资产无需额外特性。两者在 Bevy 启动前将完整快照校验并展开到系统临时目录，之后仍使用同一文件资产源；首次启动需要可写缓存和快照对应的磁盘空间。固定旧 Git 修订的工程需要同时更新 SDK 提交与工程锁文件，不能仅增加构建参数。

启用 `default_font` 时，运行库通过 crates.io 依赖 `feathrise_font` 总包。总包在编译期拼回原件并校验 SHA-256。OFL 原文随字体包及运行库提供。`DefaultFontPlugin` 在 Bevy `DefaultPlugins` 后安装，只替换 Bevy 自带默认字体，保留工程已提供的默认字体与控件显式字体。字体编入程序，运行时不读取源码目录。需要自定字体的工程可设置 `default-features = false`，再按需开启 `raytracing` 等特性。

## 构建与运行前提

在 SDK 根目录检查默认组合：

```powershell
cargo check --locked -p feathrise_runtime
```

Windows 构建使用 Rust 1.97.1 或更新版本及 MSVC。SDK 单独检出即可开发，Cargo 会按锁文件取得公开补丁。需要一起修改补丁时，按[本地修改](docs/crates-io.md#本地修改)同时指定补丁配置和联调锁。默认和验收特性的编译工作流见 [CI 说明](docs/ci.md)。测试素材使用库内中性输入。

FSR 帧生成使用 `FEATHRISE_FSR3_PACKAGE` 指定已有本地 ZIP 时，只校验、解包并链接修订 DLL 与桥接静态库，无需 AMD/Vulkan SDK、CMake 或为 FSR 编译 C++。没有原生包时，可按 [FSR 准备说明](crates/feathrise_fsr3_frame_generation/prebuilt/README.md)用公开包内脚本显式源码构建；这条路径需要对应 SDK 与原生构建工具。运行机器需要适用的 Vulkan 显卡驱动和 Microsoft Visual C++ 2015–2022 x64 运行库。当前 FSR 仍为候选能力，编译检查不代表完整 GPU 和画面验收。可选 DLSS 的 DLSS SDK、LLVM／Clang、Vulkan、MSVC 以及帧生成所需的 Streamline 前提见 [DLSS 构建说明](crates/feathrise_frame_generation/README.md)。

## 单包与仓库集成测试

发布包自己的测试只读取包内文件。完整仓库中的跨包生产 Shader 契约集中在不发布的 `tests/workspace` 测试包，不为测试增加生产公开接口。从仓库根执行集成测试：

```powershell
cargo test --locked -p feathrise_sdk_workspace_tests --lib
```

该命令默认执行无 GPU 的 Shader 集成契约，真实 GPU 专项仍显式忽略；范围与执行前提见 [仓库集成测试](tests/workspace/README.md)。SDK 作者视图窗口测试默认把截图写到本 SDK 的 `target/validation/author-view-window-msaa/`，`FEATHRISE_AUTHOR_VIEW_GPU_DIR` 可显式覆盖。

## 目录

```text
feathrise_runtime/
  Cargo.toml、Cargo.lock       工作区与统一入口
  src/                        公共 API、工程启动与运行装配
    project/                  工程上下文、启动、预览和编辑器通信
    app/                      公共场景装配、字体和呈现保护
  examples/
    minimal_project/           通过 run 启动的工程
    minimal_project_plugin/    自建 App 并加入运行时插件的工程
    support/                   共用演示代码与发布包验收素材
    native_plugin/             编辑器原生插件示例
  crates/                     22 个独立子库
    feathrise_scene_core/      constants、view、state、input、residency 场景基础模块
    feathrise_fsr3_frame_generation/
      build.rs                Cargo 构建入口
      scripts/                显式源码重建辅助脚本
      prebuilt/               原生包锁与消费说明
  docs/                       最小使用示例与本仓 CI 说明
  THIRD_PARTY_NOTICES.md       随源码使用的第三方许可入口
```

## 升级兼容

升级 SDK 后，仍使用已移除 `PlayerInitData`、`controls`、`player` 等旧接口的工程需要显式迁移自己的源码与依赖；公共入口不再读取旧 `player_start.player_start.json` 来创建角色。固定原生包的 C ABI、文件名和身份协议按对应包说明保持兼容。
