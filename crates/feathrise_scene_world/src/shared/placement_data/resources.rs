//! 显式场景实例热更新状态。

use std::collections::{HashMap, HashSet, VecDeque, hash_set, vec_deque}; // Ready信用、定向结算索引、规划唯一性及拥有型退役游标。
use std::sync::{Arc, atomic::{AtomicU64, Ordering}}; // 批次凭据与完整建筑净空数组跨域浅共享。

use bevy::asset::AssetId; // 规划身份冻结清单、摆放JSON与去重Scene资产ID。
use bevy::prelude::*; // Entity、Transform、Rect与Resource。
use bevy::world_serialization::WorldAsset;
use feathrise_scene_content::{
    BuildingWorldQuad, SceneId,
    SceneMotionAsset, SceneMotionClips, ScenePlacementRecord, ScenePlacementsAsset,
}; // 增量规划冻结输入资产身份和单记录快照。
use feathrise_scene_core::state::ScenePhase; // 识别切换场景并清理旧实例。

use super::components::PlacementInstanceGate; // 同批placement共享O(1)作者活动门。

/// 由场景入口一次装配。同步与后台每份几何只调用一次，场景本身只依赖布局和坐标算法。
#[derive(Resource, Clone, Copy)]
pub struct BuiltinMeshBuilder(pub fn(feathrise_mesh_core::EditableMeshGeometry) -> Mesh);

/// 同一World内所有正式摆放批次共享的变化序号，不随父图或子场景资源切换。
#[derive(Resource, Clone, Debug, Default)]
pub struct ScenePlacementGateEpoch(Arc<AtomicU64>);

/// 捕获时的只读批次凭据；不同World或重建后的资源不能互相借用信用。
#[derive(Clone, Debug)]
pub struct ScenePlacementGateTicket {
    source: Arc<AtomicU64>,
    revision: u64,
}

impl ScenePlacementGateEpoch {
    /// 供编辑器在增量捕获前后比对；凭据只观察门变化，不替代World访问顺序。
    pub fn ticket(&self) -> ScenePlacementGateTicket {
        ScenePlacementGateTicket { source: self.0.clone(), revision: self.0.load(Ordering::Acquire) }
    }

    pub(super) fn advance(&self) {
        self.0.try_update(Ordering::AcqRel, Ordering::Acquire, |value| value.checked_add(1))
            .expect("场景摆放批次凭据已耗尽"); // 不回绕成仍可能持有的旧凭据。
    }
}

impl PartialEq for ScenePlacementGateTicket {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.source, &other.source) && self.revision == other.revision
    }
}
impl Eq for ScenePlacementGateTicket {}

pub use feathrise_scene_model::{ScenePlacementRebuildRequest, ScenePlacementRuntimePhase, ScenePlacementRuntimeStatus};

/// 一个候选根在可O(1)取消的双向FIFO中的邻接身份。
#[derive(Clone, Copy, Debug)]
struct PlacementSettlementQueueLinks {
    previous: Option<Entity>, // None表示当前根是队首。
    next: Option<Entity>,     // None表示当前根是队尾。
}

/// 生命周期observer只写入发生变化的根；稳定帧不再扫描全部候选原型。
#[derive(Resource, Default)]
pub(super) struct PlacementSettlementQueue {
    head: Option<Entity>, // 下一项需要读取最终World/碰撞联合门状态的根。
    tail: Option<Entity>, // 新定向事件以O(1)追加到队尾。
    links: HashMap<Entity, PlacementSettlementQueueLinks>, // 反向索引同时提供去重和根移除取消。
}

