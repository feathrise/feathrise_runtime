//! 真实实例上下文中的Clipmap镜头跟随回归：共享相机、编辑焦点及源局部变换。

use super::*;
use feathrise_scene_core::residency::{
    InstanceResourceTable, SceneInstanceContextAppExt, SceneInstanceOwner, SceneRuntimeScope,
    SceneSourceFrame, initialize_instance_context,
};

/// 独立碰撞夹具没有显示任务。用同一来源函数核对投影、资产头和目录，不写通过标记。
pub(in crate::scenes::dynamic_scene) fn fixture_height_source(
    scene: &SceneId,
    owner: Option<&feathrise_scene_content::TerrainId>,
    root: Entity,
    path: &str,
    handle: &Handle<SparseHeightManifestAsset>,
    (map_id, map): (AssetId<SceneManifestAsset>, &SceneManifestAsset),
    height: &SparseHeightManifestAsset,
) -> SparseClipmapRuntime {
    let mut source = SparseClipmapRuntime {
        scene_id: Some(scene.clone()),
        scene_manifest: Some(map_id),
        root: Some(root),
        path: Some(path.to_owned()),
        manifest: Some(handle.clone()),
        checked_height: Some(handle.id()),
        ..default()
    };
    if !matches!(
        validate_sparse_manifest(scene, owner, map, height, &mut source),
        Ok(true)
    ) {
        return default();
    }
    source
}

fn fixture() -> App {
    let mut app = App::new();
    app.init_instance_resource::<DynamicSceneRuntimeState>()
        .init_instance_resource::<SparseClipmapRuntime>()
        .init_instance_resource::<super::super::clipmap::SparseHeightPageRuntime>();
    app
}

fn source(world: &mut World, instance: Option<Entity>) -> Entity {
    let display = world.spawn((SparseClipmapDisplay, Transform::IDENTITY, Mesh3d::default())).id();
    if let Some(instance) = instance {
        world.entity_mut(display).insert(SceneInstanceOwner(instance));
    }
    let runtime = SparseClipmapRuntime {
        display: Some(display),
        bounds: Some(ClipmapBounds::new(Vec2::ZERO, Vec2::splat(128.0)).unwrap()),
        spec: Some(SparseHeightSpec::new([0.0, 0.0], [128.0, 128.0], 1.0, -64.0, 128.0).unwrap()),
        ..default()
    };
    if let Some(instance) = instance {
        world.resource_mut::<InstanceResourceTable<SparseClipmapRuntime>>().values.insert(instance, runtime);
    } else {
        world.insert_resource(runtime);
    }
    display
}

fn follow(world: &mut World, instance: Option<Entity>, frame: SceneSourceFrame) {
    *world.resource_mut::<SceneRuntimeScope>() = SceneRuntimeScope { instance, frame };
    let mut schedule = Schedule::default();
    schedule.add_systems(follow_sparse_clipmap);
    schedule.run(world); // 运行正式系统，不能只测试预先选好的相机坐标。
}

fn position(world: &World, entity: Entity) -> Vec3 {
    world.get::<Transform>(entity).unwrap().translation
}

#[test]
fn independent_clipmap_lod_follows_shared_camera_in_each_source_frame() {
    let mut app = fixture();
    let world = app.world_mut();
    let camera = world.spawn((Camera3d::default(), GlobalTransform::from_translation(Vec3::new(24.0, 40.0, 36.0)))).id();
    world.resource_mut::<DynamicSceneRuntimeState>().camera = Some(camera);
    // 资产缩略图相机没有父世界所有权，不能被任意Camera查询选为地形观察点。
    world.spawn((Camera3d::default(), GlobalTransform::from_translation(Vec3::splat(120.0))));
    let instances = [world.spawn_empty().id(), world.spawn_empty().id()];
    for instance in instances { initialize_instance_context(world, instance); }
    let displays = instances.map(|instance| source(world, Some(instance)));
    let shifted = SceneSourceFrame::from_transform(Transform::from_xyz(10.0, 0.0, 18.0).with_scale(Vec3::splat(2.0)));
    follow(world, Some(instances[0]), SceneSourceFrame::default());
    follow(world, Some(instances[1]), shifted);
    assert_eq!(position(world, displays[0]), Vec3::new(24.0, 0.0, 36.0));
    assert_eq!(position(world, displays[1]), Vec3::new(7.0, 0.0, 9.0));

    world.entity_mut(camera).insert(GlobalTransform::from_translation(Vec3::new(40.0, 40.0, 50.0)));
    follow(world, Some(instances[0]), SceneSourceFrame::default());
    follow(world, Some(instances[1]), shifted);
    assert_eq!(position(world, displays[0]), Vec3::new(40.0, 0.0, 50.0));
    assert_eq!(position(world, displays[1]), Vec3::new(15.0, 0.0, 16.0));
    for instance in instances {
        assert!(world.resource::<InstanceResourceTable<DynamicSceneRuntimeState>>().values[&instance].camera.is_none());
        let runtime = &world.resource::<InstanceResourceTable<SparseClipmapRuntime>>().values[&instance];
        assert!(runtime.task.is_none() && runtime.pending_cpu.is_none()); // 镜头移动不得重建或上传拓扑。
    }
}

