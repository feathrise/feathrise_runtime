# Windows FSR 帧生成预编译包

启用 `fsr3_frame_generation` 或 `fsr` 时，先准备匹配 [package.lock.json](package.lock.json) 的原生 ZIP，再显式传入绝对路径：

```powershell
$env:FEATHRISE_FSR3_PACKAGE = (Resolve-Path 'C:/path/feathrise-fsr3-fg-windows-x86_64-msvc.zip').Path
cargo check --locked -p feathrise_runtime --features fsr
```

目标为 `x86_64-pc-windows-msvc`，桥接使用动态 CRT 和 ABI 1。构建只读取本地 ZIP，校验长度、SHA-256 和接口源码指纹后链接。解包缓存默认位于 `%LOCALAPPDATA%/Feathrise/native`，可通过 `FEATHRISE_NATIVE_CACHE` 指定。

## 包与身份协议

`package.lock.json` 固定 `schema_version`、`package_id`、目标、`crt`、归档文件名、字节数、SHA-256 和 `native_manifest_sha256`。当前包为 `fsr3-1.1.4-bl5-vulkan-lifetime-ui-1-abi1`。升级时同步发布新包并更新 SDK 锁文件。

ZIP 根目录只允许下表中的八个文件，拒绝路径穿越、子目录、重名和额外文件。

| 文件 | 职责 |
| --- | --- |
| `amd_fidelityfx_vk.dll` | 用已校验的官方 SDK 源码和独立补丁构建的运行库 |
| `manifest.json` | 原 SDK、补丁、许可及修订产物身份 |
| `LICENSE-FidelityFX-SDK.txt` | AMD MIT 许可完整文本 |
| `v1.1.4-vulkan-lifetime.patch` | 独立补丁仓维护的源码修订 |
| `source-manifest.json` | 固定官方源码、API 和工具输入清单 |
| `README.md` | 原来源、修订与运行交付说明 |
| `rpg_fsr3_frame_generation_bridge.lib` | 编入 Rust 程序的预编译桥接静态库 |
| `native-package.json` | 目标、CRT、桥接 ABI、逐文件身份与源码输入指纹 |

Cargo 子库更名后仍使用原生库文件名 `rpg_fsr3_frame_generation_bridge.lib`，C ABI、修订版本和二进制均不变。

先用本地锁验证归档 SHA-256，再读取 `native-package.json`。清单固定包身份、目标、动态 CRT 和 `bridge_abi`，并记录其余七个文件的长度与 SHA-256。

接口指纹覆盖 `src/native/fsr3_frame_generation_bridge.cpp`、同目录的 `fsr3_present_images.h`、`fsr3_present_submit.h`、`fsr3_runtime_identity.h`、`fsr3_ui_resources.h`，以及 `src/native.rs`、`src/runtime_identity.rs`。按 UTF-8 读取，仅将 CRLF 转为 LF 后计算 SHA-256。`runtime_package.rs` 另行核对 DLL 的 SDK、补丁及许可来源。

- **首次解包**　先解入私有暂存区。归档长度与哈希、八个文件的名称与内容、目标、CRT、ABI 和源码指纹全部匹配后，才原子发布缓存。
- **复用缓存**　先用锁中的 `native_manifest_sha256` 验证 `native-package.json`，再复查文件。拒绝残缺、混有未知文件或未完成解包的目录。
- **链接**　将桥接库复制到本次构建的 `OUT_DIR`，复查 SHA-256 后链接此副本。校验失败会报错，不回退到源码编译，也不覆盖未知目录。

## 运行交付

桥接 `.lib` 只用于链接。运行时按白名单交付 DLL、`manifest.json`、AMD 许可、补丁、源码清单和原始 `README.md`。启动前按编译时固定的身份复验六个文件，锁定后再加载。

运行需要支持目标 GPU 和 Vulkan 的显卡驱动，以及 Microsoft Visual C++ 2015–2022 x64 运行库。使用预编译包无需安装 AMD SDK、Vulkan SDK 或 CMake。

