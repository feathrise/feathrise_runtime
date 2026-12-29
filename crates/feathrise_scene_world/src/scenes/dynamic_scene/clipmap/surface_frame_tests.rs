//! 缩放Clipmap首次安装与地表保存热替换的真实包装回归；作者纹素与共享源材质保持不变。

use super::*;
use feathrise_environment::terrain_surface::{TerrainSurfaceExtension, TerrainSurfaceIndexedDescriptor};

fn source() -> TerrainSurfaceMaterial {
    TerrainSurfaceMaterial {
        base: StandardMaterial::default(),
        extension: TerrainSurfaceExtension::new_indexed(TerrainSurfaceIndexedDescriptor {
            world_min: Vec2::splat(-50.0), world_max: Vec2::splat(50.0),
            weight_map: Handle::default(), index_map: Handle::default(),
            base_color_array: Handle::default(), normal_array: Handle::default(),
            arm_height_array: Handle::default(), layer_table: Handle::default(),
            layer_count: 1, zero_weight: Handle::default(),
        }),
    }
}

#[test]
fn scaled_clipmap_wraps_new_and_saved_surface_with_the_current_height_source_frame() {
    let mut app = App::new();
    app.init_resource::<Assets<StandardMaterial>>()
        .init_resource::<Assets<TerrainSurfaceMaterial>>()
        .init_resource::<Assets<ClipmapHeightMaterial>>()
        .init_resource::<Assets<SparseClipmapSurfaceMaterial>>()
        .init_resource::<SparseHeightPageRuntime>()
        .add_message::<AssetEvent<TerrainSurfaceMaterial>>()
        .add_systems(Update, sync_sparse_clipmap_surface);
    let matrix = Transform {
        translation: Vec3::new(63.0, 11.0, -27.0),
        rotation: Quat::from_euler(EulerRot::YXZ, 0.6, 0.2, -0.1),
        scale: Vec3::splat(42.362328),
    }.to_matrix();
    let mut extension = ClipmapHeightExtension::new_flat(
        ClipmapBounds::new(Vec2::splat(-50.0), Vec2::splat(50.0)).unwrap(),
        UVec2::splat(800),
        &ClipmapFlatHeightPage { heights: Handle::default(), page_table: Handle::default() },
    ).unwrap();
    extension.set_source_frame(matrix);
    {
        let mut pages = app.world_mut().resource_mut::<SparseHeightPageRuntime>();
        pages.extension = Some(extension);
        pages.extension_revision = 1;
    }
    let surface = app.world_mut().resource_mut::<Assets<TerrainSurfaceMaterial>>().add(source());
    let display = app.world_mut().spawn((DynamicSparseClipmapPrimitive, MeshMaterial3d(surface.clone()))).id();
    app.update();
    let wrapper = app.world().get::<MeshMaterial3d<SparseClipmapSurfaceMaterial>>(display).unwrap().0.clone();
    {
        let materials = app.world().resource::<Assets<SparseClipmapSurfaceMaterial>>();
        let material = materials.get(&wrapper).unwrap();
        assert_eq!(material.extension.params.source_to_world, matrix);
        assert_eq!(material.base.extension.source_frame(), matrix,
            "首次包装必须直接带完整姿态，不等待高度矩阵再次变化才修复地表");
    }
    assert_eq!(app.world().resource::<Assets<TerrainSurfaceMaterial>>().get(&surface).unwrap()
        .extension.source_frame(), Mat4::IDENTITY, "包装只改实例副本，不能污染共享作者材质");

    // 保存/刷涂发布新PBR句柄时，高度页和修订完全不变；必须复用外层并正确绑定新内层。
    let replacement = app.world_mut().resource_mut::<Assets<TerrainSurfaceMaterial>>().add(source());
    app.world_mut().entity_mut(display).insert(MeshMaterial3d(replacement.clone()));
    app.update();
    assert_eq!(app.world().get::<MeshMaterial3d<SparseClipmapSurfaceMaterial>>(display).unwrap().0, wrapper);
    let material = app.world().resource::<Assets<SparseClipmapSurfaceMaterial>>().get(&wrapper).unwrap();
    assert_eq!(material.extension.params.source_to_world, matrix);
    assert_eq!(material.base.extension.source_frame(), matrix,
        "高度已是42倍时，保存后新地表仍应覆盖整张源图");
    assert_eq!(app.world().resource::<SparseHeightPageRuntime>().wrapped_source.as_ref(), Some(&replacement));
    let tick = app.world().resource_ref::<Assets<SparseClipmapSurfaceMaterial>>().last_changed();
    app.update();
    assert_eq!(app.world().resource_ref::<Assets<SparseClipmapSurfaceMaterial>>().last_changed(), tick);
}

