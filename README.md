# feathrise_runtime

**简体中文** · [English](README.en.md)

**Feathrise 编辑器与 Rust 工程共用的 Bevy 运行时 SDK。** 它读取编辑器保存的场景，加载地形、植被、水域和模型，处理渲染、碰撞、触发规则与剧情演出。工程通过 Bevy 插件提供角色控制、玩法、界面和存档策略。

[运行示例](#使用与入口) · [接入工程](#接入自己的工程) · [触发一段演出](#用按键触发一段演出) · [场景格式](#场景工程格式) · [Cargo 特性](#功能特性) · [构建要求](#构建与运行前提)

## 使用与入口

从 SDK 根目录进入下列任一示例目录，执行 `cargo run --locked`。两个示例共用[同一个演示插件](examples/support/mod.rs)，显示地面和旋转方块。按空格暂停或继续旋转，按 `Esc` 退出。[快速开始与截图](docs/quickstart.md)

| 示例 | 适合的工程 | 接入顺序 |
| --- | --- | --- |
| [`examples/minimal_project`](examples/minimal_project/src/main.rs) | 新建工程，或需要编辑器管理试玩的工程 | 调用 `feathrise_runtime::run(project, game)`。SDK 创建 Bevy 应用并处理启动参数和预览窗口。 |
| [`examples/minimal_project_plugin`](examples/minimal_project_plugin/src/main.rs) | 已有 Bevy `App`，需要自己配置窗口、渲染或任务池 | 安装资产插件前调用 `prepare_project`，将其返回值传给 `DefaultPlugins.set(assets)`，再添加 `ProjectRuntimePlugin` 和工程插件。 |

### 接入自己的工程

从工程目录启动时，调用 `ProjectContext::load(&directory, env!("CARGO_PKG_NAME"))` 读取 `feathrise.toml` 并校验包名和资产根。两个入口使用相同的场景加载流程。自建 `App` 的工程负责调用 `app.run()`。[完整入口代码](docs/quickstart.md#在自己的工程使用)

- **角色与相机。** 加载已保存场景后，给 `project::PrimarySceneView` 标记的主相机挂接控制器。`project::ProjectViewOrigin` 提供初始视点参考，`project::SceneRuntimeObserver` 定位附近物理和资源流送的观察点。`GameView` 只描述初始 3D 视角，玩家和移动逻辑由工程创建。
- **常驻预览。** 使用 `run` 接入「工程 3D」时，把 `Update` 和 `FixedUpdate` 中的移动、AI 等系统加入 `project::embedded::ProjectGameplay`，或使用 `project_simulation_active` 条件。编辑和窗口交接期间暂停这些系统，进入试玩后恢复。编辑器工作台与工程各有自己的 `World`，预览和返回复用同一个工程 `World`。
- **画面与设置。** `RenderSettings`、`SceneDisplaySettings` 和 `EnvironmentPreviewSettings` 提供运行时设置。工程管理配置的读取和保存，可接入公共 FPS 面板和 LOD 统计。

要为编辑器添加工具，可以单独使用 `feathrise_plugin_api` 提供的原生插件接口，无需依赖 Bevy 或编辑器源码。[插件开发说明](docs/native-plugins.md) · [计数器示例](examples/native_plugin/README.md)

### 启动模式与自定义场景加载

`run` 每次选择一种启动模式。普通运行和保存后试玩从工程目录读取启动场景。常驻视口使用编辑器提供的快照，作者预览按当前请求加载内容。两种预览模式互斥，切换工程后旧会话的消息会被拒收。

自建 `App` 时，在安装 `AssetPlugin` 前调用一次 `prepare_project`。宿主可以在 `ProjectRuntimePlugin` 之前安装 Avian 物理插件和 `HanabiPlugin`。SDK 会复用已有的物理调度、粒子插件、`SceneContentPlugin`、`SceneLoadingPlugin` 和 `GameScenePlugin`。`ProjectRuntimePlugin` 自动提交加载许可。若当前请求没有配套的关键资产清单，它会绑定一份空清单。

若宿主直接使用 `game_plugins::SceneRuntimePlugin` 并自行决定何时切场，在 `Update` 的 [`SceneLoadingSet::Prepare`](src/app/scene_loading/mod.rs) 中用 `CriticalSceneAssets::for_transition` 绑定当前请求，即使清单为空也要绑定。每帧准备时先调用 `SceneLoadingPrerequisites::block_application`，条件满足后调用 `allow_transition`。换地图或重新开局时创建新请求。新局需要丢弃驻留世界时，对新请求调用 `with_fresh_world()`。只改显示名称时保留原请求。在 `Last` 中用 `scene_loading_complete` 作为运行条件，在 `SceneLoadingSet::Finish` 前关闭加载界面。

### 给场景对象添加工程组件

在工程插件的 `build` 中引入 `feathrise_runtime::EditorComponentAppExt`，调用 `app.register_editor_component_as::<TreasureChest>("example.TreasureChest")`。工程通过 `run` 连接「工程 3D」后，选中场景中的一个摆放，在属性栏「自定义组件」中添加、编辑并保存。每个摆放有自己的字段，运行时可用 Bevy 查询读取。[宝箱示例](examples/support/treasure_chest.rs) · [注册、支持的字段和运行时行为](docs/editor-components.md)

### 独立使用角色动画

只需要角色预览或播放时，可直接依赖 [`feathrise_character`](crates/feathrise_character/src/lib.rs)。在 Bevy 资产与动画插件就绪、首次加载模型之前，安装 `character_animation::AnimationControllerPlugin`，需要换装时再安装 `wearables::WearablesPlugin`。两者共用 glTF 来源标识，独立宿主无需安装地图插件。

完整场景已经安装控制器。组合宿主可调用 `AnimationControllerPlugin::install(app)` 和 `WearablesPlugin::install(app)`，已安装的插件会直接复用。SDK 根入口和原 `feathrise_scene` 路径导出同一组类型。模型实例就绪后，用 `character_animation::resolve_controller_player` 定位该模型的播放器，再用 `ControllerBinding::new` 绑定控制器资产。场景摆放会自动完成这一步。

### 读取角色动画事件和设置一维混合

编辑器将单点和区间事件写入 GLB 的 `animations[i].extras.feathriseEvents`。安装角色动画控制器插件的工程可在控制器更新后读取实际有姿势贡献的状态通知。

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

在状态机混合规则选择一维空间并设置浮点参数，例如 `speed`。当行走和奔跑同时参与这条规则，阈值分别为 2、6 且覆盖同一区域时，在角色的 `ControllerInputs` 上调用 `inputs.set_float("speed", 3.0)`，可在 `ControllerStatus::blend_samples` 读到行走 75% 和奔跑 25% 的贡献。两种组件均从 `feathrise_runtime::character_animation` 导入。

`ControllerStatus::active_mixing_rules` 返回实际生效的规则 ID。不同层允许使用相同 ID，可用 `active_mixing_rule_indices` 在当前已采用的控制器定义的 `groups` 中定位各条规则。切换版本后需重新读取下标。

旧控制器 JSON 省略 `blend_space` 时继续按固定权重混合。Rust 代码直接构造 `StateGroup` 时，固定权重组补上 `blend_space: None`。一维组使用 `Some(BlendSpace1D { parameter, thresholds })`，阈值和成员按数组下标一一对应。

### 绑定服装和手持物

在加载身体前安装一次 `feathrise_runtime::wearables::WearablesPlugin`。作者预览已安装该插件，复合宿主可用 `app.is_plugin_added` 检查。将 `Wearables(vec!["clothes/jacket.glb".into()])` 放在身体的 `WorldAssetRoot`，改变列表即可换装，清空或移除即可脱下。路径相对项目资产目录。检查 `WearablesStatus` 的 `target`、`ready` 和 `error`，`active` 与 `parts` 表示已采用的部件。

衣物的 Scene0 只装配带 `nodes[i].extras.feathriseGarment` 的蒙皮节点。空对象表示原色，`{"hide":["Torso"],"tint":[1,0.5,0.25,1]}` 让部件遮挡身体的 Torso 节点并按 sRGB 逐通道乘色。衣物和身体的静置关节必须兼容。骨名不同时可在角色和部件上分别写入 `extras.feathriseJoint`。运行时复用当前身体实例的关节，原骨名和动作路径保持不变。

角色挂点用 `sockets::resolve` 解析到实际节点。把带 `sockets::AlignGrip(Transform::IDENTITY)` 的武器根挂到该节点下，加载完成后 `Socket_Grip` 会对齐挂点。可从根上的 `sockets::WeaponSockets` 读取该实例的剑尖和副握把。无握把时使用传入的局部变换。挂点切换、拖尾与双手持握策略由游戏决定。

旧作者预览消息省略 `garments` 时默认无服装。Rust 直接构造 `AuthorPrefab` 时增加 `garments: Vec::new()`，或填写按穿戴顺序排列的部件路径。

### 用时间轴定位工程预览

插件将 `Timeline.preview_revision` 设为同一工作台快照的 `Some(runtime.revision)` 后，宿主把游标秒数和播放状态传给正在显示的工程。工程在 `Update` 读取 `Option<Res<AuthorRuntimePreviewClock>>`，核对 `revision` 和 `kind`，按 `cursor` 定位。暂停时保持姿势。最终挂点或轨迹采样可在 `PostUpdate` 排到 `AuthorRuntimePreviewCapture` 之前。回传帧带上采样时的 `timeline_sequence`，重新提交工程预览或清空预览会移除旧时钟。仅需独立播放时用 `preview_revision: None`，旧 JSON 可省略此字段。

### 用按键触发一段演出

`minimal_project` 自带一段 3 秒的[工作室镜头](examples/minimal_project/assets/cinematics/studio.cinematic.json)。要用 `C` 键播放它，在 `examples/minimal_project/assets/project_rules.json` 中添加以下配置。已有规则时，将新条目加入原有的 `rules` 数组。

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

重新运行 `minimal_project`，按 `C`。工程发出事件，规则根据事件和目标选择演出，SDK 通过主相机播放。要改成进入某个地点时播放，可以把触发条件换成 `location.entered` 和地点 ID。工程可按场景覆盖变量和规则，用 `cinematic.finished` 衔接下一段。任务、背包和 Yarn 对白由工程接入。

[工程变量与触发规则](docs/project-rules.md) · [镜头、角色、物件与对白](docs/cinematics.md)

## 场景工程格式

| 文件 | 运行时如何使用 |
| --- | --- |
| 工程根的 `startup.scene.json` | 格式 2。`startup_scene_id` 选择启动场景。未指定时采用首个已发布场景，空目录可启动空世界。 |
| 主资产根的 `scenes/catalog.scene_catalog.json` | 按 `id` 从 `scenes` 中找到场景。`folder` 是相对于主资产根的目录。 |
| `<folder>/scene.scene_manifest.json` | 描述该场景的内容。`subscenes` 中的 `source_scene_id` 引用同一目录表中的场景。 |
| `<folder>/scene.glb` | 新场景在目录条目设置 `placements_glb: true`，保存内置网格、外部模型引用和场景动画。字段缺省或为 `false` 时，摆放从 `<folder>/placements.scene_placements.json` 读取。 |

场景目录、清单、旧摆放 JSON、传送、植被、水域和边界 JSON 使用格式 2，地表 JSON 使用格式 3。启动前可用 `validate_saved_scene` 校验指定场景。需要支持取消时，使用 `validate_saved_scene_with_check` 或 `validate_saved_startup_with_check`。

**地形与环境。** 高度地形按相机距离选择细节层级，局部体素地形支持洞穴和悬挑。场景可组合 GPU 植被、静水、河流、天气和昼夜变化。

**模型复用与热更新。** 多个摆放可以引用同一个 GLB，分别设置变换、显示和碰撞 LOD。对于可以复用的直挂网格和图元，如果只是来源版本变化，SDK 会保留原实体、附属节点和工程自定义的材质。新网格与材质就绪后整批切换，取消或发现网格已被其他系统接管时保留当前状态。完整场景换源和静态碰撞重建会先准备新批次，再一起切换。

**场景加载。** `game_plugins::SceneRuntimePlugin` 装配场景、环境和渲染。普通运行和保存后试玩会等待主相机的不透明和透明度裁剪材质完成颜色管线编译，再显示场景。等待期间继续加载资源。

## 功能特性

| 特性 | 作用 |
| --- | --- |
| `raytracing`（默认） | 编入光追能力，实际启用取决于工程设置和设备支持 |
| `default_font`（默认） | 内嵌 Noto Sans CJK 默认字体与 OFL 文本 |
| `asset_pak` | 读取编辑器导出的 PAK 基础包及增量资产快照 |
| `embedded_assets` | 通过 `bevy_embedded_assets` 将本次导出资产编入程序，同时启用 `asset_pak` |
| `dlss`、`dlss_frame_generation`、`rtx_rendering` | DLSS、Vulkan 与光追集成组合，[构建前提](crates/feathrise_frame_generation/README.md)分别覆盖 NGX 与 Streamline |
| `fsr`、`fsr3_upscaling`、`fsr3_frame_generation` | FSR 超分和帧生成组合。帧生成需显式提供原生 ZIP，或用包内脚本显式源码准备 |
| `function_hotpatch` | 接入 DX 的函数体热更新。支持兼容 Debug 工程在编辑态更新已登记的无参纯数值函数 |
| `dynamic_linking` | 启用 Bevy 开发动态链接 |
| `test_panel` | 为工程调试面板引入光追相关依赖，具体界面由工程提供 |
| `physics_debug`、`initial_items` | 兼容旧特性名 |
| `validation` | 启用工程验收及报告 |

需要验收报告的工程构建启用 `feathrise_runtime/validation`。工程启动和公共运行装配分别位于根包的 `project`、`app` 模块，沿用同一功能开关。

编辑器按导出选择启用 `feathrise_runtime/asset_pak` 或 `feathrise_runtime/embedded_assets`，普通外置资产无需额外特性。两者在 Bevy 启动前将完整快照校验并展开到系统临时目录，之后仍使用同一文件资产源。首次启动需要可写缓存和快照对应的磁盘空间。固定旧 Git 修订的工程需要同时更新 SDK 提交与工程锁文件，不能仅增加构建参数。

启用 `default_font` 时，运行库通过 crates.io 依赖 `feathrise_font` 总包。总包在编译期拼回原件并校验 SHA-256。OFL 原文随字体包及运行库提供。`DefaultFontPlugin` 在 Bevy `DefaultPlugins` 后安装，只替换 Bevy 自带默认字体，保留工程已提供的默认字体与控件显式字体。字体编入程序，运行时不读取源码目录。需要自定字体的工程可设置 `default-features = false`，再按需开启 `raytracing` 等特性。

## 构建与运行前提

当前源码使用 Bevy 0.20.1、wgpu 30.0.1 和 Rust 1.97.1 或更新版本。Windows 使用 MSVC。当前 `Cargo.toml` 中的包版本为 `0.2.0`。选用 SDK 时应核对工程实际依赖的源码修订和配套补丁。[已发布版本接入](docs/crates-io.md) · [Windows CI](docs/ci.md)

### 使用本地源码

在编辑器生成的工程中，直接使用工程根目录的 `Cargo.toml` 和锁文件。手动接入同级 SDK 源码时，在工程中加入路径依赖。

```toml
[dependencies]
feathrise_runtime = { path = "../feathrise_runtime" }
```

Cargo 只采用工作区根清单或显式配置提供的补丁。使用路径依赖的工程还需在自己的工作区配置配套的 `avian3d`、`bevy_anti_alias`、`bevy_core_pipeline`、`bevy_extract`、`bevy_render`、`dlss_wgpu`、`wgpu-ffx` 和 `wgpu-hal`。

单独开发 SDK 与同级 `feathrise_patches` 时，在 `feathrise_runtime/` 中使用本地补丁配置和独立锁，保留仓库根目录的 `Cargo.lock`。

```powershell
$localCargo = @('--config', '../feathrise_patches/.cargo/config.toml', '--config', "resolver.lockfile-path='.local/sdk/Cargo.lock'")
cargo @localCargo fetch
cargo @localCargo check --locked -p feathrise_runtime
```

与编辑器一起开发时，在 `feathrise/` 配置 `.cargo/local-dev.toml`，让编辑器使用同级的 `feathrise_runtime/` 和 `feathrise_patches/`。[本地修改](docs/crates-io.md#本地修改) · [编辑器本地源码联调](https://github.com/feathrise/feathrise#本地源码联调)

### 可选的图形组件

FSR 帧生成使用 `FEATHRISE_FSR3_PACKAGE` 指定已有本地 ZIP 时，只校验、解包并链接修订 DLL 与桥接静态库，无需 AMD/Vulkan SDK、CMake 或为 FSR 编译 C++。没有原生包时，可按 [FSR 准备说明](crates/feathrise_fsr3_frame_generation/prebuilt/README.md)用公开包内脚本显式源码构建。这条路径需要对应 SDK 与原生构建工具。运行机器需要适用的 Vulkan 显卡驱动和 Microsoft Visual C++ 2015–2022 x64 运行库。当前 FSR 仍为实验功能，编译检查不代表完整 GPU 和画面验收。可选 DLSS 的 DLSS SDK、LLVM／Clang、Vulkan、MSVC 以及帧生成所需的 Streamline 前提见 [DLSS 构建说明](crates/feathrise_frame_generation/README.md)。

## 单包与仓库集成测试

各包的测试只读取包内文件。跨包着色器测试集中在 `tests/workspace`。在 SDK 根目录沿用[本地源码配置](#使用本地源码)，在同一个 PowerShell 会话中执行以下命令。

```powershell
cargo @localCargo test --locked -p feathrise_sdk_workspace_tests --lib
```

默认测试无需 GPU，真实 GPU 专项需另行运行。范围与执行前提见 [仓库集成测试](tests/workspace/README.md)。SDK 作者视图窗口测试默认把截图写到本 SDK 的 `target/validation/author-view-window-msaa/`，`FEATHRISE_AUTHOR_VIEW_GPU_DIR` 可显式覆盖。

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
  crates/
    feathrise_scene_core/      场景状态、视图、输入与实例驻留
    feathrise_scene_content/   场景文件格式、GLB 摆放与资源定义
    feathrise_character/       动画控制器、重定向、服装与骨骼挂点
    feathrise_scene/           实例加载、子场景、碰撞、LOD 与热更新
    feathrise_project_rules/   工程变量、地点事件与触发规则
    feathrise_cinematic/       演出时间轴、播放与定帧摄影协议
    feathrise_editor_protocol/ 工程预览与编辑器进程通信
    feathrise_plugin_api/      原生作者插件接口
    feathrise_fsr3_frame_generation/
      build.rs                Cargo 构建入口
      scripts/                显式源码重建辅助脚本
      prebuilt/               原生包锁与消费说明
  docs/                       最小使用示例与本仓 CI 说明
  THIRD_PARTY_NOTICES.md       随源码使用的第三方许可入口
```

## 升级兼容

升级 SDK 后，仍使用已移除 `PlayerInitData`、`controls`、`player` 等旧接口的工程需要显式迁移自己的源码与依赖。公共入口不再读取旧 `player_start.player_start.json` 来创建角色。固定原生包的 C ABI、文件名和身份协议按对应包说明保持兼容。

## 许可

自有源码采用 [MIT](LICENSE-MIT) 或 [Apache-2.0](LICENSE-APACHE)，由使用者任选其一。第三方组件继续遵循 [各自原许可](THIRD_PARTY_NOTICES.md)。