impl PlacementSettlementQueue {
    /// 一个候选根只留一个待结算席位，处理速度由消费系统每帧控制。
    pub(super) fn enqueue(&mut self, entity: Entity) {
        if self.links.contains_key(&entity) {
            return; // 处理时读取组件最终值，不保存中间状态。
        }
        let previous = self.tail; // 当前队尾成为新项的前驱。
        self.links.insert(
            entity,
            PlacementSettlementQueueLinks {
                previous,   // 空队列的新项没有前驱。
                next: None, // 新项固定成为队尾。
            },
        ); // 完成唯一邻接记录登记。
        if let Some(previous) = previous {
            self.links
                .get_mut(&previous)
                .expect("结算队尾必须仍在反向索引中")
                .next = Some(entity); // 原队尾链接到新项。
        } else {
            self.head = Some(entity); // 第一项同时成为队首。
        }
        self.tail = Some(entity); // 无论是否为空，新项都是唯一队尾。
    }

    /// 弹出一个仍有效的定向根，稳定空帧只执行一次Option检查。
    pub(super) fn pop_front(&mut self) -> Option<Entity> {
        let entity = self.head?; // 空队列不访问任何placement组件。
        let removed = self.cancel(entity); // 统一走双向摘链保持不变量。
        debug_assert!(removed, "结算队首必须存在于反向索引"); // 调试构建锁定队列一致性。
        Some(entity) // 返回本帧预算中的一个精确根。
    }

    /// 根移除、退役或已消费时O(1)撤销其待结算席位。
    pub(super) fn cancel(&mut self, entity: Entity) -> bool {
        let Some(links) = self.links.remove(&entity) else {
            return false; // 不在队列的根保持幂等。
        };
        if let Some(previous) = links.previous {
            self.links
                .get_mut(&previous)
                .expect("有效结算前驱必须仍在索引中")
                .next = links.next; // 前驱跳过当前根。
        } else {
            self.head = links.next; // 删除队首时提升后继。
        }
        if let Some(next) = links.next {
            self.links
                .get_mut(&next)
                .expect("有效结算后继必须仍在索引中")
                .previous = links.previous; // 后继跳过当前根。
        } else {
            self.tail = links.previous; // 删除队尾时降低前驱。
        }
        true // 报告确实撤销了一个有效席位。
    }

    pub(super) fn len(&self) -> usize {
        self.links.len() // 反向索引数量就是当前有效根数。
    }
}

pub(super) use crate::shared::world_asset_lifecycle::WorldAssetInstanceGuard as PlacementWorldAssetInvalidations;

pub(crate) use feathrise_scene_model::planning::{PendingPlacementPlan, PlacementPlanning, TerrainPlacementFilter};

/// 一次不可拆分的显式实例修订。
#[derive(Debug)]
pub(crate) struct PendingPlacementRevision {
    pub(crate) motion_clips: Option<Arc<SceneMotionClips>>,
    pub(crate) terrain_patch_count: usize,
    pub(crate) streamed_volumes: Vec<ScenePlacementRecord>,
    pub(crate) terrain_holes: Arc<[feathrise_scene_content::SceneTerrainCutout]>, // 至多32个完整世界洞口，只在全记录通过后发布。
    pub(crate) generation: u32,
    pub(crate) revision: u32,
    pub(crate) scene_id: SceneId,
    pub(crate) building_preset_revision: u64, // 净空四边形必须与同一建筑目录快照绑定。
    pub(crate) building_clearances: Arc<[BuildingWorldQuad]>, // 全部记录完成后一次冻结，不暴露规划前缀。
    pub(crate) building_clearance_floor_heights: Arc<[f32]>, // 与净空同序的地基层，洞内外共享XZ时仍可区分。
    pub(crate) plans: Vec<PendingPlacementPlan>,
}

/// 完整规划后的Scene依赖就绪跟踪器。
#[derive(Debug)]
pub(crate) struct PlacementSceneLoadTracker {
    pub(crate) generation: u32, // 只服务同一候选代次。
    pub(crate) revision: u32,   // 只服务同一文件修订。
    /// 规划阶段的placement稳定ID集合继续随候选持有，结束时交给固定预算退役器逐项释放。
    pub(crate) placement_ids: HashSet<String>,
    pub(crate) scene_ids: HashSet<AssetId<WorldAsset>>, // 资产事件归属使用O(1)成员查询。
    pub(crate) ready_scene_ids: HashSet<AssetId<WorldAsset>>, // 只记录已观测到完整依赖Ready的去重ID。
    pub(crate) queued_scene_ids: HashSet<AssetId<WorldAsset>>, // 防止事件风暴重复堆积同一ID。
    pub(crate) scene_checks: VecDeque<AssetId<WorldAsset>>, // 每帧只弹出启动帧队列长度内的固定数量。
}

