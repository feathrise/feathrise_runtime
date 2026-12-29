//! 三维地形摆放与 Clipmap 洞口的联合发布；候选失败或迟到不改变旧洞口。

use super::resources::DynamicSceneRuntimeState;
use crate::shared::placement_data::ScenePlacementRuntimeState;
use crate::shared::placement_data::TerrainPatchColliderReady;
use bevy::prelude::*;
use feathrise_scene_content::{ActiveDynamicScene, SceneId, SceneTerrainCutout};
use feathrise_scene_core::residency::{InstanceResourceTable, SceneInstanceOwner};
use super::instances::{SubsceneActive, SubsceneInstance, TerrainVolumeAuthorPreviewRoot};
use std::sync::Arc;

/// 原始GlobalTransform与上下文同属上一传播代次；整体拖动不能变成内部拓扑变化。
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct TerrainTopologyFrame<'w, 's> {
    frame: feathrise_scene_core::residency::InstanceFrame<'w>,
    globals: Query<'w, 's, &'static GlobalTransform>,
    authors: Query<'w, 's, (Option<&'static SceneInstanceOwner>, Option<&'static Transform>), With<TerrainVolumeAuthorPreviewRoot>>,
    instances: Query<'w, 's, &'static SubsceneInstance>,
    active: Query<'w, 's, (), With<SubsceneActive>>,
}
impl TerrainTopologyFrame<'_, '_> {
    /// 作者预览可以跨代借用几何。只有持有实体的上下文能改变可见性、安装碰撞或销毁它。
    fn owns(&self, root: Entity) -> bool {
        self.authors.get(root).map_or(true, |(owner, _)| owner.map(|o| o.0) == self.frame.instance())
    }

    /// 作者根直接挂在地形下。候选可能换了整图姿态，不能以新实例的逆矩阵反解旧实例的世界坐标。
    fn volume_matrix(&self) -> impl Fn(Entity, &GlobalTransform) -> Mat4 + Copy + '_ {
        let inverse = self.inverse();
        move |root, global| match self.authors.get(root) {
            Ok((_, Some(local))) => local.to_matrix(),
            _ => inverse * global.to_matrix(),
        }
    }

    fn inverse(&self) -> Mat4 {
        self.frame.instance().and_then(|entity| self.globals.get(entity).ok()).map_or(
            self.frame.frame().world_to_source, |global| global.to_matrix().inverse())
    }
}

mod query;
mod resources;
mod volume;
mod volume_surface;
pub use query::TerrainMeshQuery;
pub(crate) use resources::TerrainTopologyRuntime;
pub(crate) use resources::VolumeSurfaceState;
pub use resources::{
    StaticTerrainRaytracingSources, TerrainTopologySystems, TerrainVolumePreviewRequest,
    TerrainVolumePreviewTarget,
};
pub(crate) use volume_surface::sync_volume_surface;

/// 已交给下一批的作者根，旧实例退役时不能再动它的物理代理。
fn owned_window(world: &World, instance: Entity) -> Option<(Entity, bool)> {
    let table = world.get_resource::<InstanceResourceTable<TerrainTopologyRuntime>>()?;
    let volume = &table.values.get(&instance)?.volume;
    let root = volume.active_root?;
    (world.get::<SceneInstanceOwner>(root)?.0 == instance).then_some((root, volume.active_removal))
}

/// 复用批次已有的上下文循环，每个实例只触碰自己的单个体积窗口。
pub(super) fn sync_volume_collision(world: &mut World, instance: Entity, active: bool) {
    let Some((root, removal)) = owned_window(world, instance) else { return; };
    if active && !removal {
        let Some(batch) = world.get::<SubsceneInstance>(instance).map(|node| node.batch) else { return; };
        install_volume(&mut world.commands(), root, instance, batch);
    } else {
        if active { world.commands().entity(root).try_insert(Visibility::Hidden); }
        crate::shared::placement_data::suspend_terrain_collider(&mut world.commands(), root);
    }
}