#[test]
fn editor_clipmap_focus_works_without_game_camera_and_keeps_world_height() {
    let mut app = fixture();
    let world = app.world_mut();
    let instance = world.spawn_empty().id();
    initialize_instance_context(world, instance);
    let display = source(world, Some(instance));
    let frame = SceneSourceFrame::from_transform(Transform::from_xyz(30.0, 20.0, 40.0)
        .with_rotation(Quat::from_rotation_x(0.5)).with_scale(Vec3::splat(2.0)));
    let focus = frame.to_world(Vec3::new(8.0, 7.0, 12.0));
    let editor = world.spawn((Camera::default(), DynamicClipmapAuthoringView {
        focus_xz: focus.xz(), focus_y: focus.y,
    })).id();
    follow(world, Some(instance), frame);
    assert_eq!(position(world, display), Vec3::new(8.0, 0.0, 12.0));

    let camera = world.spawn((Camera3d::default(), GlobalTransform::from_translation(frame.to_world(Vec3::new(90.0, 0.0, 70.0))))).id();
    world.resource_mut::<DynamicSceneRuntimeState>().camera = Some(camera);
    follow(world, Some(instance), frame);
    assert_eq!(position(world, display), Vec3::new(8.0, 0.0, 12.0)); // F12焦点优先于远处玩法相机。
    world.get_mut::<Camera>(editor).unwrap().is_active = false;
    follow(world, Some(instance), frame);
    assert_eq!(position(world, display), Vec3::new(90.0, 0.0, 70.0)); // 关闭F12恢复玩法视图。
}

#[test]
fn root_clipmap_lod_keeps_global_center_outside_bounds_and_during_camera_handoff() {
    let mut app = fixture();
    let world = app.world_mut();
    let display = source(world, None);
    let camera = world.spawn((Camera3d::default(), GlobalTransform::from_translation(Vec3::new(-50.0, 10.0, 180.0)))).id();
    world.resource_mut::<DynamicSceneRuntimeState>().camera = Some(camera);
    follow(world, None, SceneSourceFrame::default());
    assert_eq!(position(world, display), Vec3::new(-50.0, 0.0, 180.0));
    world.despawn(camera);
    follow(world, None, SceneSourceFrame::default());
    assert_eq!(position(world, display), Vec3::new(-50.0, 0.0, 180.0)); // 交接空窗不能把细环跳回中心。
}

#[test]
fn camera_candidate_does_not_move_display_before_pages_are_adopted() {
    let mut app = fixture();
    let world = app.world_mut();
    let display = source(world, None);
    world.resource_mut::<SparseClipmapRuntime>().requested_focus = Some(Vec2::new(50.0, 80.0));
    follow(world, None, SceneSourceFrame::default());
    assert_eq!(position(world, display), Vec3::ZERO, "新中心没有完整页组时必须保留原显示位置");
}

/// 从已显示的作者全档方案切入远处相机，真实网格任务仍由 drive_sparse_clipmap 派发。
fn refresh_fixture() -> (App, Entity, Handle<SparseHeightManifestAsset>) {
    refresh_fixture_with_spec(SparseHeightSpec::new([-64.; 2], [64.; 2], 0.25, -64., 128.).unwrap())
}

