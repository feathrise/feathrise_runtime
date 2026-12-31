# feathrise_runtime

**简体中文** · [English](README.en.md)

**在你的 Bevy 工程里直接运行 [Feathrise 编辑器](https://github.com/feathrise/feathrise) 保存的场景。** 编辑器和 Rust 工程共用这套运行时 SDK。它加载地形、植被、水域和模型，处理渲染、碰撞、触发规则与剧情演出。角色控制、玩法、界面和存档由你用 Bevy 插件实现。

[运行示例](#使用与入口) · [接入工程](#接入自己的工程) · [自定义宝箱](#给场景对象添加工程组件) · [触发演出](#用按键触发一段演出) · [场景格式](#场景工程格式) · [Cargo 特性](#功能特性) · [构建要求](#构建与运行前提)

官网的 [SDK 接入指南](https://feathrise.github.io/api/0.4.0/) 和 [Rust API 速查](https://feathrise.github.io/api/0.4.0/reference.html) 对应标签 `0.4.0`，接口可能与当前源码不同。

## 使用与入口

| 示例 | 适合的工程 | 接入顺序 |
| --- | --- | --- |
| [`examples/minimal_project`](examples/minimal_project/src/main.rs) | 新建工程或由编辑器管理试玩 | 调用 `feathrise_runtime::run(project, game)`。SDK 创建 Bevy 应用，处理启动参数和预览窗口。 |
| [`examples/minimal_project_plugin`](examples/minimal_project_plugin/src/main.rs) | 已有 Bevy `App`，需自配窗口、渲染或任务池 | 安装 `AssetPlugin` 前调用一次 `prepare_project`，将返回值传给 `DefaultPlugins.set(assets)`，再添加 `ProjectRuntimePlugin` 和工程插件。 |

- **SDK 标签 `0.4.0`**　进入任一示例目录，运行 `cargo run --locked`。
- **本地联调**　在 SDK 根目录完成[本地配置](#使用本地源码)，再进入示例目录运行 `cargo @localCargo run --locked`。

运行后，你会看到一个方块在地面上方旋转。按空格暂停或继续，按 `Esc` 退出。[演示插件](examples/support/mod.rs) · [快速开始与截图](docs/quickstart.md)

### 接入自己的工程

两个入口共用场景加载流程。在工程目录调用 `ProjectContext::load(&directory, env!("CARGO_PKG_NAME"))` 读取 `feathrise.toml`，校验包名和资产根。自建 `App` 时还需调用 `app.run()`。[完整入口代码](docs/quickstart.md#在自己的工程使用)

- **角色与相机**　给已保存场景中的 `project::PrimarySceneView` 主相机挂接控制器。`project::ProjectViewOrigin` 提供初始视点，`project::SceneRuntimeObserver` 指定物理与资源流送的观察点。`GameView` 只描述初始 3D 视角，角色与移动由工程实现。
- **常驻预览**　用 `run` 接入「工程 3D」时，将 `Update` 和 `FixedUpdate` 中的移动、AI 等系统加入 `project::embedded::ProjectGameplay`，或使用 `project_simulation_active` 条件。编辑和窗口交接时暂停，试玩时恢复。工程与编辑器的 `World` 相互独立，预览和返回复用工程 `World`。
- **画面与设置**　工程读写 `RenderSettings`、`SceneDisplaySettings` 和 `EnvironmentPreviewSettings`，可接入公共 FPS 面板与 LOD 统计。

编辑器工具可单独依赖 `feathrise_plugin_api`，无需 Bevy 或编辑器源码。[插件开发](docs/native-plugins.md) · [计数器示例](examples/native_plugin/README.md)

### 给场景对象添加工程组件

在 Rust 里注册一次 [`TreasureChest`](examples/support/treasure_chest.rs)，场景作者就能把同一个宝箱模型摆两次，一个放 5 枚金币，另一个放 20 枚。

引入 `feathrise_runtime::EditorComponentAppExt`，在工程插件的 `build` 中调用 `app.register_editor_component_as::<TreasureChest>("example.TreasureChest")`。用 `run` 连接「工程 3D」后，选中宝箱，在属性栏「自定义组件」中添加组件、编辑并保存。运行时通过 Bevy 查询读取各自的值。[注册与字段类型](docs/editor-components.md)

### 用按键触发一段演出

要按 `C` 播放 `minimal_project` 的 3 秒[工作室镜头](examples/minimal_project/assets/cinematics/studio.cinematic.json)，将以下配置写入 `examples/minimal_project/assets/project_rules.json`。已有规则时，只向 `rules` 数组追加新条目。

```json
{
  "version": 1,
  "rules": [
    {
      "id": "play_studio",
      "when": { "event": "demo.camera", "target": "studio" },
      "actions": [{ "request": "cinematic.play", "target": "minimal.studio" }]
    }
  ]
}
```

在 [`examples/support/mod.rs`](examples/support/mod.rs) 中加入下列系统。文件已导入 `bevy::prelude::*`。在 `MinimalProjectPlugin::build` 中用 `app.add_systems(Update, play_studio.in_set(ProjectGameplay));` 注册它。

```rust
use feathrise_runtime::{project::embedded::ProjectGameplay, project_rules::ProjectVariables};

fn play_studio(keys: Res<ButtonInput<KeyCode>>, vars: Res<ProjectVariables>) {
    if keys.just_pressed(KeyCode::KeyC) {
        vars.event("demo.camera", "studio");
    }
}
```

重启 `minimal_project` 并按 `C`。规则匹配工程发出的事件和目标后，SDK 通过主相机播放演出。要在进入地点时播放，将触发条件改为 `location.entered` 和地点 ID。场景可覆盖工程变量和规则，用 `cinematic.finished` 衔接下一段。任务、背包和 Yarn 对白由工程接入。

[工程变量与触发规则](docs/project-rules.md) · [镜头、角色、物件与对白](docs/cinematics.md)

### 启动模式与自定义场景加载

`run` 在普通运行和保存后试玩时读取工程的启动场景。常驻视口使用编辑器快照，作者预览按请求加载，两种预览互斥。切换工程后，SDK 拒收旧会话消息。

自建 `App` 时可在 `ProjectRuntimePlugin` 前安装 Avian 和 `HanabiPlugin`。SDK 复用已有物理调度、粒子插件、`SceneContentPlugin`、`SceneLoadingPlugin` 和 `GameScenePlugin`。`ProjectRuntimePlugin` 自动提交加载许可，当前请求缺少关键资产清单时绑定空清单。

直接使用 `game_plugins::SceneRuntimePlugin` 控制场景切换时，按以下顺序处理。

1. 切换地图或重新开局时创建新请求。新局需丢弃驻留世界时调用 `with_fresh_world()`。仅改显示名称时复用原请求。
2. 在 `Update` 的 [`SceneLoadingSet::Prepare`](src/app/scene_loading/mod.rs) 中，用 `CriticalSceneAssets::for_transition` 为当前请求绑定清单，空清单也要绑定。每帧先调用 `SceneLoadingPrerequisites::block_application`，就绪后调用 `allow_transition`。
3. 在 `Last` 中以 `scene_loading_complete` 为条件，在 `SceneLoadingSet::Finish` 前关闭加载界面。

### 独立使用角色动画

独立预览可直接依赖 [`feathrise_character`](crates/feathrise_character/src/lib.rs)，无需地图插件。Bevy 资产和动画插件就绪后、首次加载模型前，调用 `character_animation::AnimationControllerPlugin::install(app)`。需要换装时再调用 `wearables::WearablesPlugin::install(app)`。两者共用 glTF 来源标识，重复调用会复用已有插件。

模型就绪后，用 `character_animation::resolve_controller_player` 定位播放器，用 `ControllerBinding::new` 绑定控制器资产。完整场景自动安装控制器并为摆放绑定播放器。SDK 根入口与 `feathrise_scene` 导出相同类型。

### 读取角色动画事件和设置一维混合

单点和区间事件保存在 GLB 的 `animations[i].extras.feathriseEvents`。控制器更新后，只有参与当前姿势的状态会发出通知。

```rust
use bevy::prelude::*;
use feathrise_runtime::{AnimationEventNotification, character_animation::ControllerSet};

fn read_animation(mut events: MessageReader<AnimationEventNotification>) {
    for event in events.read() {
        info!("{:?} {} {:?} x{}", event.actor, event.marker.name, event.phase, event.repetitions);
    }
}

fn install(app: &mut App) {
    app.add_systems(PostUpdate, read_animation.after(ControllerSet));
}
```

`event.marker.params` 保留作者填写的 JSON。阶段为 `Point`、`Begin`、`End` 或 `Interrupted`。区间内停播或失去贡献时应处理 `Interrupted`。倒放时 `Begin` 也表示进入区间。跨过多轮时按 `repetitions` 处理合并的次数。直接操作 Bevy 的 `AnimationPlayer` 不会产生这类通知。

从 `feathrise_runtime::character_animation` 导入 `ControllerInputs` 和 `ControllerStatus`。在一维混合规则中设置浮点参数 `speed`，行走和奔跑阈值分别为 2 和 6。两者同时作用于同一区域时，调用 `inputs.set_float("speed", 3.0)`，`ControllerStatus::blend_samples` 中行走占 75%，奔跑占 25%。

`ControllerStatus::active_mixing_rules` 列出当前生效的规则 ID。跨层 ID 可重复，用 `active_mixing_rule_indices` 在当前控制器的 `groups` 中定位。版本变化后重新读取下标。

旧 JSON 省略 `blend_space` 时沿用固定权重。Rust 构造 `StateGroup` 时，固定权重组填 `blend_space: None`，一维组填 `Some(BlendSpace1D { parameter, thresholds, ..Default::default() })`。阈值与成员按下标对应。

### 绑定服装和手持物

加载身体前安装 `feathrise_runtime::wearables::WearablesPlugin`。作者预览已安装，可用 `app.is_plugin_added` 检查。在身体的 `WorldAssetRoot` 上设置 `Wearables(vec!["clothes/jacket.glb".into()])`，路径相对工程资产目录。修改列表可换装，清空或移除可脱下。`WearablesStatus` 的 `target`、`ready`、`error` 反映请求状态，`active` 与 `parts` 表示当前穿戴的部件。

衣物的 Scene0 只装配带 `nodes[i].extras.feathriseGarment` 的蒙皮节点。空对象表示原色，`{"hide":["Torso"],"tint":[1,0.5,0.25,1]}` 让部件遮挡身体的 Torso 节点并按 sRGB 逐通道乘色。衣物和身体的静置关节必须兼容。骨名不同时可在角色和部件上分别写入 `extras.feathriseJoint`。运行时复用当前身体实例的关节，原骨名和动作路径保持不变。

角色挂点用 `sockets::resolve` 解析到实际节点。把带 `sockets::AlignGrip(Transform::IDENTITY)` 的武器根挂到该节点下，加载完成后 `Socket_Grip` 会对齐挂点。可从根上的 `sockets::WeaponSockets` 读取该实例的剑尖和副握把。无握把时使用传入的局部变换。挂点切换、拖尾与双手持握策略由游戏决定。

旧预览消息省略 `garments` 时默认无服装。构造 `AuthorPrefab` 时填写 `garments: Vec::new()` 或按穿戴顺序列出部件路径。

### 用时间轴定位工程预览

插件将 `Timeline.preview_revision` 设为同一工作台快照的 `Some(runtime.revision)`，宿主即向当前工程发送游标秒数和播放状态。工程在 `Update` 读取 `Option<Res<AuthorRuntimePreviewClock>>`，核对 `revision` 和 `kind`，按 `cursor` 定位，暂停时保持姿势。

在 `PostUpdate` 的 `AuthorRuntimePreviewCapture` 前采样最终挂点或轨迹，回传帧携带采样时的 `timeline_sequence`。重新提交或清空预览会移除旧时钟。独立播放用 `preview_revision: None`，旧 JSON 可省略此字段。

## 场景工程格式

| 文件 | 运行时如何使用 |
| --- | --- |
| 工程根的 `startup.scene.json` | 格式 2。`startup_scene_id` 选择启动场景。未指定时采用首个已发布场景，空目录可启动空世界。 |
| 主资产根的 `scenes/catalog.scene_catalog.json` | 按 `id` 从 `scenes` 中找到场景。`folder` 是相对于主资产根的目录。 |
| `<folder>/scene.scene_manifest.json` | 描述该场景的内容。`subscenes` 中的 `source_scene_id` 引用同一目录表中的场景。 |
| `<folder>/scene.glb` | 新场景在目录条目设置 `placements_glb: true`，保存内置网格、外部模型引用和场景动画。字段缺省或为 `false` 时，摆放从 `<folder>/placements.scene_placements.json` 读取。 |

场景目录、清单、旧摆放 JSON、传送、植被、水域和边界 JSON 使用格式 2，地表 JSON 使用格式 3。启动前可用 `validate_saved_scene` 校验指定场景。需要支持取消时，使用 `validate_saved_scene_with_check` 或 `validate_saved_startup_with_check`。

**GLB 引用检查**　对已读入的 GLB 字节调用 `feathrise_runtime::glb_references::inspect_glb_references` 可定位未挂载节点和失去层级路径的动画通道。交付前用 `validate_glb_references` 校验引用。若仅缺路径，`repair_glb_references` 会返回一份把相关原层级放进非默认场景的候选，保留其他节点、动画与二进制数据。目标不存在、归属不清或有其他失效引用时返回错误。三个函数都不写文件，调用方仍需核对外链与磁盘版本。离线用法见[命令行示例](crates/feathrise_scene_glb/examples/glb_references.rs)。

**地形与环境**　高度地形按相机距离选择细节层级，局部体素地形支持洞穴和悬挑。场景可组合 GPU 植被、静水、河流、天气和昼夜变化。

**模型复用与热更新**　多个摆放可共用 GLB，分别设置变换、显示和碰撞 LOD。可复用的直挂网格和图元仅更新来源版本时，保留实体、附属节点和工程自定义材质。新网格和材质就绪后整批切换，取消或网格被其他系统接管时保持原状。完整场景换源和静态碰撞重建也会先准备再切换。

**场景加载**　`game_plugins::SceneRuntimePlugin` 装配场景、环境和渲染。普通运行和保存后试玩会等待主相机的不透明和透明度裁剪材质完成颜色管线编译，再显示场景。等待期间继续加载资源。

## 功能特性

| 特性 | 作用 |
| --- | --- |
| `raytracing`（默认） | 编入光追能力，实际启用取决于工程设置和设备支持 |
| `default_font`（默认） | 内嵌 Noto Sans CJK 默认字体与 OFL 文本 |
| `asset_pak` | 读取编辑器导出的 PAK 基础包及增量资产快照 |
| `embedded_assets` | 通过 `bevy_embedded_assets` 将本次导出资产编入程序，同时启用 `asset_pak` |
| `dlss`、`dlss_frame_generation`、`rtx_rendering` | DLSS、Vulkan 与光追集成组合，[构建前提](crates/feathrise_frame_generation/README.md)分别覆盖 NGX 与 Streamline |
| `fsr`、`fsr3_upscaling`、`fsr3_frame_generation` | FSR 超分和帧生成。帧生成需[提供原生 ZIP 或从源码构建](#可选的图形组件) |
| `function_hotpatch` | 接入 DX 的函数体热更新。支持兼容 Debug 工程在编辑态更新已登记的无参纯数值函数 |
| `dynamic_linking` | 启用 Bevy 开发动态链接 |
| `test_panel` | 为工程调试面板引入光追相关依赖，具体界面由工程提供 |
| `physics_debug`、`initial_items` | 兼容旧特性名 |
| `validation` | 启用工程验收与报告，`project` 和 `app` 共用此开关 |

导出时，编辑器按需启用 `feathrise_runtime/asset_pak` 或 `feathrise_runtime/embedded_assets`。两者都在 Bevy 启动前校验快照，解包到系统临时目录，再从文件加载。首次启动需预留可写缓存和完整快照的空间。外置资产无需额外特性。固定旧 Git 修订的工程须同时更新 SDK 提交和工程锁文件。

`DefaultFontPlugin` 在 `DefaultPlugins` 后安装，只替换 Bevy 内置字体。工程默认字体和控件指定字体优先。自带字体的工程可设 `default-features = false`，再按需开启 `raytracing` 等特性。`feathrise_font` 在编译时组装字体、校验 SHA-256 并嵌入程序。字体包和 SDK 均附 OFL 原文。

## 构建与运行前提

当前源码使用 Bevy 0.20.1、wgpu 30.0.1 和 Rust 1.97.1 或更新版本，Windows 使用 MSVC。`Cargo.toml` 中的包版本为 `0.2.0`，选用 SDK 时请核对源码修订与配套补丁。[旧工程的 crates.io 配置](docs/crates-io.md#外部工程) · [Windows CI](docs/ci.md)

### 使用本地源码

编辑器生成的工程沿用自己的 `Cargo.toml` 和锁文件。手动接入同级 SDK 时添加路径依赖。

```toml
[dependencies]
feathrise_runtime = { path = "../feathrise_runtime" }
```

Cargo 只采用工作区根清单或显式配置提供的补丁。使用路径依赖的工程还需在自己的工作区配置配套的 `avian3d`、`bevy_anti_alias`、`bevy_core_pipeline`、`bevy_extract`、`bevy_render`、`dlss_wgpu`、`wgpu-ffx` 和 `wgpu-hal`。

联调同级 `feathrise_patches` 时，在 `feathrise_runtime/` 中运行以下命令。联调使用独立锁，根目录的 `Cargo.lock` 保持不变。

```powershell
$patch = (Resolve-Path -LiteralPath '../feathrise_patches/.cargo/config.toml').Path
$lock = Join-Path $PWD '.local/sdk/Cargo.lock'
if (-not (Test-Path -LiteralPath $lock)) {
    New-Item -ItemType Directory -Path '.local/sdk' -Force | Out-Null
    Copy-Item -LiteralPath 'Cargo.lock' -Destination $lock
}
$localCargo = @('--config', $patch, '--config', "resolver.lockfile-path='$lock'")
cargo @localCargo fetch
cargo @localCargo check --locked -p feathrise_runtime
```

[联调编辑器](https://github.com/feathrise/feathrise#本地源码联调)时，让 `feathrise/.cargo/local-dev.toml` 指向同级 SDK 和补丁。

### 可选的图形组件

- **[FSR 帧生成](crates/feathrise_fsr3_frame_generation/prebuilt/README.md)**（实验性）　将 `FEATHRISE_FSR3_PACKAGE` 设为原生 ZIP 的绝对路径。构建时会校验并链接预编译库，无需 AMD 或 Vulkan SDK、CMake，也不用另行编译 C++。也可用包内脚本配合厂商 SDK 和原生工具链从源码构建。运行需兼容的 Vulkan 驱动和 Microsoft Visual C++ 2015–2022 x64 运行库。
- **[DLSS](crates/feathrise_frame_generation/README.md)**　需要 DLSS SDK、LLVM／Clang、Vulkan 和 MSVC，帧生成另需 Streamline。

## 单包与仓库集成测试

在 SDK 根目录完成[本地配置](#使用本地源码)后，在同一 PowerShell 会话中运行[跨包着色器测试](tests/workspace/README.md)。默认测试无需 GPU，真实 GPU 专项单独运行。

```powershell
cargo @localCargo test --locked -p feathrise_sdk_workspace_tests --lib
```

[作者视图 GPU 测试](crates/feathrise_scene_world/src/author_view/gpu_tests.rs)的截图默认保存到 `target/validation/author-view-window-msaa/`，可用 `FEATHRISE_AUTHOR_VIEW_GPU_DIR` 覆盖。

## 目录

| 功能 | 源码与文档 |
| --- | --- |
| 工程 | [工作区](Cargo.toml) · [锁文件](Cargo.lock) · [公共 API](src/lib.rs) · [启动、预览与编辑器通信](src/project/) · [场景装配、字体与呈现保护](src/app/) |
| 示例 | [`run`](examples/minimal_project/) · [自建 `App`](examples/minimal_project_plugin/) · [共用代码与测试素材](examples/support/) · [原生插件](examples/native_plugin/) |
| 场景运行 | [状态、视图、输入与实例驻留](crates/feathrise_scene_core/) · [场景、角色与网格装配](crates/feathrise_scene/) · [子场景、实例、碰撞、LOD 与热更新](crates/feathrise_scene_world/) |
| 场景文件 | [资产加载与热更新入口](crates/feathrise_scene_content/) · [格式与资源定义](crates/feathrise_scene_data/) · [GLB 摆放与网格读写](crates/feathrise_scene_glb/) · [保存事务与稀疏高度](crates/feathrise_scene_save/) |
| 角色与演出 | [动画控制器、重定向、服装与挂点](crates/feathrise_character/) · [变量、地点与触发规则](crates/feathrise_project_rules/) · [时间轴、播放与定帧摄影](crates/feathrise_cinematic/) |
| 编辑器接入 | [工程预览与进程通信](crates/feathrise_editor_protocol/) · [作者插件接口](crates/feathrise_plugin_api/) · [原生运行库清单](crates/feathrise_runtime_manifest/) |
| FSR 帧生成 | [构建入口](crates/feathrise_fsr3_frame_generation/build.rs) · [源码重建脚本](crates/feathrise_fsr3_frame_generation/scripts/) · [原生包锁与用法](crates/feathrise_fsr3_frame_generation/prebuilt/) |
| 开发文档 | [快速开始](docs/quickstart.md) · [专题参考](docs/) · [Windows CI](docs/ci.md) · [发布](docs/crates-io.md) |

## 升级兼容

升级 SDK 后，仍使用已移除 `PlayerInitData`、`controls`、`player` 等旧接口的工程需要显式迁移自己的源码与依赖。公共入口不再读取旧 `player_start.player_start.json` 来创建角色。固定原生包的 C ABI、文件名和身份协议按对应包说明保持兼容。

## 许可

自有源码采用 [MIT](LICENSE-MIT) 或 [Apache-2.0](LICENSE-APACHE)。[第三方与资源说明](THIRD_PARTY_NOTICES.md)
