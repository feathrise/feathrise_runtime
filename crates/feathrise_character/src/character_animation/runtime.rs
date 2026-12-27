//! 资产装配、代次校验及实际 AnimationPlayer 所有权。作者和游戏都使用这条播放链。

mod authoring_stop;
pub(super) mod notifications;
mod members;
mod mixing;

use std::collections::{HashMap, HashSet};
use std::sync::{
    Arc, Weak,
    atomic::{AtomicU64, Ordering},
};

use bevy::{
    asset::{
        AssetEventSystems, AssetLoadFailedEvent, AssetLoader, LoadContext, LoadState, io::Reader,
    },
    ecs::{schedule::common_conditions::resource_exists, system::SystemParam},
    prelude::*,
    tasks::{AsyncComputeTaskPool, Task, futures::check_ready},
};
use feathrise_scene_core::cinematic::CinematicAnimationOwner;

use super::definition::*;
use super::AnimationEventNotification;
use super::evaluate::{ActionStateWindow, Compiled, ControllerInputs, LayerClock, LayerStatus, NO_STATE, RequestBlocker, sample_time};
use super::playback::Blend;
use super::prepare::{self, Computed, Prepared, Rig, RigNode};
use crate::animation_retarget::{BaseGraphClips, DrivenFields};
use members::MemberClocks;
use authoring_stop::ControllerPlaybackStopped;
pub use authoring_stop::{controller_playback_stopped, start_controller_playback, stop_controller_playback};

static NEXT_REVISION: AtomicU64 = AtomicU64::new(1);

// 迁出场景库后仍沿用既有资产和加载器的 Bevy 类型路径，兼容旧工程的加载元数据。
#[derive(Asset, TypePath)]
#[type_path = "feathrise_scene::character_animation::runtime"]
pub struct ControllerAsset {
    compiled: Arc<Compiled>,
    references: std::collections::HashSet<ClipRef>,
    revision: u64,
    preview_overlays: bool,
}

impl ControllerAsset {
    pub fn new(definition: ControllerDefinition) -> Result<Self, String> {
        // 运行时与作者预览共用组合节点，游戏可使用同一状态的遮罩和权重。
        Self::compile(definition, true)
    }
    /// 为作者视口预编译叠加节点，点播时可继续沿用当前图和播放器。
    pub fn new_for_preview(definition: ControllerDefinition) -> Result<Self, String> {
        Self::compile(definition, true)
    }
    fn compile(definition: ControllerDefinition, preview_overlays: bool) -> Result<Self, String> {
        let compiled = Arc::new(Compiled::new(definition)?);
        let references = prepare::wanted(&compiled);
        Ok(Self {
            compiled,
            references,
            revision: NEXT_REVISION.fetch_add(1, Ordering::Relaxed),
            preview_overlays,
        })
    }
    pub fn definition(&self) -> &ControllerDefinition {
        &self.compiled.authored
    }
    /// 按所在层及稳定 ID 检查玩法要上报的状态是否属于这个控制器。
    pub fn contains_state(&self, kind: LayerKind, id: &str) -> bool {
        self.compiled.source.layers.iter().zip(&self.compiled.layers)
            .any(|(layer, compiled)| layer.kind == kind && compiled.contains_state(id))
    }
}

#[derive(Default, TypePath)]
#[type_path = "feathrise_scene::character_animation::runtime"]
struct Loader;
impl AssetLoader for Loader {
    type Asset = ControllerAsset;
    type Settings = ();
    type Error = BevyError;

    async fn load(
        &self,
        reader: &mut dyn Reader,
        _settings: &Self::Settings,
        _context: &mut LoadContext<'_>,
    ) -> Result<Self::Asset, Self::Error> {
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).await?;
        let definition =
            serde_json::from_slice(bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes))?;
        Ok(ControllerAsset::new(definition)?)
    }
    fn extensions(&self) -> &[&str] {
        &["animation_controller.json"]
    }
}

#[derive(Component, Debug, Clone, PartialEq, Eq)]
#[require(ControllerInputs, ControllerStatus, Pending)]
pub struct ControllerBinding {
    pub controller: Handle<ControllerAsset>,
    pub player: Entity,
    base_graph: Option<Handle<AnimationGraph>>,
}

impl ControllerBinding {
    pub fn new(controller: Handle<ControllerAsset>, player: Entity) -> Self {
        Self {
            controller,
            player,
            base_graph: None,
        }
    }
    /// 历史播放图接入时保留所有节点索引，应用可继续按原技能条块提交节点。
    pub fn with_base_graph(mut self, graph: Handle<AnimationGraph>) -> Self {
        self.base_graph = Some(graph);
        self
    }
}

#[derive(Component, Default, Debug)]
pub struct ControllerStatus {
    /// 当前移动剪辑完整播放一轮的距离（模型单位），可能包含多个左右循环。
    pub cycle_distance: Option<f32>,
    /// 相邻异侧落脚的距离（模型单位），无法确认交替步数时为空。
    pub step_distance: Option<f32>,
    pub layers: Vec<LayerStatus>,
    /// 实际成员的独立时间；组合名称不冒充一段动画的播放进度。
    pub members: Vec<MemberStatus>,
    /// 真实混合输出中仍有姿势贡献的规则 ID，按作者优先顺序回执，不含被完全覆盖的规则。
    pub active_mixing_rules: Vec<String>,
    /// 与 active_mixing_rules 一一对应，指向已采用定义的 groups。不同层允许同 ID，按索引区分。
    pub active_mixing_rule_indices: Vec<usize>,
    /// 混合空间本次实际提交给播放器的非零贡献，按规则和骨骼区域区分。
    pub blend_samples: Vec<BlendSampleStatus>,
    pub member_window_error: Option<String>,
    /// 已实际采用的组合动作及其独立时钟，不把编辑器的点击请求冒充播放回执。
    pub overlays: Vec<OverlayStatus>,
    pub preview_action_disabled: bool,
    pub error: Option<String>,
    /// 玩法提供的移动目标，保留原请求中的 ID 或名称。
    pub requested_state: Option<String>,
    /// 最近一次求值中，该目标未开始播放的原因。
    pub request_blocker: Option<String>,
    /// 作者动作轨的目标与等待原因，与主体轨分别回执。
    pub requested_action: Option<String>,
    pub action_request_blocker: Option<String>,
    /// 正式技能条块由应用拥有，单独暴露真实条块及其当前混合权重。
    pub external_action: Option<ActionStatus>,
    owner: Option<Entity>,
    base: Option<AssetId<AnimationGraph>>,
    revision: Option<u64>,
    last_request_blocker: Option<RequestBlocker>,
    last_action_request_blocker: Option<RequestBlocker>,
}