pub(in crate::scenes::dynamic_scene) fn refresh_fixture_with_spec(spec: SparseHeightSpec) -> (App, Entity, Handle<SparseHeightManifestAsset>) {
    refresh_fixture_with_events(spec, false)
}

pub(in crate::scenes::dynamic_scene) fn refresh_fixture_with_events(spec: SparseHeightSpec, native: bool) -> (App, Entity, Handle<SparseHeightManifestAsset>) {
    use feathrise_scene_content::{SceneContentHandles, SceneContentRegistry, SparseHeightManifest};
    use feathrise_scene_terrain::pages::HEIGHT_PAGE_JOBS;

    let mut app = fixture();
    app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
        .init_resource::<Assets<Mesh>>()
        .init_resource::<Assets<StandardMaterial>>();
    if native {
        // 使用 Bevy 自身的 PostUpdate 派发，覆盖 get_mut 后尚未收到 Modified 的同一帧。
        app.init_asset::<SceneManifestAsset>().init_asset::<SparseHeightManifestAsset>();
        super::install_manifest_events(&mut app);
        super::install_manifest_events(&mut app); // 组合插件重复装配，收口仍应只执行一次。
    } else {
        app.init_resource::<Assets<SceneManifestAsset>>()
            .init_resource::<Assets<SparseHeightManifestAsset>>()
            .add_message::<AssetEvent<SceneManifestAsset>>()
            .add_message::<AssetEvent<SparseHeightManifestAsset>>();
    }
    app.init_resource::<feathrise_scene_content::SparseHeightLiveOverride>()
        .init_resource::<DynamicSceneRuntimeStatus>()
        .init_resource::<SceneTerrainDisplayLodStatus>()
        .insert_resource(HEIGHT_PAGE_JOBS)
        .add_systems(Update, drive_sparse_clipmap);
    let world = app.world_mut();
    let id = SceneId::parse("MAP-view-reload").unwrap();
    let path = feathrise_scene_content::sparse_height_manifest_asset_path(&id);
    let mut map: SceneManifestAsset = serde_json::from_value(serde_json::json!({
        "schema_version": feathrise_scene_content::SCENE_SCHEMA_VERSION, "id": id,
        "display_name": "视口热更", "runtime_scene": "data_driven",
        "world_min": spec.world_min, "world_max": spec.world_max, "default_spawn": [0, 0, 0]
    })).unwrap();
    map.terrain.kind = SceneTerrainKind::SparseClipmap;
    map.terrain.height_path = Some(path.clone());
    map.terrain.base_height = spec.base_height;
    map.terrain.height_scale = spec.height_scale;
    map.terrain.resolution = spec.cells.map(|cells| cells as u32 + 1);
    let manifest = world.resource_mut::<Assets<SceneManifestAsset>>().add(map);
    let height = world.resource_mut::<Assets<SparseHeightManifestAsset>>().add(SparseHeightManifestAsset {
        manifest: SparseHeightManifest::empty(id.clone(), spec.clone()).unwrap(),
    });
    world.insert_resource(SceneContentRegistry {
        scenes: [(id.clone(), SceneContentHandles { manifest, placements: default(), portals: default(),
            characters_path: None, surface: None, vegetation: None, water: None, boundaries: None })].into(),
        ..default()
    });
    let root = world.spawn_empty().id();
    let camera = world.spawn((
        Camera3d::default(),
        Camera { viewport: Some(bevy::camera::Viewport { physical_size: UVec2::splat(1024), ..default() }), ..default() },
        GlobalTransform::from_translation(Vec3::Y * 640.),
    )).id();
    world.insert_resource(ActiveDynamicScene { scene_id: Some(id.clone()) });
    world.insert_resource(DynamicSceneRuntimeState {
        active_scene_id: Some(id.clone()), root: Some(root), camera: Some(camera),
        sparse_height_path: Some(path.clone()), ..default()
    });
    let plan = (HEIGHT_PAGE_JOBS.authored)(&spec, None).unwrap();
    let spacing = Vec2::from_array(spec.actual_spacing_meters.map(|value| value as f32));
    let mesh = world.resource_mut::<Assets<Mesh>>().add(build_display_lod_mesh(&plan, spacing).unwrap());
    let display = world.spawn((SparseClipmapDisplay, Mesh3d(mesh), Transform::IDENTITY, ChildOf(root))).id();
    world.insert_resource(SparseClipmapRuntime {
        scene_id: Some(id.clone()), root: Some(root), manifest: Some(height.clone()),
        path: Some(path), manifest_dirty: true, display: Some(display),
        applied: Some(DisplayBuildIdentity { scene_id: id, root, plan }),
        ..default()
    });
    app.update();
    (app, camera, height)
}