fn install_volume(commands: &mut Commands, root: Entity, instance: Entity, batch: Entity) {
    use feathrise_scene_model::collision::TerrainColliderProxy;
    commands.entity(root).try_insert((Visibility::Inherited, crate::shared::placement_data::InstallTerrainPatchCollider));
    // 安装器按世界姿态烘焙，代理应挂恒等批次刚体。挂在已变换的地形下会重复位移；
    // 仅转挂可见根则会让旧批次清理掉仍在承托的代理。
    commands.queue(move |world: &mut World| {
        if world.get::<SceneInstanceOwner>(root) == Some(&SceneInstanceOwner(instance))
            && let Some(proxy) = world.get::<TerrainColliderProxy>(root).map(|proxy| proxy.0)
            && let Ok(mut proxy) = world.get_entity_mut(proxy)
        {
            proxy.insert((ChildOf(batch), SceneInstanceOwner(instance)));
            sync_volume_pose(world, instance);
        }
    });
}

/// 批次刚体不随单个地形移动。只在姿态变化和窗口安装时更新这一份已烘焙的形状。
pub(super) fn sync_volume_pose(world: &mut World, instance: Entity) {
    use avian3d::collision::collider::collider_transform::ColliderTransform;
    use avian3d::prelude::{Position, Rotation};
    use feathrise_scene_core::residency::SceneSourceFrame;
    use feathrise_scene_model::collision::TerrainColliderProxy;

    let Some((root, false)) = owned_window(world, instance) else { return; };
    let (Some(frame), Some(local)) = (world.get::<SceneSourceFrame>(instance), world.get::<Transform>(root))
        else { return; };
    let matrix = frame.source_to_world * local.to_matrix();
    let Some(mut cached) = world.get_mut::<TerrainColliderProxy>(root) else { return; };
    if cached.1 == matrix { return; }
    let (_, rotation, translation) = matrix.to_scale_rotation_translation();
    let pose = Transform::from_translation(translation).with_rotation(rotation);
    cached.1 = matrix;
    let proxy = cached.0;
    // 代理直接挂在恒等批次刚体下。首个物理步会用相对位姿回写世界位置，
    // 换父后不能依赖祖先标记已传播；与渲染共用这次去除烘焙缩放的姿态。
    world.entity_mut(proxy).insert((pose, GlobalTransform::from(pose), ColliderTransform::from(pose),
        Position(translation), Rotation(rotation)));
}

/// 离场必须立即归还体积预览、查询及光追来源；不能等待下一次进入动态场景才轮询清理。
pub(crate) fn clear_terrain_topology(
    mut commands: Commands,
    frames: TerrainTopologyFrame,
    mut topology: feathrise_scene_core::residency::InstanceResMut<TerrainTopologyRuntime>,
    mut ray_sources: feathrise_scene_core::residency::InstanceResMut<StaticTerrainRaytracingSources>,
    mut garbage: Option<ResMut<crate::shared::placement_data::TerrainCollisionGarbage>>,
    mut preview: Option<crate::scenes::dynamic_scene::author_sources::TerrainAuthorResMut<TerrainVolumePreviewRequest>>,
    mut volume_surface: Option<feathrise_scene_core::residency::InstanceResMut<VolumeSurfaceState>>,
) {
    if let Some(state) = volume_surface.as_deref_mut() {
        *state = VolumeSurfaceState::default(); // 离场归还本图材质强句柄，不能带入下一场景。
    }
    volume::reset_preview(&mut commands, &mut topology, garbage.as_deref_mut(), &frames);
    if let Some(garbage) = garbage.as_deref_mut() {
        for surface in topology.surfaces.iter() {
            garbage.retain_shape(&surface.shape);
        }
    }
    topology.scene_id = None;
    topology.root = None;
    topology.desired = Arc::default();
    topology.applied = Arc::default();
    topology.surfaces = Arc::default();
    topology.active_roots.clear();
    topology.retire_candidate(garbage.as_deref_mut());
    topology.applied_candidate = None;
    topology.revision = topology.revision.wrapping_add(1);
    ray_sources.batches.clear();
    ray_sources.revision = ray_sources.revision.wrapping_add(1);
    if let Some(preview) = preview.as_deref_mut() {
        preview.target = None;
        preview.adopted = None;
        preview.adopted_removal = false;
    }
}

