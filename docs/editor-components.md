# 给场景摆放添加自定义组件

工程用 Rust 声明组件，场景作者在右侧属性栏配置每个摆放。编辑器只接收工程提供的字段说明和默认值。宝箱里的金币如何领取、图标如何加载、门如何打开，都由游戏工程决定。

## 在工程插件中注册

在工程插件的 `build` 方法中注册需要编辑的组件。可以直接参考[最小工程中的完整宝箱示例](../examples/support/treasure_chest.rs)。

```rust
use bevy::prelude::*;
use feathrise_runtime::{EditorAssetPath, EditorComponentAppExt, EditorPlacementId};

#[derive(Component, Reflect, Default)]
#[reflect(Component)]
struct TreasureChest {
    coins: u32,
    locked: bool,
    icon: EditorAssetPath,
    opens_door: EditorPlacementId,
}

fn register(app: &mut App) {
    app.register_editor_component_as::<TreasureChest>("example.TreasureChest");
}
```

也可以调用 `app.register_editor_component::<TreasureChest>()`。这会把完整 Rust 类型路径写入场景。要在移动模块或更换包名后继续识别已有数据，建议从一开始就用 `register_editor_component_as` 指定固定 ID。每种类型与 ID 一一对应。

## 验证两个摆放互相独立

1. 用 `feathrise_runtime::run` 启动的工程接入编辑器「工程 3D」。SDK 自带的 `examples/minimal_project` 已注册宝箱。修改注册代码后，重新编译并启动工程进程，让编辑器取得本次字段说明。
2. 在场景中摆放两次同一个 GLB。在场景树中单选第一个摆放根，打开属性栏「自定义组件」，点击「添加 example.TreasureChest」。
3. 将 `coins` 设为 5，点击「应用字段」。第二个摆放设为 20。布尔按钮切换开关，枚举按钮切换到下一项，列表上的按钮可增删元素。这些操作也会提交当前表单中已输入的值。
4. 保存场景并重开，检查两个数值。试着移除其中一个组件，再撤销、重做。源 GLB 和另一个摆放保持原样。示例工程在组件挂载时输出摆放 ID、名称、金币数和锁定状态。

## 支持的字段

- `bool`、8 到 64 位有符号和无符号整数、`isize`、`usize`、有限的 `f32` 和 `f64`、单行 `String`。
- 具名结构体、`Vec2`、`Vec3`、`Vec4`、`Color` 的 sRGBA 通道、无数据枚举以及 `Vec<T>`。自定义列表元素需要派生 `Reflect, Default` 并标明 `#[reflect(Default)]`，使空列表也能新增元素。
- `EditorAssetPath` 存储资源根下的相对路径，可在文件列表选中资源后点「使用选中的文件」。`EditorPlacementId` 填同一场景中已有摆放的稳定 ID。留空表示未绑定。两者的 `.0` 都是字符串，由游戏加载资源或定位活动对象。
- 用 `#[reflect(ignore)]` 排除缓存、运行状态及其他无需编辑的字段。递归结构、带数据枚举、映射和任意运行时句柄暂不支持直接注册，注册时会给出字段位置和原因。

## 运行时行为

正式候选采用后，SDK 随摆放分帧激活流程挂载已注册组件。需要在挂载时初始化，可监听 `On<Add<TreasureChest>>`。游戏系统查询 `(&ScenePlacementInstance, &TreasureChest)` 时用 `root.is_active()` 排除已退役、等待分帧销毁的根。把主动玩法系统加入 `project::embedded::ProjectGameplay`，编辑模式下会暂停。

同一摆放复用原实体时保留玩法运行状态。修改组件配置后，工程通过场景候选重新实例化。运行时修改不会自动写回作者场景。新增字段采用组件的默认值。未注册类型仍随场景保存，无法解析的字段会在属性栏提示，运行时跳过对应组件。改名或改类型时请自行迁移已有场景数据。
