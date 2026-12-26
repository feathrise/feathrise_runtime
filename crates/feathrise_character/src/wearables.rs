//! 共用身体实例骨架的独立蒙皮装备。所有来源和关节通过校验后才替换上一组可见部件。
mod catalog;
mod runtime;
#[cfg(test)]
mod tests;

use std::{collections::{HashMap, VecDeque}, sync::Arc};

use bevy::{
    asset::AssetLoadFailedEvent,
    camera::visibility::RenderLayers,
    ecs::entity::EntityHashSet,
    gltf::GltfAssetLabel,
    prelude::*,
    world_serialization::{WorldAsset, WorldAssetRoot, WorldInstance, WorldInstanceReady},
};
use feathrise_scene_content::gltf_source::install_gltf_source_identity;
// 装配与作者检查使用 GLB 加载器读取的同一套服装标记和静置空间校验。
pub use feathrise_scene_content::wearables::{Garment, InvalidGarment, KEY, read, rest_matches};

/// 挂在身体的 WorldAssetRoot 上。按装备顺序列出资产根下的 GLB 路径，清空或移除即脱下。
#[derive(Component, Default, Clone, Debug, PartialEq, Eq)]
#[require(WearablesStatus, Dressing)]
pub struct Wearables(pub Vec<String>);

/// 请求与已采用组分离。新组尚未就绪或被拒绝时，active 和 parts 仍指向可见的上一组。
#[derive(Component, Default, Clone, Debug, PartialEq, Eq)]
pub struct WearablesStatus {
    pub target: Vec<String>,
    pub active: Vec<String>,
    pub parts: Vec<Entity>,
    pub ready: bool,
    pub error: Option<String>,
}

/// 实际挂在身体上的单个图元。slot 是已采用装备路径在 active 中的下标。
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub struct WearablePart {
    pub body: Entity,
    pub slot: usize,
}

pub struct WearablesPlugin;

impl WearablesPlugin {
    /// 作者预览和游戏可共用一个 App，穿戴索引必须在首个模型加载前注册且只注册一次。
    pub fn install(app: &mut App) {
        if !app.is_plugin_added::<Self>() {
            app.add_plugins(Self);
        }
    }
}

impl Plugin for WearablesPlugin {
    fn build(&self, app: &mut App) {
        install_gltf_source_identity(app);
        catalog::install(app);
        app.init_resource::<Requests>()
            .init_resource::<runtime::Plans>()
            .add_observer(body_ready)
            .add_observer(body_removed)
            .add_observer(removed)
            .add_systems(PostUpdate, (changed, reload, runtime::drive, layers).chain()
                .run_if(resource_exists::<bevy::world_serialization::WorldInstanceSpawner>)
                .run_if(resource_exists::<Assets<StandardMaterial>>)
                .run_if(resource_exists::<Assets<Mesh>>)
                .run_if(resource_exists::<Assets<bevy::mesh::skinning::SkinnedMeshInverseBindposes>>)
                .before(bevy::transform::TransformSystems::Propagate));
    }
}

#[derive(Component, Default)]
struct Dressing {
    requested: Vec<Handle<WorldAsset>>,
    shown: Vec<Handle<WorldAsset>>,
    hidden: Vec<(Entity, Visibility)>,
    plan: Option<Arc<catalog::Plan>>,
}

impl Dressing {
    fn clear(&mut self, status: &mut WearablesStatus, commands: &mut Commands) {
        for part in status.parts.drain(..) { commands.entity(part).try_despawn(); }
        for (entity, original) in self.hidden.drain(..) { commands.entity(entity).try_insert(original); }
        self.shown.clear();
        self.plan = None;
        status.active.clear();
        status.ready = false;
    }
}

/// 只轮询实际在加载或计算的身体，稳定帧不扫描骨架和装备依赖。
#[derive(Resource, Default)]
struct Requests {
    pending: EntityHashSet,
    order: VecDeque<Entity>,
    watchers: HashMap<AssetId<WorldAsset>, EntityHashSet>,
}

impl Requests {
    fn enqueue(&mut self, owner: Entity) {
        if self.pending.insert(owner) { self.order.push_back(owner); }
    }

