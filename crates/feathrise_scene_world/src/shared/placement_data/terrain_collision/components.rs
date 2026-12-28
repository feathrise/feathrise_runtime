//! 三维地形请求、形状完成与安装事件组件。
use super::*;
#[derive(Component, Default)]
pub struct TerrainPatchCollisionRequest {
    pub(super) generation: u64,
}

/// 作者体积候选先准备真实形状，必须等高度面让位后才安装独立物理。
#[derive(Component)]
pub struct DeferredTerrainPreviewCollider;

/// 真实失败显式通知候选所有者；大地形不再靠固定总耗时取消来猜测后台是否失败。
#[derive(Component)]
pub struct TerrainPatchColliderFailure(pub(super) String);
impl TerrainPatchColliderFailure {
    pub fn detail(&self) -> &str {
        &self.0
    }
}

impl TerrainPatchColliderReady {
    pub(crate) fn matches(&self, request: &TerrainPatchCollisionRequest) -> bool {
        self.surface_ready && self.matches_geometry(request)
    }
    pub(crate) fn matches_geometry(&self, request: &TerrainPatchCollisionRequest) -> bool {
        self.generation == request.generation
    }
}

#[derive(Component, Clone)]
pub(crate) struct TerrainPatchColliderReady {
    pub(crate) collider: Collider,
    pub(super) physical: Collider, // 已烘焙世界缩放，物理实体自身固定单位缩放。
    pub(super) lod: Option<super::types::CollisionMode>, // 单形状也可能显式保原或使用源节点档位。
    pub(crate) scale: Vec3,
    pub(super) generation: u64,
    pub(crate) meshes: std::sync::Arc<[(Entity, Handle<Mesh>)]>, // 与碰撞同代的真实可视源，正式光追事务只读复用。
    pub(crate) surface_ready: bool, // 流送分块的材质也完整绑定后才能共同采用，避免逐帧出现白块。
}

#[derive(Component, Default)]
pub(in crate::shared::placement_data) struct TerrainMeshSources(pub(super) HashSet<AssetId<Mesh>>);

#[derive(Component)]
pub(in crate::shared::placement_data) struct TerrainWorldReady;

#[derive(Component)]
pub(crate) struct InstallTerrainPatchCollider;

/// 已进入正式拓扑的根只由联合发布安装碰撞，热更完成不能单独替换物理。
#[derive(Component)]
pub(in crate::shared::placement_data) struct FormalTerrainPatchCollider;

#[derive(Component)]
/// 已烘焙世界缩放的独立物理根；共享LOD仅识别精确单位尺度采用，生命周期仍由地形域拥有。
pub(crate) struct TerrainPhysicsProxy;

/// 独立物理实体不挂在 GLB World 树下，LOD 仍须沿真实摆放读取继承策略。
#[derive(Component)]
pub(crate) struct PlacementColliderOwner {
    pub(crate) placement: Entity,
    pub(crate) lod: Option<super::types::CollisionMode>,
}

/// 正式普通 GLB 的碰撞请求从同一个已完成 World 读取子节点摘要。
#[derive(Component, Default)]
pub(in crate::shared::placement_data) struct SourceSceneCollision {
    pub(super) partitioned: bool,
    pub(super) generation: u64,
    // 记录实际登记碰撞的批次容器，候选采用后容器不变，取消时可精确归还。
    pub(in crate::shared::placement_data) owner: Option<Entity>,
    pub(super) superseded: bool, // 已采用子场景保留上一完整代理，等外层新批次重做来源。
}

impl SourceSceneCollision {
    pub(in crate::shared::placement_data) fn new(owner: Option<Entity>) -> Self {
        Self { owner, ..Self::default() }
    }

    pub(in crate::shared::placement_data) fn is_tracked(&self) -> bool {
        self.owner.is_some()
    }
}

/// 分组代理共享单位缩放刚体，记录当前整组是否已在物理树采用。
#[derive(Component, Default)]
pub(in crate::shared::placement_data) struct PartitionColliderBody(pub(super) bool);

/// 分帧登记期间也由真实摆放持有代理，场景关闭时不会遗留半成品刚体。
#[derive(Component)]
pub(in crate::shared::placement_data) struct PartitionColliderPreparing(pub(super) Entity);

#[derive(Component, Clone, Copy)]
pub(in crate::shared::placement_data) struct PartitionColliderReady {
    pub(super) body: Option<Entity>, // None 表示作者主动关闭了所有子网格的碰撞。
    pub(super) generation: u64,
    pub(super) scale: Vec3,
}

impl PartitionColliderReady {
    pub(in crate::shared::placement_data) fn matches(&self, request: &TerrainPatchCollisionRequest) -> bool {
        self.generation == request.generation
    }
}

/// 记录作者对碰撞的临时遮蔽，迟到的单体和多体代理均读取摆放根上的标记。
#[derive(Component)]
pub(super) struct AuthorCollisionSuppression;

/// 单体代理只归还自己插入的 ColliderDisabled，保留其它系统的物理暂停。
#[derive(Component)]
pub(super) struct ProxyCollisionSuppression;

/// 普通完整 GLB 的世界空间物理根，单体和分组都保留独立静态刚体。
#[derive(Component)]
pub(crate) struct SourceGlbPhysicsRoot;

/// 独立物理根不会被GLB热重建删除；作者根拥有其唯一生命期。
#[derive(Component)]
pub(in crate::shared::placement_data) struct TerrainColliderProxy(
    pub(in crate::shared::placement_data) Entity,
    pub(in crate::shared::placement_data) Mat4, // 上次已安装作者位姿；只变平移/朝向时复用同一后台形状。
);
