//! 一份完整窗口与一个最新焦点；候选Ready之后由统一拓扑系统原子采用。
use super::super::author_sources::TerrainAuthorResMut;
use super::super::{
    resources::DynamicSceneRuntimeState,
    sparse_runtime::DynamicClipmapAuthoringView,
    terrain_topology::{TerrainVolumePreviewRequest, TerrainVolumePreviewTarget},
};
use super::{components::StreamedVolumeResident, resources::*, types::*};
use crate::shared::placement_data::ScenePlacementRuntimeState;
use crate::{
    DeferredTerrainPreviewCollider, ScenePlacementInstance, ScenePlacementRuntimePhase,
    ScenePlacementRuntimeStatus, SceneRuntimeObserver, terrain_placement_collision,
};
use bevy::ecs::system::SystemParam;
use bevy::{
    prelude::*,
    tasks::{AsyncComputeTaskPool, IoTaskPool, futures::check_ready},
};
use feathrise_scene_content::ActiveDynamicScene;
use feathrise_scene_core::residency::{
    InstanceFrame, InstanceRes, InstanceResMut, SceneInstanceOwner,
};
use feathrise_scene_model::{
    planning::TerrainPlacementFilter,
    volume::{VolumeDemand, VolumeFocusInput},
};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

mod completion;

#[derive(SystemParam)]
pub(super) struct Graphics<'w, 's> {
    jobs: Res<'w, Jobs>,
    asset_root: Option<Res<'w, feathrise_scene_content::RuntimeAssetRoot>>,
    retirement: Option<Res<'w, super::display::FieldGarbage>>,
    clipmap: Option<InstanceRes<'w, super::super::sparse_runtime::SparseClipmapRuntime>>,
    meshes: Option<Res<'w, Assets<Mesh>>>,
    materials: Option<ResMut<'w, Assets<StandardMaterial>>>,
    objects: Query<'w, 's, &'static crate::TerrainObjectInstance>,
    residents: Query<
        'w,
        's,
        (
            &'static StreamedVolumeResident,
            Option<&'static SceneInstanceOwner>,
        ),
    >,
    authors: Query<'w, 's, &'static super::super::TerrainVolumeAuthorPreviewRoot>,
    instances: Query<'w, 's, &'static super::super::instances::SubsceneInstance>,
    failures: Query<'w, 's, &'static crate::TerrainPatchColliderFailure>,
    uploads: Query<'w, 's, &'static crate::TerrainMeshUpload>,
}