    fn cancel(&mut self, owner: Entity, state: &mut Dressing) {
        self.pending.remove(&owner);
        for asset in state.requested.drain(..) {
            if let Some(subscribers) = self.watchers.get_mut(&asset.id()) {
                subscribers.remove(&owner);
                if subscribers.is_empty() { self.watchers.remove(&asset.id()); }
            }
        }
    }
}

fn changed(
    mut wearers: Query<(Entity, &Wearables, &mut WearablesStatus, &mut Dressing), Changed<Wearables>>,
    server: Res<AssetServer>, mut work: ResMut<Requests>, mut commands: Commands,
) {
    for (owner, request, mut status, mut state) in &mut wearers {
        work.cancel(owner, &mut state);
        status.target.clone_from(&request.0);
        status.ready = false;
        status.error = None;
        if request.0.is_empty() {
            state.clear(&mut status, &mut commands);
            status.ready = true;
            continue;
        }
        if let Some(path) = request.0.iter().find(|path| {
            !path.rsplit_once('.').is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("glb"))
                || path.contains(['\\', ':', '#']) || path.split('/').any(|part| matches!(part, "" | "." | ".."))
        }) {
            status.error = Some(format!("防具需要资产根下的相对 GLB 路径：{path}"));
            continue;
        }
        for path in &request.0 {
            let handle = server.load(GltfAssetLabel::Scene(0).from_asset(path.clone()));
            work.watchers.entry(handle.id()).or_default().insert(owner);
            state.requested.push(handle);
        }
        work.enqueue(owner);
    }
}

fn body_ready(event: On<WorldInstanceReady>, mut work: ResMut<Requests>, mut commands: Commands,
    mut owners: Query<(&WorldInstance, &mut WearablesStatus, &mut Dressing), With<Wearables>>) {
    let Ok((instance, mut status, mut state)) = owners.get_mut(event.entity) else { return; };
    // 换根后旧通知不能拆掉新衣物。同一实例热重载会替换关节，仍需重新取映射。
    if **instance != event.instance_id { return; }
    state.clear(&mut status, &mut commands);
    if !state.requested.is_empty() {
        work.enqueue(event.entity);
    } else {
        status.ready = status.target.is_empty();
    }
}

fn body_removed(event: On<Discard<WorldAssetRoot>>, mut commands: Commands,
    mut owners: Query<(&mut WearablesStatus, &mut Dressing)>) {
    if let Ok((mut status, mut state)) = owners.get_mut(event.entity) {
        state.clear(&mut status, &mut commands);
    }
}

fn removed(event: On<Remove<Wearables>>, mut work: ResMut<Requests>, mut commands: Commands,
    mut owners: Query<(&mut WearablesStatus, &mut Dressing)>) {
    if let Ok((mut status, mut state)) = owners.get_mut(event.entity) {
        work.cancel(event.entity, &mut state);
        state.clear(&mut status, &mut commands);
        *state = Dressing::default();
        *status = WearablesStatus { ready: true, ..default() };
    }
}

fn reload(mut changes: MessageReader<AssetEvent<WorldAsset>>, mut failures: MessageReader<AssetLoadFailedEvent<WorldAsset>>,
    mut work: ResMut<Requests>, mut statuses: Query<&mut WearablesStatus>) {
    let work = &mut *work;
    for event in changes.read() {
        if let AssetEvent::Modified { id } | AssetEvent::LoadedWithDependencies { id } = event
            && let Some(owners) = work.watchers.get(id) {
            for &owner in owners {
                if work.pending.insert(owner) { work.order.push_back(owner); }
            }
        }
    }
    for event in failures.read() {
        if let Some(owners) = work.watchers.get(&event.id) {
            for &owner in owners {
                if let Ok(mut status) = statuses.get_mut(owner) {
                    work.pending.remove(&owner);
                    status.ready = false;
                    status.error = Some(format!("无法加载防具 {}：{}", event.path, event.error));
                }
            }
        }
    }
}

fn layers(owners: Query<(&WearablesStatus, &RenderLayers), Changed<RenderLayers>>,
    removed_status: Query<&WearablesStatus>, mut removed: RemovedComponents<RenderLayers>, mut commands: Commands) {
    for (status, layers) in &owners {
        for &part in &status.parts { commands.entity(part).try_insert(layers.clone()); }
    }
    for owner in removed.read() {
        if let Ok(status) = removed_status.get(owner) {
            for &part in &status.parts { commands.entity(part).try_remove::<RenderLayers>(); }
        }
    }
}