pub(crate) fn collect_terrain_topology(
    mut commands: Commands,
    active: feathrise_scene_core::residency::InstanceRes<ActiveDynamicScene>,
    map: feathrise_scene_core::residency::InstanceRes<DynamicSceneRuntimeState>,
    placements: Option<feathrise_scene_core::residency::InstanceRes<ScenePlacementRuntimeState>>,
    mut topology: feathrise_scene_core::residency::InstanceResMut<TerrainTopologyRuntime>,
    status: Option<feathrise_scene_core::residency::InstanceRes<crate::ScenePlacementRuntimeStatus>>,
    mut ray_sources: feathrise_scene_core::residency::InstanceResMut<StaticTerrainRaytracingSources>,
    catalog: Option<crate::scenes::dynamic_scene::sources::SceneRuntimeCatalog>,
    buildings: Option<Res<feathrise_scene_content::BuildingPresetRegistry>>,
    colliders: Query<(
        &TerrainPatchColliderReady,
        &crate::TerrainPatchCollisionRequest,
        &GlobalTransform,
        &crate::ScenePlacementInstance,
    )>,
    containers: Query<&Visibility>,
    mut garbage: Option<ResMut<crate::shared::placement_data::TerrainCollisionGarbage>>,
    preview: Option<crate::scenes::dynamic_scene::author_sources::TerrainAuthorRes<TerrainVolumePreviewRequest>>,
    frames: TerrainTopologyFrame,
) {
    if preview.as_ref().is_some_and(|preview| preview.is_container()) { return; } // 空容器不能重置由兼容主对象拥有的共享作者预览。
    let scope = active.scene_id.as_ref().zip(map.root).filter(|(id, _)| {
        map.active_scene_id.as_ref() == Some(*id) && map.sparse_height_path.is_some()
    });
    let Some((id, root)) = scope else {
        volume::reset_preview(&mut commands, &mut topology, garbage.as_deref_mut(), &frames);
        if topology.scene_id.is_some()
            && let Some(garbage) = garbage.as_deref_mut()
        {
            for surface in topology.surfaces.iter() {
                garbage.retain_shape(&surface.shape);
            }
        }
        if topology.scene_id.take().is_some() {
            topology.root = None;
            topology.desired = Arc::default();
            topology.applied = Arc::default();
            topology.surfaces = Arc::default();
            topology.active_roots.clear();
            topology.retire_candidate(garbage.as_deref_mut());
            topology.applied_candidate = None;
            topology.revision = topology.revision.wrapping_add(1);
            ray_sources.batches.clear();
            ray_sources.revision = ray_sources.revision.wrapping_add(1);
        }
        return;
    };
    if topology.scene_id.as_ref() != Some(id) || topology.root != Some(root) {
        volume::reset_preview(&mut commands, &mut topology, garbage.as_deref_mut(), &frames);
        if let Some(garbage) = garbage.as_deref_mut() {
            for surface in topology.surfaces.iter() {
                garbage.retain_shape(&surface.shape);
            }
        }
        topology.scene_id = Some(id.clone());
        topology.root = Some(root);
        topology.desired = Arc::default();
        topology.applied = Arc::default();
        topology.surfaces = Arc::default();
        topology.active_roots.clear();
        topology.retire_candidate(garbage.as_deref_mut());
        topology.applied_candidate = None;
        topology.revision = topology.revision.wrapping_add(1);
        ray_sources.batches.clear();
        ray_sources.revision = ray_sources.revision.wrapping_add(1);
    }
    let desired = placements.as_deref().and_then(|state| {
        let pending = state.pending.as_ref()?;
        let staging = state.staging.as_ref()?;
        (
            pending.scene_id == *id
                && state.active_scene_id.as_ref() == Some(id)
                && !state.dirty
                && pending.generation == state.generation
                && pending.revision == state.revision
                && catalog.as_deref().is_none_or(|catalog| catalog.revision == state.catalog_revision)
                && buildings.as_deref().is_none_or(|buildings| buildings.revision == pending.building_preset_revision)
                && state.scene_load.as_ref().is_some_and(|tracker| {
                    tracker.generation == pending.generation
                        && tracker.revision == pending.revision
                        && tracker.ready_scene_ids.len() == tracker.scene_ids.len()
                        && tracker.scene_checks.is_empty()
                })
                // 本帧新JSON、目录换代及尚未复查的资产必须先撤销开洞权。
                && status
                    .as_deref()
                    .is_none_or(|status| status.phase != crate::ScenePlacementRuntimePhase::Failed)
                && staging.generation == state.generation
                && staging.revision == state.revision
                && staging.next_plan == staging.total_instances
                && staging.ready_roots.len() == staging.total_instances
                && staging.verification_cursor == staging.total_instances
                && staging.verification_epoch == staging.eligibility_epoch
                && staging.blocked_scene_assets.is_empty()
                && state.world_asset_events_caught_up
                && state.collision_mesh_events_caught_up
                && containers.get(staging.root).is_ok()
            // 在撤掉高度承托前证明新可见容器确实仍存在。
        )
        .then_some((pending, staging))
    });
    topology.streamed_formal_ready = false;
    let desired = if let Some((pending, staging)) = desired {
        let key = (
            [pending.generation, pending.revision],
            staging.eligibility_epoch,
        );
        if topology
            .candidate
            .as_ref()
            .is_none_or(|candidate| (candidate.0, candidate.1) != key)
        {
            let mut surfaces = Vec::with_capacity(staging.terrain_roots.len());
            let mut batches = Vec::with_capacity(staging.terrain_roots.len());
            for root in &staging.terrain_roots {
                let Ok((shape, request, transform, _)) = colliders.get(*root) else {
                    topology.desired = topology.applied.clone();
                    topology.retire_candidate(garbage.as_deref_mut());
                    return;
                };
                let matrix = frames.inverse() * transform.to_matrix();
                if !shape.matches(request)
                    || shape.scale != transform.scale()
                    || !matrix.is_finite()
                    || !matrix.inverse().is_finite()
                {
                    topology.desired = topology.applied.clone();
                    topology.retire_candidate(garbage.as_deref_mut());
                    return;
                }
                surfaces.push(
                    TerrainMeshQuery::new(shape.collider.clone(), matrix)
                        .expect("上方已验证有限可逆矩阵"),
                );
                batches.push(shape.meshes.clone());
            }
            topology.retire_candidate(garbage.as_deref_mut());
            topology.candidate = Some((
                key.0,
                key.1,
                Arc::from(surfaces),
                batches,
                staging.terrain_roots.clone(),
            ));
        }
        let streaming = preview
            .as_deref()
            .and_then(|p| p.target.as_ref())
            .is_some_and(|t| {
                t.scene_id == *id
                    && t.record
                        .terrain_patch
                        .as_ref()
                        .is_some_and(|p| p.streamed_volume)
            });
        if streaming {
            if topology.volume.formal_key != Some(key) {
                if let Some(base) = topology.volume.base.take()
                    && let Some(garbage) = garbage.as_deref_mut()
                {
                    for surface in base.surfaces.iter() {
                        garbage.retain_shape(&surface.shape);
                    }
                }
                let formal = topology.candidate.as_ref().unwrap();
                topology.volume.base = Some(resources::VolumeFormalBase {
                    holes: pending.terrain_holes.clone(),
                    surfaces: formal.2.clone(),
                    roots: formal.4.clone(),
                });
                topology.volume.formal_key = Some(key);
                topology.volume.force_refresh = true;
            }
            let holes = volume::collect_preview(
                &mut topology,
                preview.as_deref(),
                &ray_sources,
                &colliders,
                garbage.as_deref_mut(),
                frames.volume_matrix(),
            )
            .unwrap_or_else(|| topology.applied.clone());
            topology.streamed_formal_ready = !topology.volume.force_refresh
                && topology
                    .volume
                    .pending
                    .as_ref()
                    .is_some_and(|p| p.holes == holes);
            holes
        } else {
            pending.terrain_holes.clone()
        }
    } else if let Some(holes) = volume::collect_preview(
        &mut topology,
        preview.as_deref(),
        &ray_sources,
        &colliders,
        garbage.as_deref_mut(),
        frames.volume_matrix(),
    ) {
        topology.retire_candidate(garbage.as_deref_mut());
        holes
    } else {
        topology.retire_candidate(garbage.as_deref_mut());
        refresh_active_terrain(
            &mut commands,
            &mut topology,
            &mut ray_sources,
            &colliders,
            garbage.as_deref_mut(),
            frames.inverse(),
        );
        topology.applied.clone()
    }; // 取消/热更撤销候选时保持旧完整洞口。
    if topology.desired != desired {
        topology.desired = desired;
    }
}