/// 中途规划和完整候选共用逐项释放游标。
#[derive(Debug)]
pub(crate) struct PlacementPlanItems {
    pub(crate) plans: std::vec::IntoIter<PendingPlacementPlan>, // 完整候选的强句柄计划。
    pub(crate) current_plan: Option<PlacementPlanRetirementCursor>, // 作者字符串按字节预算逐项释放。
    pub(crate) placement_ids: std::iter::Peekable<hash_set::IntoIter<String>>, // 规划唯一性集合随候选保持到终止边界。
    pub(crate) scene_ids: hash_set::IntoIter<AssetId<WorldAsset>>,             // 资产事件归属全集。
    pub(crate) ready_scene_ids: hash_set::IntoIter<AssetId<WorldAsset>>, // 已Ready的Scene信用。
    pub(crate) queued_scene_ids: hash_set::IntoIter<AssetId<WorldAsset>>, // 去重排队信用。
    pub(crate) scene_checks: vec_deque::IntoIter<AssetId<WorldAsset>>,   // Waiting检查队列。
}

/// 一个强句柄计划的析构游标。
#[derive(Debug)]
pub(crate) struct PlacementPlanRetirementCursor {
    pub(crate) id: Option<String>, // placement稳定ID按字符串字节预算释放。
    pub(crate) asset_path: Option<String>, // GLB路径按字符串字节预算释放。
    pub(crate) scene: Option<Handle<WorldAsset>>, // 作者字符串释放后再释放强句柄。
}

/// 一代规划或完整候选的不可见大容器退役所有权。
///
/// 【功能设计】取消、换代和原子采用只把这些所有权O(1)移入本状态；独立系统随后
/// 按固定预算释放计划、稳定ID和Scene依赖身份，避免在交互帧同步析构八千项。
#[derive(Debug)]
pub(crate) struct PlacementPlanRetirement {
    pub(crate) planning: Option<PlacementPlanItems>, // 中途规划各大容器转换为不回扫旧桶的拥有型游标。
    pub(crate) candidate: Option<PlacementPlanItems>, // 完整计划与Scene集合在同一候选终止边界退役。
}

/// 候选复用的活动根索引、共用转挂节点和未发布的直挂来源。
#[derive(Debug, Default)]
pub(crate) struct PlacementReuseState {
    pub(crate) cursor: usize,
    // 只持有标量hash和Entity，释放索引不逐条析构作者字符串；命中后仍精确核对ID。
    pub(crate) index: HashMap<u64, Option<Entity>>,
    // 只记录本批确实换源的计划下标、旧来源及已就绪图元，取消时不触碰活动画面。
    pub(super) direct_changes: Vec<(usize, AssetId<WorldAsset>)>,
    pub(super) prepared: Vec<PreparedDirectVisual>,
    pub(crate) carry: Option<(Entity, Entity)>, // (Identity容器, 旧活动父根)，取消后有界归还。
}

#[derive(Debug)]
pub(super) struct PreparedDirectVisual {
    pub root: Entity,
    pub entity: Entity,
    pub primitive: usize,
    pub asset: super::direct_mesh::PendingPlacementPrimitive,
}

#[derive(Debug)]
pub(crate) struct PlacementDirectMeshSpawn {
    pub(super) previous: Option<AssetId<WorldAsset>>,
    pub(super) visuals: super::components::PlacementDirectVisuals,
    pub(crate) root: Entity,
    pub(crate) builder: super::SceneDirectMeshBuilder, // 等待句柄和图元游标跨帧归同一公共构建器持有。
}

