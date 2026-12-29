//! 稀疏清单分批校验必须把同句柄换代、错误后修复和旧网格回退放在同一道门后。
use super::*;
use feathrise_scene_content::{
    SceneContentRegistry, SparseHeightMipTileRef, SparseHeightTileKey, SparseHeightTileRef,
};

#[test]
fn collision_height_is_checked_without_display_jobs_or_valid_display_lods() {
    let spec = SparseHeightSpec::new([-64.; 2], [64.; 2], 0.25, -64., 128.).unwrap();
    let (mut app, _, height) = view_tests::refresh_fixture_with_spec(spec);
    let before = app.world().resource::<SparseClipmapRuntime>();
    let scene = before.scene_id.clone().unwrap();
    let root = before.root.unwrap();
    let path = before.path.clone().unwrap();
    let installed = before.applied.clone();
    let map = app
        .world()
        .resource::<SceneContentRegistry>()
        .handles(&scene)
        .unwrap()
        .manifest
        .clone();
    let update = |app: &mut App, accepted: bool| {
        app.world_mut()
            .write_message(AssetEvent::<SceneManifestAsset>::Modified { id: map.id() });
        app.world_mut()
            .write_message(AssetEvent::<SparseHeightManifestAsset>::Modified { id: height.id() });
        app.update();
        let runtime = app.world().resource::<SparseClipmapRuntime>();
        assert_eq!(
            runtime.validated_height(&scene, root, &path, height.id()),
            accepted
        );
        assert!(
            runtime
                .desired_display_plan(&scene, root, &path, height.id())
                .is_none()
        );
        assert_eq!(runtime.applied, installed);
    };
    let jobs = app.world_mut().remove_resource::<HeightPageJobs>().unwrap();
    update(&mut app, true);
    app.world_mut()
        .resource_mut::<Assets<SceneManifestAsset>>()
        .get_mut(&map)
        .unwrap()
        .terrain
        .display_lods = Some(vec![]);
    app.insert_resource(jobs);
    update(&mut app, true); // 空显示列表不合法，高度目录仍可由独立碰撞读取。
    app.world_mut()
        .resource_mut::<Assets<SparseHeightManifestAsset>>()
        .get_mut(&height)
        .unwrap()
        .manifest
        .height_bounds = Some([1., -1.]);
    update(&mut app, false);
    // 两份新清单相互一致，仍不得在同一个已采用旧规格的根上改变格距。
    let changed = SparseHeightSpec::new([-64.; 2], [64.; 2], 0.5, -64., 128.).unwrap();
    app.world_mut()
        .resource_mut::<Assets<SceneManifestAsset>>()
        .get_mut(&map)
        .unwrap()
        .terrain
        .resolution = changed.cells.map(|n| n as u32 + 1);
    {
        let mut assets = app
            .world_mut()
            .resource_mut::<Assets<SparseHeightManifestAsset>>();
        let manifest = &mut assets.get_mut(&height).unwrap().manifest;
        manifest.height_bounds = Some([0., 0.]);
        manifest.spec = changed;
    }
    update(&mut app, false);
}