修订 DLL 不带 AMD Authenticode 签名，不可标为 AMD 官方签名版本。[独立补丁仓](https://github.com/feathrise/feathrise_patches)的 `fidelityfx-sdk-patches/README.md` 记录官方 SDK 来源、902 项输入、MIT 版权和修订内容。

来源原文中的 `scripts/构建FSR修订运行库.ps1` 是历史路径。请保留原文字节以便校验，重建时使用[当前脚本](../scripts/构建FSR修订运行库.ps1)。

## 显式源码准备与构建

锁文件不含下载地址，构建不会自动下载。没有匹配的 ZIP 时，可仅用本 crate、官方 SDK 和公开补丁源码重建。

先从 [AMD FidelityFX SDK v1.1.4 官方发布页](https://github.com/GPUOpen-LibrariesAndSDKs/FidelityFX-SDK/releases/tag/v1.1.4)取得 **Minimal package** 并解压。它须包含 `PrebuiltSignedDLL/amd_fidelityfx_vk.dll`、`sdk/` 与 `ffx-api/`；GitHub 自动生成的源码压缩包不能替代带签名原件的官方包。脚本会校验官方 DLL 的 SHA-256／AMD 签名，以及固定清单中的全部 902 项源码和工具。

安装 PowerShell 7、Git、CMake >=3.23、Visual Studio 2022 C++ x64 工具链，以及 Vulkan SDK >=1.3.250。这些工具仅用于显式源码重建，普通 ZIP 消费不需要它们。随后准备公开补丁和构建输入：

```powershell
git clone https://github.com/feathrise/feathrise_patches.git
git -C feathrise_patches checkout --detach 019fd1fe13ed9107d17b360b8f5a3df61bfc139a
$patchRepository = (Resolve-Path './feathrise_patches').Path
$env:FIDELITYFX_SDK = (Resolve-Path 'C:/SDK/FidelityFX-SDK-v1.1.4').Path
$env:VULKAN_SDK = (Resolve-Path 'C:/VulkanSDK/1.4.357.0').Path
$env:FEATHRISE_FSR3_PATCH_ROOT = Join-Path $patchRepository 'fidelityfx-sdk-patches'
$env:FEATHRISE_FSR3_BUILD_FROM_SOURCE = '1'
```

将两个 SDK 路径改为本机绝对路径。补丁目录须来自上述提交，保留许可、补丁、`source-manifest.json` 和来源说明原件。CMake 使用 `BL5_FSR3_CMAKE` 或 `PATH`，PowerShell 可用 `BL5_FSR3_PWSH` 指定。

检查解包后的 crate 时，首次允许 Cargo 更新锁文件，成功后加 `--locked` 复验。

```powershell
cargo --config (Join-Path $patchRepository '.cargo/config.toml') check --manifest-path 'C:/src/feathrise_fsr3_frame_generation-0.2.0/Cargo.toml'
```

构建脚本位于 `CARGO_MANIFEST_DIR/scripts/构建FSR修订运行库.ps1`。源码副本、CMake 缓存和修订运行库默认放入 `OUT_DIR/fsr3-source/`。脚本核对绝对 `OUT_DIR` 与 `CARGO_MANIFEST_DIR`，支持默认的 `target/.../build/<包哈希>/out/fsr3-source/` 和自定义 `--target-dir`。包内只允许写入这些 Cargo 生成目录。

要复用缓存，将 `FEATHRISE_FSR3_SOURCE_BUILD_ROOT` 指向包外独立目录的绝对路径，例如 `.local/fsr3-sdk-patched`。该目录须与官方 SDK 和补丁目录分开。已有 DLL 和清单需通过相同的来源校验，残缺或未知内容不会被覆盖。

完整 SDK 检出可沿用上述变量运行 `cargo check --locked -p feathrise_runtime --features fsr`。用完后恢复环境变量。源码构建失败时不会改用预编译包。

### Windows 源码路径长度

默认 `OUT_DIR/fsr3-source` 下的着色器头文件路径过长时，MSVC 可能报 `C1083`。脚本在复制 SDK、探测 CMake 和编译前，根据官方 accessor 的 `_permutations.h` 引用推导 32 位摘要头文件名。预计最长路径达到 260 个字符时，会报告长度和路径。

遇到该提示时，改用较短的绝对缓存路径重试。

```powershell
$env:FEATHRISE_FSR3_SOURCE_BUILD_ROOT = 'C:/cache/feathrise-fsr3'
```

手动脚本用 `-BuildRoot 'C:/cache/feathrise-fsr3'`，仍须遵守目录分离要求。构建不会自动更换缓存、修改长路径配置或映射驱动器。缩短路径不影响已有包、锁文件或 ABI。

## 维护者手动重建

也可直接调用随包脚本，并显式指定可写缓存：

```powershell
pwsh -NoProfile -File 'C:/src/feathrise_fsr3_frame_generation-0.2.0/scripts/构建FSR修订运行库.ps1' -SdkRoot $env:FIDELITYFX_SDK -PatchRoot $env:FEATHRISE_FSR3_PATCH_ROOT -VulkanSdk $env:VULKAN_SDK -BuildRoot 'C:/cache/feathrise-fsr3-source'
```

`BuildRoot/runtime/` 中的 DLL、清单和许可与补丁目录共同记录来源。此命令仅重建运行库，不生成锁定的八文件 ZIP。重新链接可能改变 DLL 身份。不得改锁绕过校验。制作新发行包须重新审核、生成桥接库并固定新身份。

组包时同样传入 `-PatchRoot <材料绝对目录>`。使用 `-RebuildRuntime` 时，还须向同一脚本提供 `-BuildRoot`。
