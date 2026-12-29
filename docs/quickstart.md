# 运行 SDK 示例

检出 SDK 后进入源码目录。Cargo 按清单和锁获取固定版本的 Bevy 补丁。

```powershell
git clone https://github.com/feathrise/feathrise_runtime.git
cd feathrise_runtime
```

进入下面任一示例工程目录，执行 `cargo run --locked`。

| 工程目录 | 启动入口 | 装配方式 |
| --- | --- | --- |
| `examples/minimal_project/` | [`src/main.rs`](../examples/minimal_project/src/main.rs) | 调用 `feathrise_runtime::run`，由 SDK 装配 Bevy App，工程提供玩法插件。 |
| `examples/minimal_project_plugin/` | [`src/main.rs`](../examples/minimal_project_plugin/src/main.rs) | 自建 `App`，调用 `prepare_project`，配置窗口后添加 `ProjectRuntimePlugin`。 |

两个示例都显示地面、旋转方块和中文提示。按空格暂停或继续旋转，按 Esc 或关闭窗口退出。它们只依赖本 SDK 和 Bevy，使用程序生成的几何。首次构建需要 Rust 1.97.1 或更新版本、MSVC 工具链及 Cargo 依赖。图形运行需要适用驱动。

共用的演示插件在空场景里创建一个 `PrimarySceneView`。加载已保存场景的工程应初始化场景已有的主相机，避免叠加第二台窗口相机。[共用场景](../examples/support/mod.rs)

每个示例都有自己的 `Cargo.toml`、`feathrise.toml`、`src/` 和 `assets/`。各自的 `assets/` 包含空场景目录及建筑、院落、植被、地表、水体和世界环境的中性配置。两个示例共用 SDK 工作区的 `Cargo.lock` 和 `target/`。

## 默认字体与特性

默认特性是 `raytracing` 与 `default_font`。前者编入光追能力，实际启用仍受设置与设备支持约束。后者提供运行时安装的 `DefaultFontPlugin` 与内嵌中文字体。工程自带的默认字体或显式字体句柄仍优先。

关闭默认光追能力、保留中文字体：

```powershell
cargo run --locked --no-default-features --features default_font
```

完全关闭 SDK 默认特性：

```powershell
cargo run --locked --no-default-features
```

