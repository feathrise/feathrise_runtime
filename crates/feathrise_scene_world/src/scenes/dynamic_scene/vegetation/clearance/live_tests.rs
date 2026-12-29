//! 真实草窗密度交接：连续刷印沿用根实体，建筑净空变化也不能恢复旧缓存草地。
use std::sync::Arc;
use super::super::resources::{DynamicBladeLayerBuild, DynamicVegetationBuild, DynamicVegetationGroundSource};
use super::*;
use feathrise_scene_content::{
    ActiveDynamicScene, SceneId, SceneVegetationAsset, ResolvedVegetationPresetCatalog,
    VegetationPresetCatalogAsset,
};
use std::time::{Duration, Instant};

fn snapshot(value: u8) -> super::super::DynamicBladeDraftSnapshot {
    let map = SceneId::parse("MAP-density-live").unwrap();
    let catalog: VegetationPresetCatalogAsset = serde_json::from_str(
        crate::test_fixtures::VEGETATION_CATALOG_JSON,
    )
    .unwrap();
    let catalog = ResolvedVegetationPresetCatalog::build(&catalog).unwrap();
    let mut layer = catalog
        .resolve("hn01_ordinary_grass")
        .unwrap()
        .create_scene_layer(&format!("scenes/{map}"));
    layer.resolution = [3; 2];
    super::super::DynamicBladeDraftSnapshot {
        source_revision: 1,
        sources: BTreeMap::from([(layer.id.clone(), Arc::from(vec![value; 9]))]),
        densities: BTreeMap::from([(layer.id.clone(), Handle::default())]),
        nonzero_layers: if value > 0 {
            [layer.id.clone()].into_iter().collect()
        } else {
            default()
        },
        definition: SceneVegetationAsset {
            schema_version: feathrise_scene_content::SCENE_SCHEMA_VERSION,
            scene_id: map,
            layers: vec![layer],
            authoring: None,
        },
    }
}

fn fixture() -> (App, Entity, Vec<Entity>) {
    let mut app = App::new();
    feathrise_scene_vegetation::install(&mut app);
    app.add_plugins(MinimalPlugins)
        .init_resource::<Assets<Image>>()
        .init_resource::<BuildingVegetationClearanceState>();
    let draft = snapshot(90);
    let layer = &draft.definition.layers[0];
    let id = layer.runtime_layer_id.unwrap();
    let root = app.world_mut().spawn(Visibility::Inherited).id();
    let windows = (0..4)
        .map(|_| {
            app.world_mut()
                .spawn((
                    ChildOf(root),
                    DynamicBladeWindow { snap_cells: 1 },
                    VegetationBladeLayer(feathrise_environment::vegetation::VegetationLayerId(id)),
                    GpuBladeDensityMap::new(Handle::default()),
                ))
                .id()
        })
        .collect();
    app.insert_resource(ActiveDynamicScene {
        scene_id: Some(draft.definition.scene_id.clone()),
    })
    .insert_resource(DynamicVegetationStatus {
        phase: DynamicVegetationPhase::Ready,
        blade_layer_count: 1,
        blade_window_count: 4,
        ..default()
    })
    .insert_resource(DynamicVegetationState {
        scene_id: Some(draft.definition.scene_id.clone()),
        generation: 1,
        revision: 1,
        active_root: Some(root),
        mesh_source: Some(Arc::new(DynamicVegetationBuild {
            generation: 1,
            revision: 1,
            mesh_layers: vec![],
            volume_mesh_layers: Arc::from([]),
            blade_layers: vec![DynamicBladeLayerBuild {
                runtime_layer_id: id,
                resolution: [3; 2],
                density: Arc::from(vec![0; 9]),
            }],
            ground: DynamicVegetationGroundSource::Clipmap,
            world_min: [-1.; 2],
            world_max: [1.; 2],
        })),
        ..default()
    })
    .init_resource::<super::super::DynamicBladeDraft>()
    .add_systems(Update, drive_dynamic_blade_clearance);
    app.world_mut()
        .resource_mut::<super::super::DynamicBladeDraft>()
        .publish(draft);
    (app, root, windows)
}

