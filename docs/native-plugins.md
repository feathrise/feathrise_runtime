# 无编辑器源码的插件开发

SDK 中的 `feathrise_plugin_api` 提供 C 函数表、请求与快照、元数据生成和静态检查工具，无需 Bevy 或编辑器源码。

用 Rust 开发插件时，在 `[dependencies]` 和 `[build-dependencies]` 中通过路径引用配套的 `feathrise_plugin_api`。实现 `NativeTool`，在 `build.rs` 调用 `write_plugin_metadata`，再用 `export_plugin!(Tool, embedded)` 导出同源元数据和函数表。需要其他运行能力时，单独声明对应库和补丁。[计数器示例](../examples/native_plugin/README.md)

在 SDK 根目录运行检查器，将 `inspect` 后的路径替换为本平台插件文件。联调时先完成[本地配置](../README.md#使用本地源码)，使用配套发布版锁文件时省略 `@localCargo`。

```powershell
cargo @localCargo run --locked -p feathrise_plugin_api --features reader --bin feathrise-plugin-meta -- inspect 'target/debug/feathrise_example_author_plugin.dll' --json
```

检查器复用 SDK 的 `target`，只静态读取文件。安装、加载和交互需要编辑器。每个平台交付一个 DLL、SO 或 DYLIB，加载后与宿主共用进程。

- 场景插件使用 ABI 2，发布时注明兼容的宿主版本。旧宿主应拒绝不支持的消息。
- 插件自行创建和销毁会话。Rust 容器、trait、Bevy World 和实体引用不跨库，响应字节只在回调期间借用。
- `blob-io` 在后台有界传输按内容寻址的不可变文件，宿主核对完整回执后采用。`reader` 启用静态解析器，`reader-test-support` 只提供测试夹具。
- 作者插件只扩展编辑器。工程自行接入运行逻辑并打包运行依赖。
