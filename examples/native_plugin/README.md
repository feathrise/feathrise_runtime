# 独立作者插件示例

每点一次「增加一次」，当前会话的计数加一。示例不保存数据，也不提供工程运行逻辑。只依赖 `feathrise_plugin_api`，无需 Bevy、RPG 或编辑器源码。

在 SDK 根目录独立构建示例，与检查器共用 `target`。联调时先完成[本地配置](../../README.md#使用本地源码)，使用配套发布版锁文件时省略 `@localCargo`。

```powershell
cargo build --manifest-path examples/native_plugin/Cargo.toml --target-dir target --lib
cargo @localCargo run --locked -p feathrise_plugin_api --features reader --bin feathrise-plugin-meta -- inspect 'target/debug/feathrise_example_author_plugin.dll' --json
```

Linux 和 macOS 分别换用对应的 `.so` 和 `.dylib`。加载和交互须在目标平台实测。

自建插件时，将两个依赖的 `path` 都指向配套 SDK 的 `crates/feathrise_plugin_api`。其他运行库按需配置补丁。

通过编辑器插件管理器安装。未打开工程时，全局安装在后台完成后生效，打开工程才加载插件。已有工程需重新打开。
