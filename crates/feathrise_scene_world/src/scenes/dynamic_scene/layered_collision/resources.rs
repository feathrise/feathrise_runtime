//! 多层共享碰撞的单飞任务、内容身份与已发布块；不拥有显示网格。
pub(super) use feathrise_scene_model::layered::{ChunkKey, ChunkPlan, Layout};
use feathrise_scene_model::layered::LayeredChunkJobs;

pub(super) type ChunkJobs = LayeredChunkJobs<
    feathrise_environment::vegetation::blade::GpuBladeClipmapStitches,
    Collider,
>;
use avian3d::prelude::Collider; // 后台完成形状后才交给主世界。
use bevy::{prelude::*, tasks::Task}; // 主世界资源与非阻塞任务句柄。
use feathrise_scene_content::sparse_height::{SparseCraterTiles, SparseHeightTile, SparseHeightTileKey}; // 局部作者源与会话破坏。
use feathrise_scene_content::{
    SceneCollisionLod, SceneId, SparseHeightManifestAsset, SparseHeightSpec, SparseHeightTileAsset,
}; // 当前场景与高度资产身份。
use std::{
    collections::BTreeMap,
    sync::{Arc, Weak},
    time::Instant, // 请求冻结至完整采用的真实墙钟，不参与内容相等。
}; // 大型输入仅共享不可变所有权。 // 同一拓扑描述同时决定复用和接缝。

#[derive(Clone, Debug)] // 完整需求身份，禁止迟到结果跨配置或跨场景采用。
pub(super) struct Request {
    pub stitch_profiles:Arc<[feathrise_scene_content::ClipmapEdgeProfile]>,
    pub stitches: Arc<feathrise_environment::vegetation::blade::GpuBladeClipmapStitches>,
    pub holes: Arc<[feathrise_scene_content::SceneTerrainCutout]>, // 洞口属于几何身份，不能复用仍封住入口的旧块。
    // 不含任何高度大数组。
    pub scene_id: SceneId,                // 场景稳定ID。
    pub root: Entity,                 // 当前场景实体代次。
    pub spec: SparseHeightSpec,       // 格点和边界身份。
    pub manifest_revision: u64,       // 正式文件事件修订。
    pub live_revision: Option<u64>,   // F12完整覆盖修订。
    pub live_root: Option<Weak<dyn Send + Sync>>, // 同号换页也要换代，弱引用不保活旧作者树。
    pub crater_revision: Option<u64>, // 会话浅坑修订。
    pub lods: Vec<SceneCollisionLod>,   // 保存后的配置快照。
    pub anchor: Vec2,                 // 候选冻结的玩家圆心，绝不采用相机焦点。
} // 每个异步阶段均携带此身份。

impl Request {
    /// 锚点合并和迟到复核共用同一份内容身份。稳定帧不遍历共享曲线和洞口数组。
    pub(super) fn same_input(&self, other: &Self) -> bool {
        self.scene_id == other.scene_id
            && self.root == other.root
            && self.spec == other.spec
            && self.manifest_revision == other.manifest_revision
            && self.live_revision == other.live_revision
            && match (&self.live_root, &other.live_root) {
                (Some(a), Some(b)) => Weak::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            }
            && self.crater_revision == other.crater_revision
            && self.lods == other.lods
            && (Arc::ptr_eq(&self.holes, &other.holes) || self.holes == other.holes)
            && (Arc::ptr_eq(&self.stitches, &other.stitches) || self.stitches == other.stitches)
            && (Arc::ptr_eq(&self.stitch_profiles, &other.stitch_profiles)
                || self.stitch_profiles == other.stitch_profiles)
    }
}

impl PartialEq for Request {
    fn eq(&self, other: &Self) -> bool {
        self.anchor == other.anchor && self.same_input(other)
    }
}

#[derive(Clone, PartialEq, Eq)] // 内容寻址比较保证未变块不重建。
pub(super) struct SourceStamp {
    // 只记录本块采样触及页的身份。
    pub sources: Vec<(SparseHeightTileKey, String, usize, usize)>, // 正式摘要、实时Arc身份、浅坑Arc身份。
} // Arc身份仅在同一进程且源快照仍持有时比较。

pub(super) struct Resident {
    // 当前真正参与物理的形状。
    pub entity: Entity,     // 原位换形状避免重建无关刚体。
    pub plan: ChunkPlan,    // 对比接缝变化。
    pub stamp: Arc<SourceStamp>, // 后台逐页比对，主帧只冻结每个管理块的引用。
} // 旧集合保留直到候选完整。

pub(super) struct Cooked {
    // 后台返回已完成的替换集合。
    pub shapes: Vec<(ChunkPlan, SourceStamp, Collider)>, // 仅包含缺失或变脏的块。
    pub plans: BTreeMap<ChunkKey, ChunkPlan>,            // 包含保留块的完整目标集合。
    pub pages: PageBatch, // 正式、实时和浅坑源随形状一起采用或整批退役。
    pub bounds: Vec<(Vec2, Vec2)>,  // 活动门读取完整已采用覆盖。
    pub supported_polygon: Vec<Vec2>, // 旧凸包合同兼容字段；新完整格路径为空。
    pub supported_rows: Option<Arc<feathrise_scene_core::residency::TerrainSupportRows>>, // 与候选形状同版的完整格覆盖。
    pub elapsed_ms: f32,             // 本次后台实际构造耗时。
    pub layout: Option<Arc<Layout>>, // 仅完整采用后进入运行时缓存；测试兼容夹具允许无缓存。
} // ECS写入留给主线程。

pub(super) enum Completion {
    // 单飞阶段机。
    Layout(Result<Layout, String>), // 纯规划与拓扑生成。
    Cooked(Result<Cooked, String>), // 纯采样与物理形状构建。
} // 同时至多一个CPU任务。

