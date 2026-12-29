//! 用真实显示、分页、双帧预热和撤销链检查重叠请求。纯 ECS 测试不安装 RenderApp。
use super::*;
use crate::scenes::dynamic_scene::sparse_runtime::{drive_sparse_clipmap, view_tests};
use feathrise_scene_content::{SceneContentRegistry, SceneManifestAsset};

fn ready_pages() -> (App, Entity, Handle<SparseHeightManifestAsset>) {
    ready_pages_with_events(false)
}

fn ready_pages_with_events(native: bool) -> (App, Entity, Handle<SparseHeightManifestAsset>) {
    let spec = SparseHeightSpec::new([-64.; 2], [64.; 2], 0.25, -64., 128.).unwrap();
    let (mut app, camera, height) = view_tests::refresh_fixture_with_events(spec, native);
    let world = app.world_mut();
    let display = world.resource::<SparseClipmapRuntime>().display.unwrap();
    let material = world
        .resource_mut::<Assets<StandardMaterial>>()
        .add(StandardMaterial::default());
    world
        .entity_mut(display)
        .insert((DynamicSparseClipmapPrimitive, MeshMaterial3d(material)));
    let runtime = world.resource::<DynamicSceneRuntimeState>();
    let mut pages = SparseHeightPageRuntime::default();
    pages.begin_target(
        runtime.active_scene_id.clone().unwrap(),
        runtime.root.unwrap(),
        runtime.sparse_height_path.clone().unwrap(),
    );
    pages.manifest = Some(height.clone());
    app.insert_resource(pages)
        .init_resource::<SparseHeightSessionCrater>()
        .init_resource::<Assets<SparseHeightTileAsset>>()
        .init_resource::<Assets<Image>>()
        .init_resource::<ClipmapFlatHeightPage>()
        .init_resource::<Assets<TerrainSurfaceMaterial>>()
        .init_resource::<Assets<ClipmapHeightMaterial>>()
        .init_resource::<Assets<SparseClipmapSurfaceMaterial>>()
        .add_systems(PreUpdate, reap_retired_sparse_height_pages)
        .add_systems(
            Update,
            (
                drive_sparse_height_pages,
                drive_sparse_display_gpu_transaction,
            )
                .chain()
                .after(drive_sparse_clipmap),
        );
    wait_for_pages(&mut app, |pages| pages.resident_window_is_current());
    (app, camera, height)
}

fn wait_for_pages(app: &mut App, done: impl Fn(&SparseHeightPageRuntime) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done(app.world().resource::<SparseHeightPageRuntime>()) {
        assert!(Instant::now() < deadline, "等待页组采用或归还后台槽超时");
        std::thread::sleep(Duration::from_millis(1));
        app.update();
    }
}

fn sculpt(app: &mut App, x: u16) {
    let pages = app.world().resource::<SparseHeightPageRuntime>();
    let map = pages.scene_id.clone().unwrap();
    let spec = pages.spec.as_ref().unwrap();
    let mut tile = SparseHeightTile::blank(spec, SparseHeightTileKey { x: 0, z: 0 }).unwrap();
    tile.set([x, 0], spec.encode_height(8.).unwrap()).unwrap();
    let mut live = SparseHeightLiveOverride::default();
    live.retarget(Some(map.clone()), 7);
    live.publish_tiles(&map, 7, [Arc::new(tile)]).unwrap();
    app.insert_resource(live);
    app.update();
}