pub(super) fn drive(
    mut commands: Commands,
    active: InstanceRes<ActiveDynamicScene>,
    map: InstanceRes<DynamicSceneRuntimeState>,
    placements: Option<InstanceRes<ScenePlacementRuntimeState>>,
    placement_status: Option<InstanceRes<ScenePlacementRuntimeStatus>>,
    view_inputs: (
        InstanceFrame,
        Query<(&Camera, &DynamicClipmapAuthoringView)>,
    ),
    players: Query<&Transform, With<SceneRuntimeObserver>>,
    cameras: Query<&GlobalTransform, With<Camera3d>>,
    mut state: InstanceResMut<Runtime>,
    mut control: TerrainAuthorResMut<TerrainVolumeStreamControl>,
    mut status: InstanceResMut<TerrainVolumeStreamStatus>,
    mut request: TerrainAuthorResMut<TerrainVolumePreviewRequest>,
    mut graphics: Graphics,
    time: Res<Time<Real>>,
    mut scene_status: InstanceResMut<super::super::resources::DynamicSceneRuntimeStatus>,
) {
    let (frame, views) = view_inputs;
    let now = time.elapsed_secs_f64();
    let container = request.is_container();
    if state.scope.is_none() {
        // 实例建好后可能等几帧才拿到席位。期间原作者根即使已被删除，也要能认出预填请求。
        state.borrowed_author = request.target.as_ref().map(|t| (t.entity, t.removal));
    }
    request.follow_author(&mut state.borrowed_author, &graphics.authors);
    let (state, status, control, request) =
        (&mut *state, &mut *status, control.stream(), &mut *request);
    if state.release.as_mut().and_then(check_ready).is_some() {
        state.release = None;
    }
    control.retirement_busy = graphics.retirement.as_ref().is_some_and(|g| g.saturated());
    let scope = active.scene_id.as_ref().zip(map.root).filter(|(id, _)| {
        !container && map.active_scene_id.as_ref() == Some(*id) && map.sparse_height_path.is_some()
    });
    if state.scope.as_ref().map(|(id, root)| (id, *root)) != scope {
        if state.scope.is_some() {
            state.invalidate(&mut commands, request, false);
            // 换根时旧流送实体由拓扑回收，不能拿它的上帧回执复用窗口。
            if request.target.as_ref().is_some_and(|t| {
                state.observed_root == Some((t.entity, t.removal))
                    && !graphics.authors.contains(t.entity)
                    && t.record
                        .terrain_patch
                        .as_ref()
                        .is_some_and(|p| p.streamed_volume)
            }) {
                request.target = None;
            }
        }
        state.scope = scope.map(|(id, root)| (id.clone(), root));
        state.active = None;
        state.failed = None;
        state.observed_root = None;
        // 采用显示环带前用空计划，不能把上一场景或同图旧根的间距带给新窗口。
        control.display_lods = Arc::default();
        *status = TerrainVolumeStreamStatus {
            scene_id: scope.map(|(id, _)| id.clone()),
            root: scope.map(|(_, root)| root),
            ..default()
        };
    }
    let Some((id, root)) = scope else {
        // 同图改为 GLB 或退回空容器时仍逐帧归还任务和后台析构信用。
        state.poll(now, false, false);
        control.native_busy = state.busy();
        return;
    };
    if let Some(lods) = graphics
        .clipmap
        .as_ref()
        .and_then(|c| c.volume_display_lods(id, root))
    {
        if !lods.clone().eq(control.display_lods.iter().cloned()) {
            control.display_lods = lods.collect();
        }
    } else if !control.display_lods.is_empty() {
        control.display_lods = Arc::default();
    }

    // 唯一来源为本实例已经采用的摆放修订。等待热更时不读加载中的资产，也不移除旧窗口。
    let formal = placement_status
        .as_deref()
        .zip(placements.as_deref())
        .filter(|(s, records)| {
            s.scene_id.as_ref() == Some(id)
                && s.phase == ScenePlacementRuntimePhase::Ready
                && records.active_scene_id.as_ref() == Some(id)
        });
    if let Some((placement, _)) = formal
        && status.placement_revision != Some(placement.revision)
    {
        if status.placement_revision.is_some() {
            state.invalidate(&mut commands, request, true);
        }
        status.placement_revision = Some(placement.revision);
        status.ready = false;
        status.detail.clear();
        state.failed = None;
    }
    let player = players.iter().next().map(|p| p.translation);
    control.physics_focus = player;
    let focus = (graphics.jobs.focus)(VolumeFocusInput {
        author: views
            .iter()
            .find(|(c, _)| c.is_active)
            .map(|(_, v)| Vec3::new(v.focus_xz.x, v.focus_y, v.focus_xz.y)),
        player,
        camera: map
            .for_instance(None)
            .and_then(|p| p.camera)
            .and_then(|e| cameras.get(e).ok())
            .map(|p| p.translation()),
        focus_override: control.focus_override,
        focus_anchor: control.focus_anchor,
    });
    if focus.clear_override {
        control.focus_override = None;
        control.focus_anchor = None;
    }
    let filter = control
        .draft
        .as_ref()
        .and_then(|_| frame.instance())
        .and_then(|e| graphics.objects.get(e).ok())
        .map_or(TerrainPlacementFilter::All, |o| {
            TerrainPlacementFilter::Terrain(o.definition.id.clone())
        });
    let desired = (graphics.jobs.demand)(
        &mut state.candidates,
        VolumeDemand {
            scene_id: id,
            filter: &filter,
            records: formal.map_or(&[], |(_, state)| state.streamed_volumes.as_slice()),
            draft: control.draft.as_ref(),
            excluded: control.excluded.as_deref(),
            focus: frame.to_local(focus.focus),
            local_override: focus.local_override,
            physics_focus: focus.physics_focus.map(|point| frame.to_local(point)),
        },
    )
    .map(|window| Desired {
        scene_id: id,
        root,
        window,
        lods: &control.display_lods,
    });
    let wanted = |identity: &Identity| {
        !control.editing && desired.as_ref().is_some_and(|d| d.matches(identity))
    };
    // 首屏放行前可能已经传送到另一块；保留旧窗口，但撤销不再匹配的就绪回执。
    status.ready = state.active.as_ref().is_some_and(wanted);
    let target = request.target.as_ref().map(|t| (t.entity, t.removal));
    let current = state
        .work
        .as_ref()
        .is_some_and(|w| w.target == target && wanted(&w.identity));
    if let Some((identity, result)) = state.poll(now, current, control.retirement_busy) {
        completion::receive(
            &mut commands,
            state,
            status,
            request,
            &mut graphics,
            &mut scene_status,
            control.gpu_storage_limit,
            map.ready_released,
            now,
            identity,
            result,
        );
    }
    if let Some(p) = state.pending.as_ref() {
        let owns = p.owns(request);
        let adopted = request.is_adopted(p.root, p.removal);
        if owns && adopted {
            let pending = state.pending.take().unwrap();
            status.ready = wanted(&pending.identity);
            state.observed_root = Some((pending.root, pending.removal));
            state.active = Some(pending.identity);
            status.detail = "体积驻留显示、拾取和物理已共同采用".into();
        } else if !owns
            || !wanted(&p.identity)
            || graphics.failures.contains(p.root)
            || p.removal && now - p.started > 30.
        {
            let pending = state.pending.take().unwrap();
            if owns && wanted(&pending.identity) {
                status.detail = graphics.failures.get(pending.root).map_or_else(
                    |_| "体积窗口碰撞采用超时，保留上一完整窗口".into(),
                    |failure| failure.detail().to_owned(),
                );
                state.failed = Some(pending.identity.clone());
                if !map.ready_released {
                    scene_status.phase = super::super::resources::DynamicSceneRuntimePhase::Failed;
                    scene_status.detail.clone_from(&status.detail);
                }
            }
            pending.withdraw(&mut commands, request, true);
        } else if let Ok(upload) = graphics.uploads.get(p.root) {
            let (done, total) = upload.progress();
            status.detail = format!("体积网格分块上传：{done}/{total}，完整就绪后采用");
        }
    }
    control.native_busy = state.busy();
    let receipt = request
        .adopted_root()
        .map(|e| (e, request.is_adopted(e, true)));
    if receipt != state.observed_root {
        // 作者接管或移除了原根。旧活动身份不再能证明当前显示和物理共同有效。
        state.active = None;
        status.ready = false;
    }
    if control.native_busy || control.retirement_busy {
        return;
    }
    let author = request.target.as_ref().and_then(|target| {
        let path = &graphics.authors.get(target.entity).ok()?.0;
        let matches = match frame.instance() {
            Some(instance) => graphics
                .instances
                .get(instance)
                .is_ok_and(|node| &node.path == path),
            None => path.instances.is_empty() && &path.root_scene_id == id,
        };
        Some(matches && &target.scene_id == id && request.is_adopted(target.entity, target.removal))
    });
    if control.editing {
        // 未保存的旧式雕刻可能长期处于编辑中。暂停的是原生换窗，不是本批的联合回执。
        status.ready = formal.is_some()
            && (author == Some(true)
                || (desired.is_none() && request.target.is_none() && receipt.is_none()));
        return;
    }
    if author == Some(false) {
        // 正在等候当前批次对作者根的首次联合采用，不抢写窗口令牌。
        status.ready = false;
        return;
    }
    if receipt != state.observed_root {
        state.observed_root = receipt;
        if let Some(d) = desired.as_ref()
            && request.target.as_ref().is_some_and(|t| {
                request.is_adopted(t.entity, false)
                    && !t.removal
                    && &t.scene_id == id
                    && t.record.id == d.window.record.id
                    && t.record.asset_path == d.window.record.asset_path
                    && t.record.translation == d.window.record.translation
                    && t.record.scale == d.window.record.scale
                    && t.record.yaw_degrees == d.window.record.yaw_degrees
                    && graphics
                        .residents
                        .get(t.entity)
                        .is_ok_and(|(window, owner)| {
                            // 只有显式标记的作者预览才会在整批采用点转挂；原生窗口不可在同路径的不同批次间复用。
                            (owner.map(|owner| owner.0) == frame.instance()
                                || graphics.authors.contains(t.entity))
                                && window.center == d.window.center
                                && window.physics_center == d.window.physics_center
                                && window.lod_signature == super::volume_lod_signature(d.lods)
                        })
            })
        {
            state.active = Some(d.freeze());
        }
    }
    let Some(desired) = desired else {
        if formal.is_none() {
            return;
        }
        if request.target.as_ref().is_some_and(|t| {
            &t.scene_id == id
                && t.record
                    .terrain_patch
                    .as_ref()
                    .is_some_and(|p| p.streamed_volume)
        }) {
            request.target = None;
        }
        state.active = None;
        // 撤回只提交闭洞请求。旧代理、洞口和拾取仍在时，必须等待拓扑交回空回执。
        status.ready = receipt.is_none()
            || request
                .target
                .as_ref()
                .is_some_and(|t| request.is_adopted(t.entity, t.removal));
        if !status.ready {
            const RESTORING: &str = "正在恢复体积窗口下方的地形与碰撞";
            if status.detail != RESTORING {
                RESTORING.clone_into(&mut status.detail);
            }
        } else {
            status.detail.clear();
        }
        return;
    };
    if state.active.as_ref().is_some_and(|a| desired.matches(a)) {
        status.ready = true;
        return;
    }
    if state.failed.as_ref().is_some_and(|a| desired.matches(a)) {
        return;
    }
    state.failed = None;
    let progress = Arc::new(AtomicU64::new(0));
    let asset_root = graphics.asset_root.as_deref().cloned().unwrap_or_default();
    let identity = desired.freeze();
    state.work = Some(Work {
        identity: identity.clone(),
        task: (graphics.jobs.start)(IoTaskPool::get(), asset_root, identity, progress.clone()),
        started: now,
        progress,
        observed: 0,
        cancelled: false,
        target: request.target.as_ref().map(|t| (t.entity, t.removal)),
    });
    control.native_busy = true;
}

