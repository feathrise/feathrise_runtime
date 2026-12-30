# crates.io 接入与本地开发

自有源码及各子包采用 MIT OR Apache-2.0，第三方组件保留原许可。

场景工程使用[配套源码与补丁](quickstart.md)。当前 Cargo 包版本为 `0.2.0`，配套 Bevy 0.20.1 和 wgpu 30.0.1。下文的 crates.io 配方仅供历史工程使用。

SDK 工作区有 41 个成员。根包和 37 个子库可发布。集成测试包和两个最小工程设有 `publish = false`，原生插件示例使用独立工作区。字体总包与三个分片单独发布。

- 根包的 `project` 负责工程启动，`app` 负责运行装配。`feathrise_scene_core` 提供 `constants`、`view`、`state`、`input` 和 `residency`。场景数据、GLB 读写与保存事务的分工见[目录](../README.md#目录)。
- `feathrise_project_rules` 提供工程变量和触发规则。编辑器和帧生成包共用无依赖的 `feathrise_runtime_manifest` 识别原生运行库。
- 作者插件通过路径依赖 `feathrise_plugin_api`，按需添加运行库和补丁。作者工具与进程通信协议各自独立。[插件开发](native-plugins.md)

## 发布前检查

使用 Rust 和 Cargo 1.97.1 或更新版本。在独立检出中同步清单和公开 `Cargo.lock`，确认补丁的 Git 修订后，从 SDK 根目录运行以下命令。

```powershell
cargo metadata --locked --format-version 1 | Out-Null
cargo package --workspace --exclude feathrise_sdk_workspace_tests --exclude minimal_project --exclude minimal_project_plugin --registry crates-io --no-verify --locked
```

Cargo 按普通依赖和构建依赖顺序为 38 个包生成归档。`--no-verify` 跳过归档阶段的编译。预检未提交的改动时可加 `--allow-dirty`。[Cargo 打包说明](https://doc.rust-lang.org/cargo/commands/cargo-package.html)

分别检查默认和验收构建。

```powershell
cargo check --locked -p feathrise_runtime
cargo check --locked -p feathrise_runtime --features validation
```

发布前在独立目录核对归档内的源码和测试输入，用解包后的源码与配套 Git 补丁编译消费工程。发布后从 crates.io 下载对应版本复验。

## 手动发布

确定版本后，在干净的 SDK 检出中按依赖顺序发布到 crates.io。字体沿用 `feathrise_font = "=0.1.1"`。

```powershell
cargo publish --workspace --exclude feathrise_sdk_workspace_tests --exclude minimal_project --exclude minimal_project_plugin --registry crates-io --locked --no-verify
```

仅在已通过解包编译时使用 `--no-verify`。crates.io 凭据须有全部待发布包的发布权限。[Cargo 发布说明](https://doc.rust-lang.org/cargo/commands/cargo-publish.html)

## 外部工程

在工作区根清单声明 SDK 版本和八项补丁。依赖库中的 `[patch]` 不会向上传递。

### 历史 SDK 0.2.0 / Bevy 0.20.1

这份配置用于沿用地图格式的已发布 SDK。应用若直接依赖 Bevy，应同时固定到 `=0.20.1`。

```toml
[dependencies]
feathrise_runtime = "=0.2.0"

[patch.crates-io]
avian3d = { git = "https://github.com/feathrise/feathrise_patches.git", rev = "019fd1fe13ed9107d17b360b8f5a3df61bfc139a" }
bevy_anti_alias = { git = "https://github.com/feathrise/feathrise_patches.git", rev = "019fd1fe13ed9107d17b360b8f5a3df61bfc139a" }
bevy_render = { git = "https://github.com/feathrise/feathrise_patches.git", rev = "019fd1fe13ed9107d17b360b8f5a3df61bfc139a" }
bevy_core_pipeline = { git = "https://github.com/feathrise/feathrise_patches.git", rev = "019fd1fe13ed9107d17b360b8f5a3df61bfc139a" }
bevy_extract = { git = "https://github.com/feathrise/feathrise_patches.git", rev = "019fd1fe13ed9107d17b360b8f5a3df61bfc139a" }
wgpu-hal = { git = "https://github.com/feathrise/feathrise_patches.git", rev = "019fd1fe13ed9107d17b360b8f5a3df61bfc139a" }
dlss_wgpu = { git = "https://github.com/feathrise/feathrise_patches.git", rev = "019fd1fe13ed9107d17b360b8f5a3df61bfc139a" }
wgpu-ffx = { git = "https://github.com/feathrise/feathrise_patches.git", rev = "019fd1fe13ed9107d17b360b8f5a3df61bfc139a" }
```

### 历史 SDK 0.1.0 / Bevy 0.19.1

```toml
[dependencies]
feathrise_runtime = "=0.1.0"

[patch.crates-io]
avian3d = { git = "https://github.com/feathrise/feathrise_patches.git", rev = "3c251d3530980b66e49b4748769db36ae9c6bd5a" }
bevy_anti_alias = { git = "https://github.com/feathrise/feathrise_patches.git", rev = "3c251d3530980b66e49b4748769db36ae9c6bd5a" }
bevy_render = { git = "https://github.com/feathrise/feathrise_patches.git", rev = "3c251d3530980b66e49b4748769db36ae9c6bd5a" }
bevy_core_pipeline = { git = "https://github.com/feathrise/feathrise_patches.git", rev = "3c251d3530980b66e49b4748769db36ae9c6bd5a" }
wgpu-hal = { git = "https://github.com/feathrise/feathrise_patches.git", rev = "3c251d3530980b66e49b4748769db36ae9c6bd5a" }
parley = { git = "https://github.com/feathrise/feathrise_patches.git", rev = "3c251d3530980b66e49b4748769db36ae9c6bd5a" }
dlss_wgpu = { git = "https://github.com/feathrise/feathrise_patches.git", rev = "3c251d3530980b66e49b4748769db36ae9c6bd5a" }
wgpu-ffx = { git = "https://github.com/feathrise/feathrise_patches.git", rev = "3c251d3530980b66e49b4748769db36ae9c6bd5a" }
```

所有补丁使用同一 Git 地址和配套的完整提交号，Cargo 自动拉取源码。首次运行 `cargo check` 生成锁，再用 `cargo check --locked` 复验。通过 `cargo metadata --format-version 1` 确认 SDK 包来自 crates.io、补丁来自固定 Git 提交、工程使用本地路径。分别检查默认特性、关闭默认特性及可选原生组件。

## 可选 Windows 原生能力

默认 `raytracing` 和 `default_font` 无需 DLSS 或 FSR 厂商 SDK。`rtx_rendering` 需要 DLSS SDK、Vulkan SDK、LLVM／Clang 和 MSVC，`dlss` 与 `dlss_frame_generation` 另需 Streamline 2.12.0。`DLSS_SDK`、`LIBCLANG_PATH`／`CLANG_PATH`、`STREAMLINE_SDK` 和 `VULKAN_SDK` 的设置见 [DLSS 构建说明](../crates/feathrise_frame_generation/README.md)。

FSR 帧生成用 `FEATHRISE_FSR3_PACKAGE` 指定本地 ZIP。普通构建不下载原生包。从源码构建需设置 `FEATHRISE_FSR3_BUILD_FROM_SOURCE=1`、`FIDELITYFX_SDK`、`VULKAN_SDK` 和 `FEATHRISE_FSR3_PATCH_ROOT`。可用 `FEATHRISE_FSR3_SOURCE_BUILD_ROOT` 指定短路径，避开 MSVC 头文件路径长度限制。[FSR 准备步骤与补丁版本](../crates/feathrise_fsr3_frame_generation/prebuilt/README.md)

## 本地修改

将 SDK 与配套的 `feathrise_patches` 同级检出，在 SDK 根目录运行 [README 的联调命令](../README.md#使用本地源码)。首次从公开锁复制 `.local/sdk/Cargo.lock`，以后只更新这份独立锁。补丁仓在其他位置时调整 `$patch` 路径。

工程可用 `feathrise_runtime = { version = "0.2.0", path = "../feathrise_runtime" }`，固定 Bevy 0.20.1 并加载 `feathrise_patches/.cargo/config.toml`。SDK 子库也用 `version + path`，打包时 Cargo 移除路径，改用 registry 版本。

[编辑器联调](https://github.com/feathrise/feathrise#本地源码联调)使用编辑器自己的覆盖配置和独立锁。[Windows CI](ci.md) 默认用公开锁，手动指定 `FEATHRISE_PATCH_REV` 时才检出补丁仓并使用独立锁。