#[test]
fn large_author_list_checks_the_full_receipt_only_at_completion_and_retires_old_tickets() {
    use feathrise_scene_content::SceneTerrainDisplayLod;

    let (mut app, _, _) = ready_pages();
    let status = app.world().resource::<SceneTerrainDisplayLodStatus>();
    let adopted = status.work.display_adoptions;
    let map = app
        .world()
        .resource::<SceneContentRegistry>()
        .handles(status.scene_id.as_ref().unwrap())
        .unwrap()
        .manifest
        .clone();
    let set_lods = |app: &mut App, lods| {
        app.world_mut()
            .resource_mut::<Assets<SceneManifestAsset>>()
            .get_mut(&map)
            .unwrap()
            .terrain
            .display_lods = lods;
        app.world_mut()
            .write_message(AssetEvent::<SceneManifestAsset>::Modified { id: map.id() });
    };
    // 正式队列先发票，暂不安装回执。按业务状态推进，不依赖渲染耗时。
    app.init_resource::<WaterGpuUploadQueue>();
    set_lods(
        &mut app,
        Some(
            (1..=10_000)
                .map(|i| SceneTerrainDisplayLod {
                    outer_half_extent_meters: (i != 10_000).then_some(i as f32 * 0.001),
                    spacing_multiplier: 8,
                })
                .collect(),
        ),
    );
    wait_for_pages(&mut app, |pages| pages.transaction.is_some());
    let ticket = |app: &App| {
        app.world()
            .resource::<SparseHeightPageRuntime>()
            .transaction
            .as_ref()
            .unwrap()
            .ticket
            .unwrap()
    };
    let first = ticket(&app);
    {
        let mut pages = app.world_mut().resource_mut::<SparseHeightPageRuntime>();
        let plan = &mut pages.transaction.as_mut().unwrap().display_identity.plan;
        assert_eq!(plan.bands.len(), 1);
        assert_eq!(plan.authored_lods.len(), 10_000);
        // 仅损坏回执快照末尾的一行，几何、来源和代次均不变。等待帧不会逐值比较；
        // 真正收到回执时必须发现该差异并撤票，不能提前采用或污染完整候选。
        plan.authored_lods[9_998].outer_half_extent_meters = Some(9.9995);
    }
    for _ in 0..4 {
        app.update();
        assert_eq!(ticket(&app), first);
        assert!(
            app.world()
                .resource::<WaterGpuUploadQueue>()
                .has_request(first)
        );
    }
    app.init_resource::<WaterGpuUploadReceipts>().update(); // 纯 ECS 无 RenderApp，按现有立即回执路径结票。
    assert!(
        !app.world()
            .resource::<WaterGpuUploadQueue>()
            .has_request(first)
    );
    assert_eq!(
        app.world()
            .resource::<SceneTerrainDisplayLodStatus>()
            .work
            .display_adoptions,
        adopted
    );

    // 完整候选仍可另行预热。真实改回旧档时，即使票据尚无回执也必须立即撤销。
    app.world_mut().remove_resource::<WaterGpuUploadReceipts>();
    app.update();
    let second = ticket(&app);
    assert_ne!(first, second);
    set_lods(&mut app, None);
    app.update();
    assert!(
        !app.world()
            .resource::<WaterGpuUploadQueue>()
            .has_request(second)
    );
    app.init_resource::<WaterGpuUploadReceipts>().update();
    let pages = app.world().resource::<SparseHeightPageRuntime>();
    assert!(pages.transaction.is_none() && pages.resident_window_is_current());
    assert_eq!(
        app.world()
            .resource::<SceneTerrainDisplayLodStatus>()
            .work
            .display_adoptions,
        adopted
    );
}

#[test]
fn native_asset_mutation_blocks_a_warming_page_set() {
    let (mut app, _, height) = ready_pages_with_events(true);
    let previous = app
        .world()
        .resource::<SparseHeightPageRuntime>()
        .resident_identity
        .clone();
    let adoptions = app
        .world()
        .resource::<SceneTerrainDisplayLodStatus>()
        .work
        .display_adoptions;
    sculpt(&mut app, 0);
    wait_for_pages(&mut app, |pages| pages.transaction.is_some());
    app.update();
    assert_eq!(
        app.world()
            .resource::<SparseHeightPageRuntime>()
            .transaction
            .as_ref()
            .unwrap()
            .observed_frames,
        1
    );
    // 不手发 Modified。下一帧原本就要采用，必须在 Bevy 交付事件前先隔离这份回执。
    app.world_mut()
        .resource_mut::<Assets<SparseHeightManifestAsset>>()
        .get_mut(&height)
        .unwrap()
        .manifest
        .height_bounds = Some([1., -1.]);
    for _ in 0..3 {
        app.update();
        let pages = app.world().resource::<SparseHeightPageRuntime>();
        assert_eq!(pages.resident_identity, previous);
        assert!(pages.authority_source().is_none());
        assert_eq!(
            app.world()
                .resource::<SceneTerrainDisplayLodStatus>()
                .work
                .display_adoptions,
            adoptions
        );
    }
    assert!(
        app.world()
            .resource::<SparseHeightPageRuntime>()
            .transaction
            .is_none()
    );
}