#[test]
fn viewport_restored_after_reload_replaces_the_authored_fallback_even_at_the_same_camera_key() {
    let (mut app, camera, height) = refresh_fixture();
    let before = app.world().resource::<SparseClipmapRuntime>();
    let far = before.desired.clone().unwrap();
    assert_eq!(far.plan.bands.len(), 1);
    let viewport = app.world_mut().get_mut::<Camera>(camera).unwrap().viewport.take();
    app.world_mut().write_message(AssetEvent::<SparseHeightManifestAsset>::Modified { id: height.id() });
    app.update();
    let fallback = app.world().resource::<SparseClipmapRuntime>();
    assert_eq!(fallback.desired, fallback.applied);
    assert_ne!(fallback.desired.as_ref(), Some(&far));
    let revision = fallback.display_revision;
    app.world_mut().get_mut::<Camera>(camera).unwrap().viewport = viewport;
    app.update();
    let restored = app.world().resource::<SparseClipmapRuntime>();
    let path = restored.path.as_deref().unwrap();
    let (plan, next) = restored.desired_display_plan(&far.scene_id, far.root, path, height.id()).unwrap();
    assert_eq!(plan, &far.plan);
    assert_ne!(revision, next);
    let other = app.world().resource::<Assets<SparseHeightManifestAsset>>().reserve_handle();
    assert!(restored.desired_display_plan(&far.scene_id, far.root, path, other.id()).is_none());
    app.update();
    assert_eq!(app.world().resource::<SparseClipmapRuntime>().display_revision, next);
}

#[test]
fn invalid_height_revision_retires_late_and_registered_meshes_before_repair() {
    use std::time::Duration;
    for registered in [false, true] {
        let (mut app, _, height) = refresh_fixture();
        let start = app.world().resource::<SparseClipmapRuntime>();
        assert!(start.task.is_some());
        let previous = start.applied.clone();
        let expected = start.desired.clone();
        let display = start.display.unwrap();
        let mesh = app.world().get::<Mesh3d>(display).unwrap().0.id();
        let wait = |app: &mut App| {
            let deadline = Instant::now() + Duration::from_secs(5);
            while app.world().resource::<SparseClipmapRuntime>().background_busy() {
                assert!(Instant::now() < deadline, "显示构建或退役任务未归还槽位");
                std::thread::sleep(Duration::from_millis(1));
                app.update();
            }
        };
        if registered {
            wait(&mut app);
            assert!(app.world().resource::<SparseClipmapRuntime>().prepared.is_some());
        }
        // 同句柄改成非法高度界，既要拦下尚未轮询的任务，也要撤销已登记的候选。
        let reload = |app: &mut App, bounds| {
            app.world_mut().resource_mut::<Assets<SparseHeightManifestAsset>>()
                .get_mut(&height).unwrap().manifest.height_bounds = Some(bounds);
            app.world_mut().write_message(AssetEvent::<SparseHeightManifestAsset>::Modified { id: height.id() });
            app.update();
        };
        reload(&mut app, [1., -1.]);
        wait(&mut app);
        let rejected = app.world().resource::<SparseClipmapRuntime>();
        assert!(rejected.desired.is_none() && rejected.pending_cpu.is_none() && rejected.prepared.is_none());
        assert_eq!(rejected.applied, previous);
        let meshes = app.world().resource::<Assets<Mesh>>();
        assert_eq!(meshes.len(), 1);
        assert!(meshes.contains(mesh));
        assert_eq!(app.world().get::<Mesh3d>(display).unwrap().0.id(), mesh);
        reload(&mut app, [0., 0.]);
        wait(&mut app);
        let repaired = app.world().resource::<SparseClipmapRuntime>();
        assert_eq!(repaired.prepared.as_ref().map(|p| &p.identity), expected.as_ref());
        assert_eq!(repaired.applied, previous);
    }
}