/// 索引对应当前已采用的 ControllerAsset.definition().groups，换版后须重新读取。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BlendSampleStatus {
    pub rule: usize,
    pub member: usize,
    pub region: usize,
    pub value: f32,
    /// 保留作者输入的原始角度，只有查找邻居时才折回一圈。
    pub direction_degrees: Option<f32>,
    /// 同步后的支撑相位，左脚为 0、右脚为 0.5。独立时钟不报告相位。
    pub support_phase: Option<f32>,
    /// 同一成员可同时走普通和增量通道。只有普通通道参与步频。
    pub additive: bool,
    pub weight: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct OverlayStatus {
    pub kind: LayerKind,
    pub state: String,
    pub seconds: f32,
    pub paused: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MemberStatus {
    pub kind: LayerKind,
    pub state: String,
    pub seconds: f32,
    pub window_id: Option<u64>,
    /// 技能条块的淡入淡出权重；组内骨骼范围及混合权重仍由组合配置决定。
    pub timeline_weight: f32,
}
impl ControllerStatus {
    pub fn ready(&self) -> bool {
        self.owner.is_some()
    }
    pub fn owns(&self, player: Entity) -> bool {
        self.owner == Some(player)
    }
    /// 技能节点号仅在控制器已采用的那一张宿主图内有效。等待后台换图时仍回执原图。
    pub fn uses_base_graph(&self, graph: &Handle<AnimationGraph>) -> bool {
        self.ready() && self.base == Some(graph.id())
    }
    /// 回执只代表已完整采用的定义，发送新绑定不等于新图已经就绪。
    pub fn uses_definition(&self, asset: &ControllerAsset) -> bool {
        self.ready() && self.revision == Some(asset.revision)
    }
    fn publish_request(
        &mut self, compiled: &Compiled, kind: LayerKind, requested: Option<&str>, blocker: Option<RequestBlocker>,
    ) {
        let (request, message, last_blocker) = match kind {
            LayerKind::Action => (&mut self.requested_action, &mut self.action_request_blocker, &mut self.last_action_request_blocker),
            _ => (&mut self.requested_state, &mut self.request_blocker, &mut self.last_request_blocker),
        };
        let changed = request.as_deref() != requested;
        if changed {
            *request = requested.map(str::to_owned);
        }
        // 持续等待同一原因时复用已发布文本，避免播放帧反复分配。
        if changed || *last_blocker != blocker {
            *message = blocker.zip(requested).map(|(blocker, target)| blocker.describe(compiled, target));
            *last_blocker = blocker;
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ActionStatus {
    pub id: u64,
    pub seconds: f32,
    pub weight: f32,
    pub upper_body_only: bool,
}

/// 宿主技能轨的表现输入。条块 ID 与实际片段时间由玩法系统决定。
#[derive(Clone, Copy, Debug)]
pub struct ActionWindow {
    pub id: u64,
    pub node: AnimationNodeIndex,
    pub seconds: f32,
    pub upper_body_only: bool,
    pub blend_in: f32,
    pub blend_out: f32,
}

#[derive(Component, Debug)]
pub struct ControllerAction {
    pub window: Option<ActionWindow>,
    pub allow_adoption: bool,
}
impl Default for ControllerAction {
    fn default() -> Self {
        Self {
            window: None,
            allow_adoption: true,
        }
    }
}

#[derive(SystemSet, Clone, Debug, PartialEq, Eq, Hash)]
pub struct ControllerSet;

/// 采用已准备好的控制器，并更新实际播放器的权重和时间。
///
/// 暂停此集合时仍处理资产事件及已失效控制器的播放器退场。
#[derive(SystemSet, Clone, Debug, PartialEq, Eq, Hash)]
pub struct ControllerSamplingSet;

pub struct AnimationControllerPlugin;

impl AnimationControllerPlugin {
    /// 场景、角色工作台和游戏能按任意顺序接入，同一 App 只推进一次播放器。
    pub fn install(app: &mut App) {
        if !app.is_plugin_added::<Self>() {
            app.add_plugins(Self);
        }
    }
}

impl Plugin for AnimationControllerPlugin {
    fn build(&self, app: &mut App) {
        feathrise_scene_content::gltf_source::install_gltf_source_identity(app);
        notifications::install(app);
        super::install_pose(app);
        app.init_asset::<ControllerAsset>()
            .init_asset_loader::<Loader>()
            .init_resource::<Preparation>()
            .add_observer(wake_rig)
            .add_systems(
                PostUpdate,
                (
                    (release_players, (prepare_actors, play_controllers).chain().in_set(ControllerSamplingSet))
                        .chain()
                        .in_set(ControllerSet)
                        .before(AssetEventSystems)
                        .before(bevy::animation::advance_animations),
                    // 先收齐本帧同句柄的修改，再决定后台副本能否登记。派生图仍等 Bevy 建好索引后才采用。
                    poll_preparation.after(AssetEventSystems),
                )
                    // 编辑器和游戏可以并列安装；纯资产或场景夹具尚未装 Bevy 动画时保持可用。
                    .run_if(resource_exists::<Assets<Gltf>>)
                    .run_if(resource_exists::<Assets<AnimationGraph>>)
                    .run_if(resource_exists::<Assets<AnimationClip>>),
            );
    }
}

/// 异步实例可能先生成播放器。无目标的子树只检查一次，第一枚目标到达时再尝试绑定。
#[derive(Component)]
struct WaitingForTargets;

fn wake_rig(event: On<Add<bevy::animation::AnimationTargetId>>, mut commands: Commands,
    owners: Query<&bevy::animation::AnimatedBy>, waiting: Query<(), With<WaitingForTargets>>) {
    if waiting.is_empty() { return; }
    let player = owners.get(event.entity).map_or(event.entity, |owner| owner.0);
    if waiting.contains(player) { commands.entity(player).try_remove::<WaitingForTargets>(); }
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct GraphKey {
    previous: Option<Arc<DrivenFields>>,
    revision: u64,
    rig: Arc<Rig>,
    base: Option<(AssetId<AnimationGraph>, u64)>,
    published_base: bool,
    sources: Vec<(AssetId<Gltf>, u64)>,
}

impl GraphKey {
    /// 程序化基图可没有槽表。同一基图的有表和无表版本不能相互命中，迟到时重新核对实际播放器。
    fn matches_base(&self, slots: Option<&BaseGraphClips>) -> bool {
        let Some((id, _)) = self.base else { return true; };
        match slots {
            Some(slots) => self.published_base && slots.graph.id() == id && Arc::ptr_eq(&slots.rig, &self.rig),
            None => !self.published_base,
        }
    }
}

/// 实际路径或部位与技能槽表不符时，该发布代次不可用。仅在绑定、修订或槽表改变后再捕获。
struct RejectedRig {
    player: Entity,
    revision: u64,
    base: Option<(AssetId<AnimationGraph>, u64)>,
    slots: Weak<Rig>,
    published: bevy::ecs::change_detection::Tick,
}

#[derive(Component, Default)]
struct Pending {
    rejected_rig: Option<RejectedRig>,
    key: Option<GraphKey>,
    player: Option<Entity>,
    sources: HashMap<String, Handle<Gltf>>,
    invalid: Option<String>,
    observed_epoch: u64,
}

#[derive(Resource, Default)]
struct Preparation {
    epoch: u64,
    task: Option<(GraphKey, Task<Result<Computed, String>>)>,
    cache: HashMap<GraphKey, Weak<Prepared>>,
    completed: Option<(GraphKey, Result<Arc<Prepared>, String>)>,
    load_errors: HashMap<AssetId<ControllerAsset>, String>,
    source_changes: HashMap<AssetId<Gltf>, (u64, Option<String>)>,
    base_revisions: HashMap<AssetId<AnimationGraph>, u64>,
    unthreaded: HashSet<AssetId<AnimationGraph>>,
}

impl Preparation {
    fn source_changed(&mut self, id: AssetId<Gltf>, error: Option<String>) {
        self.epoch = self.epoch.wrapping_add(1);
        self.source_changes.insert(id, (self.epoch, error));
    }

    fn source_revision(&self, id: AssetId<Gltf>) -> u64 {
        self.source_changes.get(&id).map_or(0, |change| change.0)
    }

    fn source_key(&self, handles: &HashMap<String, Handle<Gltf>>) -> Vec<(AssetId<Gltf>, u64)> {
        let mut key: Vec<_> = handles
            .values()
            .map(|handle| (handle.id(), self.source_revision(handle.id())))
            .collect();
        key.sort_unstable();
        key
    }
}

#[derive(Component)]
struct Active {
    player: Entity,
    prepared: Arc<Prepared>,
    key: GraphKey,
    clocks: Vec<LayerClock>,
    members: MemberClocks,
    action: ActionClock,
    preview: PreviewMix,
    preview_restart: u64,
    output: NodeOutput,
    events: notifications::Cursors,
}

/// 只有沿用同一播放器和实际骨架时才可能遗留旧图的外部变换。它也决定新图能否共享缓存。
fn previous_fields(active: Option<&Active>, player: Entity, rig: &Rig) -> Option<Arc<DrivenFields>> {
    let old = active.filter(|old| old.player == player && old.key.rig.as_ref() == rig)?;
    (!old.prepared.driven.is_empty()).then(|| Arc::clone(&old.prepared.driven))
}

#[derive(Component)]
struct PlaybackOwner {
    entity: Entity,
    graph: Handle<AnimationGraph>,
    fallback: Option<Handle<AnimationGraph>>,
}

fn poll_preparation(
    mut state: ResMut<Preparation>,
    mut gltf_events: MessageReader<AssetEvent<Gltf>>,
    mut controller_events: MessageReader<AssetEvent<ControllerAsset>>,
    mut graph_events: MessageReader<AssetEvent<AnimationGraph>>,
    mut errors: MessageReader<AssetLoadFailedEvent<ControllerAsset>>,
    mut source_errors: MessageReader<AssetLoadFailedEvent<Gltf>>,
    controllers: Res<Assets<ControllerAsset>>,
    requests: Query<(&ControllerBinding, &Pending)>,
    snapshots: Query<RigNode<'_>, With<AnimationPlayer>>,
    published: Query<&BaseGraphClips>,
    mut graphs: ResMut<Assets<AnimationGraph>>,
    mut clips: ResMut<Assets<AnimationClip>>,
) {
    for event in graph_events.read() {
        if let AssetEvent::Added { id } | AssetEvent::Removed { id } = *event {
            state.unthreaded.remove(&id);
        }
        if let AssetEvent::Modified { id } | AssetEvent::Removed { id } = *event {
            // 只撤销绑定明确引用过的基图版本。派生图的登记与回收不能触发下一轮重建。
            state.base_revisions.remove(&id);
        }
    }
    for event in gltf_events.read() {
        match *event {
            AssetEvent::Modified { id } => state.source_changed(id, None),
            AssetEvent::Added { id } if state.source_changes.contains_key(&id) => {
                state.source_changed(id, None)
            }
            AssetEvent::Removed { id } => {
                if state.source_changes.remove(&id).is_some() {
                    state.epoch = state.epoch.wrapping_add(1);
                }
            }
            _ => {}
        }
    }
    for error in source_errors.read() {
        state.source_changed(error.id, Some(error.error.to_string()));
    }
    for event in controller_events.read() {
        match *event {
            AssetEvent::Added { id } | AssetEvent::Modified { id } | AssetEvent::Removed { id } => {
                state.load_errors.remove(&id);
            }
            _ => {}
        }
    }
    for error in errors.read() {
        state.load_errors.insert(error.id, error.error.to_string());
    }
    if let Some(result) = state.task.as_mut().and_then(|(_, task)| check_ready(task)) {
        let (key, _) = state.task.take().unwrap();
        // 图在本次换代中才有效。迟到结果不登记 Bevy 资产，也不覆盖已采用的模型。
        if key.base.is_some_and(|(id, version)| {
            state.base_revisions.get(&id) != Some(&version) || !graphs.contains(id)
        }) || key.sources.iter().any(|&(id, revision)| state.source_revision(id) != revision)
            || !requests.iter().any(|(binding, pending)| {
                pending.key.as_ref() == Some(&key)
                    && pending.player == Some(binding.player)
                    && key.matches_base(published.get(binding.player).ok())
                    && Rig::snapshot(binding.player, &snapshots).is_ok_and(|current| key.rig.matches_snapshot(current))
                    && binding.base_graph.as_ref().map(Handle::id) == key.base.map(|(id, _)| id)
                    && controllers
                        .get(&binding.controller)
                        .is_some_and(|asset| asset.revision == key.revision)
                    && !state.load_errors.contains_key(&binding.controller.id())
            })
        {
            return;
        }
        let result = result.map(|computed| {
            let prepared = Arc::new(computed.publish(&mut graphs, &mut clips));
            // Bevy 用资产消息准备图求值索引。收到登记消息之前保留旧图，避免先换句柄后出现一帧空姿态。
            state.unthreaded.insert(prepared.graph.id());
            state.cache.retain(|_, value| value.strong_count() != 0);
            state.cache.insert(key.clone(), Arc::downgrade(&prepared));
            prepared
        });
        state.completed = Some((key, result));
    }
}

type RigOwners<'a> = (
    Entity,
    &'a PlaybackOwner,
    &'a mut AnimationPlayer,
    Option<&'a mut AnimationGraphHandle>,
);

fn release_players(
    mut commands: Commands,
    bindings: Query<&ControllerBinding>,
    cinematic: Query<(), With<CinematicAnimationOwner>>,
    states: Query<(Entity, Option<&ControllerBinding>, Option<&Active>, Option<&super::PoseRig>), With<ControllerStatus>>,
    mut players: Query<RigOwners<'_>>,
) {
    for (rig, owner, mut player, graph) in &mut players {
        if bindings
            .get(owner.entity)
            .is_ok_and(|binding| binding.player == rig)
        {
            continue;
        }
        if cinematic.contains(owner.entity) {
            continue; // 演出结束后再交还原图，避免中途取走其播放器。
        }
        if let Some(mut graph) = graph.filter(|graph| graph.0 == owner.graph) {
            player.stop_all();
            if let Some(fallback) = &owner.fallback {
                graph.0 = fallback.clone();
            } else {
                commands.entity(rig).remove::<AnimationGraphHandle>();
            }
        }
        commands.entity(rig).remove::<PlaybackOwner>();
    }
    for (entity, binding, active, pose) in &states {
        if binding.is_none() {
            commands
                .entity(entity)
                .remove::<(ControllerStatus, Pending, Active)>();
        } else if let Some(active) = active
            && (Some(active.player) != binding.map(|binding| binding.player)
                || !players.contains(active.player))
        {
            commands
                .entity(entity)
                .remove::<Active>()
                .insert(ControllerStatus::default());
        } else {
            continue;
        }
        if pose.is_some_and(|rig| rig.managed.is_some()) {
            commands.entity(entity).remove::<super::PoseRig>();
        }
    }
}

#[derive(SystemParam)]
struct Sources<'w> {
    server: Res<'w, AssetServer>,
    controllers: Res<'w, Assets<ControllerAsset>>,
    gltfs: Res<'w, Assets<Gltf>>,
    worlds: Option<Res<'w, Assets<bevy::world_serialization::WorldAsset>>>,
    nodes: Option<Res<'w, Assets<bevy::gltf::GltfNode>>>,
    clips: Res<'w, Assets<AnimationClip>>,
    graphs: Res<'w, Assets<AnimationGraph>>,
}

type Actor<'a> = (
    Entity,
    &'a ControllerBinding,
    &'a mut ControllerStatus,
    &'a mut Pending,
    Option<&'a Active>,
    Option<&'a ControllerAction>,
    Has<CinematicAnimationOwner>,
);

fn prepare_actors(
    mut commands: Commands,
    sources: Sources,
    mut preparation: ResMut<Preparation>,
    mut actors: Query<Actor<'_>, Without<ControllerPlaybackStopped>>,
    mut players: Query<(
        &mut AnimationPlayer,
        Option<&AnimationGraphHandle>,
        Option<&PlaybackOwner>,
    ), Without<WaitingForTargets>>,
    published: Query<Ref<BaseGraphClips>>,
    rigs: Query<RigNode<'_>>,
    mut poses: super::pose::Bindings,
) {
    poses.refresh();
    for (entity, binding, mut status, mut pending, active, action, cinematic) in &mut actors {
        // 同一实体的模型热换也会改变骨架。只比对冻结身份，候选变化后才重采集整条子树。
        let current = match Rig::snapshot(binding.player, &rigs) {
            Ok(snapshot) => snapshot,
            Err(error) => {
                if status.error.as_deref() != Some(error) { status.error = Some(error.to_owned()); }
                continue;
            }
        };
        // 只检查已经采用的骨架。等候新图时也要响应外层实例换代、迟到布局和重挂父级。
        let same_target = active.is_some_and(|a| a.player == binding.player && a.key.rig.matches_snapshot(current));
        if same_target {
            poses.adopt(&mut commands, entity, binding.player, current);
        }
        if let Some(error) = preparation.load_errors.get(&binding.controller.id()) {
            if status.error.as_deref() != Some(error) {
                status.error = Some(error.clone());
            }
            continue;
        }
        let Some(asset) = sources.controllers.get(&binding.controller) else {
            if let LoadState::Failed(error) = sources.server.load_state(binding.controller.id()) {
                status.error = Some(error.to_string());
            }
            continue;
        };
        let (base, base_graph) = if let Some(handle) = &binding.base_graph {
            let Some(graph) = sources.graphs.get(handle) else { continue; };
            let id = handle.id();
            let version = preparation.base_revisions.entry(id)
                .or_insert_with(|| NEXT_REVISION.fetch_add(1, Ordering::Relaxed));
            (Some((id, *version)), Some(graph))
        } else {
            (None, None)
        };
        let publication = base.and_then(|_| published.get(binding.player).ok());
        let base_clips = publication.as_deref();
        let published_base = base_clips.is_some();
        if base_clips.is_some_and(|slots| Some(slots.graph.id()) != base.map(|(id, _)| id)
            || !slots.rig.matches_snapshot(current)) {
            pending.rejected_rig = None;
            continue; // 新基图已发布、旧控制器仍在冻结窗口，不能把两代节点拼起来。
        }
        if let Some(failed) = &pending.rejected_rig {
            if failed.player == binding.player && failed.revision == asset.revision && failed.base == base
                && publication.as_ref().is_some_and(|slots| slots.last_changed() == failed.published
                    && std::ptr::eq(failed.slots.as_ptr(), Arc::as_ptr(&slots.rig)))
            {
                continue;
            }
            pending.rejected_rig = None;
        }
        let rig_changed = pending.key.as_ref().is_some_and(|key| !key.rig.matches_snapshot(current));
        if !rig_changed && active.is_some_and(|active| {
            active.player == binding.player
                && active.key.revision == asset.revision
                && active.key.base == base
                && active.key.matches_base(base_clips)
                && pending.observed_epoch == preparation.epoch
                && pending.key.as_ref() == Some(&active.key)
        }) {
            status.error.take();
            continue;
        }
        if cinematic || action.is_some_and(|action| !action.allow_adoption) {
            continue;
        }
        let Ok((mut player, graph, owner)) = players.get_mut(binding.player) else {
            continue;
        };
        if owner.is_some_and(|owner| owner.entity != entity) {
            status.error = Some("该动画播放器已绑定给其他角色".into());
            continue;
        }
        if rig_changed || pending.player != Some(binding.player)
            || pending
                .key
                .as_ref()
                .is_none_or(|key| key.revision != asset.revision || key.base != base || !key.matches_base(base_clips))
        {
            if preparation.task.is_some() {
                continue; // 只有一个剪辑复制/重映射工作槽，稳定播放不中断。
            }
            let Some(rig) = Rig::capture(binding.player, &rigs) else {
                // 播放器自身尚未命名时只读取根节点，不等待已经存在的目标再次加入。
                if rigs.get(binding.player).is_ok_and(|node| node.0.is_some()) {
                    commands.entity(binding.player).insert(WaitingForTargets);
                }
                continue;
            };
            // 首次捕获核对完整路径与指派后共享同一份快照。等加载和后台结果时只查身份。
            let rig = if let Some(slots) = &publication {
                if *slots.rig != rig {
                    pending.rejected_rig = Some(RejectedRig {
                        player: binding.player, revision: asset.revision, base,
                        slots: Arc::downgrade(&slots.rig), published: slots.last_changed(),
                    });
                    status.error = Some("当前骨骼路径或部位与已发布技能图不匹配，请重新装配技能图".into());
                    continue;
                }
                Arc::clone(&slots.rig)
            } else { Arc::new(rig) };
            pending.player = Some(binding.player);
            pending.sources = asset
                .references
                .iter()
                .map(|clip| (clip.path.clone(), sources.server.load(clip.path.clone())))
                .collect();
            pending.key = Some(GraphKey {
                previous: previous_fields(active, binding.player, &rig),
                published_base,
                revision: asset.revision,
                base,
                rig,
                sources: preparation.source_key(&pending.sources),
            });
            pending.invalid = None;
        } else if pending.observed_epoch != preparation.epoch {
            // 无关场景 GLB 更新不重扫角色骨架，也不生成另一张相同的图。
            let sources = preparation.source_key(&pending.sources);
            let key = pending.key.as_mut().unwrap();
            if key.sources != sources {
                key.previous = previous_fields(active, binding.player, &key.rig);
                key.sources = sources;
                pending.invalid = None;
            }
        }
        pending.observed_epoch = preparation.epoch;
        if pending.invalid.is_some() {
            continue;
        }
        let key = pending.key.as_ref().unwrap();
        if active.is_some_and(|active| &active.key == key) {
            status.error.take();
            continue;
        }
        if let Some(error) = key.sources.iter().find_map(|(id, _)| {
            preparation
                .source_changes
                .get(id)
                .and_then(|(_, error)| error.as_ref())
        }) {
            status.error = Some(error.clone());
            pending.invalid = Some(error.clone());
            continue;
        }
        let cached = preparation.cache.get(key).and_then(Weak::upgrade);
        let complete = preparation
            .completed
            .as_ref()
            .filter(|(done, _)| done == key)
            .map(|(_, result)| result);
        let prepared = if let Some(prepared) = cached {
            prepared
        } else if let Some(Err(error)) = complete {
            if status.error.as_deref() != Some(error) {
                status.error = Some(error.clone());
            }
            pending.invalid = Some(error.clone());
            continue;
        } else if preparation.task.is_none() {
            match prepare::capture_sources(
                &asset.references,
                &pending.sources,
                &sources.gltfs,
                &sources.clips,
                &sources.server,
                sources.nodes.as_deref(),
                sources.worlds.as_deref(),
                asset.compiled.source.preview_model.as_deref()
                    .filter(|_| asset.compiled.source.layers.iter().any(|layer| layer.kind == LayerKind::Movement))
                    .map(|path| (path, key.rig.as_ref())),
            ) {
                Ok(Some(clips)) => {
                    let key = key.clone();
                    let rig = Arc::clone(&key.rig);
                    let previous = key.previous.clone();
                    let compiled = Arc::clone(&asset.compiled);
                    let preview_overlays = asset.preview_overlays;
                    // 同一播放器上的技能与控制器会交替取样。只接入当前基图及同一代真实骨架的冻结输入。
                    let base_graph = base_graph.map(|graph| (graph.clone(), base_clips.cloned()));
                    preparation.task = Some((
                        key,
                        AsyncComputeTaskPool::get().spawn(async move {
                            prepare::compute(compiled, rig, clips, base_graph, preview_overlays, previous.as_deref())
                        }),
                    ));
                }
                Ok(None) => {}
                Err(error) => {
                    status.error = Some(error.clone());
                    pending.invalid = Some(error);
                }
            }
            continue;
        } else {
            continue;
        };
        if preparation.unthreaded.contains(&prepared.graph.id()) {
            continue;
        }
        let fallback = binding.base_graph.clone()
            .or_else(|| owner.and_then(|owner| owner.fallback.clone()))
            .or_else(|| {
                owner
                    .is_none()
                    .then(|| graph.map(|graph| graph.0.clone()))
                    .flatten()
            });
        let mut play = Active::new(binding.player, key.clone(), prepared.clone(), active);
        let layers = play.layer_status();
        player.stop_all();
        commands.entity(binding.player).insert((
            AnimationGraphHandle(prepared.graph.clone()),
            PlaybackOwner {
                entity,
                graph: prepared.graph.clone(),
                fallback,
            },
        ));
        if !same_target {
            poses.adopt(&mut commands, entity, binding.player, key.rig.skeleton());
        }
        commands.entity(entity).insert(play);
        status.owner = Some(binding.player);
        status.base = key.base.map(|(id, _)| id);
        status.revision = Some(asset.revision);
        status.layers = layers;
        status.members.clear();
        status.reset_mixing_samples();
        status.active_mixing_rules.clear();
        status.member_window_error = None;
        status.overlays.clear();
        status.preview_action_disabled = false;
        status.error = None;
        status.external_action = None;
        status.publish_request(&prepared.compiled, LayerKind::Base, None, None);
        status.publish_request(&prepared.compiled, LayerKind::Action, None, None);
    }
}

impl Active {
    fn new(
        player: Entity,
        key: GraphKey,
        prepared: Arc<Prepared>,
        previous: Option<&Self>,
    ) -> Self {
        let source = &prepared.compiled.source;
        let previous = previous.filter(|previous| previous.player == player);
        let same_rig_and_base = previous.is_some_and(|old| old.key.rig == key.rig && old.key.base == key.base);
        let sources_unchanged = same_rig_and_base && previous.is_some_and(|old| {
            old.key.sources.iter().all(|(id, version)| {
                key.sources.binary_search_by_key(id, |(id, _)| *id).ok()
                    .is_none_or(|index| key.sources[index].1 == *version)
            })
        });
        let members = previous.filter(|_| sources_unchanged)
            .map_or_else(MemberClocks::default, |previous| previous.members.preserve(&previous.prepared, &prepared));
        let events = previous.filter(|_| sources_unchanged)
            .map_or_else(notifications::Cursors::default, |old| old.events.preserve(&old.prepared, &prepared));
        let action = previous.filter(|old| {
            // 技能归宿主基图管理，主体 GLB 热更新不能抹掉暂停中的条块。作者动作仍核对来源。
            if old.action.legacy {
                same_rig_and_base && key.base.is_some() && old.key.published_base == key.published_base
            } else {
                sources_unchanged
            }
        }).and_then(|old| old.action.preserve(&old.prepared, &prepared)).unwrap_or_default();
        let clocks = source
            .layers
            .iter()
            .zip(&prepared.compiled.layers)
            .map(|(layer, compiled)| {
                let mut clock = LayerClock::new(compiled, layer.states.len());
                if let Some(previous) = previous
                    && let Some(index) = previous
                        .prepared
                        .compiled
                        .source
                        .layers
                        .iter()
                        .position(|old| old.kind == layer.kind)
                {
                    let old = &previous.clocks[index];
                    let old_layer = &previous.prepared.compiled.source.layers[index];
                    // 只核对这一层正在混合的规则。改动未播放图的系数不能截断其他层的淡化。
                    let groups_unchanged = old.weights.weights().iter().all(|&(state, _)| {
                        let Some(rule) = previous.prepared.states[index][state].blend_rule else { return true; };
                        let Some((i, j)) = prepared.matching_state(&previous.prepared, (index, state)) else { return false; };
                        let Some(next) = prepared.states[i][j].blend_rule else { return false; };
                        previous.prepared.compiled.authored.groups[rule] == prepared.compiled.authored.groups[next]
                            && previous.prepared.mixing.plans.get(rule).and_then(Option::as_ref)
                                == prepared.mixing.plans.get(next).and_then(Option::as_ref)
                    });
                    if sources_unchanged && groups_unchanged && let Some(preserved) = old.remap(old_layer, layer, compiled) {
                        return preserved;
                    }
                    if let Some(old_state) = previous.prepared.compiled.source.layers[index].states.get(old.state)
                        && let Some(index) = layer
                        .states
                        .iter()
                        .position(|state| state.id == old_state.id)
                    {
                        let seconds = if groups_unchanged && layer.states[index].clip == old_state.clip {
                            old.times[old.state]
                        } else {
                            0.0
                        };
                        clock.restore(index, seconds);
                    }
                }
                clock
            })
            .collect();
        Self {
            player,
            prepared,
            key,
            clocks,
            members,
            action,
            preview: PreviewMix::default(),
            preview_restart: previous.map_or(0, |previous| previous.preview_restart),
            output: NodeOutput::default(),
            events,
        }
    }
    fn layer_status(&mut self) -> Vec<LayerStatus> {
        self.prepared
            .compiled
            .source
            .layers
            .iter()
            .enumerate()
            .map(|(index, layer)| {
                let mut status = LayerStatus { kind: layer.kind, state: String::new(), transition: None,
                    progress: 0.0, finished: false, blend_progress: 1.0, last_reason: None };
                // 暂停采用新图时也发布保留的真实权重进度，不等下一次推进时钟才更正回执。
                self.clocks[index].status(layer, &self.prepared.durations[index], &mut status);
                status
            })
            .collect()
    }
}

type ActorPlayback<'a> = (
    Entity,
    &'a ControllerBinding,
    &'a mut Active,
    &'a mut ControllerInputs,
    &'a mut ControllerStatus,
    Option<&'a ControllerAction>,
    Option<&'a mut super::PoseRig>,
);

fn play_controllers(
    time: Res<Time>,
    real: Res<Time<Real>>,
    controllers: Res<Assets<ControllerAsset>>,
    graphs: Res<Assets<AnimationGraph>>,
    clips: Res<Assets<AnimationClip>>,
    mut actors: Query<ActorPlayback<'_>, (Without<CinematicAnimationOwner>, Without<ControllerPlaybackStopped>)>,
    mut players: Query<(&mut AnimationPlayer, &mut AnimationGraphHandle)>,
    mut notifications: MessageWriter<AnimationEventNotification>,
) {
    for (actor, binding, mut active, mut inputs, mut status, action, mut pose) in &mut actors {
        if active.player != binding.player {
            continue;
        }
        if inputs.uses_preview_clock()
            && controllers.get(&binding.controller).is_none_or(|asset| asset.revision != active.key.revision)
        {
            // 旧图的节点仍由 Bevy 在原时刻取样。Restore 已撤下次级修正，本帧按零步长重放，
            // 保留上次烘焙判定，不消费新稿的单步、触发器或重启请求。
            if players.get(active.player).is_ok_and(|(_, graph)| graph.0 == active.prepared.graph)
                && graphs.contains(&active.prepared.graph)
                && let Some(mut rig) = pose.filter(|rig| rig.managed == Some(active.player))
            {
                rig.sampled = (!inputs.preview_stopped() || !active.output.previous.is_empty()).then_some(0.);
                // 等稿间仅外层实例换代也会新建姿势组件。previous 只含原图已送入播放器的非零节点。
                rig.baked = active.output.previous.iter().any(|node| active.prepared.baked.contains(node));
            }
            continue;
        }
        let Ok((mut player, mut graph)) = players.get_mut(active.player) else {
            continue;
        };
        if graph.0 != active.prepared.graph {
            player.stop_all();
            graph.0 = active.prepared.graph.clone(); // 演出交还后恢复控制器完整图。
        }
        let Active {
            prepared,
            clocks,
            members,
            action: action_clock,
            preview,
            preview_restart,
            output,
            events,
            ..
        } = &mut *active;
        let legacy_action = action.is_some();
        action_clock.use_legacy(legacy_action);
        if inputs.uses_preview_clock() && *preview_restart != inputs.preview_restart() {
            for clock in clocks.iter_mut() { clock.restore(NO_STATE, 0.); }
            *preview_restart = inputs.preview_restart();
            if let Some(rig) = pose.as_deref_mut().filter(|rig| rig.managed == Some(binding.player)) { rig.reset(); }
        }
        // 停止即移除当前层的姿势，即使整体时钟已停也要立即清空；其他时钟保持原进度。
        for (index, clock) in clocks.iter_mut().enumerate() {
            let layer = &prepared.compiled.source.layers[index];
            if inputs.preview_layer_stopped(layer.kind) && clock.state != NO_STATE {
                clock.restore(NO_STATE, 0.0);
                status.publish_request(&prepared.compiled, layer.kind, None, None);
            }
        }
        let delta = inputs.advance(time.delta_secs(), real.delta_secs());
        if let Some(delta) = delta {
            let authored = inputs.action_window().filter(|_| !legacy_action);
            let (window, window_blocker) = if let Some(legacy) = action {
                (legacy.window.map(SampledActionWindow::from).filter(SampledActionWindow::is_finite), None)
            } else if let Some(window) = authored {
                match SampledActionWindow::for_state(window, prepared) {
                    Ok(window) => (Some(window), None),
                    Err(blocker) => (None, Some(blocker)),
                }
            } else {
                (None, None)
            };
            action_clock.tick(window, delta);
            // 时间轴接管期间保持主体时钟，动作层的规则等到时间轴淡出后才恢复。
            let window_owns_action = legacy_action || action_clock.active();
            let requested_action = if inputs.manual_preview() || window_owns_action { None } else { inputs.requested_action() };
            let mut action_blocker = requested_action.map(|_| RequestBlocker::UnknownTarget);
            let mut consume_triggers = window_owns_action || clocks.is_empty();
            for (index, clock) in clocks.iter_mut().enumerate() {
                let layer = &prepared.compiled.source.layers[index];
                // 暂停层沿用当前取样和混合权重，连同规则求值一起冻结；其他层仍用完整的帧间隔。
                if (!window_owns_action || layer.kind.is_primary()) && !inputs.preview_layer_paused(layer.kind)
                    && !inputs.preview_layer_stopped(layer.kind) {
                    consume_triggers = true;
                    let previous = clock.state;
                    let blocker = clock.tick_with_nodes(
                        &prepared.compiled,
                        index,
                        &prepared.durations[index],
                        &prepared.states[index],
                        &inputs,
                        delta,
                        |state| members.was_synchronized(prepared, (index, state)),
                    );
                    // 两个已标定的循环换挡时保持同一只支撑脚。混合倒回仍有权重的状态时沿用原时钟。
                    let nodes = &prepared.states[index];
                    if previous != clock.state && inputs.ground_distance.is_some() && !inputs.uses_preview_clock()
                        && nodes.get(previous).is_some_and(|n| n.cycle_distance.is_some())
                        && nodes.get(clock.state).is_some_and(|n| n.cycle_distance.is_some())
                        && clock.times[clock.state] == 0.
                    {
                        let durations = &prepared.durations[index];
                        clock.times[clock.state] = (clock.times[previous] / durations[previous]).fract() * durations[clock.state];
                    }
                    if layer.kind.is_primary() {
                        let requested = if inputs.manual_preview() { None } else { inputs.requested_state() };
                        status.publish_request(&prepared.compiled, layer.kind, requested, blocker);
                    } else {
                        action_blocker = blocker;
                    }
                }
            }
            if !legacy_action && !inputs.preview_layer_stopped(LayerKind::Action)
                && (authored.is_some() || !inputs.preview_layer_paused(LayerKind::Action)) {
                let (request, blocker) = authored.map_or((requested_action, action_blocker), |window| {
                    (Some(window.state.as_ref()), window_blocker)
                });
                status.publish_request(&prepared.compiled, LayerKind::Action, request, blocker);
            }
            if consume_triggers { inputs.consume_triggers(); }
        }
        if legacy_action {
            status.publish_request(&prepared.compiled, LayerKind::Action, None, None);
        }
        status.external_action = if legacy_action { action_clock.status() } else { None };
        status.preview_action_disabled = inputs.preview_action_disabled();
        preview.tick(prepared, &inputs);
        let overlays = if legacy_action || action_clock.active() { &[][..] } else { preview.samples.as_slice() };
        members.update(prepared, clocks, &inputs, delta, legacy_action || action_clock.active(), overlays, &mut status);
        let status = &mut *status;
        status.reset_mixing_samples();
        let mut frame = mixing::Frame { inputs: &inputs, members, samples: &mut status.blend_samples,
            effective: &mut status.active_mixing_rule_indices };
        let covered = if legacy_action || action_clock.active() {
            action_clock.output(output, graphs.get(&prepared.graph), &clips)
        } else {
            preview.output(prepared, clocks, &mut frame, output, !inputs.preview_action_disabled())
                .unwrap_or_else(|| if inputs.preview_action_disabled() { ActionWeights::default() }
                    else { output_authored_action(prepared, clocks, &mut frame, output) })
        };
        // 多状态组合已经按区域输出整份姿势，禁止再追加一份主体覆盖或污染权重。
        let composed = preview.composed && !legacy_action && !action_clock.active();
        for (index, layer) in prepared
            .compiled
            .source
            .layers
            .iter()
            .enumerate()
            .filter(|(_, layer)| !composed && layer.kind.is_primary())
        {
            for &(state, weight) in clocks[index].weights.weights() {
                let nodes = &prepared.states[index][state];
                if let Some(rule) = nodes.blend_rule {
                    frame.group(prepared, rule, output, weight, Some(&covered));
                    continue;
                }
                let (_, timeline_weight) = members.sample((index, state));
                let weight = weight * timeline_weight;
                let time = NodeTime::Member((index, state), layer.states[state].looping);
                if !output.regional_action.is_empty() {
                    if let Some(regions) = prepared.mixing.defaults.get(&(index, state)) {
                        for (region, point) in regions.iter().enumerate() {
                            output.add(point.first().map(|p| p.sample.node), time, weight * covered.remaining(prepared, output, region));
                        }
                    }
                    continue;
                }
                let upper = if nodes.lower.is_some() { covered.upper } else { 0.0 };
                let lower = if nodes.upper.is_some() { covered.lower } else { 0.0 };
                // 全身节点承担两半共有的基础权重，剩下的差值交给单独一半。同一底层时钟用于三个节点。
                output.add(nodes.normal, time, weight * (1.0 - covered.full - upper.max(lower)).max(0.0));
                output.add(nodes.upper, time, weight * (lower - upper).max(0.0));
                output.add(nodes.lower, time, weight * (upper - lower).max(0.0));
            }
        }
        // 权重确定后才知道哪些步态真的在播放。先校正独立时钟，再统一发布姿势、回执与事件。
        members.synchronize(prepared, &inputs, delta, &mut status.blend_samples);
        events.publish(actor, binding.player, prepared, members, action_clock, output, delta.is_some(), &mut notifications);
        members.publish(prepared, clocks, status, delta.is_some());
        if legacy_action || action_clock.active() { status.overlays.clear(); }
        else { preview.publish(prepared, clocks, members, &inputs, &mut status.overlays); }
        status.cycle_distance = None;
        status.step_distance = None;
        for (index, clock) in clocks.iter_mut().enumerate() {
            if prepared.compiled.source.layers[index].kind == LayerKind::Movement {
                let node = prepared.states[index].get(clock.state);
                status.cycle_distance = node.and_then(|node| node.cycle_distance);
                status.step_distance = node.and_then(|node| node.step_distance);
            }
            clock.status(&prepared.compiled.source.layers[index], &prepared.durations[index], &mut status.layers[index]);
        }
        status.publish_mixing_rules(&prepared.compiled.authored);
        if let Some(mut rig) = pose.filter(|rig| rig.managed == Some(binding.player)) {
            // 全停且没有技能或联播输出时让姿势系统复位。暂停、只停一层和未点播的空图仍保留约束。
            let stopped = inputs.preview_stopped() && !output.next.iter().any(|(_, _, weight)| *weight != 0.);
            rig.sampled = (!stopped).then_some(delta.unwrap_or(0.));
            // apply 会清空取样队列。负权重 Add 同样贡献姿势，不能再对该片段运行一次文件约束。
            rig.baked = output.has_baked(&prepared.baked);
        }
        output.apply(&mut player, prepared, members);
    }
}

#[derive(Default)]
struct ActionWeights {
    full: f32,
    upper: f32,
    lower: f32,
}

impl ActionWeights {
    fn remaining(&self, prepared: &Prepared, output: &NodeOutput, region: usize) -> f32 {
        let half = match prepared.mixing.regions[region] {
            Mask::UpperBody => self.upper, Mask::LowerBody => self.lower, _ => 0.,
        };
        (1. - self.full - half - output.regional_action.get(region).copied().unwrap_or(0.)).max(0.)
    }

    fn add(&mut self, mask: Mask, weight: f32) -> f32 {
        let (coverage, scale) = match mask {
            Mask::UpperBody => (&mut self.upper, 1.0),
            Mask::LowerBody => (&mut self.lower, 1.0),
            Mask::FullBody => (&mut self.full, 1.0),
            Mask::FullBodyBlend { action_percent } => (&mut self.full, f32::from(action_percent) / 100.0),
            Mask::UpperBodyBlend { action_percent } => (&mut self.upper, f32::from(action_percent) / 100.0),
            Mask::LowerBodyBlend { action_percent } => (&mut self.lower, f32::from(action_percent) / 100.0),
        };
        let weight = weight * scale;
        *coverage += weight;
        weight
    }
}

type OverlaySelection = Arc<[(LayerKind, String)]>;

#[derive(Default)]
struct PreviewMix {
    selection: Option<OverlaySelection>,
    samples: Vec<(usize, usize)>,
    active: Vec<(usize, usize)>,
    plan: mixing::MixPlan,
    composed: bool,
}

impl PreviewMix {
    fn tick(&mut self, prepared: &Prepared, inputs: &ControllerInputs) {
        let selection = inputs.preview_overlays();
        let unchanged = match (&self.selection, selection) {
            (Some(old), Some(new)) => Arc::ptr_eq(old, new),
            (None, None) => true,
            _ => false,
        };
        if unchanged { return; }
        // 这里只解析成员身份，取样时间统一归原状态所有，升为主体或切换规则都不重置。
        let compiled = &prepared.compiled;
        self.samples = selection.iter().flat_map(|states| states.iter()).filter_map(|(kind, id)| {
            let layer = compiled.source.layers.iter().position(|layer| layer.kind == *kind)?;
            let state = compiled.layers[layer].state_index(id)?;
            prepared.states[layer][state].normal?;
            Some((layer, state))
        }).collect();
        self.selection = selection.cloned();
    }

    fn publish(&self, prepared: &Prepared, clocks: &[LayerClock], members: &MemberClocks, inputs: &ControllerInputs, status: &mut Vec<OverlayStatus>) {
        let samples = self.samples.iter().filter(|&&(layer, state)| clocks[layer].state != state);
        let mut count = 0;
        for (index, &(layer, state)) in samples.enumerate() {
            count = index + 1;
            let seconds = members.sample((layer, state)).0;
            let layer = &prepared.compiled.source.layers[layer];
            let state = &layer.states[state].id;
            let paused = inputs.preview_overlay_paused(layer.kind, state);
            if let Some(item) = status.get_mut(index) {
                item.kind = layer.kind;
                item.state.clone_from(state);
                item.seconds = seconds;
                item.paused = paused;
            } else {
                status.push(OverlayStatus { kind: layer.kind, state: state.clone(), seconds, paused });
            }
        }
        status.truncate(count);
    }

    fn output(&mut self, prepared: &Prepared, clocks: &[LayerClock], frame: &mut mixing::Frame,
        output: &mut NodeOutput, include_authored: bool) -> Option<ActionWeights> {
        if self.samples.is_empty() && prepared.mixing.layer_pairs.is_empty() {
            self.composed = false;
            return None;
        }
        self.active.clear();
        for (layer, clock) in clocks.iter().enumerate() {
            if clock.state == NO_STATE || !(prepared.compiled.source.layers[layer].kind.is_primary() || include_authored) {
                continue;
            }
            let node = &prepared.states[layer][clock.state];
            if let Some(rule) = node.blend_rule && !self.samples.is_empty() {
                // SDK 按组点播后再叠加其他状态，与显式联播整组走相同的区域优先级匹配。
                self.active.extend_from_slice(&prepared.mixing.rules[rule].members);
            } else if node.normal.is_some() {
                self.active.push((layer, clock.state));
            }
        }
        // 两个普通层已点播同一规则的全部成员时，无须调用方再重复添加叠加状态。
        // 交叉淡化期间保留原层权重，避免提前切到目标姿势。
        self.composed = self.samples.iter().any(|key| !self.active.contains(key))
            || (self.active.len() == 2 && prepared.mixing.layer_pairs.contains(self.active.as_slice())
                && clocks.iter().all(|clock| clock.weights.progress() == 1.));
        if !self.composed { return None; }
        for key in &self.samples {
            if !self.active.contains(key) { self.active.push(*key); }
        }
        self.plan.output(prepared, &self.active, frame, output);
        Some(ActionWeights { full: 1., ..default() })
    }
}

fn output_authored_action(
    prepared: &Prepared,
    clocks: &[LayerClock],
    frame: &mut mixing::Frame,
    output: &mut NodeOutput,
) -> ActionWeights {
    let mut covered = ActionWeights::default();
    for (index, layer) in prepared
        .compiled
        .source
        .layers
        .iter()
        .enumerate()
        .filter(|(_, layer)| layer.kind == LayerKind::Action)
    {
        for &(state, weight) in clocks[index].weights.weights() {
            let state_def = &layer.states[state];
            let nodes = &prepared.states[index][state];
            if let Some(rule) = nodes.blend_rule {
                frame.group(prepared, rule, output, weight, None);
                continue;
            }
            let node = prepared.states[index][state].normal;
            if node.is_none() {
                continue;
            }
            let (_, timeline_weight) = frame.members.sample((index, state));
            let weight = covered.add(state_def.mask, weight * timeline_weight);
            output.add(
                node,
                NodeTime::Member((index, state), state_def.looping),
                weight,
            );
        }
    }
    covered
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct WindowId(u64, AnimationNodeIndex);

#[derive(Clone, Copy)]
struct SampledActionWindow {
    id: u64,
    node: AnimationNodeIndex,
    state: Option<prepare::mixing::StateKey>,
    seconds: f32,
    playback_rate: f32,
    mask: Mask,
    looping: bool,
    blend_in: f32,
    blend_out: f32,
}

impl From<ActionWindow> for SampledActionWindow {
    fn from(window: ActionWindow) -> Self {
        let mask = if window.upper_body_only { Mask::UpperBody } else { Mask::FullBody };
        Self { id: window.id, node: window.node, state: None, seconds: window.seconds, playback_rate: 1.0,
            mask, looping: false, blend_in: window.blend_in, blend_out: window.blend_out }
    }
}

impl SampledActionWindow {
    fn is_finite(&self) -> bool {
        [self.seconds, self.playback_rate, self.blend_in, self.blend_out].into_iter().all(f32::is_finite)
    }

    fn for_state(window: &ActionStateWindow, prepared: &Prepared) -> Result<Self, RequestBlocker> {
        let (layer, definition) = prepared.compiled.source.layers.iter().enumerate()
            .find(|(_, layer)| layer.kind == LayerKind::Action)
            .ok_or(RequestBlocker::UnknownTarget)?;
        // 只按稳定 ID 查找动作轨节点，宿主一次配置可用于不同骨架和图的代次。
        let state = prepared.compiled.layers[layer].state_index(window.state.as_ref())
            .ok_or(RequestBlocker::UnknownTarget)?;
        let node = prepared.states[layer][state].normal.ok_or(RequestBlocker::MissingActionClip)?;
        let key = (layer, state);
        let state = &definition.states[state];
        let sample = Self { id: window.id, node, state: Some(key), seconds: window.seconds, playback_rate: window.playback_rate,
            mask: state.mask, looping: state.looping, blend_in: window.blend_in, blend_out: window.blend_out };
        sample.is_finite().then_some(sample).ok_or(RequestBlocker::InvalidActionWindow)
    }
}

struct ActionClock {
    legacy: bool,
    current: Option<WindowId>,
    windows: HashMap<WindowId, SampledActionWindow>,
    blend: Blend<WindowId>,
}
impl Default for ActionClock {
    fn default() -> Self {
        Self {
            legacy: false,
            current: None,
            windows: HashMap::new(),
            blend: Blend::new(None),
        }
    }
}
impl ActionClock {
    /// 暂停换稿时没有下一次 tick。连同淡出中的条块一起迁移，不能重放请求或套用旧图编号。
    fn preserve(&self, old: &Prepared, new: &Prepared) -> Option<Self> {
        if !self.active() { return None; }
        let mut windows = HashMap::with_capacity(self.windows.len());
        let mut nodes = HashMap::with_capacity(self.windows.len());
        for (&id, &sample) in &self.windows {
            let mut window = sample;
            if let Some(key) = sample.state {
                let (layer, state) = new.matching_state(old, key)?;
                let definition = &new.compiled.source.layers[layer].states[state];
                if definition.mask != sample.mask || definition.looping != sample.looping { return None; }
                window.node = new.states[layer][state].normal?;
                window.state = Some((layer, state));
            }
            let mapped = WindowId(id.0, window.node);
            nodes.insert(id, mapped);
            windows.insert(mapped, window);
        }
        let current = match self.current { Some(id) => Some(*nodes.get(&id)?), None => None };
        let blend = self.blend.remap(|id| nodes.get(&id).copied())?;
        Some(Self { legacy: self.legacy, current, windows, blend })
    }

    fn use_legacy(&mut self, legacy: bool) {
        if self.legacy != legacy {
            // 宿主切换入口时，旧节点的尾部不进入新入口的混合。
            self.legacy = legacy;
            self.current = None;
            self.windows.clear();
            self.blend = Blend::new(None);
        }
    }
    fn active(&self) -> bool {
        !self.blend.weights().is_empty()
    }
    fn tick(&mut self, input: Option<SampledActionWindow>, delta: f32) {
        let change = input.map(|window| WindowId(window.id, window.node));
        for window in self.windows.values_mut() {
            let next = window.seconds + delta * window.playback_rate;
            if next.is_finite() {
                window.seconds = next;
            }
        }
        if change != self.current {
            let seconds = input
                .map(|window| window.blend_in)
                .or_else(|| {
                    self.current
                        .and_then(|id| self.windows.get(&id))
                        .map(|window| window.blend_out)
                })
                .unwrap_or_default();
            let same_node = change
                .is_some_and(|next| self.blend.weights().iter().any(|(id, _)| id.1 == next.1));
            self.blend
                .redirect(change, if same_node { 0.0 } else { seconds.max(0.0) });
            self.current = change;
        } else {
            self.blend.advance(delta);
        }
        if let Some((id, window)) = change.zip(input) {
            self.windows.insert(id, window);
        }
        self.windows
            .retain(|id, _| self.blend.weights().iter().any(|(known, _)| id == known));
    }
    fn status(&self) -> Option<ActionStatus> {
        let id = self.current?;
        let window = self.windows.get(&id)?;
        let weight = self.blend.weights().iter().find(|(key, _)| key == &id)?.1;
        Some(ActionStatus {
            id: window.id,
            seconds: window.seconds,
            weight,
            upper_body_only: window.mask == Mask::UpperBody,
        })
    }
    fn output(
        &self,
        output: &mut NodeOutput,
        graph: Option<&AnimationGraph>,
        clips: &Assets<AnimationClip>,
    ) -> ActionWeights {
        let mut covered = ActionWeights::default();
        for &(id, weight) in self.blend.weights() {
            let Some(window) = self.windows.get(&id) else {
                continue;
            };
            let Some(node) = graph.and_then(|graph| graph.graph.node_weight(window.node)) else {
                continue;
            };
            let bevy::animation::graph::AnimationNodeType::Clip(handle) = &node.node_type else {
                continue;
            };
            let Some(clip) = clips.get(handle) else {
                continue;
            };
            let weight = covered.add(window.mask, weight);
            output.add(
                Some(window.node),
                NodeTime::Window(sample_time(window.seconds, clip.duration(), window.looping)),
                weight,
            );
        }
        covered
    }
}

/// 技能窗口拥有绝对取样时间，其余节点延迟到成员相位确定后才读取秒数。
#[derive(Clone, Copy, PartialEq)]
enum NodeTime {
    Member(prepare::mixing::StateKey, bool),
    Window(f32),
}

#[derive(Default)]
struct NodeOutput {
    previous: Vec<AnimationNodeIndex>,
    next: Vec<(AnimationNodeIndex, NodeTime, f32)>,
    slots: HashMap<AnimationNodeIndex, usize>,
    regional_action: Vec<f32>,
}
impl NodeOutput {
    fn add(&mut self, node: Option<AnimationNodeIndex>, time: NodeTime, weight: f32) {
        if let Some(node) = node.filter(|_| weight != 0.0) {
            // 淡化两端可以共用区域默认节点。只合并同一成员、同一循环方式的贡献，技能窗口独立取样。
            let slot = self.slots.entry(node).or_insert(self.next.len());
            if let Some((_, source, total)) = self.next.get_mut(*slot)
                && matches!(time, NodeTime::Member(..)) && *source == time {
                *total += weight;
            } else {
                *slot = self.next.len();
                self.next.push((node, time, weight));
            }
        }
    }
    fn has_baked(&self, baked: &HashSet<AnimationNodeIndex>) -> bool {
        !baked.is_empty() && self.next.iter().any(|(node, _, weight)| *weight != 0. && baked.contains(node))
    }

    fn apply(&mut self, player: &mut AnimationPlayer, prepared: &Prepared, members: &mut MemberClocks) {
        self.regional_action.clear();
        for node in self.previous.drain(..) {
            if !self.slots.contains_key(&node) {
                player.stop(node);
            }
        }
        self.slots.clear();
        for (node, time, weight) in self.next.drain(..) {
            let time = match time {
                NodeTime::Window(seconds) => seconds,
                NodeTime::Member(key, looping) => sample_time(members.output_seconds(key), prepared.durations[key.0][key.1], looping),
            };
            // SDK 统一负责播放时钟。暂停 Bevy 自增并直接取样，技能切换也不会触发 GLB 事件替代玩法。
            player
                .play(node)
                .pause()
                .set_seek_time(time)
                .set_weight(weight);
            self.previous.push(node);
        }
    }
}

#[cfg(test)]
mod tests {
    mod blend_graph;
    mod directional;
    mod fixtures;
    mod humanoid;
    mod members;
    mod notifications;
    mod revisions;
    use std::time::{Duration, Instant};

    use bevy::{
        animation::{AnimatedBy, AnimationPlugin, AnimationTargetId, animated_field},
        ecs::system::RunSystemOnce,
        time::TimeUpdateStrategy,
    };

    use super::*;

    #[test]
    fn controller_asset_and_loader_keep_their_original_type_paths() {
        assert_eq!(ControllerAsset::type_path(), "feathrise_scene::character_animation::runtime::ControllerAsset");
        assert_eq!(Loader::type_path(), "feathrise_scene::character_animation::runtime::Loader");
    }

    fn composition_fixture() -> (App, Entity, [Entity; 2]) {
        composition_fixture_with(|_| {})
    }

    fn composition_fixture_with(configure: impl FnOnce(&mut ControllerDefinition)) -> (App, Entity, [Entity; 2]) {
        composition_fixture_on(None, &[], configure)
    }

    fn composition_fixture_on(base: Option<AnimationGraph>, extra: &[(String, Vec3)],
        configure: impl FnOnce(&mut ControllerDefinition)) -> (App, Entity, [Entity; 2]) {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default(), AnimationPlugin))
            .add_message::<AnimationEventNotification>()
            .init_asset::<ControllerAsset>()
            .init_asset::<Gltf>()
            .add_systems(PostUpdate, play_controllers.before(bevy::animation::advance_animations));
        let world = app.world_mut();
        let player = world.spawn((Name::new("Rig"), AnimationPlayer::default())).id();
        let names = ["Spine", "Leg"];
        let ids = names.map(|name| ["Rig", name].into_iter().collect::<AnimationTargetId>());
        let bones = std::array::from_fn(|index| {
            world.spawn((Name::new(names[index]), Transform::default(), AnimatedBy(player), ChildOf(player), ids[index])).id()
        });
        let rig = world.run_system_once(move |nodes: Query<RigNode<'_>>| {
            Arc::new(Rig::capture(player, &nodes).unwrap())
        }).unwrap();

        let mut gltf = Gltf {
            scenes: Vec::new(), named_scenes: default(), meshes: Vec::new(), named_meshes: default(),
            materials: Vec::new(), named_materials: default(), nodes: Vec::new(), named_nodes: default(),
            skins: Vec::new(), named_skins: default(), default_scene: None, source: None,
            animations: Vec::new(), named_animations: default(),
        };
        // 额外片段各有独立句柄与起点，沿用 motion 的一秒 Y 曲线和同一套真实关节取样。
        let clips = [("motion", Vec3::ZERO, Vec3::Y), ("skill", Vec3::X * 4., Vec3::ZERO)];
        for (name, start, rate) in clips.into_iter().chain(extra.iter().map(|(name, start)| (name.as_str(), *start, Vec3::Y))) {
            let mut clip = AnimationClip::default();
            for id in ids {
                clip.add_curve_to_target(id, AnimatableCurve::new(
                    animated_field!(Transform::translation),
                    FunctionCurve::new(Interval::new(0., 1.).unwrap(), move |time: f32| start + rate * time),
                ));
            }
            let clip = world.resource_mut::<Assets<AnimationClip>>().add(clip);
            gltf.animations.push(clip.clone());
            assert!(gltf.named_animations.insert(name.into(), clip).is_none());
        }
        let file = world.resource_mut::<Assets<Gltf>>().add(gltf);
        let state = |id: &str, clip: Option<&str>, mask| super::super::definition::State {
            id: id.into(), name: id.into(), looping: true, position: [0.0; 2], mask,
            clip: clip.map(|name| ClipRef { path: "fixture.glb".into(), name: name.into() }),
        };
        let mut definition = ControllerDefinition::empty();
        definition.layers = vec![
            Layer { kind: LayerKind::Base, initial: "walk".into(), transitions: Vec::new(),
                states: vec![state("walk", Some("motion"), Mask::FullBody),
                    state("base-upper", Some("skill"), Mask::UpperBody),
                    state("base-lower", Some("skill"), Mask::LowerBody),
                    state("base-partial-weighted", Some("skill"), Mask::UpperBodyBlend { action_percent: 25 }),
                    state("base-weighted", Some("skill"), Mask::FullBodyBlend { action_percent: 25 })] },
            Layer { kind: LayerKind::Action, initial: "none".into(), states: vec![
                state("none", None, Mask::FullBody), state("upper", Some("skill"), Mask::UpperBody),
                state("lower", Some("skill"), Mask::LowerBody),
                state("weighted", Some("skill"), Mask::FullBodyBlend { action_percent: 25 }),
            ], transitions: vec![Transition { id: "upper-lower".into(), from: "upper".into(),
                targets: vec!["lower".into()], conditions: Vec::new(), blend_seconds: 0.2, exit_on_finish: false }] },
        ];
        definition.layers[1].states[1].name = "上半身动作".into();
        configure(&mut definition);
        let asset = ControllerAsset::new(definition).unwrap();
        let sources = prepare::capture_sources(&asset.references, &HashMap::from([("fixture.glb".into(), file)]),
            world.resource::<Assets<Gltf>>(), world.resource::<Assets<AnimationClip>>(), world.resource::<AssetServer>(), None, None, None)
            .unwrap().unwrap();
        let computed = prepare::compute(Arc::clone(&asset.compiled), Arc::clone(&rig), sources, base.map(|graph| (graph, None)), true, None).unwrap();
        let prepared = world.resource_scope(|world, mut graphs: Mut<Assets<AnimationGraph>>| {
            Arc::new(computed.publish(&mut graphs, &mut world.resource_mut::<Assets<AnimationClip>>()))
        });
        world.entity_mut(player).insert(AnimationGraphHandle(prepared.graph.clone()));
        let key = GraphKey { previous: None, published_base: false, revision: asset.revision, rig, base: None, sources: Vec::new() };
        let controller = world.resource_mut::<Assets<ControllerAsset>>().add(asset);
        let mut active = Active::new(player, key, prepared, None);
        let status = ControllerStatus { layers: active.layer_status(), ..default() };
        let mut inputs = ControllerInputs::default();
        inputs.set_paused(true);
        let actor = world.spawn((ControllerBinding::new(controller, player), active, status, inputs)).id();
        app.update(); // 先发布图资产事件，随后 Bevy 才能建立正式取样索引。
        (app, actor, bones)
    }

    fn step_composition(app: &mut App, actor: Entity, target: Option<&str>) {
        let mut inputs = app.world_mut().get_mut::<ControllerInputs>(actor).unwrap();
        if let Some(target) = target {
            inputs.set_next_action(target);
        }
        inputs.step(0.1);
        app.update();
    }

    fn assert_composition_pose(app: &App, bones: [Entity; 2], expected: [Vec3; 2]) -> [Vec3; 2] {
        let pose = bones.map(|bone| app.world().get::<Transform>(bone).unwrap().translation);
        for (actual, expected) in pose.into_iter().zip(expected) {
            assert!(actual.abs_diff_eq(expected, 1e-5), "期望 {expected:?}，实际 {actual:?}");
        }
        pose
    }

    #[test]
    fn paused_controller_keeps_other_instance_running_but_still_writes_the_pose() {
        let (mut app, first, first_bones) = composition_fixture();
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(100)));
        let mut binding = app.world().get::<ControllerBinding>(first).unwrap().clone();
        let (key, prepared) = {
            let active = app.world().get::<Active>(first).unwrap();
            (active.key.clone(), Arc::clone(&active.prepared))
        };
        let player = app.world_mut().spawn((
            Name::new("Rig"), AnimationPlayer::default(), AnimationGraphHandle(prepared.graph.clone()),
        )).id();
        let second_bones = ["Spine", "Leg"].map(|name| {
            let target = ["Rig", name].into_iter().collect::<AnimationTargetId>();
            app.world_mut().spawn((Name::new(name), Transform::default(), AnimatedBy(player),
                ChildOf(player), target)).id()
        });
        binding.player = player;
        let mut active = Active::new(player, key, prepared, None);
        let status = ControllerStatus { layers: active.layer_status(), ..default() };
        let mut inputs = ControllerInputs::default();
        inputs.set_paused(true);
        let second = app.world_mut().spawn((binding, active, status, inputs)).id();

        for actor in [first, second] {
            app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().step(0.1);
        }
        app.update();
        assert_composition_pose(&app, first_bones, [Vec3::Y * 0.1; 2]);
        assert_composition_pose(&app, second_bones, [Vec3::Y * 0.1; 2]);
        let previous = app.world().entity(first_bones[0]).get_ref::<Transform>().unwrap().last_changed();

        // 暂停只冻结该实例的时间；Bevy 仍会写回相同姿态，不能把变更 tick 当作姿态内容版本。
        app.world_mut().get_mut::<ControllerInputs>(second).unwrap().step(0.1);
        app.update();
        assert_composition_pose(&app, first_bones, [Vec3::Y * 0.1; 2]);
        assert_composition_pose(&app, second_bones, [Vec3::Y * 0.2; 2]);
        let current = app.world().entity(first_bones[0]).get_ref::<Transform>().unwrap().last_changed();
        assert_ne!(previous, current);

        // 单独恢复首个实例，不改变另一个实例的暂停状态和时间。
        app.world_mut().get_mut::<ControllerInputs>(first).unwrap().set_paused(false);
        app.update();
        assert_composition_pose(&app, first_bones, [Vec3::Y * 0.2; 2]);
        assert_composition_pose(&app, second_bones, [Vec3::Y * 0.2; 2]);
    }

    #[test]
    fn state_groups_use_native_masks_weighted_and_additive_blending_as_one_target() {
        let (mut app, actor, bones) = composition_fixture_with(|doc| {
            let member = |state: &str, mask, weight, blend| GroupMember { layer: LayerKind::Base, state: state.into(),
                mask, weight, blend, looping: true };
            let group = |id: &str, members| StateGroup { id: id.into(), name: id.into(), layer: LayerKind::Base, members, blend_space: None };
            doc.groups = vec![
                group("split", vec![member("walk", GroupMask::LowerBody, 1., GroupBlend::Blend),
                    member("base-upper", GroupMask::UpperBody, 1., GroupBlend::Blend)]),
                group("weighted-group", vec![member("walk", GroupMask::FullBody, 0.75, GroupBlend::Blend),
                    member("base-upper", GroupMask::FullBody, 0.25, GroupBlend::Blend)]),
                group("additive-group", vec![member("walk", GroupMask::FullBody, 1., GroupBlend::Blend),
                    member("base-upper", GroupMask::UpperBody, 0.25, GroupBlend::Add)]),
                group("custom-group", vec![member("walk", GroupMask::Custom { bones: vec!["Leg".into()], descendants: false, invert: false }, 1., GroupBlend::Blend),
                    member("base-upper", GroupMask::Custom { bones: vec!["Leg".into()], descendants: true, invert: true }, 1., GroupBlend::Blend)]),
            ];
            doc.layers[0].initial = "split".into();
            doc.layers[0].transitions.push(Transition { id: "group-fade".into(), from: "split".into(),
                targets: vec!["weighted-group".into()], conditions: Vec::new(), blend_seconds: 0.2, exit_on_finish: false });
        });
        let target = |app: &mut App, target: &str| {
            let mut inputs = app.world_mut().get_mut::<ControllerInputs>(actor).unwrap();
            inputs.set_next(target);
            inputs.step(0.1);
            app.update();
        };
        step_composition(&mut app, actor, None);
        assert_composition_pose(&app, bones, [Vec3::X * 4., Vec3::Y * 0.1]);
        target(&mut app, "weighted-group");
        target(&mut app, "weighted-group");
        let status = app.world().get::<ControllerStatus>(actor).unwrap();
        assert_eq!(status.layers[0].state, "weighted-group");
        assert!(status.layers[0].blend_progress > 0. && status.layers[0].blend_progress < 1.);
        target(&mut app, "weighted-group");
        assert_composition_pose(&app, bones, [Vec3::X + Vec3::Y * 0.3; 2]);
        target(&mut app, "additive-group");
        assert_composition_pose(&app, bones, [Vec3::X + Vec3::Y * 0.5, Vec3::Y * 0.5]);
        target(&mut app, "additive-group");
        assert_composition_pose(&app, bones, [Vec3::X + Vec3::Y * 0.6, Vec3::Y * 0.6]);
        target(&mut app, "custom-group");
        target(&mut app, "custom-group");
        assert_composition_pose(&app, bones, [Vec3::X * 4., Vec3::Y * 0.8]);
        target(&mut app, "walk");
        assert_composition_pose(&app, bones, [Vec3::Y * 0.9; 2]);
        let player = app.world().get::<ControllerBinding>(actor).unwrap().player;
        assert_eq!(app.world().get::<AnimationPlayer>(player).unwrap().playing_animations().count(), 1);
        {
            let mut input = app.world_mut().get_mut::<ControllerInputs>(actor).unwrap();
            input.set_preview_clock(true);
            input.set_preview_layer_stopped(LayerKind::Base, true);
        }
        app.update();
        assert_eq!(app.world().get::<AnimationPlayer>(player).unwrap().playing_animations().count(), 0);
        app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().set_preview_layer_stopped(LayerKind::Base, false);
        target(&mut app, "split");
        assert_composition_pose(&app, bones, [Vec3::X * 4., Vec3::ZERO]);
        assert!(app.world().get::<ControllerStatus>(actor).unwrap().overlays.is_empty());
    }

    #[test]
    fn generic_overlays_use_authored_masks_independent_clocks_and_removal() {
        let (mut app, actor, bones) = composition_fixture();
        let upper = (LayerKind::Base, "base-upper".to_string());
        let lower = (LayerKind::Base, "base-lower".to_string());
        let set = |app: &mut App, states: &[(LayerKind, String)]| {
            app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().set_overlays(states);
        };
        let skill = Vec3::X * 4.0;
        set(&mut app, std::slice::from_ref(&upper));
        step_composition(&mut app, actor, None);
        assert_composition_pose(&app, bones, [skill, Vec3::Y * 0.1]);
        step_composition(&mut app, actor, None);
        let status = app.world().get::<ControllerStatus>(actor).unwrap();
        let held = status.overlays[0].seconds;
        let base = status.layers[0].progress;
        app.world_mut().get_mut::<ControllerInputs>(actor).unwrap()
            .set_paused_overlays(std::slice::from_ref(&upper));
        step_composition(&mut app, actor, None);
        let status = app.world().get::<ControllerStatus>(actor).unwrap();
        assert_eq!(status.overlays[0].seconds, held);
        assert!(status.overlays[0].paused && status.layers[0].progress > base);
        assert_composition_pose(&app, bones, [skill, Vec3::Y * 0.3]);

        app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().set_paused_overlays(&[]);
        step_composition(&mut app, actor, None);
        assert!(app.world().get::<ControllerStatus>(actor).unwrap().overlays[0].seconds > held);

        set(&mut app, &[upper.clone(), lower.clone()]);
        step_composition(&mut app, actor, None);
        assert_composition_pose(&app, bones, [skill; 2]);
        let lower_time = app.world().get::<ControllerStatus>(actor).unwrap().overlays[1].seconds;
        set(&mut app, std::slice::from_ref(&lower));
        step_composition(&mut app, actor, None);
        let status = app.world().get::<ControllerStatus>(actor).unwrap();
        assert!(status.overlays[0].seconds > lower_time, "移除其他动作不能重置保留动作的时间");
        assert_composition_pose(&app, bones, [Vec3::Y * 0.6, skill]);
        set(&mut app, &[]);
        step_composition(&mut app, actor, None);
        assert_composition_pose(&app, bones, [Vec3::Y * 0.7; 2]);

        set(&mut app, &[(LayerKind::Base, "base-weighted".into())]);
        step_composition(&mut app, actor, None);
        assert_composition_pose(&app, bones, [skill * 0.25 + Vec3::Y * 0.8 * 0.75; 2]);
        set(&mut app, &[(LayerKind::Base, "base-partial-weighted".into())]);
        step_composition(&mut app, actor, None);
        assert_composition_pose(&app, bones, [skill * 0.25 + Vec3::Y * 0.9 * 0.75, Vec3::Y * 0.9]);
    }

    #[test]
    fn authored_action_composes_bone_masks_and_weight_without_restarting_the_base() {
        let (mut app, actor, bones) = composition_fixture();
        let skill = Vec3::X * 4.0;
        step_composition(&mut app, actor, Some("missing"));
        let status = app.world().get::<ControllerStatus>(actor).unwrap();
        assert_eq!(status.layers[0].state, "walk");
        assert_eq!(status.requested_action.as_deref(), Some("missing"));
        assert!(status.action_request_blocker.is_some());
        assert!(status.request_blocker.is_none());

        step_composition(&mut app, actor, Some("upper"));
        assert_composition_pose(&app, bones, [skill, Vec3::Y * 0.2]);
        assert!(app.world().get::<ControllerStatus>(actor).unwrap().action_request_blocker.is_none());
        step_composition(&mut app, actor, Some("lower"));
        step_composition(&mut app, actor, None);
        assert_composition_pose(&app, bones, [(skill + Vec3::Y * 0.4) * 0.5; 2]);
        step_composition(&mut app, actor, None);
        assert_composition_pose(&app, bones, [Vec3::Y * 0.5, skill]);

        step_composition(&mut app, actor, Some("weighted"));
        assert_composition_pose(&app, bones, [skill * 0.25 + Vec3::Y * 0.6 * 0.75; 2]);
        step_composition(&mut app, actor, Some("none"));
        assert_composition_pose(&app, bones, [Vec3::Y * 0.7; 2]);
    }

    #[test]
    fn preview_stop_removes_one_layer_and_restarts_it_without_resetting_the_other() {
        let (mut app, actor, bones) = composition_fixture();
        app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().set_preview_clock(true);
        step_composition(&mut app, actor, Some("upper"));
        step_composition(&mut app, actor, None);
        let before = app.world().get::<ControllerStatus>(actor).unwrap().layers[1].progress;
        assert!(before > 0.0);

        // 整体时钟未推进时也必须移除停止层；行走的下一次采样继续推进。
        app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().set_preview_layer_stopped(LayerKind::Action, true);
        app.update();
        assert!(app.world().get::<ControllerStatus>(actor).unwrap().layers[1].state.is_empty());
        step_composition(&mut app, actor, None);
        let base = app.world().get::<ControllerStatus>(actor).unwrap().layers[0].progress;
        assert_composition_pose(&app, bones, [Vec3::Y * base; 2]);

        app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().set_preview_layer_stopped(LayerKind::Action, false);
        step_composition(&mut app, actor, None);
        let status = app.world().get::<ControllerStatus>(actor).unwrap();
        assert_eq!(status.layers[1].state, "upper");
        assert!(status.layers[1].progress < before && status.layers[0].progress > base);

        let action = status.layers[1].progress;
        app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().set_preview_layer_stopped(LayerKind::Base, true);
        step_composition(&mut app, actor, None);
        let status = app.world().get::<ControllerStatus>(actor).unwrap();
        assert!(status.layers[0].state.is_empty());
        assert!(status.layers[1].progress > action);
    }

    #[test]
    fn preview_layer_pause_preserves_each_clock_and_the_current_blend() {
        let (mut app, actor, bones) = composition_fixture();
        let read = |app: &App| {
            let layers = &app.world().get::<ControllerStatus>(actor).unwrap().layers;
            (layers[0].progress, layers[1].progress, layers[1].blend_progress)
        };
        let pause = |app: &mut App, layer, paused| {
            app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().set_preview_layer_paused(layer, paused);
        };
        step_composition(&mut app, actor, Some("upper"));
        step_composition(&mut app, actor, Some("lower"));
        step_composition(&mut app, actor, None);
        let (base, action, blend) = read(&app);
        assert_eq!(blend, 0.5);

        pause(&mut app, LayerKind::Action, true);
        step_composition(&mut app, actor, None);
        let (moving, held, mix) = read(&app);
        assert!(moving > base);
        assert_eq!((held, mix), (action, blend));
        let skill = Vec3::X * 4.0;
        assert_composition_pose(&app, bones, [(skill + Vec3::Y * moving) * 0.5; 2]);
        assert!(app.world().get::<ControllerStatus>(actor).unwrap().action_request_blocker.is_none());

        pause(&mut app, LayerKind::Base, true);
        pause(&mut app, LayerKind::Action, false);
        step_composition(&mut app, actor, None);
        let (held, advanced, mix) = read(&app);
        assert_eq!(held, moving);
        assert!(advanced > action);
        assert_eq!(mix, 1.0);
        assert_composition_pose(&app, bones, [Vec3::Y * held, skill]);

        pause(&mut app, LayerKind::Base, false);
        step_composition(&mut app, actor, None);
        assert!(read(&app).0 > held);
    }

    #[test]
    fn timeline_uses_the_authored_state_and_keeps_its_rate_during_fade_out() {
        let (mut app, actor, bones) = composition_fixture();
        let active = app.world().get::<Active>(actor).unwrap();
        let player = active.player;
        let node = active.prepared.states[1][1].normal.unwrap();
        let seek = |app: &App| app.world().get::<AnimationPlayer>(player).unwrap().animation(node).unwrap().seek_time();
        let apply = |app: &mut App, window| {
            app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().set_action_window(window);
            step_composition(app, actor, None);
        };
        let mut window = ActionStateWindow {
            id: 17, state: "上半身动作".into(), seconds: 0.2, playback_rate: 2.0,
            blend_in: 0.2, blend_out: 0.2,
        };
        apply(&mut app, Some(window.clone()));
        let status = app.world().get::<ControllerStatus>(actor).unwrap();
        assert!(status.action_request_blocker.as_deref().unwrap().contains("找不到目标"));
        assert_composition_pose(&app, bones, [Vec3::Y * 0.1; 2]);

        window.state = "upper".into();
        apply(&mut app, Some(window.clone()));
        assert_composition_pose(&app, bones, [Vec3::Y * 0.2; 2]);
        window.seconds = 0.33;
        apply(&mut app, Some(window.clone()));
        let skill = Vec3::X * 4.0;
        assert_composition_pose(&app, bones, [(skill + Vec3::Y * 0.3) * 0.5, Vec3::Y * 0.3]);
        assert_eq!(seek(&app), 0.33);
        window.seconds = 0.4;
        apply(&mut app, Some(window));
        assert_composition_pose(&app, bones, [skill, Vec3::Y * 0.4]);

        apply(&mut app, None);
        assert!((seek(&app) - 0.6).abs() < 1e-5);
        step_composition(&mut app, actor, None);
        assert!((seek(&app) - 0.8).abs() < 1e-5);
        assert_composition_pose(&app, bones, [(skill + Vec3::Y * 0.6) * 0.5, Vec3::Y * 0.6]);
        step_composition(&mut app, actor, None);
        assert_composition_pose(&app, bones, [Vec3::Y * 0.7; 2]);
        assert!(app.world().get::<AnimationPlayer>(player).unwrap().animation(node).is_none());

        let mut next_window = ActionStateWindow {
            id: 18, state: "upper".into(), seconds: 1.07, playback_rate: 2.0,
            blend_in: 0.0, blend_out: 0.2,
        };
        apply(&mut app, Some(next_window.clone()));
        assert!((seek(&app) - 0.07).abs() < 1e-5, "动作状态允许循环时，从已配置的循环位置取样");
        next_window.id += 1;
        next_window.seconds = 0.02;
        apply(&mut app, Some(next_window));
        assert_eq!(seek(&app), 0.02, "同一动作状态的新条块应使用自己的局部时间");
    }

    #[test]
    fn equivalent_author_edits_preserve_live_blend_and_animation_player_weights() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default(), AnimationPlugin))
            .add_message::<AnimationEventNotification>()
            .init_asset::<ControllerAsset>()
            .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(16)))
            .add_systems(PostUpdate, play_controllers.before(bevy::animation::advance_animations));
        let bone_id: AnimationTargetId = ["Rig", "Bone"].into_iter().collect();
        let player = app.world_mut().spawn((Name::new("Rig"), AnimationPlayer::default())).id();
        let bone = app.world_mut().spawn((Name::new("Bone"), Transform::default(), AnimatedBy(player), ChildOf(player), bone_id)).id();
        let rig = app.world_mut().run_system_once(move |nodes: Query<RigNode<'_>>| {
            Arc::new(Rig::capture(player, &nodes).unwrap())
        }).unwrap();
        let clips = [Vec3::X, Vec3::Y].map(|value| {
            let mut clip = AnimationClip::default();
            clip.add_curve_to_target(bone_id, AnimatableCurve::new(animated_field!(Transform::translation),
                ConstantCurve::new(Interval::new(0., 1.).unwrap(), value)));
            app.world_mut().resource_mut::<Assets<AnimationClip>>().add(clip)
        });
        let state = |id: &str| super::super::definition::State { id: id.into(), name: id.into(), clip: Some(ClipRef { path: "fixture.glb".into(), name: id.into() }),
            looping: true, position: [0., 0.], mask: Mask::FullBody };
        let mut definition = ControllerDefinition::empty();
        definition.layers.push(Layer { kind: LayerKind::Base, initial: "idle".into(), states: vec![state("idle"), state("walk")],
            transitions: vec![Transition { id: "idle-walk".into(), from: "idle".into(), targets: vec!["walk".into()], conditions: Vec::new(), blend_seconds: 1., exit_on_finish: false }] });
        // 准备阶段使用内存图夹具，采用后的取样仍走正式 play_controllers、AnimationPlayer 和骨骼动画系统。
        let prepare = |world: &mut World, definition: ControllerDefinition, previous: Option<&Active>| {
            let asset = ControllerAsset::new(definition).unwrap();
            let compiled = Arc::clone(&asset.compiled);
            let mut graph = AnimationGraph::default();
            let states = compiled.source.layers.iter().map(|layer| layer.states.iter().map(|state| {
                prepare::Nodes { normal: state.clip.as_ref().map(|clip| {
                    graph.add_clip(clips[usize::from(clip.name != "idle")].clone(), 1., graph.root)
                }), ..Default::default() }
            }).collect()).collect();
            let durations = compiled.source.layers.iter().map(|layer| layer.states.iter().map(|_| 1.).collect()).collect();
            let graph = world.resource_mut::<Assets<AnimationGraph>>().add(graph);
            let prepared = Arc::new(Prepared { baked: default(), driven: default(), compiled, graph, states, durations, mixing: default(), events: default() });
            let key = GraphKey { previous: None, published_base: false, revision: asset.revision, rig: Arc::clone(&rig), base: None, sources: Vec::new() };
            let controller = world.resource_mut::<Assets<ControllerAsset>>().add(asset);
            (controller, Active::new(player, key, prepared, previous))
        };
        let (controller, mut active) = prepare(app.world_mut(), definition.clone(), None);
        let status = ControllerStatus { layers: active.layer_status(), ..default() };
        app.world_mut().entity_mut(player).insert(AnimationGraphHandle(active.prepared.graph.clone()));
        let actor = app.world_mut().spawn((ControllerBinding::new(controller, player), active, status)).id();
        app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().set_preview_clock(true);
        app.update();
        app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().set_next("walk");
        for _ in 0..10 { app.update(); }
        app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().set_paused(true);
        app.update();
        let previous = app.world_mut().entity_mut(actor).take::<Active>().unwrap();
        let progress = previous.clocks[0].weights.progress();
        assert!(progress > 0. && progress < 1.);
        let old_weights: Vec<_> = previous.clocks[0].weights.weights().iter()
            .map(|&(index, weight)| (definition.layers[0].states[index].id.clone(), weight)).collect();
        let old_pose = app.world().get::<Transform>(bone).unwrap().translation;
        definition.layers[0].states[0].name = "改名的待机".into();
        definition.layers[0].states.swap(0, 1);
        let mut extra = state("extra"); extra.clip = None;
        definition.layers[0].states.push(extra);
        definition.layers[0].transitions.insert(0, Transition { id: "unlinked".into(), from: "idle".into(), targets: Vec::new(),
            conditions: Vec::new(), blend_seconds: 0., exit_on_finish: false });
        let (controller, mut active) = prepare(app.world_mut(), definition.clone(), Some(&previous));
        assert_eq!(active.clocks[0].weights.progress(), progress);
        assert_eq!(active.clocks[0].times[0], previous.clocks[0].times[1]);
        let status = ControllerStatus { layers: active.layer_status(), ..default() };
        assert_eq!(status.layers[0].blend_progress, progress, "暂停换代仍须发布真实混合回执");
        assert_eq!(status.layers[0].transition.as_deref(), Some("idle-walk"));
        app.world_mut().entity_mut(actor).insert((ControllerBinding::new(controller, player), active, status));
        app.update(); app.update();
        let active = app.world().get::<Active>(actor).unwrap();
        let animation_player = app.world().get::<AnimationPlayer>(player).unwrap();
        for (id, weight) in old_weights {
            let index = definition.layers[0].states.iter().position(|state| state.id == id).unwrap();
            let node = active.prepared.states[0][index].normal.unwrap();
            assert_eq!(animation_player.animation(node).unwrap().weight(), weight);
        }
        assert!((app.world().get::<Transform>(bone).unwrap().translation - old_pose).length() < 0.000001);
        app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().set_paused(false);
        app.update();
        assert!(app.world().get::<ControllerStatus>(actor).unwrap().layers[0].blend_progress > progress);
    }

    #[test]
    fn empty_and_unstarted_base_controllers_adopt_without_implicit_playback() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default(), AnimationPlugin, AnimationControllerPlugin))
            .init_asset::<Gltf>()
            .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(16)));
        let rig = app.world_mut().spawn((Name::new("Rig"), AnimationPlayer::default())).id();
        let bone_id: AnimationTargetId = ["Rig", "Bone"].into_iter().collect();
        let empty = app.world_mut().resource_mut::<Assets<ControllerAsset>>()
            .add(ControllerAsset::new(ControllerDefinition::empty()).unwrap());
        let actor = app.world_mut().spawn(ControllerBinding::new(empty.clone(), rig)).id();
        app.update();
        assert!(app.world().get::<WaitingForTargets>(rig).is_some());
        app.world_mut().spawn((Name::new("Bone"), Transform::default(), AnimatedBy(rig), ChildOf(rig), bone_id));
        app.update();
        assert!(app.world().get::<WaitingForTargets>(rig).is_none());
        let adopt = |app: &mut App, handle: &Handle<ControllerAsset>| {
            let started = Instant::now();
            loop {
                app.update();
                let asset = app.world().resource::<Assets<ControllerAsset>>().get(handle).unwrap();
                if app.world().get::<ControllerStatus>(actor).unwrap().uses_definition(asset) { break; }
                assert!(started.elapsed() < Duration::from_secs(5), "空状态机未完成后台采用");
                std::thread::yield_now();
            }
        };
        adopt(&mut app, &empty);
        assert!(app.world().get::<ControllerStatus>(actor).unwrap().layers.is_empty());
        let mut definition = ControllerDefinition::empty();
        definition.layers.push(Layer {
            kind: LayerKind::Base, initial: String::new(),
            states: vec![super::super::definition::State { id:"first".into(), name:"自定义状态".into(), clip:None, looping:true, position:[0.0,0.0], mask:Mask::FullBody }],
            transitions: Vec::new(),
        });
        let base = app.world_mut().resource_mut::<Assets<ControllerAsset>>()
            .add(ControllerAsset::new(definition).unwrap());
        app.world_mut().get_mut::<ControllerBinding>(actor).unwrap().controller = base.clone();
        adopt(&mut app, &base);
        assert_eq!(app.world().get::<ControllerStatus>(actor).unwrap().layers[0].state, "");
        app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().set_next("first");
        app.update();
        assert_eq!(app.world().get::<ControllerStatus>(actor).unwrap().layers[0].state, "first");
        app.world_mut().get_mut::<ControllerBinding>(actor).unwrap().controller = empty.clone();
        adopt(&mut app, &empty);
        assert!(app.world().get::<ControllerStatus>(actor).unwrap().layers.is_empty());
        assert!(app.world().get::<AnimationPlayer>(rig).unwrap().playing_animations().next().is_none());
    }

    #[test]
    fn active_controller_samples_bones_and_releases_legacy_graph() {
        #[derive(Resource)]
        struct SamplingEnabled(bool);

        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            AssetPlugin::default(),
            AnimationPlugin,
            AnimationControllerPlugin,
        ))
        .init_asset::<Gltf>()
        .insert_resource(SamplingEnabled(true))
        .configure_sets(
            PostUpdate,
            ControllerSamplingSet.run_if(|enabled: Res<SamplingEnabled>| enabled.0),
        )
        .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
            16,
        )));
        let bone_id: AnimationTargetId = ["Rig", "Bone"].into_iter().collect();
        let mut clip = AnimationClip::default();
        clip.add_curve_to_target(
            bone_id,
            AnimatableCurve::new(
                animated_field!(Transform::translation),
                ConstantCurve::new(Interval::new(0.0, 1.0).unwrap(), Vec3::X),
            ),
        );
        let clip = app
            .world_mut()
            .resource_mut::<Assets<AnimationClip>>()
            .add(clip);
        let (legacy, action_node) = AnimationGraph::from_clip(clip);
        let legacy = app
            .world_mut()
            .resource_mut::<Assets<AnimationGraph>>()
            .add(legacy);
        let rig = app
            .world_mut()
            .spawn((
                Name::new("Rig"),
                AnimationPlayer::default(),
                AnimationGraphHandle(legacy.clone()),
            ))
            .id();
        let bone = app
            .world_mut()
            .spawn((
                Name::new("Bone"),
                Transform::default(),
                AnimatedBy(rig),
                ChildOf(rig),
                bone_id,
            ))
            .id();
        let controller = ControllerAsset::new(ControllerDefinition::humanoid_template()).unwrap();
        let controller = app
            .world_mut()
            .resource_mut::<Assets<ControllerAsset>>()
            .add(controller);
        let actor = app
            .world_mut()
            .spawn((
                ControllerBinding::new(controller, rig).with_base_graph(legacy.clone()),
                ControllerAction {
                    window: None,
                    allow_adoption: false,
                },
            ))
            .id();
        app.update();
        assert!(!app.world().get::<ControllerStatus>(actor).unwrap().ready());
        app.world_mut()
            .get_mut::<ControllerAction>(actor)
            .unwrap()
            .allow_adoption = true;
        app.world_mut().resource_mut::<SamplingEnabled>().0 = false;
        app.update();
        assert!(app.world().get::<Pending>(actor).unwrap().key.is_none());
        assert!(!app.world().get::<ControllerStatus>(actor).unwrap().ready());
        app.world_mut().resource_mut::<SamplingEnabled>().0 = true;
        let started = Instant::now();
        while !app.world().get::<ControllerStatus>(actor).unwrap().ready() {
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "后台图没有通过采用门"
            );
            app.update();
            std::thread::yield_now();
        }
        app.world_mut()
            .get_mut::<ControllerAction>(actor)
            .unwrap()
            .window = Some(ActionWindow {
            id: 1,
            node: action_node,
            seconds: 0.25,
            upper_body_only: false,
            blend_in: 0.0,
            blend_out: 0.0,
        });
        app.update();
        assert_eq!(
            app.world().get::<Transform>(bone).unwrap().translation,
            Vec3::X
        );
        let player = app.world().get::<AnimationPlayer>(rig).unwrap();
        assert_eq!(player.animation(action_node).unwrap().seek_time(), 0.25);

        // 场景中不相干的 GLB 热更新时，当前控制器及其有效技能图不会重新计算。
        let active_graph = app
            .world()
            .get::<AnimationGraphHandle>(rig)
            .unwrap()
            .0
            .clone();
        let unrelated = app.world().resource::<Assets<Gltf>>().reserve_handle();
        app.world_mut().resource_mut::<SamplingEnabled>().0 = false;
        app.world_mut()
            .get_mut::<ControllerAction>(actor)
            .unwrap()
            .window
            .as_mut()
            .unwrap()
            .seconds = 0.5;
        app.world_mut()
            .write_message(AssetEvent::<Gltf>::Modified { id: unrelated.id() });
        for _ in 0..4 {
            app.update();
        }
        assert_eq!(
            app.world().get::<AnimationGraphHandle>(rig).unwrap().0,
            active_graph
        );
        let preparation = app.world().resource::<Preparation>();
        // 资产消息在停止采样时仍然收口，外部输入在恢复后才进入播放器。
        assert_ne!(preparation.source_revision(unrelated.id()), 0);
        assert!(preparation.task.is_none());
        let seek = |app: &App| {
            app.world().get::<AnimationPlayer>(rig).unwrap()
                .animation(action_node).unwrap().seek_time()
        };
        assert_eq!(seek(&app), 0.25);
        app.world_mut().resource_mut::<SamplingEnabled>().0 = true;
        app.update();
        assert_eq!(seek(&app), 0.5);

        // 测试模式提出目标时，刚编辑的图尚未采用就应该保留当前状态。
        let mut replacement = ControllerDefinition::humanoid_template();
        replacement.layers[0].transitions.iter_mut().find(|edge| edge.id == "idle-walk").unwrap()
            .conditions.push(Condition::State { layer: LayerKind::Movement, state: "jump".into(), active: false });
        let replacement = ControllerAsset::new(replacement).unwrap();
        let replacement = app.world_mut().resource_mut::<Assets<ControllerAsset>>().add(replacement);
        let mut actor_world = app.world_mut().entity_mut(actor);
        actor_world.get_mut::<ControllerBinding>().unwrap().controller = replacement.clone();
        actor_world.get_mut::<ControllerAction>().unwrap().allow_adoption = false;
        let mut inputs = actor_world.get_mut::<ControllerInputs>().unwrap();
        inputs.set_preview_clock(true);
        inputs.set_next("walk");
        inputs.set_state_active(LayerKind::Movement, "jump", true);
        app.update();
        assert_eq!(app.world().get::<ControllerStatus>(actor).unwrap().layers[0].state, "idle");
        assert!(!app.world().get::<ControllerStatus>(actor).unwrap()
            .uses_definition(app.world().resource::<Assets<ControllerAsset>>().get(&replacement).unwrap()));

        app.world_mut().get_mut::<ControllerAction>(actor).unwrap().allow_adoption = true;
        let started = Instant::now();
        while app.world().get::<ControllerStatus>(actor).unwrap().request_blocker.is_none() {
            assert!(started.elapsed() < Duration::from_secs(5), "新图采用后没有报告切换条件");
            app.update();
            std::thread::yield_now();
        }
        let status = app.world().get::<ControllerStatus>(actor).unwrap();
        assert!(status.uses_definition(app.world().resource::<Assets<ControllerAsset>>().get(&replacement).unwrap()));
        assert_eq!(status.layers[0].state, "idle");
        assert_eq!(status.requested_state.as_deref(), Some("walk"));
        assert_eq!(status.request_blocker.as_deref(), Some("移动层「腾空」：当前 是，需要 否"));
        app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().set_state_active(LayerKind::Movement, "jump", false);
        while app.world().get::<ControllerStatus>(actor).unwrap().layers[0].state != "walk" {
            assert!(started.elapsed() < Duration::from_secs(5), "新图采用后没有执行测试目标");
            app.update();
            std::thread::yield_now();
        }
        let status = app.world().get::<ControllerStatus>(actor).unwrap();
        assert_eq!(status.requested_state.as_deref(), Some("walk"));
        assert!(status.request_blocker.is_none());

        // 暂停采样时，同样由原生控制器退场流程归还旧图。
        app.world_mut().resource_mut::<SamplingEnabled>().0 = false;
        app.world_mut()
            .entity_mut(actor)
            .remove::<ControllerBinding>();
        app.update();
        assert_eq!(
            app.world().get::<AnimationGraphHandle>(rig).unwrap().0,
            legacy
        );
        assert!(
            app.world()
                .get::<AnimationPlayer>(rig)
                .unwrap()
                .playing_animations()
                .next()
                .is_none()
        );
        assert!(app.world().get::<ControllerStatus>(actor).is_none());
    }
}
