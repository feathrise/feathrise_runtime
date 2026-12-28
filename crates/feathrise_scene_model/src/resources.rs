//! F3、编辑器和世界交接共享正式状态。候选容器、异步任务和私有队列留在持有方。
use super::types::{DynamicVegetationPhase, ScenePlacementRuntimePhase};
use bevy::prelude::*;
use feathrise_scene_content::SceneId;
use std::collections::BTreeMap;

#[derive(Resource, Default)]
pub struct SubsceneRuntimeStatus {
    pub root_scene_id: Option<SceneId>,
    pub ready: bool,
    /// 旧有效批次可保持ready；此版本单独证明请求中的全部对象姿态已经采用。
    pub applied_revision: u64,
    pub total: usize,
    pub prepared: usize,
    /// 当前准备席位的真实等待项，防止工作台长期只显示“加载0/1”。
    pub loading_detail: Option<String>,
    pub last_error: Option<String>,
}

/// F3和F12可读取的显式实例热更新证据。
#[derive(Resource, Clone, Debug, Default)]
pub struct ScenePlacementRuntimeStatus {
    pub phase: ScenePlacementRuntimePhase,
    pub scene_id: Option<SceneId>,
    /// 最近一次已经完整原子采用的公开修订；失败尝试不会推进它。
    pub revision: u64,
    /// 每次正式摆放候选开始构建或确定失败时推进，用于区分保存发布后的新失败和旧失败。
    pub attempt_revision: u64,
    /// 当前运行时发生真实有界推进时单调增加；稳定轮询和诊断文字刷新不得续命。
    ///
    /// 场景加载与保存交接用本值观察候选推进。规划、生成、联合结算和复验只在实际前进时更新。
    pub progress_revision: u64,
    pub placement_count: usize,
    pub detail: String,
}

impl ScenePlacementRuntimeStatus {
    /// 发布一次真实运行时推进；饱和后保持单调而不回绕成旧证据。
    pub fn advance_progress(&mut self) {
        self.progress_revision = self.progress_revision.saturating_add(1);
    }
}

/// F3和F12可直接读取的植被热加载与空间常驻证据。
#[derive(Resource, Clone, Debug, Default)]
pub struct DynamicVegetationStatus {
    pub input_draft_revision: Option<u64>, // 当前构建或失败对应的草稿发布身份。
    pub applied_draft_revision: Option<u64>, // 仅可见根完整提交后写入，旧Ready不能冒充新笔划。
    /// 已完整替换当前活动Blade窗口的像素发布代次；与只在布局变化时更新的draft修订分开。
    pub applied_density_revision: Option<u64>,
    pub phase: DynamicVegetationPhase,
    pub scene_id: Option<SceneId>,
    pub revision: u64,
    pub layer_count: usize,
    pub blade_layer_count: usize,
    /// 正式GPU叶片窗口数量；每个受检层固定为近、中、远、超远四窗。
    pub blade_window_count: usize,
    pub mesh_instance_count: usize,
    pub mesh_batch_count: usize,
    pub mesh_render_node_count: usize,
    /// 玩家近场当前实际存在的简化静态碰撞代理数。
    pub mesh_collision_proxy_count: usize,
    /// 当前 Mesh 常驻块采用的 Clipmap 作者高度身份；GLB 场景保持 `None`。
    pub clipmap_ground_revision: Option<[u64; 5]>,
    /// 三维worker仅在完整采用时更新回执；字段根指针沿用内部共享快照身份，读取时不扫描作者样本。
    pub volume_ready: bool,
    pub volume_generation: u64,
    pub volume_root: Option<Entity>,
    pub volume_fields: Vec<(Entity, usize)>,
    pub volume_ground_revision: Option<[u64; 7]>,
    pub volume_sources: BTreeMap<String, Handle<Image>>,
    pub volume_source_counts: BTreeMap<String, u32>,
    /// 同一三维源实际写入GPU的非零密度数；总源数量还包含零概率承托格。
    pub volume_source_positive_counts: BTreeMap<String, u32>,
    pub volume_window_counts: BTreeMap<String, usize>,
    pub detail: String,
}