impl Runtime {
    fn busy(&self) -> bool {
        self.work.is_some() || self.pending.is_some() || self.release.is_some()
    }

    fn invalidate(
        &mut self,
        commands: &mut Commands,
        request: &mut TerrainVolumePreviewRequest,
        same_scope: bool,
    ) {
        self.candidates = default();
        if let Some(work) = self.work.as_mut() {
            work.cancelled = true;
        }
        if let Some(p) = self.pending.take() {
            p.withdraw(commands, request, same_scope);
        }
    }

    fn poll(
        &mut self,
        now: f64,
        current: bool,
        saturated: bool,
    ) -> Option<(Identity, Result<Built, String>)> {
        let work = self.work.as_mut()?;
        work.cancelled |= !current;
        let observed = work.progress.load(Ordering::Relaxed);
        if observed != work.observed {
            work.observed = observed;
            work.started = now;
        }
        if saturated && !work.cancelled {
            return None;
        }
        let result = check_ready(&mut work.task)?;
        let work = self.work.take().unwrap();
        if work.cancelled {
            self.release = Some(AsyncComputeTaskPool::get().spawn(async move {
                drop(result);
            }));
            None
        } else {
            Some((work.identity, result))
        }
    }
}

impl Pending {
    fn owns(&self, request: &TerrainVolumePreviewRequest) -> bool {
        request.target.as_ref().is_some_and(|t| {
            t.scene_id == self.identity.scene_id
                && t.entity == self.root
                && t.removal == self.removal
        })
    }

    fn withdraw(
        self,
        commands: &mut Commands,
        request: &mut TerrainVolumePreviewRequest,
        same_scope: bool,
    ) {
        // 只撤销自己的令牌。移除候选借用活动根，取消时不能连同旧显示和碰撞一起删除。
        let adopted = request.is_adopted(self.root, self.removal);
        if self.owns(request) && (!adopted || !same_scope) {
            request.target = if same_scope { self.previous } else { None };
        }
        if !self.removal
            && !adopted
            && !request
                .target
                .as_ref()
                .is_some_and(|t| t.entity == self.root)
        {
            commands.entity(self.root).try_despawn();
        }
    }
}