pub(super) struct TaskResult {
    // 完成值显式绑定发起票据。
    pub ticket: u64,            // 切换场景或新需求递增。
    pub request: Arc<Request>, // 完成值直接携带场景、根、源修订、配置及窗口身份，不只依赖票据间接推断。
    pub completion: Completion, // 任务失败也回收并发槽。
} // 不丢弃运行中的CPU句柄伪装取消。

pub(super) struct Lease {
    // 跨场景和同图换地形都递增票据，旧 IO 只占槽，不能进入新候选。
    pub ticket: u64,
    pub handle: Handle<SparseHeightTileAsset>, // IO由AssetServer负责。
}

impl Lease {
    fn pending(&self, server: &AssetServer) -> bool {
        matches!(
            server.load_state(self.handle.id()),
            bevy::asset::LoadState::NotLoaded | bevy::asset::LoadState::Loading
        )
    }
}

// 只记录碰撞窗口实际命中的非平页。已完成的句柄跨批次按清单重新校验，不能占用在途槽。
#[derive(Default)]
pub(super) struct PageBatch {
    pub after: Option<SparseHeightTileKey>,
    pub ready: BTreeMap<SparseHeightTileKey, (Handle<SparseHeightTileAsset>, String)>,
    pub sources: BTreeMap<SparseHeightTileKey, Arc<SparseHeightTile>>,
    pub craters: SparseCraterTiles,
}

#[derive(Default)] // 只保留一个已采用版本、一个候选和一个迟到结果，不串联历史版本。
pub(super) struct RetiredPlanningPayload {
    pub applied: Option<Arc<Layout>>, // 被替换或切换场景退出的唯一已采用布局。
    pub candidate: Option<Layout>,    // 等待IO时被换代的唯一候选布局。
    pub completion: Option<Completion>, // 单飞任务唯一迟到/拒收完成值。
    pub pages: PageBatch, // 取消时整批移动待用页，随候选一起在后台释放。
    pub applied_pages: PageBatch,
    pub stamps: Vec<Arc<SourceStamp>>, // 被替换或移出窗口的逐页签名随同版布局释放。
} // 退役未排空时禁止新增候选，因此各槽不会累计多个版本。

#[derive(Resource, Default)] // 插件幂等初始化。
pub(crate) struct LayeredCollisionRuntime {
    // 独立于历史双层和显示同网格模式。
    pub(super) scene_id: Option<SceneId>, // 当前场景。
    pub(super) root: Option<Entity>,  // 当前根。
    pub(super) path: Option<String>,  // 当前稀疏清单路径。
    pub(super) manifest: Option<Handle<SparseHeightManifestAsset>>, // 强引用维持正式源。
    pub(super) manifest_revision: u64, // 不因相机移动换代。
    pub(super) desired: Option<Arc<Request>>, // 在途冻结需求；同内容普通走动不改变其发布身份。
    pub(super) last_player_center: Option<Vec2>, // 唯一合并的最新玩家位置；当前候选完成后下一帧追赶，不积压位置队列。
    pub(super) applied: Option<Arc<Request>>,    // 当前完整采用版本。
    pub(super) applied_layout: Option<Arc<Layout>>, // 只保留已采用拓扑，候选失败不污染下一轮缓存。
    pub(super) retire_task: Option<Task<()>>,    // 至多一个后台析构任务，实际完成才归还槽位。
    pub(super) retired: RetiredPlanningPayload, // 至多一个固定待释放集合；切换场景重复调用仅移动尚未取走的所有权。
    pub(super) request_started: Option<Instant>, // 当前票据冻结时刻，跨后台与IO阶段保持不变。
    pub(super) ticket: u64,                     // 所有阶段共用取消身份。
    pub(super) task: Option<Task<TaskResult>>,  // 被换代任务仍占槽直到实际完成。
    pub(super) layout: Option<Layout>,          // 页准备中的唯一候选。
    pub(super) resident: BTreeMap<ChunkKey, Resident>, // 最大512个有效块。
    pub(super) leases: BTreeMap<SparseHeightTileKey, Lease>, // 仅保留最多四个未完成 IO。
    pub(super) pages: PageBatch,
    pub(super) applied_pages: PageBatch, // 已采用正式句柄可复用，实时页和浅坑 Arc 在下次比较前保持有效。
    pub(super) failed_ticket: Option<u64>,          // 同一坏输入不忙等重试。
} // 显示和作者文件不会被此资源修改。

// 在途任务真正完成后才释放实例并发席位。
impl LayeredCollisionRuntime {
    fn loading(&self, server: &AssetServer) -> bool {
        self.leases.values().any(|lease| lease.pending(server))
    }

    /// 撤回后可能直接沿用旧地面，不再进入加载阶段。只回收已结束且没有接收方的旧句柄。
    pub(super) fn reap_unused_io(&mut self, server: &AssetServer) {
        if self.layout.is_none() {
            self.leases.retain(|_, lease| lease.pending(server));
        }
    }

    pub(in crate::scenes::dynamic_scene) fn background_busy(&self, server: &AssetServer) -> bool {
        // 只有真实任务占用实例席位，尚未派发的游标不能在坏热更新期间长期阻塞其他实例。
        self.task.is_some() || super::retirement::busy(self) || self.loading(server)
    }

    pub(in crate::scenes::dynamic_scene) fn background_finished(&self, server: &AssetServer) -> bool {
        self.task.as_ref().is_none_or(|task| task.is_finished())
            && self.retire_task.as_ref().is_none_or(|task| task.is_finished())
            && !self.loading(server)
    }
}