fn wait_for(app: &mut App, revision: u64) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while app
        .world()
        .resource::<DynamicVegetationState>()
        .blade_clearance_applied_revision
        != Some((0, Some(revision)))
    {
        assert!(Instant::now() < deadline, "草窗应采用完整最新密度");
        app.update();
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn density_refresh_keeps_all_four_window_entities_and_uses_latest_author_after_close() {
    let (mut app, root, windows) = fixture();
    wait_for(&mut app, 1);
    for value in [120, 150, 0] {
        let mut next = snapshot(value);
        next.source_revision = app
            .world()
            .resource::<super::super::DynamicBladeDraft>()
            .revision
            + 1;
        app.world_mut()
            .resource_mut::<super::super::DynamicBladeDraft>()
            .publish_density(next);
        let revision = app
            .world()
            .resource::<super::super::DynamicBladeDraft>()
            .revision;
        assert_ne!(
            app.world()
                .resource::<DynamicVegetationStatus>()
                .applied_density_revision,
            Some(revision),
            "只有发布尚未替换真实四窗时，不得借旧Ready认定最新笔划已显示"
        );
        wait_for(&mut app, revision);
        assert_eq!(
            app.world()
                .resource::<DynamicVegetationStatus>()
                .applied_density_revision,
            Some(revision)
        );
        assert_eq!(
            app.world().resource::<DynamicVegetationState>().active_root,
            Some(root)
        );
        assert_eq!(
            app.world().resource::<DynamicVegetationState>().revision,
            1,
            "纯密度不能重建植被根"
        );
        let image_id = app
            .world()
            .resource::<Assets<Image>>()
            .iter()
            .find(|(_, image)| image.data.as_deref() == Some(vec![value; 9].as_slice()))
            .map(|(id, _)| id)
            .unwrap();
        let image = app
            .world_mut()
            .resource_mut::<Assets<Image>>()
            .get_strong_handle(image_id)
            .unwrap();
        for window in &windows {
            assert_eq!(app.world().get::<feathrise_environment::vegetation::blade::GpuBladeSourceRevision>(*window).unwrap().0, revision);
            let binding = app.world().get::<GpuBladeDensityMap>(*window).unwrap();
            assert_eq!(binding, &GpuBladeDensityMap::new(image.clone()));
            assert_eq!(app.world().get::<ChildOf>(*window).unwrap().parent(), root);
        }
    }
}

/// 已采用的磁盘草窗一旦换成净空派生图，就不能再依赖原图的原位 GPU 上传来恢复像素。
#[test]
fn disk_blade_reload_restores_latest_pixels_after_clearance_moves() {
    use super::super::{
        DynamicBladeDraft, install_dynamic_vegetation, observe_dynamic_vegetation_assets,
        prepare_dynamic_vegetation_definition, start_dynamic_vegetation_build,
    };
    use crate::scenes::dynamic_scene::{
        mesh_profiles::{DynamicMeshProfileCache, DynamicMeshProfileRequests, DynamicMeshProfileState},
        terrain_derived::DynamicTerrainHeightCache,
    };
    use feathrise_environment::vegetation::{VegetationMeshPrototypeRegistry, blade::GpuBladeProfileBanks};
    use feathrise_scene_content::{
        BuildingFootprintRect, BuildingWorldQuad, SceneContentHandles, SceneContentRegistry,
        SceneManifestAsset, VegetationPresetRegistry,
    };

    let mut app = App::new();
    feathrise_scene_vegetation::install(&mut app);
    app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
        .init_asset::<Image>()
        .init_asset::<Mesh>()
        .init_asset::<SceneManifestAsset>()
        .init_asset::<SceneVegetationAsset>()
        .init_resource::<DynamicTerrainHeightCache>()
        .init_resource::<DynamicMeshProfileRequests>()
        .init_resource::<DynamicMeshProfileState>()
        .init_resource::<DynamicMeshProfileCache>()
        .init_resource::<VegetationMeshPrototypeRegistry>()
        .init_resource::<GpuBladeProfileBanks>()
        .init_resource::<DynamicBladeDraft>()
        .init_resource::<DynamicVegetationState>()
        .init_resource::<DynamicVegetationStatus>()
        .init_resource::<BuildingVegetationClearanceState>();
    let catalog: VegetationPresetCatalogAsset =
        serde_json::from_str(crate::test_fixtures::VEGETATION_CATALOG_JSON).unwrap();
    let mut definition = snapshot(0).definition;
    let map = definition.scene_id.clone();
    definition.layers[0].resolution = [4; 2];
    let manifest: SceneManifestAsset = serde_json::from_value(serde_json::json!({
        "schema_version": 2, "id": map, "display_name": "磁盘草层热更", "runtime_scene": "data_driven",
        "world_min": [0, 0], "world_max": [3, 3], "default_spawn": [1, 0, 1],
        "terrain": {"kind":"voxel", "glb_path":"", "resolution":[2, 2], "base_height":0, "height_scale":16}
    })).unwrap();
    let server = app.world().resource::<AssetServer>();
    let manifest = server.add(manifest);
    let vegetation = server.add(definition);
    let mesh = server.add(Mesh::from(Cuboid::default()));
    let source = server.add(Image::new(
        Extent3d { width: 4, height: 4, depth_or_array_layers: 1 },
        TextureDimension::D2, vec![37; 16], TextureFormat::R8Unorm, RenderAssetUsages::all(),
    ));
    let density = source.clone();
    // 只替换夹具的外部文件句柄。AssetServer 就绪门、磁盘密度捕获及四窗采用均走正式调度。
    let fixture_assets = move |mut state: ResMut<DynamicVegetationState>| {
        let Some(pending) = state.pending.as_mut() else { return };
        let layer = &mut pending.layers[0];
        assert!(!layer.in_memory_density);
        if layer.density != density {
            layer.density = density.clone();
            layer.blade_meshes.as_mut().unwrap().fill(mesh.clone());
        }
    };
    app.insert_resource(VegetationPresetRegistry {
        catalog: default(), revision: 1,
        resolved: ResolvedVegetationPresetCatalog::build(&catalog).unwrap(), last_error: None,
    })
    .insert_resource(ActiveDynamicScene { scene_id: Some(map.clone()) })
    .insert_resource(SceneContentRegistry {
        revision: 1,
        scenes: [(map.clone(), SceneContentHandles {
            manifest, vegetation: Some(vegetation), portals: default(), placements: default(),
            characters_path: None, surface: None, water: None, boundaries: None,
        })].into(),
        ..default()
    })
    .add_systems(Update, (
        observe_dynamic_vegetation_assets, prepare_dynamic_vegetation_definition, fixture_assets,
        start_dynamic_vegetation_build, install_dynamic_vegetation, drive_dynamic_blade_clearance,
    ).chain());
    let blocker = BuildingWorldQuad::from_local_rect(
        BuildingFootprintRect { center: [0.; 2], half_extents: [0.1; 2] },
        [1., 0., 1.], 0., [1.; 3],
    );
    app.world_mut().resource_mut::<BuildingVegetationClearanceState>()
        .set_formal(map.clone(), 1, 1, Arc::from([blocker]));
    let wait = |app: &mut App, revision| {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            app.update();
            let state = app.world().resource::<DynamicVegetationState>();
            let status = app.world().resource::<DynamicVegetationStatus>();
            assert!(status.phase != DynamicVegetationPhase::Failed && Instant::now() < deadline, "{}", status.detail);
            if state.blade_clearance_applied_revision == Some((revision, None))
                && !state.background_busy() && state.pending.as_ref().is_some_and(|p| p.capture.is_none())
            {
                break;
            }
            std::thread::yield_now();
        }
    };
    wait(&mut app, 1);
    let root = app.world().resource::<DynamicVegetationState>().active_root.unwrap();
    let mut query = app.world_mut().query_filtered::<(Entity, &ChildOf), With<DynamicBladeWindow>>();
    let windows = query.iter(app.world()).filter(|(_, parent)| parent.parent() == root)
        .map(|(entity, _)| entity).collect::<Vec<_>>();
    assert_eq!(windows.len(), 4);
    let pixels = |app: &mut App| {
        assert_eq!(app.world().resource::<DynamicVegetationState>().active_root, Some(root));
        let binding = app.world().get::<GpuBladeDensityMap>(windows[0]).unwrap().clone();
        for &window in &windows {
            assert_eq!(app.world().get::<ChildOf>(window).unwrap().parent(), root);
            assert_eq!(app.world().get::<GpuBladeDensityMap>(window), Some(&binding));
        }
        let mut images = app.world_mut().resource_mut::<Assets<Image>>();
        let ids = images.ids().collect::<Vec<_>>();
        let bound = ids.into_iter().filter_map(|id| images.get_strong_handle(id))
            .find(|handle| GpuBladeDensityMap::new(handle.clone()) == binding).unwrap();
        images.get(&bound).unwrap().data.clone().unwrap()
    };
    let mut masked = vec![37; 16];
    masked[5] = 0;
    assert_eq!(pixels(&mut app), masked);

    // 修改原 AssetId，等 PostUpdate 发出 Modified 后再移开遮挡，不能恢复到旧的 37。
    app.world_mut().resource_mut::<Assets<Image>>().get_mut(&source).unwrap().data.as_mut().unwrap().fill(211);
    app.update();
    app.world_mut().resource_mut::<BuildingVegetationClearanceState>()
        .set_formal(map, 2, 1, Arc::from([]));
    wait(&mut app, 2);
    assert_eq!(pixels(&mut app), vec![211; 16]);

    // 建筑保持不动时也要发布新密度。第一份加载未完成就再次换图，只允许最后的像素留下。
    for value in [0, 83] {
        app.world_mut().resource_mut::<Assets<Image>>().get_mut(&source).unwrap().data.as_mut().unwrap().fill(value);
        app.update(); // PostUpdate 刷出同句柄变化
        app.update(); // 正式观察后开始本轮任务
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        app.update();
        if pixels(&mut app) == [83; 16] && !app.world().resource::<DynamicVegetationState>().background_busy() {
            break;
        }
        assert!(Instant::now() < deadline, "未采用最后一次磁盘密度");
        std::thread::yield_now();
    }
}

