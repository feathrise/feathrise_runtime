//! 场景 crate 的全局 ECS 资源。

use std::collections::HashMap; // 场景细节节点增删使用 O(1) 索引，切换场景不得退化为平方复杂度。

use bevy::prelude::*; // 引入 Resource 派生宏。
use feathrise_settings::SceneDetailQuality; // 记录上次实际应用的固定景观质量档。

#[cfg(any(feature = "test_panel", feature = "author_view"))] // 正式构建不注册线框预览资源。
pub use feathrise_scene_core::author_view::TerrainGridPreview;

/// 场景细节稳定帧快速路径与有界切档队列。
#[derive(Resource, Default)] // 空注册表在无固定景观场景安全完成，新增观察器随后增量登记节点。
pub(crate) struct SceneDetailQualityState {
    pub(crate) last_applied: Option<SceneDetailQuality>, // 相同档位稳定帧直接 O(1) 返回。
    pub(crate) pending_quality: Option<SceneDetailQuality>, // Some 表示仍有登记节点等待本轮切档。
    pub(crate) cursor: usize,                            // 下一批待处理节点在稳定向量中的起始下标。
    pub(crate) entities: Vec<Entity>, // 只保存已接管 LOD 实体，不在切档时重新扫描整个 World。
    pub(crate) indices: HashMap<Entity, usize>, // 实体销毁时 O(1) swap-remove，避免切换场景平方退化。
} // 完成场景细节运行时状态定义。