#[test]
fn unprojected_camera_does_not_move_an_adopted_window_without_a_page_request() {
    let (mut app, camera, _) = ready_pages();
    let display = app
        .world()
        .resource::<SparseClipmapRuntime>()
        .display
        .unwrap();
    let before = app.world().get::<Transform>(display).unwrap().translation;
    app.world_mut()
        .resource_mut::<SparseClipmapRuntime>()
        .requested_focus = None;
    app.world_mut().get_mut::<Camera>(camera).unwrap().viewport = None;
    app.world_mut()
        .entity_mut(camera)
        .insert(GlobalTransform::from_translation(Vec3::new(3., 640., 4.)));
    app.add_systems(
        PostUpdate,
        crate::scenes::dynamic_scene::sparse_runtime::follow_sparse_clipmap,
    );
    app.update();
    assert!(
        app.world()
            .resource::<SparseClipmapRuntime>()
            .requested_focus
            .is_none()
    );
    let pages = app.world().resource::<SparseHeightPageRuntime>();
    assert!(pages.resident_window_is_current());
    assert_eq!(
        app.world().get::<Transform>(display).unwrap().translation,
        before
    );
}

#[test]
fn same_revision_live_replacement_rejects_the_previous_page_receipt() {
    let (mut app, _, _) = ready_pages();
    sculpt(&mut app, 0);
    wait_for_pages(&mut app, |pages| pages.transaction.is_some());
    let first = app
        .world()
        .resource::<SparseHeightPageRuntime>()
        .desired
        .clone()
        .unwrap();
    // 同一场景、修订、覆盖块号、数量、极值，只换对应页中的像素。
    sculpt(&mut app, 1);
    let pages = app.world().resource::<SparseHeightPageRuntime>();
    let second = pages.desired.clone().unwrap();
    assert_eq!(first.live_revision, second.live_revision);
    assert_eq!(first.pages, second.pages);
    assert_eq!(first.height_bounds, second.height_bounds);
    assert_ne!(first.manifest_revision, second.manifest_revision);
    assert!(pages.transaction.is_none() && pages.authority_source().is_none());
    wait_for_pages(&mut app, |pages| pages.resident_window_is_current());
    let pages = app.world().resource::<SparseHeightPageRuntime>();
    assert_eq!(pages.resident_identity.as_ref(), Some(&second));
    assert!(pages.authority_source().is_some());

    // 只改旁路实例，或把共享同一根的草稿再次交回，均不能使本窗口的有效任务反复失效。
    let live = app.world().resource::<SparseHeightLiveOverride>().clone();
    let sibling = app.world_mut().spawn_empty().id();
    app.insert_resource(feathrise_scene_core::residency::InstanceResourceTable::<
        SparseHeightLiveOverride,
    > {
        values: [(sibling, SparseHeightLiveOverride::default())].into(),
    });
    app.insert_resource(live);
    app.update();
    let pages = app.world().resource::<SparseHeightPageRuntime>();
    assert_eq!(pages.desired.as_ref(), Some(&second));
    assert!(pages.resident_window_is_current() && pages.task.is_none());
}

