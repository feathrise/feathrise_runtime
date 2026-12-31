//! 数据驱动传送图私有事务状态与公开诊断。

use bevy::prelude::*; // Entity、Resource与场景枚举。
use feathrise_scene_content::{SceneId, ScenePortalTarget};
use std::collections::BTreeMap;
use feathrise_scene_core::state::ScenePhase; // 记录当前实体所属场景，切换场景时拒收旧图结果。

/// 当前场景传送数据所处阶段。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScenePortalRuntimePhase {
    /// 目录或目标场景私有文件仍在异步加载。
    #[default]
    Waiting,
    /// 完整传送图已校验并一次性生成。
    Ready,
    /// 本代数据损坏；继续保留上一份完整实体并等待修复热更。
    Failed,
}

/// 可供F3和F12编辑器显示的传送图只读证据。
#[derive(Resource, Clone, Debug, Default)]
pub struct ScenePortalRuntimeStatus {
    /// 当前阶段。
    pub phase: ScenePortalRuntimePhase,
    /// 当前稳定场景ID；菜单和加载阶段为空。
    pub scene_id: Option<SceneId>,
    /// 本实例累计成功采用的传送图修订，同内容通知、失败和离场不推进。
    pub revision: u64,
    /// 当前成功生成的逻辑传送点数量。
    pub portal_count: usize,
    /// 等待或失败的明确原因。
    pub detail: String,
}

/// 只比较已校验且实际使用的输入。根和锚点执行贴地后的高度是派生结果，不能参与去重。
#[derive(Debug, PartialEq)]
pub(super) struct ResolvedPortal {
    pub position: Vec3,
    pub scale: Vec3,
    /// 同姿态换绑或同一作者 ID 更换运行实体时，根和锚点都要重新申请贴地。
    pub support: Option<(feathrise_scene_content::TerrainId, feathrise_grounding::GroundSnapSource)>,
    pub target_scene: ScenePhase,
    pub target: ScenePortalTarget,
    pub target_display_name: String,
    pub target_spawn: Vec3,
    pub label: String,
    pub color: Color,
    pub arrow_degrees: f32,
    /// 子场景自引用使用父场景入口，实例整体变换另由局部落点跟随系统应用。
    pub local_entry: Option<(ScenePhase, SceneId)>,
}

/// 传送图唯一写侧保存的脏标记和旧实体表。
#[derive(Resource, Debug)]
pub(crate) struct ScenePortalRuntimeState {
    pub(crate) observed_terrain_revision:Option<(SceneId,u64)>,
    pub(crate) observed_preview: Option<(
        SceneId,
        AssetId<feathrise_scene_content::ScenePortalsAsset>,
        Option<AssetId<feathrise_scene_content::SceneBoundariesAsset>>,
    )>,
    /// 任一目录、清单或传送图事件到达后请求重新解析。
    pub(crate) dirty: bool,
    /// 上次尝试处理的玩法场景。
    pub(crate) active_scene: Option<ScenePhase>,
    /// 上次尝试处理的真实场景身份；多个动态场景共用同一场景枚举，不能只比较`ScenePhase`。
    pub(crate) active_scene_id: Option<SceneId>,
    /// 上次观察到的场景目录修订。
    pub(crate) catalog_revision: u64,
    /// 解析失败时仍保留上一份成功结果，不能使用上次尝试的场景身份代替。
    pub(super) applied_scene: Option<SceneId>,
    pub(super) applied: BTreeMap<String, (ResolvedPortal, [Entity; 2])>,
    /// 外部移除根或锚点时定向撤销，旧修订正常退出不会反复唤醒传送图。
    pub(super) spawned_entities: bevy::ecs::entity::EntityHashSet,
    pub(super) observed_entry: Option<(ScenePhase, SceneId)>,
    pub(super) observed_batch: Option<Entity>,
}

impl Default for ScenePortalRuntimeState {
    fn default() -> Self {
        Self {
            observed_terrain_revision:None,
            observed_preview: None,
            dirty: true,
            active_scene: None,
            active_scene_id: None,
            catalog_revision: 0,
            applied_scene: None,
            applied: BTreeMap::new(),
            spawned_entities: default(),
            observed_entry: None,
            observed_batch: None,
        }
    }
}