#[test]
fn scaled_clipmap_display_candidate_adopts_height_and_surface_in_the_same_source_frame() {
    use crate::scenes::dynamic_scene::sparse_runtime::view_tests;

    // 场景根、登记表与高度句柄均由正式显示系统校验；分页和网格使用同一份计划。
    let spec = SparseHeightSpec::new([-50.0; 2], [50.0; 2], 0.125, -8.0, 16.0).unwrap();
    let (mut app, _, handle) = view_tests::refresh_fixture_with_spec(spec);
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.world().resource::<SparseClipmapRuntime>().background_busy() {
        assert!(Instant::now() < deadline, "等待显示网格登记超时");
        std::thread::sleep(Duration::from_millis(1));
        app.update();
    }
    app.init_resource::<Assets<TerrainSurfaceMaterial>>()
        .init_resource::<Assets<ClipmapHeightMaterial>>()
        .init_resource::<Assets<SparseClipmapSurfaceMaterial>>()
        .init_resource::<Assets<Image>>()
        .add_message::<AssetEvent<TerrainSurfaceMaterial>>();
    // 独立推进预热帧，避免同帧重验清单或由真实时钟覆盖手动推进的等待时间。
    let mut gpu = Schedule::default();
    gpu.add_systems((sync_sparse_clipmap_surface, drive_sparse_display_gpu_transaction).chain());
    let surface = app.world_mut().resource_mut::<Assets<TerrainSurfaceMaterial>>().add(source());
    let clipmap = app.world().resource::<SparseClipmapRuntime>();
    let display = clipmap.display.unwrap();
    let desired = clipmap.desired.as_ref().unwrap();
    let path = app.world().resource::<DynamicSceneRuntimeState>().sparse_height_path.clone().unwrap();
    let mut pages = SparseHeightPageRuntime::default();
    pages.begin_target(desired.scene_id.clone(), desired.root, path);
    let manifest = &app.world().resource::<Assets<SparseHeightManifestAsset>>().get(&handle).unwrap().manifest;
    let pages_identity = desired_identity(manifest, desired.root, pages.manifest_revision, [400; 2], &desired.plan, None, None).unwrap();
    pages.manifest = Some(handle);
    app.world_mut().entity_mut(display).insert((DynamicSparseClipmapPrimitive, MeshMaterial3d(surface.clone())));
    let matrix = Transform::from_scale(Vec3::splat(42.362328)).to_matrix();
    let mut height = ClipmapHeightExtension::new_flat(
        ClipmapBounds::new(Vec2::splat(-50.0), Vec2::splat(50.0)).unwrap(), UVec2::splat(800),
        &ClipmapFlatHeightPage { heights: Handle::default(), page_table: Handle::default() },
    ).unwrap();
    height.set_source_frame(matrix);
    pages.desired = Some(pages_identity.clone());
    pages.candidate = Some(RegisteredPageCandidate { identity: pages_identity, extension: height,
        atlas: None, cpu: None, registered_at: Instant::now() });
    app.insert_resource(pages);
    gpu.run(app.world_mut()); // 先检查尚未采用的真实离屏候选，不能靠后续bind修补测试结果。
    let wrapper = match &app.world().resource::<SparseHeightPageRuntime>().transaction.as_ref().unwrap().material {
        DisplayCandidateMaterial::Surface { material, .. } => material.clone(),
        _ => panic!("真实地表来源必须创建组合PBR候选"),
    };
    {
        let materials = app.world().resource::<Assets<SparseClipmapSurfaceMaterial>>();
        let material = materials.get(&wrapper).unwrap();
        assert_eq!(material.extension.params.source_to_world, matrix);
        assert_eq!(material.base.extension.source_frame(), matrix);
    }
    // 暖回放通知已收齐，但总清单仍未重新通过校验。两帧预热不能绕过这个门。
    app.world_mut().resource_mut::<SparseClipmapRuntime>().manifest_dirty = true;
    app.world_mut().resource_mut::<Time<Real>>().advance_by(Duration::from_secs(31));
    app.world_mut().resource_mut::<SparseHeightPageRuntime>().transaction.as_mut().unwrap().started_at
        = Instant::now() - Duration::from_secs(31);
    gpu.run(app.world_mut());
    gpu.run(app.world_mut());
    assert!(app.world().get::<MeshMaterial3d<TerrainSurfaceMaterial>>(display).is_some());
    assert!(app.world().get::<MeshMaterial3d<SparseClipmapSurfaceMaterial>>(display).is_none());
    let paused = app.world().resource::<SparseHeightPageRuntime>().transaction.as_ref().unwrap();
    assert_eq!((paused.observed_frames, paused.active_wait), (0, Duration::ZERO));
    app.update(); // 由正式显示系统重新核对当前清单后再恢复预热。
    app.world_mut().resource_mut::<Time<Real>>().advance_by(Duration::from_millis(16));
    gpu.run(app.world_mut());
    let waiting = app.world().resource::<SparseHeightPageRuntime>().transaction.as_ref().unwrap();
    assert_eq!((waiting.observed_frames, waiting.active_wait), (1, Duration::from_millis(16)));
    gpu.run(app.world_mut()); // 无RenderApp夹具仍通过生产两帧候选门，原子安装完整组合。
    assert!(app.world().resource::<SceneTerrainDisplayLodStatus>().upload_wait_milliseconds >= 30_000.0);
    assert_eq!(app.world().get::<MeshMaterial3d<SparseClipmapSurfaceMaterial>>(display).unwrap().0, wrapper);
    let material = app.world().resource::<Assets<SparseClipmapSurfaceMaterial>>().get(&wrapper).unwrap();
    assert_eq!(material.base.extension.source_frame(), material.extension.params.source_to_world);

    // 新高度预热期间原地切换地表着色。正式外层立即刷新，旧副本不得凭相同内层ID覆盖。
    {
        let mut pages = app.world_mut().resource_mut::<SparseHeightPageRuntime>();
        let mut next = pages.resident_identity.clone().unwrap();
        next.manifest_revision += 1;
        pages.desired = Some(next.clone());
        pages.candidate = Some(RegisteredPageCandidate {
            identity: next, extension: pages.extension.clone().unwrap(), atlas: None,
            cpu: None, registered_at: Instant::now(),
        });
    }
    gpu.run(app.world_mut());
    assert!(app.world().resource::<SparseHeightPageRuntime>().transaction.is_some());
    app.world_mut().resource_mut::<Assets<TerrainSurfaceMaterial>>().get_mut(&surface).unwrap()
        .extension.set_flat_shading(true);
    app.world_mut().write_message(AssetEvent::Modified { id: surface.id() });
    gpu.run(app.world_mut());
    let pages = app.world().resource::<SparseHeightPageRuntime>();
    assert!(pages.transaction.is_none() && pages.candidate.is_some());
    assert!(app.world().resource::<Assets<SparseClipmapSurfaceMaterial>>().get(&wrapper).unwrap()
        .base.extension.flat_shading_enabled());
    gpu.run(app.world_mut());
    let next = app.world().resource::<SparseHeightPageRuntime>().transaction.as_ref().unwrap();
    let DisplayCandidateMaterial::Surface { material, .. } = &next.material else { panic!("需要地表候选") };
    assert!(app.world().resource::<Assets<SparseClipmapSurfaceMaterial>>().get(material).unwrap()
        .base.extension.flat_shading_enabled());
    // 同样31秒发生在实际等待回执的活动帧时，仍须按原合同拒绝候选并保留上一版。
    app.world_mut().resource_mut::<Time<Real>>().advance_by(Duration::from_secs(31));
    gpu.run(app.world_mut());
    let pages = app.world().resource::<SparseHeightPageRuntime>();
    assert_eq!(pages.failed_identity, pages.desired);
    assert_eq!(pages.resident_identity.as_ref().unwrap().manifest_revision, 1);
    assert_eq!(app.world().get::<MeshMaterial3d<SparseClipmapSurfaceMaterial>>(display).unwrap().0, wrapper);
    assert_eq!(app.world().resource::<SceneTerrainDisplayLodStatus>().phase, SceneTerrainDisplayLodPhase::Failed);
}
