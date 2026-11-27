//! 资产装配、代次校验及实际 AnimationPlayer 所有权。作者和游戏都使用这条播放链。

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
use super::evaluate::{Compiled, ControllerInputs, LayerClock, LayerStatus, RequestBlocker, sample_time};
use super::playback::Blend;
use super::prepare::{self, Computed, Prepared, Rig, RigNode};

static NEXT_REVISION: AtomicU64 = AtomicU64::new(1);

#[derive(Asset, TypePath)]
pub struct ControllerAsset {
    compiled: Arc<Compiled>,
    references: std::collections::HashSet<ClipRef>,
    revision: u64,
    preview_overlays: bool,
}

impl ControllerAsset {
    pub fn new(definition: ControllerDefinition) -> Result<Self, String> {
        Self::compile(definition, false)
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
        &self.compiled.source
    }
    /// 按所在层及稳定 ID 检查玩法要上报的状态是否属于这个控制器。
    pub fn contains_state(&self, kind: LayerKind, id: &str) -> bool {
        self.compiled.source.layers.iter().zip(&self.compiled.layers)
            .any(|(layer, compiled)| layer.kind == kind && compiled.contains_state(id))
    }
}

#[derive(Default, TypePath)]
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
    pub layers: Vec<LayerStatus>,
    pub error: Option<String>,
    /// 玩法提供的移动目标，保留原请求中的 ID 或名称。
    pub requested_state: Option<String>,
    /// 最近一次求值中，该目标未开始播放的原因。
    pub request_blocker: Option<String>,
    /// 正式技能条块由应用拥有，单独暴露真实条块及其当前混合权重。
    pub external_action: Option<ActionStatus>,
    owner: Option<Entity>,
    revision: Option<u64>,
    last_request_blocker: Option<RequestBlocker>,
}
impl ControllerStatus {
    pub fn ready(&self) -> bool {
        self.owner.is_some()
    }
    pub fn owns(&self, player: Entity) -> bool {
        self.owner == Some(player)
    }
    /// 回执只代表已完整采用的定义，发送新绑定不等于新图已经就绪。
    pub fn uses_definition(&self, asset: &ControllerAsset) -> bool {
        self.ready() && self.revision == Some(asset.revision)
    }
    fn publish_request(&mut self, compiled: &Compiled, requested: Option<&str>, blocker: Option<RequestBlocker>) {
        let changed = self.requested_state.as_deref() != requested;
        if changed {
            self.requested_state = requested.map(str::to_owned);
        }
        // 持续等待同一原因时复用已发布文本，避免播放帧反复分配。
        if changed || self.last_request_blocker != blocker {
            self.request_blocker = blocker.zip(requested).map(|(blocker, target)| blocker.describe(compiled, target));
            self.last_request_blocker = blocker;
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

pub struct AnimationControllerPlugin;
impl Plugin for AnimationControllerPlugin {
    fn build(&self, app: &mut App) {
        app.init_asset::<ControllerAsset>()
            .init_asset_loader::<Loader>()
            .init_resource::<Preparation>()
            .add_systems(
                PostUpdate,
                (
                    poll_preparation.before(AssetEventSystems),
                    release_players,
                    prepare_actors,
                    play_controllers,
                )
                    .chain()
                    .in_set(ControllerSet)
                    // 编辑器和游戏可以并列安装；纯资产或场景夹具尚未装 Bevy 动画时保持可用。
                    .run_if(resource_exists::<Assets<Gltf>>)
                    .run_if(resource_exists::<Assets<AnimationGraph>>)
                    .run_if(resource_exists::<Assets<AnimationClip>>)
                    .before(bevy::animation::advance_animations),
            );
    }
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct GraphKey {
    revision: u64,
    rig: Arc<Rig>,
    base: Option<AssetId<AnimationGraph>>,
    sources: Vec<(AssetId<Gltf>, u64)>,
}

#[derive(Component, Default)]
struct Pending {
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
    action: ActionClock,
    preview: PreviewMix,
    output: NodeOutput,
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
    mut graphs: ResMut<Assets<AnimationGraph>>,
    mut clips: ResMut<Assets<AnimationClip>>,
) {
    for event in graph_events.read() {
        if let AssetEvent::Added { id } | AssetEvent::Removed { id } = *event {
            state.unthreaded.remove(&id);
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
        if key
            .sources
            .iter()
            .any(|&(id, revision)| state.source_revision(id) != revision)
            || !requests.iter().any(|(binding, pending)| {
                pending.key.as_ref() == Some(&key)
                    && pending.player == Some(binding.player)
                    && binding.base_graph.as_ref().map(Handle::id) == key.base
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
    states: Query<(Entity, Option<&ControllerBinding>, Option<&Active>), With<ControllerStatus>>,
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
    for (entity, binding, active) in &states {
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
        }
    }
}

#[derive(SystemParam)]
struct Sources<'w> {
    server: Res<'w, AssetServer>,
    controllers: Res<'w, Assets<ControllerAsset>>,
    gltfs: Res<'w, Assets<Gltf>>,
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
    mut actors: Query<Actor<'_>>,
    mut players: Query<(
        &mut AnimationPlayer,
        Option<&AnimationGraphHandle>,
        Option<&PlaybackOwner>,
    )>,
    rigs: Query<RigNode<'_>>,
) {
    for (entity, binding, mut status, mut pending, active, action, cinematic) in &mut actors {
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
        let base = binding.base_graph.as_ref().map(Handle::id);
        if active.is_some_and(|active| {
            active.player == binding.player
                && active.key.revision == asset.revision
                && active.key.base == base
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
        if pending.player != Some(binding.player)
            || pending
                .key
                .as_ref()
                .is_none_or(|key| key.revision != asset.revision || key.base != base)
        {
            if preparation.task.is_some() {
                continue; // 只有一个剪辑复制/重映射工作槽，稳定播放不中断。
            }
            let Some(rig) = Rig::capture(binding.player, &rigs) else {
                continue;
            };
            pending.player = Some(binding.player);
            pending.sources = asset
                .references
                .iter()
                .map(|clip| (clip.path.clone(), sources.server.load(clip.path.clone())))
                .collect();
            pending.key = Some(GraphKey {
                revision: asset.revision,
                base,
                rig: Arc::new(rig),
                sources: preparation.source_key(&pending.sources),
            });
            pending.invalid = None;
        } else if pending.observed_epoch != preparation.epoch {
            // 无关场景 GLB 更新不重扫角色骨架，也不生成另一张相同的图。
            let sources = preparation.source_key(&pending.sources);
            let key = pending.key.as_mut().unwrap();
            if key.sources != sources {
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
            let base_graph = binding
                .base_graph
                .as_ref()
                .and_then(|graph| sources.graphs.get(graph));
            if binding.base_graph.is_some() && base_graph.is_none() {
                continue;
            }
            match prepare::capture_sources(
                &asset.references,
                &pending.sources,
                &sources.gltfs,
                &sources.clips,
                &sources.server,
            ) {
                Ok(Some(clips)) => {
                    let key = key.clone();
                    let rig = Arc::clone(&key.rig);
                    let compiled = Arc::clone(&asset.compiled);
                    let preview_overlays = asset.preview_overlays;
                    let base_graph = base_graph.cloned();
                    preparation.task = Some((
                        key,
                        AsyncComputeTaskPool::get().spawn(async move {
                            prepare::compute(compiled, rig, clips, base_graph, preview_overlays)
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
        let fallback = owner
            .and_then(|owner| owner.fallback.clone())
            .or_else(|| binding.base_graph.clone())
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
        commands.entity(entity).insert(play);
        status.owner = Some(binding.player);
        status.revision = Some(asset.revision);
        status.layers = layers;
        status.error = None;
        status.external_action = None;
        status.publish_request(&prepared.compiled, None, None);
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
        let clocks = source
            .layers
            .iter()
            .zip(&prepared.compiled.layers)
            .map(|(layer, compiled)| {
                let mut clock = LayerClock::new(compiled, layer.states.len());
                if let Some(previous) = previous.filter(|previous| previous.player == player)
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
                    let sources_unchanged = previous.key.rig == key.rig && previous.key.base == key.base
                        && previous.key.sources.iter().all(|(id, version)| {
                            key.sources.binary_search_by_key(id, |(id, _)| *id).ok()
                                .is_none_or(|index| key.sources[index].1 == *version)
                        });
                    if sources_unchanged && let Some(preserved) = old.remap(old_layer, layer, compiled) {
                        return preserved;
                    }
                    if let Some(old_state) = previous.prepared.compiled.source.layers[index].states.get(old.state)
                        && let Some(index) = layer
                        .states
                        .iter()
                        .position(|state| state.id == old_state.id)
                    {
                        let seconds = if layer.states[index].clip == old_state.clip {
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
            action: ActionClock::default(),
            preview: PreviewMix::default(),
            output: NodeOutput::default(),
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
    &'a ControllerBinding,
    &'a mut Active,
    &'a mut ControllerInputs,
    &'a mut ControllerStatus,
    Option<&'a ControllerAction>,
);

fn play_controllers(
    time: Res<Time>,
    real: Res<Time<Real>>,
    controllers: Res<Assets<ControllerAsset>>,
    graphs: Res<Assets<AnimationGraph>>,
    clips: Res<Assets<AnimationClip>>,
    mut actors: Query<ActorPlayback<'_>, Without<CinematicAnimationOwner>>,
    mut players: Query<(&mut AnimationPlayer, &mut AnimationGraphHandle)>,
) {
    for (binding, mut active, mut inputs, mut status, action) in &mut actors {
        if active.player != binding.player {
            continue;
        }
        if inputs.uses_preview_clock()
            && controllers.get(&binding.controller).is_none_or(|asset| asset.revision != active.key.revision)
        {
            // 作者输入等本次修订采用后再求值，避免刚编辑的条件和混合被旧规则抢先执行。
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
            action: action_clock,
            preview,
            output,
            ..
        } = &mut *active;
        let delta = inputs.advance(time.delta_secs(), real.delta_secs());
        if let Some(delta) = delta {
            for (index, clock) in clocks.iter_mut().enumerate() {
                let layer = &prepared.compiled.source.layers[index];
                if action.is_none() || layer.kind.is_primary() {
                    let blocker = clock.tick(
                        &prepared.compiled,
                        index,
                        &prepared.durations[index],
                        &inputs,
                        delta,
                    );
                    clock.status(layer, &prepared.durations[index], &mut status.layers[index]);
                    if layer.kind.is_primary() {
                        let requested = if inputs.manual_preview() { None } else { inputs.requested_state() };
                        status.publish_request(&prepared.compiled, requested, blocker);
                    }
                }
            }
            action_clock.tick(action.and_then(|action| action.window), delta);
            inputs.consume_triggers();
        }
        let (upper, full) = if action.is_some() {
            status.external_action = action_clock.status();
            action_clock.output(output, graphs.get(&prepared.graph), &clips)
        } else {
            status.external_action = None;
            preview.tick(prepared, inputs.preview_overlays(), delta.unwrap_or_default());
            preview.output(prepared, clocks, output)
                .unwrap_or_else(|| output_authored_action(prepared, clocks, output))
        };
        for (index, layer) in prepared
            .compiled
            .source
            .layers
            .iter()
            .enumerate()
            .filter(|(_, layer)| layer.kind.is_primary())
        {
            for &(state, weight) in clocks[index].weights.weights() {
                let nodes = &prepared.states[index][state];
                let time = sample_time(
                    clocks[index].times[state],
                    prepared.durations[index][state],
                    layer.states[state].looping,
                );
                let lower = if nodes.lower.is_some() { upper } else { 0.0 };
                output.add(nodes.normal, time, weight * (1.0 - full - lower).max(0.0));
                output.add(nodes.lower, time, weight * lower);
            }
        }
        output.apply(&mut player);
    }
}

type OverlaySelection = Arc<[(LayerKind, String)]>;

#[derive(Default)]
struct PreviewMix {
    selection: Option<OverlaySelection>,
    samples: Vec<((usize, usize), f32)>,
}

impl PreviewMix {
    fn tick(&mut self, prepared: &Prepared, selection: Option<&OverlaySelection>, delta: f32) {
        for (_, time) in &mut self.samples { *time += delta; }
        let unchanged = match (&self.selection, selection) {
            (Some(old), Some(new)) => Arc::ptr_eq(old, new),
            (None, None) => true,
            _ => false,
        };
        if unchanged { return; }
        // 只在勾选变化时解析状态索引。保留仍选中的动作时钟，新增的动作从头播放。
        let compiled = &prepared.compiled;
        let old = std::mem::take(&mut self.samples);
        self.samples = selection.iter().flat_map(|states| states.iter()).filter_map(|(kind, id)| {
            let layer = compiled.source.layers.iter().position(|layer| layer.kind == *kind)?;
            let state = compiled.layers[layer].state_index(id)?;
            prepared.states[layer][state].preview?;
            let key = (layer, state);
            let time = old.iter().find(|(index, _)| *index == key).map_or(0.0, |(_, time)| *time);
            Some((key, time))
        }).collect();
        self.selection = selection.cloned();
    }

    fn output(&self, prepared: &Prepared, clocks: &[LayerClock], output: &mut NodeOutput) -> Option<(f32, f32)> {
        let layers = &prepared.compiled.source.layers;
        let samples = self.samples.iter().filter(|&&((layer, state), _)| {
            !layers[layer].kind.is_primary() || clocks[layer].state != state
        });
        let count = samples.clone().count();
        if count == 0 { return None; }
        // 人形以互补遮罩保留底层腿部。无可用脊柱时，底层与叠加一起等权混合。
        let weight = if prepared.preview_masked { 1.0 / count as f32 } else { 1.0 / (count + 1) as f32 };
        for &((layer, state), time) in samples {
            let duration = prepared.durations[layer][state];
            output.add(prepared.states[layer][state].preview,
                sample_time(time, duration, layers[layer].states[state].looping), weight);
        }
        Some(if prepared.preview_masked { (1.0, 0.0) } else { (0.0, weight * count as f32) })
    }
}

fn output_authored_action(
    prepared: &Prepared,
    clocks: &[LayerClock],
    output: &mut NodeOutput,
) -> (f32, f32) {
    let mut upper = 0.0;
    let mut full = 0.0;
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
            let node = prepared.states[index][state].normal;
            if node.is_none() {
                continue;
            }
            match state_def.mask {
                Mask::UpperBody => upper += weight,
                Mask::FullBody => full += weight,
            }
            output.add(
                node,
                sample_time(
                    clocks[index].times[state],
                    prepared.durations[index][state],
                    state_def.looping,
                ),
                weight,
            );
        }
    }
    (upper, full)
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct WindowId(u64, AnimationNodeIndex);

struct ActionClock {
    current: Option<WindowId>,
    windows: HashMap<WindowId, ActionWindow>,
    blend: Blend<WindowId>,
}
impl Default for ActionClock {
    fn default() -> Self {
        Self {
            current: None,
            windows: HashMap::new(),
            blend: Blend::new(None),
        }
    }
}
impl ActionClock {
    fn tick(&mut self, input: Option<ActionWindow>, delta: f32) {
        let input = input.filter(|window| {
            window.seconds.is_finite()
                && window.blend_in.is_finite()
                && window.blend_out.is_finite()
        });
        let change = input.map(|window| WindowId(window.id, window.node));
        for window in self.windows.values_mut() {
            window.seconds += delta;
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
            upper_body_only: window.upper_body_only,
        })
    }
    fn output(
        &self,
        output: &mut NodeOutput,
        graph: Option<&AnimationGraph>,
        clips: &Assets<AnimationClip>,
    ) -> (f32, f32) {
        let mut upper = 0.0;
        let mut full = 0.0;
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
            if window.upper_body_only {
                upper += weight
            } else {
                full += weight
            }
            output.add(
                Some(window.node),
                window.seconds.clamp(0.0, clip.duration()),
                weight,
            );
        }
        (upper, full)
    }
}

#[derive(Default)]
struct NodeOutput {
    previous: Vec<AnimationNodeIndex>,
    next: Vec<(AnimationNodeIndex, f32, f32)>,
}
impl NodeOutput {
    fn add(&mut self, node: Option<AnimationNodeIndex>, time: f32, weight: f32) {
        if let Some(node) = node.filter(|_| weight > 0.0) {
            self.next.push((node, time, weight));
        }
    }
    fn apply(&mut self, player: &mut AnimationPlayer) {
        for node in self.previous.drain(..) {
            if !self.next.iter().any(|(next, _, _)| node == *next) {
                player.stop(node);
            }
        }
        for (node, time, weight) in self.next.drain(..) {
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
    use std::time::{Duration, Instant};

    use bevy::{
        animation::{AnimatedBy, AnimationPlugin, AnimationTargetId, animated_field},
        ecs::system::RunSystemOnce,
        time::TimeUpdateStrategy,
    };

    use super::*;

    #[test]
    fn equivalent_author_edits_preserve_live_blend_and_animation_player_weights() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default(), AnimationPlugin))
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
            let prepared = Arc::new(Prepared { compiled, graph, states, durations, preview_masked: false });
            let key = GraphKey { revision: asset.revision, rig: Arc::clone(&rig), base: None, sources: Vec::new() };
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
        app.world_mut().spawn((Name::new("Bone"), Transform::default(), AnimatedBy(rig), ChildOf(rig), bone_id));
        let empty = app.world_mut().resource_mut::<Assets<ControllerAsset>>()
            .add(ControllerAsset::new(ControllerDefinition::empty()).unwrap());
        let actor = app.world_mut().spawn(ControllerBinding::new(empty.clone(), rig)).id();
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
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            AssetPlugin::default(),
            AnimationPlugin,
            AnimationControllerPlugin,
        ))
        .init_asset::<Gltf>()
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
        app.world_mut()
            .write_message(AssetEvent::<Gltf>::Modified { id: unrelated.id() });
        app.update();
        assert_eq!(
            app.world().get::<AnimationGraphHandle>(rig).unwrap().0,
            active_graph
        );
        assert!(app.world().resource::<Preparation>().task.is_none());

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