#[derive(Debug)]
pub(crate) struct PlacementStaging {
    pub(crate) reuse: PlacementReuseState,
    pub(crate) direct_mesh: Option<PlacementDirectMeshSpawn>, // 单节点的图元按预算逐帧生成，完成前不授信。
    pub(crate) direct_built: bool, // 直接图元已启动后，任何同批来源换代都必须重建完整候选。
    pub(crate) terrain_roots: Vec<Entity>, // 至多32个三维地形根，采用帧不扫描全图实例。
    pub(crate) primitive_collision_roots: Vec<Entity>, // 普通 GLB 网格共用后台碰撞，但无需参与地形洞口派生。
    pub(crate) root: Entity,
    /// 候选根列表按固定预算复验；采用后原样移动给活动批次，不在采用帧复制。
    pub(crate) roots: Vec<Entity>,
    pub(crate) gate: PlacementInstanceGate, // 全部根共享，候选期始终false。
    pub(crate) generation: u32,
    pub(crate) revision: u32,
    pub(crate) building_preset_revision: u64, // 原子采用时连同净空来源目录一起发布。
    pub(crate) building_clearances: Arc<[BuildingWorldQuad]>, // 候选取消或采用都不复制完整数组。
    pub(crate) building_clearance_floor_heights: Arc<[f32]>, // 与候选净空在同一采用点发布。
    pub(crate) next_plan: usize,
    /// 仅收录当前代次/修订且最新一次World实例化后碰撞已就绪的根。
    pub(crate) ready_roots: HashSet<Entity>, // 每个本批候选根最多授信一次，重复事件不增长。
    /// 相关Scene事件先按AssetId全局阻止采用，根级旧信用随后由共享索引按128项/帧撤销。
    pub(crate) blocked_scene_assets: HashMap<AssetId<WorldAsset>, u64>,
    pub(crate) total_instances: usize,
    /// Commands创建的容器必须至少在下一帧被真实Query观察一次，零placement不能用预留Entity冒充已生成。
    pub(crate) container_observed: bool,
    /// 任一根的新World实例或碰撞状态换代都会推进，令在途完整复验从头开始。
    pub(crate) eligibility_epoch: u64,
    pub(crate) verification_epoch: u64,
    pub(crate) verification_cursor: usize,
}

/// 已原子采用的一整批显式实例；根表继续服务有界标记清理和退役静默化。
#[derive(Debug)]
pub(crate) struct PlacementActiveBatch {
    pub(crate) building_preset_revision: u64,
    pub(crate) terrain_roots: Vec<Entity>, // 至多32项，旧物理在采用或离图边界立即撤销。
    pub(crate) primitive_collision_roots: Vec<Entity>,
    pub(crate) root: Entity,
    pub(crate) roots: Vec<Entity>,
    pub(crate) gate: PlacementInstanceGate,
    pub(crate) marker_cleanup_cursor: usize,
}

/// 一棵退役树的非递归深度优先回收游标。
#[derive(Debug)]
pub(crate) struct PlacementTreeCleanup {
    pub(super) prepared: Vec<PreparedDirectVisual>, // 失败换源的强句柄与实体树共用释放预算。
    pub(crate) restore_carry: Option<(Entity, Entity)>, // 失败候选不得拥有复用根；静默阶段把它们归还旧活动容器。
    pub(crate) root: Entity,
    /// 先分帧移除这些直接根的`WorldAssetRoot`，阻止回收期间继续热重载长出后代。
    pub(crate) roots: Vec<Entity>,
    pub(crate) quiesce_cursor: usize,
    /// 直接根全部静默后，从容器开始逐边断开`ChildOf`并只销毁叶节点。
    pub(crate) stack: Vec<Entity>,
}

impl PlacementTreeCleanup {
    pub(crate) fn new(root: Entity, roots: Vec<Entity>) -> Self {
        Self {
            prepared: Vec::new(),
            restore_carry: None,
            root,
            roots,
            quiesce_cursor: 0,
            stack: Vec::new(),
        }
    }
}