#[test]
fn live_epoch_ignores_empty_republishes_but_tracks_removal_and_rollback() {
    let mut pages = SparseHeightPageRuntime::default();
    let spec = SparseHeightSpec::new([-64.; 2], [64.; 2], 0.25, -64., 128.).unwrap();
    let scene = SceneId::parse("MAP-empty-live").unwrap();
    let mut live = SparseHeightLiveOverride::default();
    live.retarget(Some(scene.clone()), 9);
    let empty = live.clone();
    let observe = |pages: &mut SparseHeightPageRuntime, live: &SparseHeightLiveOverride| {
        pages.observe_live_source(live);
        pages.manifest_revision
    };
    let start = observe(&mut pages, &live);
    assert_eq!(observe(&mut pages, &empty), start);
    let tile = SparseHeightTile::blank(&spec, SparseHeightTileKey { x: 0, z: 0 }).unwrap();
    live.publish_tiles(&scene, 9, [Arc::new(tile)]).unwrap();
    let edited = observe(&mut pages, &live);
    assert_ne!(edited, start);
    assert_eq!(observe(&mut pages, &live.clone()), edited);
    let removed = observe(&mut pages, &empty);
    assert_ne!(removed, edited);
    assert_eq!(observe(&mut pages, &empty), removed);
    live.retarget(Some(scene), 8);
    let restored = observe(&mut pages, &live);
    assert_ne!(restored, removed);
    assert_eq!(observe(&mut pages, &live), restored);
}

#[test]
fn same_page_identity_after_missing_material_cannot_revive_a_retired_atlas() {
    let (mut app, _, _) = ready_pages();
    sculpt(&mut app, 0);
    wait_for_pages(&mut app, |pages| pages.transaction.is_some());
    let pages = app.world().resource::<SparseHeightPageRuntime>();
    let first = pages.desired.clone().unwrap();
    let old = pages
        .candidate
        .as_ref()
        .unwrap()
        .atlas
        .as_ref()
        .unwrap()
        .heights
        .id();
    let warmup = pages.transaction.as_ref().unwrap().warmup_entity;
    let display = app
        .world()
        .resource::<SparseClipmapRuntime>()
        .display
        .unwrap();
    let material = app
        .world_mut()
        .entity_mut(display)
        .take::<MeshMaterial3d<ClipmapHeightMaterial>>()
        .unwrap();
    // 地表来源暂时缺席，预热系统不能依靠逐帧检查 page_identity 来察觉中间的撤销。
    let live = app
        .world_mut()
        .remove_resource::<SparseHeightLiveOverride>()
        .unwrap();
    app.init_resource::<SparseHeightLiveOverride>().update();
    assert!(!app.world().resource::<Assets<Image>>().contains(old));
    assert!(
        app.world()
            .resource::<SparseHeightPageRuntime>()
            .transaction
            .is_none()
    );
    assert!(app.world().get_entity(warmup).is_err());
    app.insert_resource(live);
    wait_for_pages(&mut app, |pages| {
        pages
            .candidate
            .as_ref()
            .is_some_and(|c| c.identity == first)
    });
    let pages = app.world().resource::<SparseHeightPageRuntime>();
    let replacement = pages
        .candidate
        .as_ref()
        .unwrap()
        .atlas
        .as_ref()
        .unwrap()
        .heights
        .id();
    assert_ne!(old, replacement);
    app.world_mut().entity_mut(display).insert(material);
    app.update();
    assert_ne!(
        app.world()
            .resource::<SparseHeightPageRuntime>()
            .transaction
            .as_ref()
            .unwrap()
            .warmup_entity,
        warmup
    );
    wait_for_pages(&mut app, |pages| pages.resident_window_is_current());
    let pages = app.world().resource::<SparseHeightPageRuntime>();
    assert_eq!(pages.atlas.as_ref().unwrap().heights.id(), replacement);
}