/// 正式GLB热更只在全部已采用根取得当前碰撞后共同换入查询和光追源。
fn refresh_active_terrain(
    commands: &mut Commands,
    topology: &mut TerrainTopologyRuntime,
    ray_sources: &mut StaticTerrainRaytracingSources,
    colliders: &Query<(
        &TerrainPatchColliderReady,
        &crate::TerrainPatchCollisionRequest,
        &GlobalTransform,
        &crate::ScenePlacementInstance,
    )>,
    garbage: Option<&mut crate::shared::placement_data::TerrainCollisionGarbage>,
    source_inverse: Mat4,
) {
    if topology.active_roots.is_empty() {
        return;
    }
    let mut changed = topology.surfaces.len() != topology.active_roots.len()
        || ray_sources.batches.len() != topology.active_roots.len();
    for (index, root) in topology.active_roots.iter().enumerate() {
        let Ok((ready, request, transform, instance)) = colliders.get(*root) else {
            return;
        };
        let matrix = source_inverse * transform.to_matrix();
        if !instance.is_active()
            || instance.scene_id() != topology.scene_id.as_ref().expect("活动集合属于当前场景")
            || !instance.is_terrain_patch()
            || !ready.matches(request)
            || ready.scale != transform.scale()
            || !matrix.is_finite()
            || !matrix.inverse().is_finite()
        {
            return;
        } // 同句柄换代期间沿用上一完整查询，不能把新可视源与旧碰撞拼接。
        changed |= topology
            .surfaces
            .get(index)
            .is_none_or(|old| !old.matches(&ready.collider, matrix))
            || ray_sources
                .batches
                .get(index)
                .is_none_or(|old| !Arc::ptr_eq(old, &ready.meshes));
    }
    if !changed {
        return;
    } // 稳定帧只核对32项固定元数据，不分配查询或触发TLAS换代。
    let mut surfaces = Vec::with_capacity(topology.active_roots.len());
    let mut batches = Vec::with_capacity(topology.active_roots.len());
    for root in &topology.active_roots {
        let (ready, _, transform, _) = colliders.get(*root).expect("本系统已完整复验活动根");
        commands
            .entity(*root)
            .insert(crate::shared::placement_data::InstallTerrainPatchCollider); // 同批拾取与光追发布后、下一次物理步前统一替换。
        surfaces.push(
            TerrainMeshQuery::new(ready.collider.clone(), source_inverse * transform.to_matrix())
                .expect("已复验可逆变换"),
        );
        batches.push(ready.meshes.clone());
    }
    if let Some(garbage) = garbage {
        for old in topology.surfaces.iter() {
            garbage.retain_shape(&old.shape);
        }
    }
    topology.surfaces = surfaces.into();
    topology.revision = topology.revision.wrapping_add(1);
    ray_sources.batches = batches;
    ray_sources.revision = ray_sources.revision.wrapping_add(1);
}

