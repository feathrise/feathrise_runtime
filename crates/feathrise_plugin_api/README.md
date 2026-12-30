# Feathrise 作者插件 SDK

`feathrise_plugin_api` 提供独立的原生作者插件 ABI，采用 MIT OR Apache-2.0 双许可。[开发指南](../../docs/native-plugins.md)

每个平台交付单个 `.dll`、`.so` 或 `.dylib`，无需外部清单或压缩包。`reader` 的 `read_plugin_metadata` 只读文件，安装器再用 `validate_current_platform` 核对系统和 CPU。静态检查无法保证安全，插件加载后与宿主共用进程。

元数据位于 PE／ELF 的 `.frmeta` 或 Mach-O 的 `__DATA,__frmeta` 节，依次为 16 字节 `FEATHRISE_META\0\0`、小端 `u32` 格式号 1、小端 `u32` JSON 长度和最多 64 KiB 的 UTF-8 JSON。`PluginMetadata` 描述插件，`RuntimeMetadata` 仅描述工程源码接入方式。读取器核对库格式、架构、后缀和声明，并限制文件、节表和节数据的读取量。

在 `build.rs` 调用 `write_plugin_metadata`，从 Cargo 包版本、目标系统和 CPU 生成 `OUT_DIR/feathrise_plugin_metadata.rs`。`feathrise_plugin_api::export_plugin!(ToolType, embedded)` 导出静态节和 `feathrise_plugin_metadata_v1(context, WriteResponse) -> i32`。返回字节包含固定头，与静态节同源，宿主用 `decode_plugin_metadata` 核对身份。字节只在回调期间借用，Rust 对象及内存释放不跨库。

场景插件使用 ABI 2、`feathrise_plugin_api_v2` 函数表和 `create`／`invoke`／`destroy` 会话接口。场景消息使用 `scene_id`。旧插件需用配套 SDK 重建。

从 SDK 根目录检查 Windows [计数器示例](../../examples/native_plugin/README.md)。联调时先完成[本地配置](../../README.md#使用本地源码)，使用配套发布版锁文件时省略 `@localCargo`。检查其他插件时替换 `inspect` 后的路径。

```powershell
cargo build --manifest-path examples/native_plugin/Cargo.toml --target-dir target --lib
cargo @localCargo build --locked -p feathrise_plugin_api --features reader --bin feathrise-plugin-meta
./target/debug/feathrise-plugin-meta.exe inspect 'target/debug/feathrise_example_author_plugin.dll' --json
cargo @localCargo test --locked -p feathrise_plugin_api --features reader-test-support
```

通过路径依赖使用配套接口。普通插件用默认特性，场景文件传输启用 `blob-io`，在后台有界读写并以 SHA-256 标识内容。

CLI 可静态检查所有支持的格式。`reader-test-support` 生成带共享库头的解析夹具。插件加载和交互须在各目标平台实测。
