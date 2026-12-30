# feathrise_billboard_text

面向 [Bevy](https://bevyengine.org) 0.20.1 的 3D 文字插件，仅依赖 `bevy`。将文字烘焙到离屏纹理，可跟随实体或固定在世界坐标，始终朝向相机。

- 可按距离缩放，超出最大距离自动隐藏。临时提示可设置 TTL。
- 文字背后可叠放多层彩色圆盘，组成底盘和描边圈。
- 默认复用 4 台离屏 `Camera2d`，按 FIFO 顺序分批烘焙。
- 支持时间重建引导，为主相机提供字形深度、GBuffer 和运动向量，减少 DLSS RR 运动残影。

## 原理

```text
BillboardText 请求 ──► FIFO 等待队列
                            │ 每次最多4个活跃任务
                            ▼
                   固定 Camera2d 槽位池
                            │ RenderTarget::Image
Text2d (+ 装饰圆盘 Mesh2d) ─┤
                            ▼
                       离屏纹理 Image
                            ├─ BillboardColorMaterial(StandardMaterial + 投影切换) ─► 最终透明文字
                            │
                            └─ AlphaMask Deferred 子层 ───────► GBuffer / Depth / Motion 引导
```

插件启动时创建相机池。排队和烘焙期间暂停 `ttl`。管线或字形图集未就绪时，文字源与相机保持活跃。

字形、阴影、描边、装饰及最终 Image 都提交渲染后，插件才按当前槽位和代次发布纹理，释放 `Text2d`、描边与装饰源并归还槽位。CPU 排版、固定帧数和已取消任务的迟到回执均不触发发布。检查只涉及 4 个槽位及其绘制项，无需阻塞 GPU 或读回像素。

跟随目标消失或 TTL 到期时，`PostUpdate` 先清理文字并应用延迟销毁，再停用相机并切回占位图。Bevy 的 `CameraUpdateSystems` 也会检查停用相机的目标，因此仅设置 `is_active = false` 仍可能访问已回收的 Image。回收只检查固定槽位，无需新建相机或纹理。

文字使用 Blend 软边。唯一活动的 `BillboardCamera` 同时启用 `DeferredPrepass`、`MotionVectorPrepass` 和 `TemporalJitter` 时，插件显示共享网格与纹理的 AlphaMask 引导层。独立的 RenderLayer 将其与小场景、角色预览和其他 Forward 相机隔离。关闭时间重建后，插件隐藏引导层并恢复主相机原有 RenderLayers。外部 WorldUI 合成可将 `BillboardColorExtension` 设为 `BILLBOARD_PROJECTION_UNJITTERED`，避免在输出分辨率下重复叠加抖动。

## 快速开始

以下配置使用同级检出的 SDK 源码。配套补丁见 [SDK 本地开发配置](../../docs/crates-io.md#本地修改)。

```toml
# Cargo.toml
[dependencies]
bevy = "=0.20.1"
feathrise_billboard_text = { version = "=0.2.0", path = "../feathrise_runtime/crates/feathrise_billboard_text" }
```

```rust
use bevy::prelude::*;
use feathrise_billboard_text::{BillboardCamera, BillboardText, BillboardTextPlugin};

fn main() {
    App::new()
        .add_plugins(DefaultPlugins)
        .add_plugins(BillboardTextPlugin) // 1. 注册插件
        .add_systems(Startup, setup)
        .run();
}

fn setup(mut commands: Commands) {
    // 2. 给主 3D 相机加上 `BillboardCamera` 标记
    commands.spawn((
        Camera3d::default(),
        Transform::from_xyz(0.0, 3.0, 8.0).looking_at(Vec3::ZERO, Vec3::Y),
        BillboardCamera,
    ));

    // 3. 在任意实体上插入 `BillboardText` 即可（处理后该组件被自动移除）
    commands.spawn((
        Transform::from_xyz(0.0, 1.0, 0.0),
        Visibility::default(),
        BillboardText {
            text: "Hello, Billboard!".to_string(),
            ..default() // font/字号/颜色等都有合理默认值
        },
    ));
}
```

## 常见用法

### 头顶名牌（跟随实体）

```rust
commands.entity(npc).insert(BillboardText {
    text: name.to_string(),
    follow: true,        // 跟随宿主头顶（默认）
    y_offset: 2.2,       // 头顶偏移（米）
    ..default()
});
```

### 用独立锚点承载请求，但 Billboard 跟随另一个对象

适合「锚点实体只负责生成 Billboard，实际跟随 NPC」的解耦写法：

```rust
let anchor = commands
    .spawn((Transform::default(), Visibility::default()))
    .id();

commands.entity(anchor).insert(BillboardText {
    text: "!".to_string(),
    follow_target: Some(npc), // 跟随 npc，而非锚点自身
    ..default()
});
```

### 临时飘字（TTL 自动销毁）

```rust
commands.spawn((
    Transform::from_translation(world_pos),
    Visibility::default(),
    BillboardText {
        text: "Quest Complete!".to_string(),
        follow: false,           // 固定在生成时的世界坐标
        ttl: Some(2.0),          // 烘焙就绪 2 秒后自动清理文字
        ..default()
    },
));
```

### 复合徽标（底盘 + 描边圈 + 文字）

`crop_to_text = false` 时使用整张正方形纹理；`decorations` 按 `z` 由低到高叠放，文字始终在最上层：

```rust
use feathrise_billboard_text::BillboardDecoration;

commands.entity(anchor).insert(BillboardText {
    text: "!".to_string(),
    follow_target: Some(npc),
    texture_size: UVec2::splat(128),
    world_height: 0.42,
    crop_to_text: false, // 内容已填满纹理，按方形映射
    decorations: vec![
        BillboardDecoration { radius_px: 60.0, color: Color::srgb(0.1, 0.1, 0.1), z: 0.0 }, // 描边圈
        BillboardDecoration { radius_px: 52.0, color: Color::srgb(0.9, 0.8, 0.2), z: 1.0 }, // 底盘
    ],
    ..default()
});
```

### 更新或移除名牌

插件消费 `BillboardText` 后，会在承载请求的实体上写入 `BillboardTextHandle`。要更新名牌，在同一实体上重新插入 `BillboardText`，插件会清理旧名牌并重建。

如果要保留 NPC 或独立锚点，只移除名牌，可通过句柄将名牌的剩余时间设为零。

```rust
use bevy::prelude::*;
use feathrise_billboard_text::{BillboardTextHandle, BillboardTextLink};

fn remove_nameplate(
    anchor: Entity,
    handles: &Query<&BillboardTextHandle>,
    links: &mut Query<&mut BillboardTextLink>,
) {
    if let Ok(handle) = handles.get(anchor)
        && let Ok(mut link) = links.get_mut(handle.0)
    {
        link.ttl = Some(0.0);
    }
}
```

`anchor` 是最初接收请求的实体，直接挂名牌时就是 NPC。插件在烘焙就绪后的 `PostUpdate` 检查 TTL，统一释放文字、描边、装饰、时间重建引导和专用渲染资源，固定相机留在池中。`follow: true` 时，跟随目标消失也会触发清理。指定 `follow_target` 后，跟随目标与承载请求的实体可以不同。

## `BillboardText` 字段一览

| 字段 | 默认值 | 说明 |
| --- | --- | --- |
| `text` | `""` | 显示文字 |
| `font` | 内置默认字体 | 字体句柄 |
| `font_size` | `80.0` | 烘焙字号（仅影响纹理清晰度） |
| `color` | 白色 | 文字颜色 |
| `shadow` | 黑色软阴影 | 可选文字阴影 |
| `outline` | `None` | 可选文字描边，设置颜色和像素宽度 |
| `texture_size` | `1024 × 128` | 离屏纹理尺寸（像素） |
| `world_height` | `0.24` | 世界高度（米），宽度按文字像素宽推导 |
| `y_offset` | `0.0` | 头顶/锚点 Y 偏移（米） |
| `scale` | `1.0` | 额外世界尺寸缩放 |
| `follow` | `true` | 跟随宿主头顶 / 固定世界坐标 |
| `follow_target` | `None` | 覆盖跟随目标（`None` = 跟随承载请求的实体） |
| `distance_scaling` | `true` | 近大远小 |
| `ref_distance` | `8.0` | 小于该距离不再放大 |
| `max_distance` | `50.0` | 超过则隐藏 |
| `ttl` | `None` | 从烘焙就绪开始计算的存活秒数（`None` = 常驻） |
| `padding_px` | `24.0` | 水平内边距（像素），避免阴影被裁切 |
| `decorations` | `[]` | 文字背后的装饰圆盘 |
| `crop_to_text` | `true` | 按文字真实宽度裁切 / 整张方形纹理映射 |

## 运行示例

```bash
cargo run -p feathrise_billboard_text --example basic
```

## 许可

`MIT OR Apache-2.0`，任选其一。
