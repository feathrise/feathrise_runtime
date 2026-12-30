# SDK 仓库级集成测试

测试包设有 `publish = false`，仅在 SDK 工作区中使用。测试直接读取植被、风、地表、Clipmap 和水面的生产 WGSL，检查跨包着色器接口。

在 SDK 根目录完成[本地配置](../../README.md#使用本地源码)，再在同一 PowerShell 会话中运行测试。

```powershell
cargo @localCargo test --locked -p feathrise_sdk_workspace_tests --lib
```

测试复用工作区的锁文件、profile 和 `target/`。默认运行四项无 GPU 测试。地表根图与实例预热测试需要真实 GPU，默认跳过。

各子库的测试只能读取包内输入。发布前核对归档是否包含 `cfg(test)` 和默认跳过的测试所需文件。
