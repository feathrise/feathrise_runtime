//! 后台窗口只在身份复核后提交给统一的地形网格和碰撞采用流程。
use super::*;

#[allow(clippy::too_many_arguments)]
pub(super) fn receive(
    commands: &mut Commands,
    state: &mut Runtime,
    status: &mut TerrainVolumeStreamStatus,
    request: &mut TerrainVolumePreviewRequest,
    graphics: &mut Graphics,
    scene_status: &mut super::super::super::resources::DynamicSceneRuntimeStatus,
    gpu_storage_limit: Option<u64>,
    released: bool,
    now: f64,
    identity: Identity,
    result: Result<Built, String>,
) {
    match result {
        Ok(Built {
            record,
            meshes,
            fields,
        }) if !meshes.is_empty() => {
            let fields = super::super::display::VolumeSurfaceFields::from(fields);
            if let Err(error) = fields.validate_storage_limit(gpu_storage_limit) {
                state.failed = Some(identity);
                status.detail = error;
                if !released {
                    scene_status.phase =
                        super::super::super::resources::DynamicSceneRuntimePhase::Failed;
                    scene_status.detail = status.detail.clone();
                }
                state.release =
                    Some(AsyncComputeTaskPool::get().spawn(async move { drop((meshes, fields)) }));
                return;
            }
            let (Some(_), Some(materials)) = (
                graphics.meshes.as_deref(),
                graphics.materials.as_deref_mut(),
            ) else {
                state.failed = Some(identity);
                status.detail = "当前宿主未安装三维Mesh/材质存储".into();
                if !released {
                    scene_status.phase =
                        super::super::super::resources::DynamicSceneRuntimePhase::Failed;
                    scene_status.detail = status.detail.clone();
                }
                state.release = Some(AsyncComputeTaskPool::get().spawn(async move {
                    drop((meshes, fields));
                }));
                return;
            };
            let material = state
                .material
                .get_or_insert_with(|| {
                    materials.add(StandardMaterial {
                        base_color: Color::WHITE,
                        perceptual_roughness: 1.,
                        ..default()
                    })
                })
                .clone();
            let hole = record
                .terrain_cutout(Rect::from_corners(Vec2::splat(-1.0e8), Vec2::splat(1.0e8)))
                .expect("后台驻留范围合法")
                .expect("非空网格有驻留列");
            let entity = commands
                .spawn((
                    StreamedVolumeResident {
                        center: identity.center,
                        physics_center: identity.physics_center,
                        lod_signature: super::super::volume_lod_signature(&identity.lods),
                    },
                    fields,
                    Name::new("体积地形驻留窗口"),
                    DespawnOnExit(feathrise_scene_core::state::ScenePhase::Active),
                    ScenePlacementInstance::new(&identity.scene_id, &record),
                    Transform::from_translation(Vec3::from_array(record.translation)),
                    // 显示与独立物理根都等联合采用；离场连未授信候选也一并回收。
                    Visibility::Hidden,
                    DeferredTerrainPreviewCollider,
                    crate::TerrainMeshUpload::new(meshes, material),
                ))
                .insert(terrain_placement_collision(&record).unwrap())
                .id();
            let scene_id = identity.scene_id.clone();
            state.pending = Some(Pending {
                identity,
                removal: false,
                root: entity,
                previous: request.target.take(),
                started: now,
            });
            request.target = Some(TerrainVolumePreviewTarget {
                scene_id,
                entity,
                record,
                world_cutout: hole,
                removal: false,
            });
            status.detail = "体积窗口已加载，等待网格与高度碰撞共同采用".into();
        }
        Ok(empty) => {
            state.release = Some(AsyncComputeTaskPool::get().spawn(async move {
                drop(empty);
            }));
            if let Some(target) = request.target.as_mut().filter(|t| {
                t.scene_id == identity.scene_id
                    && t.record
                        .terrain_patch
                        .as_ref()
                        .is_some_and(|p| p.streamed_volume)
            }) {
                let previous = target.clone();
                target.removal = true;
                state.pending = Some(Pending {
                    identity,
                    removal: true,
                    root: target.entity,
                    previous: Some(previous),
                    started: now,
                });
            } else {
                state.active = Some(identity);
                status.ready = true;
            }
        }
        Err(error) => {
            state.failed = Some(identity);
            status.detail = error.clone();
            error!("{error}");
            if !released {
                scene_status.phase =
                    super::super::super::resources::DynamicSceneRuntimePhase::Failed;
                scene_status.detail = error;
            }
        }
    }
}
