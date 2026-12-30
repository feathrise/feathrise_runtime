# feathrise_environment

`feathrise_environment` 可按需启用 GPU 叶片、多部件 Mesh、顶点风、八层地表材质、树木和固定景观。`feathrise_vegetation` 负责种植分布、空间竞争、优先级、足迹净空和近场代理。

草、麦、树、灌木和岩石等类别由工程定义。每类可以组合以下选项。

- 候选源：规则密网格、抖动网格或显式稳定落点。
- 竞争：完全叠加、加权容量分区或数值优先覆盖。
- 足迹：实际轮廓、额外排斥边距和软恢复宽度。
- 实现：纯 GPU、实体或带滞回的近场混合代理。
- 后端：GPU 叶片或通用多部件 PBR Mesh。

## Features

| Feature | 功能 |
| --- | --- |
| `blade` | GPU 叶片后端与 `GpuBlade*` 公共 API |
| `mesh` | 通用多部件 PBR、阴影、距离LOD、固定公告板与逐视图GPU动态公告板后端 |
| `mesh-wind` | 树木与灌木共用的具体 PBR 顶点风材质、噪声资源和保守 AABB 接口 |
| `tree` | 树木组件、旧根生成与 RenderApp 统计，依赖 `mesh-wind` |
| `landscape` | 固定景观，按需启用 Bevy PBR 与 Grounding |
| `diagnostics` | 叶片异步 GPU 诊断 |
| `terrain-surface` | 最多八层、两张RGBA权重图与二维PBR数组的通用地形地表材质及RenderApp预热证据 |
| `full` | 启用以上全部能力 |

默认 feature 为空，但始终包含轻量的通用布局核心和近场消息接口。

```rust,no_run
use bevy::prelude::*;
use feathrise_environment::{EnvironmentPlugin, vegetation};

fn main() {
    App::new()
        .add_plugins(DefaultPlugins)
        .add_plugins(EnvironmentPlugin)
        .run();
}
```

## 模块与兼容性

- 启用 `blade` 后，通过 `feathrise_environment::vegetation::blade` 使用 `GpuBlade*` 类型。旧的 `grass` 模块和 `GpuGrass*` 别名已移除。新增种植内容可复用 `vegetation` 的层、竞争、足迹和通用后端。
- 树木和固定景观分别由 `feathrise_environment::tree` 和 `feathrise_environment::landscape` 提供。树木与灌木共用 `feathrise_environment::mesh_wind`，可单独启用 `mesh-wind`。默认构建和仅启用 `blade` 时均不引入树木、景观、Grounding 或 Feronia。
- 地形地表使用 `feathrise_environment::terrain_surface`，独立于草、麦、树等植被密度。场景适配层只需提供权重纹理、层参数和加载失败时的白模策略。