#[test]
fn invalid_manifest_retires_page_worker_without_replacing_the_display() {
    let (mut app, _, height) = ready_pages();
    let previous = app
        .world()
        .resource::<SparseHeightPageRuntime>()
        .resident_identity
        .clone();
    sculpt(&mut app, 0);
    assert!(
        app.world()
            .resource::<SparseHeightPageRuntime>()
            .task
            .is_some()
    );
    app.world_mut()
        .resource_mut::<Assets<SparseHeightManifestAsset>>()
        .get_mut(&height)
        .unwrap()
        .manifest
        .height_bounds = Some([1., -1.]);
    app.world_mut()
        .write_message(AssetEvent::<SparseHeightManifestAsset>::Modified { id: height.id() });
    app.update();
    wait_for_pages(&mut app, |pages| !pages.background_busy());
    let pages = app.world().resource::<SparseHeightPageRuntime>();
    assert!(pages.desired.is_none() && pages.demand.is_none() && pages.building.is_none());
    assert!(pages.loading.is_none() && pages.prepared.is_none() && pages.candidate.is_none());
    assert_eq!(pages.resident_identity, previous);
}

#[test]
fn reaper_keeps_an_active_page_result_while_upload_is_pending() {
    let (mut app, _, _) = ready_pages();
    let mut pages = app.world_mut().resource_mut::<SparseHeightPageRuntime>();
    let identity = pages.resident_identity.clone().unwrap();
    let spec = pages.spec.clone().unwrap();
    pages.prepared = Some(build_page_set(identity, spec, default(), default(), default()).unwrap());
    let mut schedule = Schedule::default();
    schedule.add_systems(reap_retired_sparse_height_pages);
    schedule.run(app.world_mut());
    let pages = app.world().resource::<SparseHeightPageRuntime>();
    assert!(pages.prepared.is_some() && pages.release_task.is_none());
}

#[test]
fn same_plan_after_camera_handoff_keeps_the_adopted_window_and_phase() {
    let (mut app, camera, _) = ready_pages();
    let old = app
        .world()
        .resource::<SceneTerrainDisplayLodStatus>()
        .clone();
    let previous = app
        .world()
        .resource::<SparseHeightPageRuntime>()
        .resident_identity
        .clone();
    let viewport = app
        .world_mut()
        .get_mut::<Camera>(camera)
        .unwrap()
        .viewport
        .take();
    let id = app
        .world()
        .resource::<SceneContentRegistry>()
        .handles(old.scene_id.as_ref().unwrap())
        .unwrap()
        .manifest
        .id();
    app.world_mut()
        .write_message(AssetEvent::<SceneManifestAsset>::Modified { id });
    app.update();
    assert!(
        !app.world()
            .resource::<SparseHeightPageRuntime>()
            .resident_window_is_current()
    );
    app.world_mut().get_mut::<Camera>(camera).unwrap().viewport = viewport;
    app.update();
    let pages = app.world().resource::<SparseHeightPageRuntime>();
    assert!(pages.resident_window_is_current() && pages.candidate.is_none());
    assert_eq!(pages.resident_identity, previous);
    let current = app.world().resource::<SceneTerrainDisplayLodStatus>();
    assert_eq!(current.phase, old.phase);
    assert_eq!(current.work.display_adoptions, old.work.display_adoptions);

    // 独立宿主尚未装配或临时卸下入口，只暂停需求，不得 panic 或借旧事务提交。
    let jobs = app.world_mut().remove_resource::<HeightPageJobs>().unwrap();
    app.update();
    let pages = app.world().resource::<SparseHeightPageRuntime>();
    assert!(pages.desired.is_none() && pages.authority_source().is_none());
    assert_eq!(pages.resident_identity, previous);
    app.insert_resource(jobs).update();
    let pages = app.world().resource::<SparseHeightPageRuntime>();
    assert!(pages.resident_window_is_current());
    let restored = app.world().resource::<SceneTerrainDisplayLodStatus>();
    assert_eq!(restored.phase, old.phase);
    assert_eq!(restored.work.display_adoptions, old.work.display_adoptions);
}