第二种使用 Bevy 自带字体，示例相应显示英文。`--no-default-features` 只关闭本 SDK 默认功能，不关闭整个 Bevy。FSR 与 DLSS 组合及其构建前提见 [README 功能特性](../README.md#功能特性)。

两个示例都接受 `--capture`，输出到已有目录中的新 PNG 文件。

```powershell
cargo run --locked -- --capture "$env:TEMP/feathrise-minimal.png"
```

截图模式预热后请求真实窗口 GPU 回读，再保存并正常退出。45 秒内未收到回读会失败。输出路径以启动目录为基准，并要求新的文件名。

## 在自己的工程使用

用 Feathrise 创建场景工程时，将 `sdk-source.toml` 指向配套 SDK 与补丁源码。编辑器会生成根依赖、补丁、空资产目录及工程描述，工程只编译 SDK 和自身代码。

联调当前 Bevy 0.20.1 源码时，在工程根的 `Cargo.toml` 使用路径依赖，并按[本地修改](crates-io.md#本地修改)载入同级补丁配置。

```toml
[dependencies]
bevy = "=0.20.1"
feathrise_runtime = { version = "0.2.0", path = "../feathrise_runtime", default-features = false, features = ["default_font"] }
```

Cargo 补丁配置写入消费工程根清单。首次生成锁文件后，再用 `cargo check --locked` 复验。

编辑器创建的工程入口使用实际 `ProjectContext::load`，例如：

```rust
use bevy::prelude::*;
use feathrise_runtime::ProjectContext;

struct MyGame;
impl Plugin for MyGame {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, || info!("我的工程已启动"));
        // 在这里注册自己的玩法、相机控制和界面系统。
    }
}

fn main() -> Result<(), String> {
    let directory = std::env::current_dir().map_err(|error| error.to_string())?;
    let project = ProjectContext::load(&directory, env!("CARGO_PKG_NAME"))?;
    feathrise_runtime::run(project, MyGame)
}
```

`load` 从工程的 Cargo 清单目录向上最多查找 16 层 `feathrise.toml`，验证 `format=2`、`game_entry={"kind":"saved-world","version":1}`、匹配的 `package` 和 `cargo_manifest`，以及 1～16 个真实资产目录与独立 `editor_data` 路径。SDK 仍可读取尚未经过编辑器迁移的旧 `editor-project.json`，但新工程和示例只使用 `feathrise.toml`。路径不能跳出工程或经过符号链接；`name`、`id` 也必须有效。`run` 随后读取主资产根的 `scenes/catalog.scene_catalog.json`：空目录允许空世界；工程根的 startup.scene.json 保存可选启动场景。未设置时采用首个已发布场景。

两个仓内示例都通过 `ProjectContext::load` 从启动目录读取各自的工程清单。`CARGO_PKG_NAME` 在工程源码中展开，用于校验清单的 `package`。显式构造上下文的工程需要自行提供有效、规范化的工程根、非空资产根及公共目录文件。

### 工程自行装配 Bevy App

独立运行的工程可以在 `main` 中用下面的代码替换 `run(project, MyGame)`。`prepare_project` 校验启动场景和资产根，在 Bevy 初始化 `AssetPlugin` 前把资产源注册到这个 `App`。宿主可以修改返回的 `AssetPlugin`，也可以配置 `WindowPlugin`、`RenderPlugin` 和任务池。

```rust
use feathrise_runtime::{ProjectRuntimePlugin, prepare_project};

let mut app = App::new();
let assets = prepare_project(&mut app, &project)?;
app.add_plugins(DefaultPlugins.set(assets).set(WindowPlugin {
    primary_window: Some(Window {
        title: "我的工程".into(),
        ..default()
    }),
    ..default()
}))
.add_plugins((ProjectRuntimePlugin, MyGame));
match app.run() {
    AppExit::Success => Ok(()),
    exit => Err(format!("工程退出失败：{exit:?}")),
}
```

运行时插件复用宿主已安装的 Avian 物理和 Hanabi 粒子插件，需要时安装 SDK 的默认组合。自定义物理组合用于场景热重载时，应保留对 `ColliderCachePlugin` 的禁用，避免用旧碰撞形状替代重新加载的模型。此入口的主窗口呈现模式由宿主管理。编辑器管理的预览进程继续使用 `run(project, plugin)`，由它处理启动参数和窗口交接。

#### 直接接入地形子库

使用当前源码的 `GameScenePlugin` 会装配地形规划、分页和体积流送。只需在工具里检查保存配置时，可直接调用 `feathrise_scene::validate_layered_collision_settings`，无需创建 Bevy 应用。原来从 `feathrise_scene_world` 导入该函数的代码请改用上述入口，或直接使用 [`feathrise_scene_terrain::layered::validate_layered_collision_settings`](../crates/feathrise_scene_terrain/src/layered/planning.rs)。完整规划可能随地形规模增长，请在保存任务中执行。

如果宿主自行装配底层任务，可调用 [`feathrise_scene_terrain::install`](../crates/feathrise_scene_terrain/src/lib.rs)。要替换个别回调时，可从下表的默认值开始，保留其余实现。

| 任务类型 | `feathrise_scene_terrain` 中的默认值 | 自行构造时新增的字段 |
| --- | --- | --- |
| `LayeredChunkJobs` | `layered::CHUNK_JOBS` | `prepare` |
| `HeightPageJobs` | `pages::HEIGHT_PAGE_JOBS` | `authored`、`refresh`、`needs_pages` |
| `VolumeJobs` | `volume::VOLUME_JOBS` | `focus`、`demand` |

#### 独立接入角色动画

使用包含 `feathrise_character` 的 SDK 源码时，独立角色预览工具可以直接依赖角色库，无需装配 `ProjectRuntimePlugin` 或地图插件。工具的 `Cargo.toml` 沿用上文的本地补丁配置，并声明以下依赖。

```toml
[dependencies]
bevy = "=0.20.1"
feathrise_character = { path = "../feathrise_runtime/crates/feathrise_character" }
```

先用 `DefaultPlugins` 启用资产、glTF 和动画支持，在首次加载模型前安装所需插件。

```rust
use bevy::prelude::*;
use feathrise_character::{character_animation, wearables};

let mut app = App::new();
app.add_plugins(DefaultPlugins);
character_animation::AnimationControllerPlugin::install(&mut app);
wearables::WearablesPlugin::install(&mut app); // 需要换装时安装。
```

收到当前模型的 `WorldInstanceReady` 后，用 `character_animation::resolve_controller_player(world, root)` 取得播放器。将 `*.animation_controller.json` 加载为 `Handle<character_animation::ControllerAsset>`，再把 `character_animation::ControllerBinding::new(handle, player)` 挂到模型根实体。换装时在同一根实体上设置 `wearables::Wearables`，按顺序传入装备 GLB 的资产路径。

如果目标 GLB 带有可用的骨骼约束，控制器采用动画图后会在绑定实体上安装 `character_animation::PoseRig`。可在 `PostUpdate` 中把交互系统排在 `PoseStep::Ground` 后、`PoseStep::Primary` 前，调用 `rig.match_fk(actor, row, &mut work)` 匹配该帧的朝向或 IK 姿势。`work` 的类型为 `WorkingPose`。将返回值写入 `rig.inputs[row]`，再用 `PoseTarget::Entity`、`World` 或 `Model` 指定跟随目标。行号按文件中的约束顺序从零开始。令 `blend_seconds` 大于零后，把 `weight` 调到零或删除目标实体即可平滑回到原动作。暂停不推进过渡，传送后可调用 `rig.reset()` 清除历史。已烘焙片段以非零权重参与混合时跳过模型约束。

**弹簧与身体碰撞**　可在 GLB 根的 `extras.feathriseRig` 中设置以下配方。示例使用 7 号挂件跟随 6 号目标，1 号节点为头部球心，2 和 3 号为躯干胶囊的两个端点。请按目标模型的节点编号和单位调整。

```json
{
  "controllers": [],
  "constraints": [
    { "node": 7, "target": 6, "enabled": true, "weight": 1.0,
      "kind": { "type": "spring", "stiffness": 100.0, "damping": 16.0 } }
  ],
  "colliders": [
    { "start": 1, "radius": 0.16 },
    { "start": 2, "end": 3, "radius": 0.24 }
  ]
}
```

省略 `colliders` 时不计算身体接触。半径必须为正有限数。没有 `end` 或两端位置重合时按球处理。所有启用的弹簧共享这组碰撞体，端点及辅助父级不得依赖受控弹簧。程序化绑定用 `feathrise_character::rig::Plan::with_colliders` 传入 `Vec<BodyCollider>`，按 `plan.required()` 提供实际节点映射。无碰撞的计划继续用 `Plan::new`。直接构造 `RigDefinition` 时可用 `..Default::default()` 补空列表。

运行时在 `PoseStep::Grip` 后使用当前身体姿势做离散点接触，只有 `PoseStep::Commit` 成功后才发布运动历史。通过 `PoseWrites::committed(actor)` 查询本帧提交结果。目标挂点或其祖先换源时只重置相关弹簧。将该行权重设为零可回到关键帧，重新启用从当前目标起步。暂停用 `rig.paused` 保持速度，换落点时在下一次主骨求解前调用 `rig.reset()`。直接使用离线求解器时分别传 `Clock::Paused`、`Clock::Advance(dt)` 或 `Clock::Reset`。这些碰撞体不参与玩法物理，也不做衣料面片或帧间扫掠检测。

使用 `feathrise_scene::GameScenePlugin` 的工程已自动安装控制器，并为配置了控制器的场景摆放绑定播放器。`feathrise_scene` 和 `feathrise_runtime` 下原有的 `character_animation`、`wearables` 模块仍导出相同类型。在同一个 `App` 上重复调用 `install` 会复用已安装的插件。

控制器准备外部 GLB 动作时会读取目标文件保存的人形映射。自建动画图也可使用 `feathrise_character::animation_retarget`。原先调用 `detect_anim_root_name` 和 `retarget_clip` 的工程改用 `adapt_clip(clip, source, target, rig.targets(), false)`。从来源 GLB 的场景资产调用 `Skeleton::from_asset` 取得 `source`。用 `character_animation::ControllerRig::try_capture` 捕获当前播放器，从 `rig.skeleton()` 取得目标静置快照 `target`，由 `rig.targets()` 提供实际路径和 `AnimationTargetId`。同文件动作保留原变换。跨骨架适配只转移原地旋转，使用目标自身的骨长。找不到唯一目标或缺少必要部位时返回错误，调用方应保留上一份可用的图。

##### 按手脚末端修正人形姿势

开发版的 `feathrise_scene_content::humanoid::retarget::contact` 提供模型空间的末端校正。调用方加载角色、武器和动作，建立 `Mapping` 后按各自模型的节点编号调用 `Limb::bind`。输入上臂、前臂、手腕或大腿、膝、踝的三个关节和可选挂点名。用 `Limb::mount` 取得当前末端矩阵。把当前帧局部变换、目标变换和关节限位函数传给 `Limb::solve`，读取返回的实际末端矩阵 `after`、残差 `residual`、骨长边界 `clamped` 和限位 `limited`。

将武器 Scene0 的节点名和模型空间静置矩阵传给 `Grip::read`。主手求解后调用 `grip.off_hand(result.after)`，用返回的变换解副手。主握把 `Socket_Grip` 必须唯一。没有 `Socket_OffHand` 时返回 `Ok(None)`，可保留原副手姿势。若分阶段调用 `rig::Pose::solve`，在同一帧的 `Phase::Primary` 后修正手脚，再执行 `Phase::Secondary`，全部成功后才发布历史。接触接口自身不播放动作，也不安装运行时系统。

##### 速度、方向和落脚同步

在控制器定义中为二维混合规则设置两个不同的浮点参数 ID。速度采样值非负，每档可用多个方向，零速最多一个待机点。角度相对角色朝向，正前方为 0°，向右为正，−22.5° 与 337.5° 等价。先让规则成员同时播放，例如用 `ControllerInputs::set_next` 指定主体状态，再用 `set_overlays` 传入其余成员的层与状态 ID。在绑定实体的 `ControllerInputs` 上按实际参数 ID 更新输入。

```rust
use feathrise_character::character_animation::ControllerInputs;

fn update_movement(inputs: &mut ControllerInputs, speed: f32, heading_degrees: f32) {
    inputs.set_float("speed", speed);
    inputs.set_float("heading", heading_degrees);
}
```

一维和二维空间都可设置 `FootSync`。同一角色内，同组的循环动作按 `FootMarkers` 对齐。把左右落地时刻各除以片段时长，得到两个互异的 `[0, 1)` 相位。标记按成员顺序排列，留为 `None` 的动作独立计时。控制器求值后读取 `ControllerStatus::blend_samples`，按 `rule`、`region`、`member` 区分本帧实际写入的非零 `weight`。同一动作在不同区域的权重应分开看。`direction_degrees` 是输入角度，`support_phase` 为同步相位，0 表示左脚落地，0.5 表示右脚落地。控制器换代后，按新采用的定义重新匹配下标。

原有一维 JSON 仍使用 `parameter` 和 `thresholds`，可省略 `direction` 和 `sync`。`BlendSpace1D` 保留为 `BlendSpace` 的类型别名。原先仅写两个字段的 Rust 结构体字面量须补上 `..Default::default()` 或显式填写这两个可选字段。

##### 复用姿势混合图

混合图和规则都保存在同一份 `ControllerDefinition` 中。使用 `feathrise_character::character_animation` 下的类型。加载控制器后在 `ControllerAsset::definition()` 取得定义，用 `definition.blend_graph(rule)` 查询某条 `StateGroup` 绑定的输出图。若主体规则 ID 为 `ensemble`，在绑定实体的 `ControllerInputs` 上调用 `set_next("ensemble")` 点播。也可以让成员同时播放，按原有规则优先级匹配。读取 `ControllerStatus::active_mixing_rule_indices` 时在本次采用的定义里查 `groups`。

程序生成时，将 `BlendGraph` 放入 `blend_graphs`，用 `BlendBinding { layer, rule }` 绑定规则。每个 `BlendNode` 有图内唯一的 ID 和画布位置。用 `BlendOp::Member` 引用原层和状态 ID，或用 `BlendOp::Subgraph` 引用另一张图的 ID。用 `BlendLink` 将两路输出接到 `BlendOp::Mix` 的 `BlendPort::A` 和 `BlendPort::B`，再将结果接到唯一 `BlendOp::Output` 的 `BlendPort::Pose`。引用到的状态集合须与规则成员一致。调用 `ControllerDefinition::validate()` 可在加载前检查端口、绑定和循环路径。

例如，先混合下身移动和上身挥剑，再用 `BlendOp::Mix { blend: GroupBlend::Add, factor: 0.25 }` 将 B 口的呼吸增量叠到 A 口的混合结果上。固定成员权重都为 1 时，呼吸贡献为 0.25。一维和二维输入仍按原阈值取样。`ControllerStatus::blend_samples` 的每项用 `additive` 区分普通和增量，同一成员可能有两项。只有普通贡献参与步频，成员的时间和事件共用。

旧 JSON 可省略 `blend_graphs`，空图列表写回时省略。带图的文件需要支持该字段的 SDK。旧 Rust 代码构造 `ControllerDefinition` 时补 `blend_graphs: Vec::new()`，也可用 `..ControllerDefinition::empty()` 补齐缺省字段。手写 `BlendSampleStatus` 时须填写 `additive`，普通样本填 `false`。

### 生成网格和检查蒙皮属性

当前源码可用 `use feathrise_runtime::mesh;` 导入网格工具，无需注册场景插件。直接接入子包时，几何校验、面角展开和蒙皮检查只需 `feathrise_mesh_core`。需要生成 Bevy `Mesh` 时使用 `feathrise_mesh`，它也导出同一套基础接口。使用发行版时，请先确认所用版本提供相应模块或子包。处理 GLB 时，工程需自行加载文件，从 `Assets<Mesh>` 取得网格，并按需装配材质、骨架和场景实例。

- 用 `mesh::EditableMeshGeometry::from_plane_size_mm([2000, 1000])?` 创建 2 米 × 1 米的平面。将返回值传给 `mesh::editable_mesh_mesh(geometry)` 可生成 Bevy `Mesh`。只需三角形数据时，`mesh::expand_triangles(&geometry)` 返回米制位置、法线和包围盒，可调用结果的 `indices()` 取得顺序索引。
- `mesh::has_complete_skinning_attributes(&mesh)` 检查关节索引和权重是否同时存在，骨架绑定需另行核对。`mesh::has_any_skinning_attribute(&mesh)` 在任一属性存在时即返回 `Ok(true)`。
- 静态 LOD 和三维地形碰撞还要排除形态目标。仅在 `mesh::has_skin_or_morph_targets(&mesh)` 返回 `Ok(false)` 时继续检查三角形拓扑等条件。三个属性检查都返回 `Result<bool, MeshAccessError>`。CPU 数据已移交渲染端时，读取错误不能当作属性缺失。