#[test]
fn incompatible_density_never_changes_the_four_adopted_windows() {
    let (mut app, root, windows) = fixture();
    wait_for(&mut app, 1);
    let binding = app.world().get::<GpuBladeDensityMap>(windows[0]).unwrap().clone();
    let mut invalid = snapshot(255);
    // 像素数量本身合法，但与活动草窗尺寸不一致。整批失败须保留上一个完整修订。
    let layer = &mut invalid.definition.layers[0];
    layer.resolution = [2, 2];
    invalid.sources.insert(layer.id.clone(), Arc::from([255; 4]));
    app.world_mut().resource_mut::<super::super::DynamicBladeDraft>().publish_density(invalid);
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.world().resource::<DynamicVegetationStatus>().phase != DynamicVegetationPhase::Failed {
        assert!(Instant::now() < deadline);
        app.update();
        std::thread::sleep(Duration::from_millis(1));
    }
    let status = app.world().resource::<DynamicVegetationStatus>();
    assert!(status.detail.contains("Blade密度尺寸与当前草窗不一致"), "{}", status.detail);
    assert_eq!(status.applied_density_revision, Some(1));
    for window in windows {
        assert_eq!(app.world().get::<ChildOf>(window).unwrap().parent(), root);
        assert_eq!(app.world().get::<GpuBladeDensityMap>(window).unwrap(), &binding);
        assert_eq!(app.world().get::<GpuBladeSourceRevision>(window).unwrap().0, 1);
    }
}