pub(crate) fn publish_terrain_topology(
    colliders: Query<(
        &TerrainPatchColliderReady,
        &crate::TerrainPatchCollisionRequest,
        &GlobalTransform,
        &crate::ScenePlacementInstance,
    )>,
    mut commands: Commands,
    mut topology: feathrise_scene_core::residency::InstanceResMut<TerrainTopologyRuntime>,
    mut placements: Option<feathrise_scene_core::residency::InstanceResMut<ScenePlacementRuntimeState>>,
    mut ray_sources: feathrise_scene_core::residency::InstanceResMut<StaticTerrainRaytracingSources>,
    mut garbage: Option<ResMut<crate::shared::placement_data::TerrainCollisionGarbage>>,
    mut preview: Option<crate::scenes::dynamic_scene::author_sources::TerrainAuthorResMut<TerrainVolumePreviewRequest>>,
    frames: TerrainTopologyFrame,
) {
    if topology.desired == topology.applied
        && let Some(candidate) = topology.candidate.as_ref()
        && topology.applied_candidate != Some((candidate.0, candidate.1))
        && (preview
            .as_deref()
            .and_then(|p| p.target.as_ref())
            .is_none_or(|t| {
                !t.record
                    .terrain_patch
                    .as_ref()
                    .is_some_and(|p| p.streamed_volume)
            })
            || topology.streamed_formal_ready)
    {
        let (key, epoch, surfaces, batches, roots) = (
            candidate.0,
            candidate.1,
            candidate.2.clone(),
            candidate.3.clone(),
            candidate.4.clone(),
        );
        if let Some(garbage) = garbage.as_deref_mut() {
            for surface in topology.surfaces.iter() {
                garbage.retain_shape(&surface.shape);
            }
        }
        let streaming = preview
            .as_deref()
            .and_then(|p| p.target.as_ref())
            .is_some_and(|t| {
                t.record
                    .terrain_patch
                    .as_ref()
                    .is_some_and(|p| p.streamed_volume)
            });
        if !streaming {
            topology.surfaces = surfaces;
            topology.active_roots = roots;
        }
        topology.applied_candidate = Some((key, epoch));
        topology.revision = topology.revision.wrapping_add(1);
        if !streaming {
            volume::finish_formal_publish(&mut commands, &mut topology, garbage.as_deref_mut(), &frames);
        }
        if !streaming
            && (ray_sources.batches.len() != batches.len()
                || ray_sources
                    .batches
                    .iter()
                    .zip(&batches)
                    .any(|(a, b)| !Arc::ptr_eq(a, b)))
        {
            ray_sources.batches = batches;
            ray_sources.revision = ray_sources.revision.wrapping_add(1);
        } // 普通摆放保存且没有三维地形时，不重建高度TLAS。
    }
    volume::publish_preview(
        &mut commands,
        &mut topology,
        &mut ray_sources,
        garbage.as_deref_mut(),
        &colliders,
        &frames,
    );
    if let Some(preview) = preview.as_deref_mut() {
        preview.adopted = topology.volume.active_root;
        preview.adopted_removal = topology.volume.active_removal;
    }
    if let Some(state) = placements.as_deref_mut() {
        state.terrain_holes_applied = if state.active_scene_id == topology.scene_id {
            // 正式placement门只核对正式洞口；驻留覆盖已在同一次拓扑发布中单独获得完整证明。
            if preview
                .as_deref()
                .and_then(|p| p.target.as_ref())
                .is_some_and(|t| {
                    t.record
                        .terrain_patch
                        .as_ref()
                        .is_some_and(|p| p.streamed_volume)
                })
            {
                state
                    .pending
                    .as_ref()
                    .filter(|p| {
                        Some([p.generation, p.revision]) == topology.applied_candidate.map(|c| c.0)
                    })
                    .map(|p| p.terrain_holes.clone())
                    .unwrap_or_else(|| state.terrain_holes_applied.clone())
            } else {
                topology.applied.clone()
            }
        } else {
            Arc::default()
        };
        state.terrain_mesh_generation = topology.applied_candidate.map(|candidate| candidate.0);
    }
}

/// 页候选和正式材质重包后同步固定洞口，避免新页把洞口清回封闭高度面。
pub(crate) fn sync_topology_materials(
    topology: feathrise_scene_core::residency::InstanceRes<TerrainTopologyRuntime>,
    mut pages: feathrise_scene_core::residency::InstanceResMut<super::clipmap::SparseHeightPageRuntime>,
    mut white: ResMut<Assets<super::clipmap::ClipmapHeightMaterial>>,
    mut surfaces: ResMut<Assets<super::clipmap::SparseClipmapSurfaceMaterial>>,
) {
    pages.synchronize_holes(
        super::clipmap::material::ClipmapHoleUniform::from_holes(&topology.applied),
        topology.revision,
        &mut white,
        &mut surfaces,
    );
}

#[cfg(test)]
#[path = "terrain_topology_tests.rs"]
mod tests;
#[cfg(test)]
#[path = "terrain_topology/volume_tests.rs"]
mod volume_tests;