/// 唯一写侧保存的有限事务状态。
#[derive(Resource, Debug)]
pub(crate) struct ScenePlacementRuntimeState {
    pub(crate) motion_asset: Option<Handle<SceneMotionAsset>>,
    pub(crate) glb_motion_asset: Option<Handle<SceneMotionAsset>>,
    pub(crate) paired_glb_revision: Option<u64>, // 实际入库的摆放与动画共享修订，比延迟的资产消息先可见。
    pub(crate) observed_document: Option<AssetId<ScenePlacementsAsset>>, // 暂停恢复不把相同预览句柄误当成新内容。
    pub(crate) source_previews_revision: u64, // 冻结来源映射变化时撤销整个旧规划和候选。
    pub(crate) terrain_mesh_generation: Option<[u32; 2]>,
    pub(crate) terrain_patch_active: bool,
    /// 只随正式 revision 交接，避免流送另读磁盘目录而跳过作者预览、GLB 配对或实例筛选。
    pub(crate) streamed_volumes: Vec<ScenePlacementRecord>,
    pub(crate) terrain_holes_applied: Arc<[feathrise_scene_content::SceneTerrainCutout]>, // 地形物理发布后才放行同一摆放候选。
    pub(crate) dirty: bool,
    pub(crate) active_scene: Option<ScenePhase>,
    /// `DynamicSceneRoot`不换State也能切换SceneId，必须作为候选身份的一部分观察。
    pub(crate) active_scene_id: Option<SceneId>,
    pub(crate) catalog_revision: u64,
    pub(crate) building_preset_revision: u64, // 建筑目录成功换代会触发同一有界 placement 重建链。
    pub(crate) generation: u32,
    pub(crate) revision: u32,
    /// 记录正在按固定预算生成强Scene0句柄计划。
    pub(crate) planning: Option<PlacementPlanning>,
    pub(crate) pending: Option<PendingPlacementRevision>,
    /// 已规划完整的去重Scene依赖以队列而非全表`any/all`轮询。
    pub(crate) scene_load: Option<PlacementSceneLoadTracker>,
    pub(crate) staging: Option<PlacementStaging>,
    pub(crate) active: Option<PlacementActiveBatch>,
    /// 背压保证任一时刻最多只有一代大计划退役；新规划必须等其逐项释放完毕。
    pub(crate) retired_plan: Option<PlacementPlanRetirement>,
    /// 新构建在队列清空前背压，因此活动、候选和既有退役任务合计始终是固定小数量。
    pub(crate) retired_trees: VecDeque<PlacementTreeCleanup>,
    /// 失败后只在匹配场景资产事件出现时重新检查，稳定帧不轮询全部句柄。
    pub(crate) asset_retry_requested: bool,
    pub(crate) failure_logged_revision: Option<u32>,
    /// 共享WorldAsset读者存在未消费积压时，全局拒绝候选采用；未读Modified可能已在本帧SpawnScene重生。
    pub(crate) world_asset_events_caught_up: bool,
    /// Mesh换代的分帧撤销尚未扫到全部根时，旧碰撞Ready不能完成整个候选。
    pub(crate) collision_mesh_events_caught_up: bool,
}

impl Default for ScenePlacementRuntimeState {
    fn default() -> Self {
        Self {
            motion_asset: None,
            glb_motion_asset: None,
            paired_glb_revision: None,
            observed_document: None,
            source_previews_revision: 0,
            terrain_mesh_generation: None,
            terrain_patch_active: false,
            streamed_volumes: Vec::new(),
            terrain_holes_applied: Arc::default(),
            dirty: true,
            active_scene: None,
            active_scene_id: None,
            catalog_revision: 0,
            building_preset_revision: 0,
            generation: 0,
            revision: 0,
            planning: None,
            pending: None,
            scene_load: None,
            staging: None,
            active: None,
            retired_plan: None,
            retired_trees: VecDeque::new(),
            asset_retry_requested: false,
            failure_logged_revision: None,
            world_asset_events_caught_up: true,
            collision_mesh_events_caught_up: true,
        }
    }
}