#[test]
fn native_asset_mutation_cannot_finish_a_stale_checked_prefix() {
    let spec = SparseHeightSpec::new([-4096.; 2], [4096.; 2], 0.125, -64., 128.).unwrap();
    let (mut app, _, height) = view_tests::refresh_fixture_with_events(spec.clone(), true);
    app.update(); // 先消费启动时的 Added。
    let before = app.world().resource::<SparseClipmapRuntime>();
    let installed = before.applied.clone();
    let scene = before.scene_id.clone().unwrap();
    let root = before.root.unwrap();
    let path = before.path.clone().unwrap();
    app.world_mut()
        .resource_mut::<Assets<SparseHeightManifestAsset>>()
        .get_mut(&height)
        .unwrap()
        .manifest
        .tiles = (0..2 * HEIGHT_INDEX_BATCH + 1)
        .map(|i| SparseHeightTileRef {
            key: SparseHeightTileKey {
                x: (i / 256) as u32,
                z: (i % 256) as u32,
            },
            sha256: "a".repeat(64),
        })
        .collect();
    for _ in 0..6 {
        app.update();
        if app.world().resource::<SparseClipmapRuntime>().height_cursor == 2 * HEIGHT_INDEX_BATCH {
            break;
        }
    }
    assert_eq!(
        app.world().resource::<SparseClipmapRuntime>().height_cursor,
        2 * HEIGHT_INDEX_BATCH
    );
    let uploads = app
        .world()
        .resource::<SceneTerrainDisplayLodStatus>()
        .work
        .mesh_uploads;
    // 原句柄、原 Vec、等长替换第一行。最后一行通过也不能给已坏的旧前缀盖章。
    let replace = |app: &mut App, ch: &str| {
        app.world_mut()
            .resource_mut::<Assets<SparseHeightManifestAsset>>()
            .get_mut(&height)
            .unwrap()
            .manifest
            .tiles[0]
            .sha256
            .replace_range(..1, ch);
    };
    replace(&mut app, "Z");
    for _ in 0..3 {
        app.update();
        let runtime = app.world().resource::<SparseClipmapRuntime>();
        assert!(!runtime.validated_height(&scene, root, &path, height.id()));
        assert!(
            runtime
                .desired_display_plan(&scene, root, &path, height.id())
                .is_none()
        );
        assert_eq!(runtime.applied, installed);
        assert_eq!(
            app.world()
                .resource::<SceneTerrainDisplayLodStatus>()
                .work
                .mesh_uploads,
            uploads
        );
    }
    assert_eq!(
        app.world().resource::<SparseClipmapRuntime>().height_cursor,
        0
    );
    replace(&mut app, "a");
    for _ in 0..6 {
        app.update();
        if app.world().resource::<SparseClipmapRuntime>().height_cursor == HEIGHT_INDEX_BATCH {
            break;
        }
    }
    assert_eq!(
        app.world().resource::<SparseClipmapRuntime>().height_cursor,
        HEIGHT_INDEX_BATCH
    );
    // 收口期间暂停一帧，下一帧收到的只是旁路句柄的 Added，本图必须从第二批续验。
    let _other = app
        .world_mut()
        .resource_mut::<Assets<SparseHeightManifestAsset>>()
        .add(SparseHeightManifestAsset {
            manifest: feathrise_scene_content::SparseHeightManifest::empty(scene.clone(), spec)
                .unwrap(),
        });
    app.update();
    assert_eq!(
        app.world().resource::<SparseClipmapRuntime>().height_cursor,
        HEIGHT_INDEX_BATCH
    );
    app.update();
    assert_eq!(
        app.world().resource::<SparseClipmapRuntime>().height_cursor,
        2 * HEIGHT_INDEX_BATCH
    );
    app.update();
    let runtime = app.world().resource::<SparseClipmapRuntime>();
    assert_eq!(runtime.height_cursor, 2 * HEIGHT_INDEX_BATCH + 1);
    assert!(runtime.validated_height(&scene, root, &path, height.id()));
}

#[test]
fn changed_height_index_never_borrows_a_checked_prefix_or_publishes_a_bad_tail() {
    let spec = SparseHeightSpec::new([-4096.; 2], [4096.; 2], 0.125, -64., 128.).unwrap();
    let (mut app, camera, height) = view_tests::refresh_fixture_with_spec(spec);
    let before = app.world().resource::<SparseClipmapRuntime>();
    let previous = before.applied.clone();
    let expected = before.desired.clone().unwrap();
    let path = before.path.clone().unwrap();
    let old_revision = before.display_revision;
    let display = before.display.unwrap();
    app.world_mut()
        .resource_mut::<SparseClipmapRuntime>()
        .requested_focus = None;
    app.world_mut()
        .entity_mut(camera)
        .insert(GlobalTransform::from_translation(Vec3::new(3., 640., 4.)));
    app.add_systems(PostUpdate, follow_sparse_clipmap);

    // 每次原地替换同一句柄的等长清单。只有完整受检后，分页与 GPU 才可使用对应的显示计划。
    let replace = |app: &mut App, bad: Option<usize>| {
        {
            let mut assets = app
                .world_mut()
                .resource_mut::<Assets<SparseHeightManifestAsset>>();
            let manifest = &mut assets.get_mut(&height).unwrap().manifest;
            let sha = |i| {
                if bad == Some(i) {
                    "bad".into()
                } else {
                    "a".repeat(64)
                }
            };
            manifest.tiles = (0..HEIGHT_INDEX_BATCH)
                .map(|i| SparseHeightTileRef {
                    key: SparseHeightTileKey {
                        x: (i / 256) as u32,
                        z: (i % 256) as u32,
                    },
                    sha256: sha(i),
                })
                .collect();
            manifest.mip_tiles = vec![SparseHeightMipTileRef {
                level: 1,
                key: SparseHeightTileKey { x: 0, z: 0 },
                sha256: sha(HEIGHT_INDEX_BATCH),
            }];
        }
        app.world_mut()
            .write_message(AssetEvent::<SparseHeightManifestAsset>::Modified { id: height.id() });
        app.update();
    };
    let blocked = |app: &App, pending: bool| {
        let runtime = app.world().resource::<SparseClipmapRuntime>();
        assert_eq!(runtime.manifest_dirty, pending);
        assert_eq!(
            runtime.height_cursor,
            if pending { HEIGHT_INDEX_BATCH } else { 0 }
        );
        assert!(!runtime.height_valid && runtime.desired.is_none());
        assert!(!runtime.validated_height(&expected.scene_id, expected.root, &path, height.id()));
        assert!(
            runtime
                .desired_display_plan(&expected.scene_id, expected.root, &path, height.id())
                .is_none()
        );
        assert_eq!(runtime.applied, previous);
        assert_eq!(
            app.world().get::<Transform>(display).unwrap().translation,
            Vec3::ZERO
        );
    };
    replace(&mut app, None);
    blocked(&app, true);
    replace(&mut app, Some(0));
    blocked(&app, false); // 如果借用旧游标，受损第一行会漏检。
    replace(&mut app, Some(HEIGHT_INDEX_BATCH));
    blocked(&app, true);
    app.update();
    blocked(&app, false);
    replace(&mut app, None);
    blocked(&app, true);
    app.update();
    let repaired = app.world().resource::<SparseClipmapRuntime>();
    let (_, new_revision) = repaired
        .desired_display_plan(&expected.scene_id, expected.root, &path, height.id())
        .unwrap();
    assert_ne!(new_revision, old_revision);
    assert_eq!(repaired.height_cursor, HEIGHT_INDEX_BATCH + 1);
    assert_eq!(repaired.applied, previous);
}

