//! 植被后台只读已采用的权威地表。世界保留私有页快照和身份，分块散布不依赖场景调度。
use super::resources::{DynamicMeshChunkBuild, DynamicMeshChunkGroundWait, DynamicMeshChunkOutcome};
use crate::{ClipmapGroundHit, ClipmapGroundSnapshot};
use bevy::prelude::Vec2;
use feathrise_scene_content::SceneVegetationInstanceTransform;
use feathrise_scene_model::vegetation::{
    DynamicMeshChunkJob, DynamicVegetationGroundSource, MeshChunkBuilder,
};

/// 在同一任务内一次投影整块。洞口跳过空根，缺页则放弃整批，不能按当前粗 LOD 补高。
fn project_roots(
    ground: &ClipmapGroundSnapshot,
    transforms: &mut Vec<SceneVegetationInstanceTransform>,
) -> Result<bool, String> {
    let mut kept = 0;
    for index in 0..transforms.len() {
        let transform = &mut transforms[index];
        let point = Vec2::new(transform.translation[0], transform.translation[2]);
        match ground.sample_authoritative_surface(point) {
            ClipmapGroundHit::Hit(hit) => transform.translation[1] = hit.y,
            ClipmapGroundHit::Miss => continue,
            ClipmapGroundHit::WaitingForHeight => return Ok(false),
            ClipmapGroundHit::Failed => return Err("Clipmap Mesh植被取得了非法地表查询结果".into()),
        }
        if kept != index {
            transforms.swap(kept, index); // 在原分配内按作者顺序压紧，其他实例的身份和姿态不变。
        }
        kept += 1;
    }
    transforms.truncate(kept);
    Ok(true)
}