#[test]
fn old_density_task_cannot_replace_windows_after_root_revision_changes() {
    let (mut app, _, windows) = fixture();
    app.update();
    let task = app
        .world_mut()
        .resource_mut::<DynamicVegetationState>()
        .blade_clearance_task
        .take()
        .unwrap();
    let (release, held) = std::sync::mpsc::channel();
    app.world_mut()
        .resource_mut::<DynamicVegetationState>()
        .blade_clearance_task = Some(AsyncComputeTaskPool::get().spawn(async move {
        let result = task.await;
        held.recv().unwrap(); // 仅测试制造确实迟到的完成值，生产路径不阻塞。
        result
    }));
    app.world_mut()
        .resource_mut::<DynamicVegetationState>()
        .revision += 1;
    release.send(()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while app
        .world()
        .resource::<DynamicVegetationState>()
        .blade_clearance_task
        .is_some()
    {
        assert!(Instant::now() < deadline);
        app.update();
        std::thread::sleep(Duration::from_millis(1));
    }
    for window in windows {
        assert_eq!(
            app.world().get::<GpuBladeDensityMap>(window).unwrap(),
            &GpuBladeDensityMap::new(Handle::default())
        );
    }
    assert_eq!(
        app.world()
            .resource::<DynamicVegetationStatus>()
            .applied_density_revision,
        None,
        "旧根的迟到完成值不得发布新根采用回执"
    );
}

#[test]
fn missing_active_windows_cannot_publish_a_density_adoption_receipt() {
    let (mut app, _, windows) = fixture();
    for window in windows {
        app.world_mut().despawn(window);
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.world().resource::<DynamicVegetationStatus>().phase != DynamicVegetationPhase::Failed
    {
        assert!(Instant::now() < deadline);
        app.update();
        std::thread::sleep(Duration::from_millis(1));
    }
    let status = app.world().resource::<DynamicVegetationStatus>();
    assert_eq!(status.applied_density_revision, None);
    assert!(
        status.detail.contains("0/4"),
        "完整窗数来自建根回执，不能由同一空查询自证完整"
    );
}