#[test]
fn verified_height_and_volume_bands_belong_only_to_their_scene_root_and_source() {
    let spec = SparseHeightSpec::new([-64.; 2], [64.; 2], 0.25, -64., 128.).unwrap();
    let (app, _, height) = view_tests::refresh_fixture_with_spec(spec);
    let world = app.world();
    let runtime = world.resource::<SparseClipmapRuntime>();
    let map = runtime.scene_id.as_ref().unwrap();
    let root = runtime.root.unwrap();
    let path = runtime.path.as_deref().unwrap();
    let other_map = SceneId::parse("MAP-another-source").unwrap();
    let other_handle = world
        .resource::<Assets<SparseHeightManifestAsset>>()
        .reserve_handle();
    assert!(runtime.validated_height(map, root, path, height.id()));
    assert!(!runtime.validated_height(map, Entity::PLACEHOLDER, path, height.id()));
    assert!(!runtime.validated_height(map, root, "other", height.id()));
    assert!(!runtime.validated_height(map, root, path, other_handle.id()));
    assert!(!runtime.validated_height(&other_map, root, path, height.id()));
    let applied = &runtime.applied.as_ref().unwrap().plan;
    assert_eq!(
        runtime.volume_display_lods(map, root).unwrap().len(),
        applied.bands.len()
    );
    assert!(
        runtime
            .volume_display_lods(map, Entity::PLACEHOLDER)
            .is_none()
    );
    assert!(runtime.volume_display_lods(&other_map, root).is_none());
}

#[test]
fn sparse_source_checks_legacy_ownership_private_versions_and_cell_overflow() {
    let spec = SparseHeightSpec::new([-64.; 2], [64.; 2], 0.25, -64., 128.).unwrap();
    let (app, _, height) = view_tests::refresh_fixture_with_spec(spec);
    let world = app.world();
    let mut sparse = world
        .resource::<Assets<SparseHeightManifestAsset>>()
        .get(&height)
        .unwrap()
        .clone();
    let scene = sparse.manifest.scene_id.clone();
    let handle = &world
        .resource::<SceneContentRegistry>()
        .handles(&scene)
        .unwrap()
        .manifest;
    let mut map = world
        .resource::<Assets<SceneManifestAsset>>()
        .get(handle)
        .unwrap()
        .clone();
    let mut runtime = SparseClipmapRuntime {
        path: map.terrain.height_path.clone(),
        ..default()
    };
    let check = |runtime: &mut SparseClipmapRuntime,
                 owner: Option<&TerrainId>,
                 map: &SceneManifestAsset,
                 sparse: &SparseHeightManifestAsset| {
        runtime.invalidate_height();
        validate_sparse_manifest(&scene, owner, map, sparse, runtime)
    };
    let primary = TerrainId::legacy();
    let second = TerrainId::parse("second").unwrap();
    assert!(check(&mut runtime, Some(&primary), &map, &sparse).unwrap());
    assert!(check(&mut runtime, Some(&second), &map, &sparse).is_err());
    sparse.manifest.terrain_id = Some(second.clone());
    assert!(check(&mut runtime, Some(&second), &map, &sparse).is_err());
    let version =
        format!("scenes/{scene}/terrains/second/versions/rev-1.scene_height_manifest.json");
    runtime.path = Some(version.clone());
    assert!(check(&mut runtime, Some(&second), &map, &sparse).is_err());
    map.terrain.height_path = Some(version);
    assert!(check(&mut runtime, Some(&second), &map, &sparse).unwrap());
    assert!(check(&mut runtime, Some(&primary), &map, &sparse).is_err());
    sparse.manifest.spec.cells[0] = u64::MAX;
    assert!(check(&mut runtime, Some(&second), &map, &sparse).is_err());
}