pub(super) fn run_mesh_chunk(
    build: MeshChunkBuilder,
    job: DynamicMeshChunkJob,
    clearance_revision: u64,
    snapshot: Option<ClipmapGroundSnapshot>,
) -> Result<DynamicMeshChunkOutcome, String> {
    if matches!(job.source.ground, DynamicVegetationGroundSource::Clipmap) != snapshot.is_some() {
        return Err("Mesh植被块高度来源与修订不符".into());
    }
    let generation = job.source.generation;
    let revision = job.source.revision;
    let key = job.key;
    // 回调只在当前工作线程借用快照，不为每株做动态分派，也不另建后台任务。
    let Some(result) = build(&job, &|roots| {
        project_roots(snapshot.as_ref().ok_or("Mesh植被块缺少分页高度")?, roots)
    })?
    else {
        let ground = snapshot.as_ref().ok_or("非分页植被块不能等待高度页")?;
        return Ok(DynamicMeshChunkOutcome::WaitingForGround(
            DynamicMeshChunkGroundWait {
                generation,
                revision,
                clearance_revision,
                key,
                ground_revision: ground.content_revision(),
                query_revision: ground.query_revision(),
            },
        ));
    };
    Ok(DynamicMeshChunkOutcome::Ready(DynamicMeshChunkBuild {
        generation,
        revision,
        clearance_revision,
        key,
        ground_revision: snapshot.as_ref().map(ClipmapGroundSnapshot::content_revision),
        transforms: result.transforms,
        source_root_bounds: result.source_root_bounds,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use feathrise_scene_content::{SceneVegetationKind, SceneVegetationLayer};
    use feathrise_scene_model::vegetation::{
        DynamicMeshChunkKey, DynamicVegetationBuildJob, VegetationLayerInput,
    };
    use feathrise_scene_vegetation::VEGETATION_JOBS;
    use std::sync::Arc;

    fn mesh_layer() -> SceneVegetationLayer {
        SceneVegetationLayer {
            id: "tree".to_owned(),
            label: "树木".to_owned(),
            kind: SceneVegetationKind::Mesh,
            runtime_profile: Some("hn01_tree".to_owned()),
            runtime_layer_id: Some(7),
            prototype_id: Some(9),
            asset_path: "tree.glb".to_owned(),
            density_source_path: "tree.r8".to_owned(),
            density_texture_path: "tree.ktx2".to_owned(),
            resolution: [2, 2],
            spacing_meters: 1.0,
            scale_range: [0.8, 1.2],
            max_instances: 1,
            seed: 42,
        }
    }

    fn chunk_job(clipmap: bool) -> DynamicMeshChunkJob {
        let source = (VEGETATION_JOBS.freeze)(DynamicVegetationBuildJob {
            generation: 3,
            revision: 5,
            layers: vec![VegetationLayerInput::Mesh(
                mesh_layer(),
                Some(Arc::from([255; 4])),
            )],
            ground: if clipmap {
                DynamicVegetationGroundSource::Clipmap
            } else {
                DynamicVegetationGroundSource::Heightfield {
                    heights: Arc::from([0_u16; 4]),
                    resolution: [2; 2],
                    base_height: 0.,
                    height_scale: 1.,
                }
            },
            world_min: [0., 0.],
            world_max: [96., 64.],
        })
        .unwrap();
        DynamicMeshChunkJob {
            source: Arc::new(source),
            key: DynamicMeshChunkKey {
                layer_index: 0,
                x: 0,
                z: 0,
            },
            clearances: Arc::default(),
            region_min: [44., 28.],
            region_max: [48., 32.],
        }
    }

    fn generate(snapshot: Option<ClipmapGroundSnapshot>) -> Result<DynamicMeshChunkOutcome, String> {
        run_mesh_chunk(VEGETATION_JOBS.chunk, chunk_job(snapshot.is_some()), 7, snapshot)
    }

    #[test]
    fn mismatched_ground_backend_cannot_publish_a_chunk() {
        let ground = crate::scenes::dynamic_scene::clipmap::test_ground_snapshot();
        assert!(run_mesh_chunk(VEGETATION_JOBS.chunk, chunk_job(false), 7, Some(ground)).is_err());
        assert!(run_mesh_chunk(VEGETATION_JOBS.chunk, chunk_job(true), 7, None).is_err());
    }

    #[test]
    fn clipmap_mesh_keeps_glb_scatter_identity_and_only_replaces_height() {
        let glb = generate(None).expect("平坦GLB块应生成");
        let DynamicMeshChunkOutcome::Ready(glb) = glb else {
            panic!("GLB没有分页等待状态");
        };
        let snapshot = crate::scenes::dynamic_scene::clipmap::test_ground_snapshot();
        let content_revision = snapshot.content_revision();
        let clipmap = generate(Some(snapshot)).expect("Clipmap局部页应生成");
        let DynamicMeshChunkOutcome::Ready(clipmap) = clipmap else {
            panic!("测试范围应完全位于已知地表");
        };
        assert_eq!(clipmap.ground_revision, Some(content_revision));
        assert_eq!(clipmap.transforms.len(), glb.transforms.len());
        assert!(!clipmap.transforms.is_empty());
        assert_ne!(
            clipmap.source_root_bounds, glb.source_root_bounds,
            "单块后台范围必须采用真实作者高度，不能沿用候选载体的零高度平面"
        );
        for (left, right) in clipmap.transforms.iter().zip(&glb.transforms) {
            assert_eq!(left.instance_id, right.instance_id);
            assert_eq!(left.translation[0], right.translation[0]);
            assert_eq!(left.translation[2], right.translation[2]);
            assert_eq!(left.yaw_radians, right.yaw_radians);
            assert_eq!(left.scale, right.scale);
            assert!(left.translation[1].is_finite());
            assert_ne!(left.translation[1], right.translation[1]);
        }
    }

    #[test]
    fn clipmap_mesh_cutout_skips_only_unsupported_roots() {
        let build = |snapshot: ClipmapGroundSnapshot| {
            let mut job = chunk_job(true);
            job.region_min = [0.0, 0.0];
            job.region_max = [8.0, 4.0];
            let DynamicMeshChunkOutcome::Ready(chunk) =
                run_mesh_chunk(VEGETATION_JOBS.chunk, job, 7, Some(snapshot)).unwrap()
            else {
                panic!("真实洞口不能触发整块等待高度页");
            };
            chunk
        };
        let uncut = build(crate::scenes::dynamic_scene::clipmap::test_ground_snapshot());
        let ground = ClipmapGroundSnapshot::stacked_for_test();
        let hole = ground.volume_footprints()[0];
        let cut = build(ground);
        assert!(!cut.transforms.is_empty() && cut.transforms.len() < uncut.transforms.len());
        let expected = uncut
            .transforms
            .iter()
            .filter(|instance| !hole.contains(Vec2::new(instance.translation[0], instance.translation[2])));
        assert!(
            cut.transforms
                .iter()
                .map(|t| (t.instance_id, t.translation))
                .eq(expected.map(|t| (t.instance_id, t.translation)))
        );
    }

    #[test]
    fn clipmap_mesh_height_does_not_change_with_view_revision() {
        let first_snapshot = crate::scenes::dynamic_scene::clipmap::test_ground_snapshot();
        let content_revision = first_snapshot.content_revision();
        let first_query = first_snapshot.query_revision();
        let mut moved_snapshot = first_snapshot.clone();
        moved_snapshot.revision[2] += 1; // 模拟相机移动触发环带吸附和显示LOD查询换代。
        let moved_query = moved_snapshot.query_revision();
        assert_ne!(first_query, moved_query);

        let first = generate(Some(first_snapshot)).unwrap();
        let moved = generate(Some(moved_snapshot)).unwrap();
        let (DynamicMeshChunkOutcome::Ready(first), DynamicMeshChunkOutcome::Ready(moved)) = (first, moved)
        else {
            panic!("完整基础作者页不应随显示视图进入等待");
        };
        assert_eq!(first.ground_revision, Some(content_revision));
        assert_eq!(moved.ground_revision, first.ground_revision);
        assert_eq!(first.transforms.len(), moved.transforms.len());
        assert!(
            first
                .transforms
                .iter()
                .zip(&moved.transforms)
                .all(|(left, right)| left.translation == right.translation)
        ); // XZ和权威Mip 0 Y均与相机无关。
    }

    #[test]
    fn clipmap_mesh_waits_for_height_without_publishing_a_partial_chunk() {
        let mut snapshot = crate::scenes::dynamic_scene::clipmap::test_ground_snapshot();
        snapshot.ready = false; // 非空地形尚未完成采用时不能回退零平面。
        let content_revision = snapshot.content_revision();
        let query_revision = snapshot.query_revision();
        let outcome = generate(Some(snapshot)).expect("等待高度不是坏作者数据");
        let DynamicMeshChunkOutcome::WaitingForGround(wait) = outcome else {
            panic!("未就绪高度不得发布可见块");
        };
        assert_eq!(
            (wait.generation, wait.revision, wait.clearance_revision),
            (3, 5, 7)
        );
        assert_eq!(wait.ground_revision, content_revision);
        assert_eq!(wait.query_revision, query_revision);
    }

    #[test]
    fn mesh_residency_retries_a_cold_page_then_replaces_building_clearance() {
        use super::super::{
            DynamicVegetationState, DynamicVegetationStatus, drive_dynamic_mesh_residency,
        };
        use crate::{BuildingVegetationClearanceState, scenes::dynamic_scene::clipmap};
        use bevy::prelude::*;
        use feathrise_environment::vegetation::{
            VegetationMeshPrototype, VegetationMeshPrototypeRegistry, VegetationPrototypeId,
        };
        use feathrise_scene_content::{
            BuildingWorldQuad, ResolvedVegetationPresetCatalog, VegetationPresetRegistry,
        };
        use std::time::{Duration, Instant};

        let (cold, publish_page) = clipmap::test_ground_snapshot().with_cold_test_authority();
        let scene = cold.scene_id.clone();
        let waiting = cold.query_revision();
        let content = cold.content_revision();
        // 仅保留夹具内的一小块。实际驻留系统负责计算范围、提交页请求、派工和换根。
        let DynamicMeshChunkJob { mut source, key, region_min, region_max, .. } = chunk_job(true);
        let area = Arc::get_mut(&mut source).unwrap();
        area.world_min = region_min;
        area.world_max = region_max;
        // 无头验证到批次与实体，LOD 零件的 GPU 渲染由独立运行夹具核验。
        let mut prototypes = VegetationMeshPrototypeRegistry::default();
        prototypes.register(VegetationMeshPrototype { id: VegetationPrototypeId(9), lods: vec![] });
        let catalog = serde_json::from_str(crate::test_fixtures::VEGETATION_CATALOG_JSON).unwrap();
        let mut app = App::new();
        let root = app.world_mut().spawn_empty().id();
        feathrise_scene_vegetation::install(&mut app);
        app.add_plugins(MinimalPlugins)
            .insert_resource(prototypes)
            .insert_resource(VegetationPresetRegistry {
                catalog: Handle::default(),
                revision: 1,
                resolved: ResolvedVegetationPresetCatalog::build(&catalog).unwrap(),
                last_error: None,
            })
            .init_resource::<feathrise_settings::RenderSettings>()
            .init_resource::<BuildingVegetationClearanceState>()
            .init_resource::<clipmap::DynamicClipmapGroundSurface>()
            .init_resource::<DynamicVegetationStatus>()
            .insert_resource(DynamicVegetationState {
                generation: source.generation,
                revision: source.revision,
                scene_id: Some(scene.clone()),
                active_root: Some(root),
                mesh_source: Some(source),
                ..default()
            })
            .add_systems(Update, drive_dynamic_mesh_residency);
        app.world_mut().resource_mut::<clipmap::DynamicClipmapGroundSurface>().snapshot = Some(cold);
        for _ in 0..2 {
            app.update();
            let state = app.world().resource::<DynamicVegetationState>();
            assert_eq!(state.mesh_chunk_height_waits.get(&key), Some(&waiting));
            assert_eq!(state.queued_mesh_chunks.len(), 1);
            assert_eq!(state.queued_mesh_chunks.front(), Some(&key));
            assert!(state.mesh_chunk_task.is_none() && state.resident_mesh_chunks.is_empty());
        }

        // 只有真实请求到达权威队列，这个夹具才允许补页。地表内容修订不变。
        let warm = publish_page();
        assert_eq!(warm.content_revision(), content);
        assert_ne!(warm.query_revision(), waiting);
        app.world_mut().resource_mut::<clipmap::DynamicClipmapGroundSurface>().snapshot = Some(warm);
        let rebuild = |app: &mut App| {
            app.update();
            assert!(app.world().resource::<DynamicVegetationState>().mesh_chunk_task.is_some());
            let deadline = Instant::now() + Duration::from_secs(5);
            while app.world().resource::<DynamicVegetationState>().mesh_chunk_task.is_some() {
                assert!(Instant::now() < deadline);
                std::thread::yield_now();
                app.update();
            }
            let state = app.world().resource::<DynamicVegetationState>();
            assert!(state.mesh_chunk_height_waits.is_empty() && state.queued_mesh_chunks.is_empty());
            state.resident_mesh_chunks[&key].transforms.clone()
        };
        let initial = rebuild(&mut app);
        assert!(!initial.is_empty());
        let clearance = BuildingWorldQuad {
            corners: [
                Vec2::new(43., 27.),
                Vec2::new(49., 27.),
                Vec2::new(49., 33.),
                Vec2::new(43., 33.),
            ],
        };
        app.world_mut().resource_mut::<BuildingVegetationClearanceState>().set_formal(
            scene,
            1,
            1,
            Arc::from([clearance]),
        );
        assert!(rebuild(&mut app).is_empty());
        app.world_mut().resource_mut::<BuildingVegetationClearanceState>().clear_formal();
        assert_eq!(rebuild(&mut app).as_ref(), initial.as_ref());
    }
}
