//! 用同根拼接曲线切换复核冷、热布局和已发布的 Avian 碰撞，以及换代时的迟到结果。
use super::*;
use crate::scenes::dynamic_scene::{
    clipmap::stitches::collision_constraints,
    layered_collision::{drive_layered_collision, reap_layered_collision},
};
use avian3d::prelude::Collider;
use feathrise_scene_content::{
    ActiveDynamicScene, ClipmapEdge, ClipmapEdgeProfile, SCENE_SCHEMA_VERSION, SceneContentHandles,
    SceneContentRegistry, SceneManifestAsset, SparseHeightLiveOverride, SparseHeightManifest,
    SparseHeightManifestAsset, SparseHeightMipTileRef, SparseHeightSessionCrater, SparseHeightTileAsset,
};
use std::time::{Duration, Instant};

fn west_bank() -> Request {
    let mut input = (*small_request()).clone();
    input.spec = SparseHeightSpec::new([0., -16.], [512., 16.], 0.125, -8., 16.).unwrap();
    input.anchor = Vec2::ZERO;
    input.lods[1].max_distance_meters = 12.; // 最远块从 x=8 开始，完全不受西侧混合带影响。
    input
}

fn curve(height: f32, stride: u32, width: f32) -> Arc<[ClipmapEdgeProfile]> {
    let mut samples = vec![height; 129];
    samples[81] += 8.; // z=4.25 是外层 0.5 米粗格中点，断开拼接时没有这个节点。
    Arc::from([ClipmapEdgeProfile {
        edge: ClipmapEdge::West,
        step: 0.25,
        blend_width: width,
        collision_stride: stride,
        samples: samples.into(),
    }])
}

#[test]
fn stitch_edits_invalidate_only_the_affected_layout_and_keep_cold_topology() {
    let pool = TaskPoolBuilder::new().num_threads(3).build();
    let mut previous = Arc::new(west_bank());
    let mut layout = Arc::new(warm_layout(&pool, &previous, None));
    for profiles in [
        curve(2., 1, 4.),
        curve(6., 1, 4.),
        curve(6., 2, 4.),
        curve(6., 2, 2.),
        Arc::default(),
    ] {
        let mut next = (*previous).clone();
        next.stitches = Arc::new(collision_constraints(&profiles));
        next.stitch_profiles = profiles;
        let next = Arc::new(next);
        let updated = warm_layout(&pool, &next, Some((previous.clone(), layout.clone())));
        assert!(updated.rebuilt_blocks > 0 && updated.reused_blocks > 0);
        for (key, chunk) in &updated.chunks {
            let old = &layout.chunks[key];
            if chunk.geometry.vertices.iter().all(|v| v.x >= 8.) {
                assert!(Arc::ptr_eq(old, chunk), "曲线变化不应重建远离西侧的块");
            }
            if chunk.geometry.vertices.iter().any(|v| v.x == 0.) {
                assert_ne!(old.plan, chunk.plan, "加载阶段不能复用旧边界形状");
            }
        }
        // 同内容走动才保留在途圆心，边界变化与其它内容换代一样重新取得玩家位置。
        let center = Vec2::X;
        assert_eq!(
            build::select_request_anchor(&next, Some(&previous), center, true, Some(Vec2::ZERO)),
            center
        );
        previous = next;
        layout = Arc::new(updated);
    }
}

/// 测试显式指定当前地形对象。预期归属不从待检查的路径或文件名反推。
#[derive(Resource, Default)]
struct FixtureOwner(Option<feathrise_scene_content::TerrainId>);

/// 独立 CPU 用例只提供当前实例的输入与句柄。校验由正式稀疏来源逻辑完成。
fn fixture_height(
    owner: Res<FixtureOwner>,
    runtime: Res<DynamicSceneRuntimeState>,
    state: Res<LayeredCollisionRuntime>,
    registry: Res<SceneContentRegistry>,
    maps: Res<Assets<SceneManifestAsset>>,
    heights: Res<Assets<SparseHeightManifestAsset>>,
    mut source: ResMut<SparseClipmapRuntime>,
) {
    *source = default();
    let (Some(scene), Some(root), Some(path), Some(handle)) = (
        runtime.active_scene_id.as_ref(),
        runtime.root,
        runtime.sparse_height_path.as_deref(),
        state.manifest.as_ref(),
    ) else {
        return;
    };
    let Some(map) = registry.handles(scene).map(|handles| handles.manifest.id()) else {
        return;
    };
    if let (Some(asset), Some(height)) = (maps.get(map), heights.get(handle)) {
        *source = view_tests::fixture_height_source(
            scene, owner.0.as_ref(), root, path, handle, (map, asset), height,
        );
    }
}

struct Fixture {
    app: App,
    map: Handle<SceneManifestAsset>,
}

impl Fixture {
    fn new() -> Self {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_asset::<SceneManifestAsset>()
            .init_asset::<SparseHeightManifestAsset>()
            .init_asset::<SparseHeightTileAsset>();
        let input = west_bank();
        let manifest = SparseHeightManifest::empty(input.scene_id, input.spec).unwrap();
        let mut fixture = Self::with_manifest(app, manifest, input.lods);
        fixture.settle();
        fixture
    }

    fn with_manifest(
        mut app: App,
        manifest: SparseHeightManifest,
        lods: Vec<SceneCollisionLod>,
    ) -> Self {
        feathrise_scene_terrain::install(&mut app);
        app.init_resource::<SparseHeightLiveOverride>()
            .init_resource::<SparseHeightSessionCrater>()
            .init_resource::<DynamicSceneRuntimeStatus>()
            .init_resource::<SceneCollisionLodStatus>()
            .add_systems(PreUpdate, reap_layered_collision)
            .init_resource::<FixtureOwner>()
            .init_resource::<SparseClipmapRuntime>()
            .add_systems(Update, (fixture_height, drive_layered_collision).chain());
        // 只提供首份内存清单。布局、派发、源签名比较与最终发布都经过真实驱动。
        let spec = &manifest.spec;
        let id = manifest.scene_id.clone();
        let path = manifest.asset_path();
        let scene: SceneManifestAsset = serde_json::from_value(serde_json::json!({
            "schema_version": SCENE_SCHEMA_VERSION, "id": id, "display_name": "拼接回归",
            "runtime_scene": "data_driven", "world_min": spec.world_min, "world_max": spec.world_max,
            "terrain": {
                "kind": "sparse_clipmap", "glb_path": "", "height_path": path,
                "resolution": spec.cells.map(|cells| cells + 1), "base_height": spec.base_height,
                "height_scale": spec.height_scale, "collision_lods": lods
            }
        }))
        .unwrap();
        let world = app.world_mut();
        let root = world.spawn_empty().id();
        let map = world
            .resource_mut::<Assets<SceneManifestAsset>>()
            .add(scene);
        let height = world
            .resource_mut::<Assets<SparseHeightManifestAsset>>()
            .add(SparseHeightManifestAsset { manifest });
        let handles = SceneContentHandles {
            manifest: map.clone(),
            portals: default(),
            placements: default(),
            characters_path: None,
            surface: None,
            vegetation: None,
            water: None,
            boundaries: None,
        };
        app.insert_resource(ActiveDynamicScene {
            scene_id: Some(id.clone()),
        })
        .insert_resource(SceneContentRegistry {
            scenes: BTreeMap::from([(id.clone(), handles)]),
            ..default()
        })
        .insert_resource(DynamicSceneRuntimeState {
            active_scene_id: Some(id.clone()),
            root: Some(root),
            sparse_height_path: Some(path.clone()),
            ..default()
        })
        .insert_resource(LayeredCollisionRuntime {
            scene_id: Some(id),
            root: Some(root),
            path: Some(path),
            manifest: Some(height),
            ..default()
        })
        .insert_resource(TerrainCollisionRegion {
            enabled: true,
            ..default()
        });
        Self { app, map }
    }

    fn state(&self) -> &LayeredCollisionRuntime {
        self.app.world().resource()
    }

    fn edit(&mut self, profiles: Arc<[ClipmapEdgeProfile]>) {
        let mut maps = self
            .app
            .world_mut()
            .resource_mut::<Assets<SceneManifestAsset>>();
        maps.get_mut(&self.map).unwrap().terrain.resolved_stitches = profiles;
    }

    fn advance_until(&mut self, mut done: impl FnMut(&Self) -> bool) {
        self.pump_until(|f| f.state().failed_ticket.is_some() || done(f));
        assert!(
            self.state().failed_ticket.is_none(),
            "{:?}",
            self.app.world().resource::<SceneCollisionLodStatus>()
        );
    }

    fn pump_until(&mut self, mut done: impl FnMut(&Self) -> bool) {
        let start = Instant::now();
        loop {
            self.app.update();
            let state = self.state();
            assert!(state.leases.len() <= 4, "换代不能提前归还源页 IO 槽位");
            if done(self) {
                return;
            }
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "碰撞后台没有排空，{:?}",
                self.app.world().resource::<SceneCollisionLodStatus>()
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn settle(&mut self) {
        self.advance_until(|f| {
            f.state().layout.is_none() && !f.state().background_busy(f.app.world().resource())
        });
        assert_eq!(self.state().applied, self.state().desired);
    }

    fn queue_cooked_result(&mut self, height: f32) {
        self.edit(curve(height, 1, 4.));
        self.wait_for_cooked_result();
    }

    fn wait_for_cooked_result(&mut self) {
        // 测试线程依次等真实布局与烘焙完成。第二份结果仍在单飞槽，下一帧先改变输入再收件。
        for phase in ["布局", "烘焙"] {
            self.advance_until(|f| f.state().task.is_some());
            let task = self.state().task.as_ref().expect(phase);
            let start = Instant::now();
            while !task.is_finished() {
                assert!(start.elapsed() < Duration::from_secs(10), "{phase}未完成");
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }

    fn assert_vertex(&self, x: f32, z: f32, expected: Option<f32>) {
        let mut found = false;
        for resident in self.state().resident.values() {
            let collider = self.app.world().get::<Collider>(resident.entity).unwrap();
            for point in collider.shape().as_trimesh().unwrap().vertices() {
                if point.x == x && point.z == z {
                    assert_eq!(Some(point.y), expected, "跨块顶点 ({x}, {z}) 仍有旧高度");
                    found = true;
                }
            }
        }
        assert_eq!(found, expected.is_some(), "物理节点 ({x}, {z})");
    }
}

#[test]
fn changing_only_stitches_replaces_live_colliders_and_restores_the_original_edge() {
    let mut f = Fixture::new();
    let revision = f.state().manifest_revision;
    f.assert_vertex(0., 4.25, None);
    for (profiles, knot, interior) in [
        (curve(2., 1, 4.), Some(10.), 1.),
        (curve(6., 1, 4.), Some(14.), 3.),
        (curve(6., 2, 4.), Some(6.), 3.),
        (curve(6., 2, 2.), Some(6.), 0.),
        (Arc::default(), None, 0.),
    ] {
        f.edit(profiles);
        f.settle();
        assert_eq!(f.state().manifest_revision, revision);
        let report = f.app.world().resource::<SceneCollisionLodStatus>();
        assert!(report.rebuilt_blocks > 0 && report.rebuilt_blocks < report.resident_blocks);
        f.assert_vertex(0., 4.25, knot);
        f.assert_vertex(2., 0., Some(interior)); // 半宽处平滑混合权重为 0.5，窄带以外恢复平地。
    }
}

#[test]
fn late_cooked_stitch_cannot_publish_after_undo_height_reload_or_scene_exit() {
    let mut f = Fixture::new();
    let original = f.state().applied_layout.clone().unwrap();
    f.queue_cooked_result(2.);
    f.edit(Arc::default());
    f.settle();
    assert!(Arc::ptr_eq(
        &original,
        f.state().applied_layout.as_ref().unwrap()
    ));
    f.assert_vertex(0., 4.25, None);

    f.queue_cooked_result(6.);
    let revision = f.state().manifest_revision;
    let id = f.state().manifest.as_ref().unwrap().id();
    f.app.world_mut().write_message(AssetEvent::Modified { id });
    f.app.update();
    assert_eq!(f.state().manifest_revision, revision + 1);
    assert!(Arc::ptr_eq(
        &original,
        f.state().applied_layout.as_ref().unwrap()
    ));
    f.assert_vertex(0., 4.25, None);
    f.settle();
    assert_eq!(
        f.state().applied.as_ref().unwrap().manifest_revision,
        revision + 1
    );
    f.assert_vertex(0., 4.25, Some(14.));

    f.queue_cooked_result(2.);
    let entities: Vec<_> = f.state().resident.values().map(|r| r.entity).collect();
    // 离开稀疏图后仍运行回收系统，让真实迟到完成值排空，不能在新场景创建物理地面。
    f.app.insert_resource(DynamicSceneRuntimeState::default());
    f.settle();
    assert!(f.state().applied_layout.is_none() && f.state().resident.is_empty());
    assert!(
        entities
            .iter()
            .all(|e| f.app.world().get_entity(*e).is_err())
    );
    assert!(!f.app.world().resource::<TerrainCollisionRegion>().enabled);
}

#[test]
fn terrain_kind_and_root_gaps_revoke_finished_cooks_before_the_source_returns() {
    use feathrise_scene_content::SceneTerrainKind;

    let mut f = Fixture::new();
    let original = f.state().applied_layout.clone().unwrap();
    let root = f.state().root;
    for missing_root in [false, true] {
        f.queue_cooked_result(2.);
        let ticket = f.state().ticket;
        let change = |f: &mut Fixture, restore: bool| {
            let world = f.app.world_mut();
            if missing_root {
                world.resource_mut::<DynamicSceneRuntimeState>().root =
                    if restore { root } else { None };
            } else {
                let mut maps = world.resource_mut::<Assets<SceneManifestAsset>>();
                maps.get_mut(&f.map).unwrap().terrain.kind = if restore {
                    SceneTerrainKind::SparseClipmap
                } else {
                    SceneTerrainKind::Gltf
                };
            }
        };
        change(&mut f, false);
        for _ in 0..2 {
            f.app.update();
            assert_eq!(f.state().ticket, ticket.wrapping_add(1));
            assert!(f.state().desired.is_none());
            assert!(Arc::ptr_eq(
                &original,
                f.state().applied_layout.as_ref().unwrap()
            ));
            f.assert_vertex(0., 4.25, None);
        }
        change(&mut f, true);
        f.edit(Arc::default());
        f.settle();
        assert!(Arc::ptr_eq(
            &original,
            f.state().applied_layout.as_ref().unwrap()
        ));
    }
}

#[test]
fn corrupt_height_identity_revokes_cooking_before_it_can_replace_the_ground() {
    let mut f = Fixture::new();
    let applied = f.state().applied_layout.clone().unwrap();
    let handle = f.state().manifest.clone().unwrap();
    let original = f
        .app
        .world()
        .resource::<Assets<SparseHeightManifestAsset>>()
        .get(&handle)
        .unwrap()
        .manifest
        .clone();
    f.queue_cooked_result(2.);
    let ticket = f.state().ticket;
    for invalid in 0..4 {
        let mut bad = original.clone();
        match invalid {
            0 => bad.spec.cells[0] = u64::MAX,
            1 => bad.spec.cells[1] = u64::MAX,
            2 => {
                // 高度清单自身有效，仍须拒绝与场景总清单不一致的编码空间。
                bad.spec.base_height = -7.;
                bad.validate().unwrap();
            }
            _ => {
                bad.terrain_id = Some(feathrise_scene_content::TerrainId::parse("another").unwrap())
            }
        }
        f.app
            .world_mut()
            .resource_mut::<Assets<SparseHeightManifestAsset>>()
            .get_mut(&handle)
            .unwrap()
            .manifest = bad;
        f.app.update();
        assert_ne!(f.state().ticket, ticket);
        assert!(f.state().desired.is_none() && f.state().layout.is_none());
        assert!(Arc::ptr_eq(
            f.state().applied_layout.as_ref().unwrap(),
            &applied
        ));
        f.assert_vertex(0., 4.25, None);
    }
    f.app
        .world_mut()
        .resource_mut::<Assets<SparseHeightManifestAsset>>()
        .get_mut(&handle)
        .unwrap()
        .manifest = original;
    f.settle();
    f.assert_vertex(0., 4.25, Some(10.));
}

#[test]
fn same_revision_live_page_replacement_rejects_late_cooking_and_settles_once() {
    let mut f = Fixture::new();
    let initial = f.state().applied.clone().unwrap();
    let key = SparseHeightTileKey { x: 0, z: 0 };
    f.app
        .world_mut()
        .resource_mut::<SparseHeightLiveOverride>()
        .retarget(Some(initial.scene_id.clone()), 7);
    // F12 以相同修订替换同一页。保留相同的最高点，排除高度范围改变触发换代。
    let replace = |f: &mut Fixture, height| {
        let mut tile = SparseHeightTile::blank(&initial.spec, key).unwrap();
        tile.set([1, 128], initial.spec.encode_height(8.).unwrap())
            .unwrap();
        tile.set([0, 128], initial.spec.encode_height(height).unwrap())
            .unwrap();
        let tile = Arc::new(tile);
        let mut live = f.app.world_mut().resource_mut::<SparseHeightLiveOverride>();
        live.publish_tiles(&initial.scene_id, 7, [tile.clone()])
            .unwrap();
        assert_eq!((live.revision(), live.tile_count()), (7, 1));
        assert_eq!(live.height_bounds(), Some([0., 8.]));
        tile
    };
    replace(&mut f, 2.);
    f.wait_for_cooked_result();
    let stale = f.state().ticket;
    let current = replace(&mut f, 5.);
    f.app.update();
    assert_ne!(stale, f.state().ticket, "同修订的旧烘焙必须失去发布权");
    assert!(Arc::ptr_eq(&initial, f.state().applied.as_ref().unwrap()));
    assert!(f.state().applied_pages.sources.is_empty());
    f.assert_vertex(0., 0., Some(0.));
    f.settle();
    assert!(Arc::ptr_eq(
        &current,
        &f.state().applied_pages.sources[&key]
    ));
    f.assert_vertex(0., 0., Some(5.));

    // 无在途请求时也必须识别同修订换页，不能以已采用版本复用旧形状。
    let next = replace(&mut f, 3.);
    f.settle();
    assert!(Arc::ptr_eq(&next, &f.state().applied_pages.sources[&key]));
    assert_eq!(f.state().root, Some(initial.root));
    assert_eq!(f.state().manifest_revision, initial.manifest_revision);
    f.assert_vertex(0., 0., Some(3.));
    let ticket = f.state().ticket;
    let same = f.app.world().resource::<SparseHeightLiveOverride>().clone();
    f.app.insert_resource(same); // 共享同一份持久索引，Bevy 资源变更标记本身不能触发重派。
    for _ in 0..4 {
        f.app.update();
        assert_eq!(f.state().ticket, ticket);
        assert!(f.state().task.is_none() && f.state().layout.is_none());
    }
}

#[test]
fn malformed_live_page_keeps_the_last_physical_layout_until_recovery() {
    let mut f = Fixture::new();
    let applied = f.state().applied.clone().unwrap();
    let layout = f.state().applied_layout.clone().unwrap();
    let key = SparseHeightTileKey { x: 0, z: 0 };
    // 同一格距下，另一地形的尾页额外拥有 X 端点。采样完全在页内，不能靠越界错误拒收。
    let wrong = SparseHeightSpec::new([0.; 2], [32.; 2], 0.125, -8., 16.).unwrap();
    let mut tile = SparseHeightTile::blank(&wrong, key).unwrap();
    assert_eq!(tile.shape, [257, 257]);
    assert_eq!(applied.spec.tile_shape(key), Some([256, 257]));
    tile.set([0, 128], wrong.encode_height(6.).unwrap())
        .unwrap();
    let mut live = SparseHeightLiveOverride::default();
    live.retarget(Some(applied.scene_id.clone()), 1);
    live.publish_tiles(&applied.scene_id, 1, [Arc::new(tile)])
        .unwrap();
    f.app.insert_resource(live);
    f.pump_until(|f| {
        assert!(Arc::ptr_eq(&applied, f.state().applied.as_ref().unwrap()));
        f.state().failed_ticket.is_some()
    });
    let report = f.app.world().resource::<SceneCollisionLodStatus>();
    assert!(
        report.detail.contains("碰撞实时高度页"),
        "{}",
        report.detail
    );
    assert!(Arc::ptr_eq(
        &layout,
        f.state().applied_layout.as_ref().unwrap()
    ));
    f.assert_vertex(0., 0., Some(0.));

    let mut correct = SparseHeightTile::blank(&applied.spec, key).unwrap();
    correct
        .set([0, 128], applied.spec.encode_height(3.).unwrap())
        .unwrap();
    f.app
        .world_mut()
        .resource_mut::<SparseHeightLiveOverride>()
        .publish_tiles(&applied.scene_id, 2, [Arc::new(correct)])
        .unwrap();
    f.settle();
    f.assert_vertex(0., 0., Some(3.));
}

#[test]
fn switching_terrain_keeps_four_pending_leases_then_uses_the_new_owner_for_identical_pages() {
    use bevy::asset::{
        AssetPlugin,
        io::{
            AssetSourceBuilder, AssetSourceId,
            memory::{Dir, MemoryAssetReader},
        },
    };
    use feathrise_scene_content::{SparseHeightTileRef, TerrainId};
    use feathrise_scene_content_facade::SceneContentPlugin;
    use std::path::Path;

    let input = request();
    let mut old = SparseHeightManifest::empty(input.scene_id, input.spec).unwrap();
    old.terrain_id = Some(TerrainId::parse("bank-a").unwrap());
    old.height_bounds = Some([0., 2.]);
    let mut new = old.clone();
    new.terrain_id = Some(TerrainId::parse("bank-b").unwrap());
    let files = Dir::default();
    // 相同场景、页坐标和二进制内容，只改变所属地形。第五页必须等待四个在途槽之一释放。
    for (x, z) in [(0, 0), (0, 1), (0, 2), (1, 0), (1, 1)] {
        let key = SparseHeightTileKey { x, z };
        let mut tile = SparseHeightTile::blank(&old.spec, key).unwrap();
        tile.set([0, 0], old.spec.encode_height(2.).unwrap())
            .unwrap();
        let sha256 = tile.sha256();
        for manifest in [&mut old, &mut new] {
            files.insert_asset(
                Path::new(&manifest.tile_asset_path(key, &sha256)),
                tile.encode_bytes(),
            );
            manifest.tiles.push(SparseHeightTileRef {
                key,
                sha256: sha256.clone(),
            });
        }
    }
    let old_path = old.asset_path();
    files.insert_asset(Path::new(&old_path), serde_json::to_vec(&old).unwrap());
    let path = new.asset_path();
    files.insert_asset(Path::new(&path), serde_json::to_vec(&new).unwrap());
    let mut app = App::new();
    app.register_asset_source(
        AssetSourceId::Default,
        AssetSourceBuilder::new(move || {
            Box::new(MemoryAssetReader {
                root: files.clone(),
            })
        }),
    );
    app.add_plugins((
        MinimalPlugins,
        AssetPlugin {
            watch_for_changes_override: Some(false),
            ..default()
        },
        SceneContentPlugin,
    ))
    .init_resource::<Assets<Image>>()
    .init_resource::<Assets<Mesh>>()
    .init_resource::<Assets<StandardMaterial>>();
    app.update(); // 先完成插件的目录初始化，再交给独立测试清单。
    let lods = vec![SceneCollisionLod {
        max_distance_meters: 72.,
        spacing_multiplier: 16,
    }];
    let mut f = Fixture::with_manifest(app, old.clone(), lods);
    f.app.insert_resource(FixtureOwner(old.terrain_id.clone()));
    f.advance_until(|f| f.state().leases.len() == 4);
    let old_handles: Vec<_> = f
        .state()
        .leases
        .iter()
        .map(|(&key, lease)| (key, lease.handle.id()))
        .collect();
    let server = f.app.world().resource::<AssetServer>().clone();
    assert!(
        old_handles
            .iter()
            .all(|(_, id)| server.load_state(*id).is_loading())
    );
    let world = f.app.world_mut();
    let root = world.spawn_empty().id();
    world.insert_resource(FixtureOwner(new.terrain_id.clone()));
    world
        .resource_mut::<Assets<SceneManifestAsset>>()
        .get_mut(&f.map)
        .unwrap()
        .terrain
        .height_path = Some(path.clone());
    let mut runtime = world.resource_mut::<DynamicSceneRuntimeState>();
    runtime.root = Some(root);
    runtime.sparse_height_path = Some(path);
    // 更新场景身份但暂不推进 PreUpdate 的资产回执，确定性覆盖旧地形仍占满 IO 槽的时刻。
    world.run_schedule(Update);
    assert_eq!(f.state().root, Some(root));
    for (key, id) in old_handles {
        assert_eq!(f.state().leases[&key].handle.id(), id);
    }
    assert!(f.state().applied.is_none());

    // 保留根和路径但临时撤走场景选择，没有新布局接收旧页也必须在 IO 完成后释放句柄。
    f.app
        .world_mut()
        .resource_mut::<ActiveDynamicScene>()
        .scene_id = None;
    f.advance_until(|f| f.state().leases.is_empty());
    assert!(f.state().layout.is_none() && f.state().desired.is_none());
    f.app
        .world_mut()
        .resource_mut::<ActiveDynamicScene>()
        .scene_id = Some(new.scene_id.clone());

    // 接收后再查正式资产路径，测试本身不发请求。每一个实际采样源都属于本次采用的地形。
    let verify = |f: &Fixture, manifest: &SparseHeightManifest| {
        let assets = f.app.world().resource::<Assets<SparseHeightTileAsset>>();
        assert_eq!(f.state().applied_pages.sources.len(), 5);
        for page in &manifest.tiles {
            let path = manifest.tile_asset_path(page.key, &page.sha256);
            let handle = server.get_handle::<SparseHeightTileAsset>(path).unwrap();
            let asset = assets.get(&handle).unwrap();
            assert_eq!(asset.terrain_id, manifest.terrain_id);
            assert!(Arc::ptr_eq(
                &asset.tile,
                &f.state().applied_pages.sources[&page.key]
            ));
        }
        f.assert_vertex(32., 32., Some(2.));
    };
    f.advance_until(|f| f.state().applied.is_some());
    verify(&f, &new);
    let from_b = f.state().applied_pages.sources.clone();
    // 只换路径，根和五份文件的摘要均不变。已采用 B 的页不能冒充 A。
    let world = f.app.world_mut();
    world.insert_resource(FixtureOwner(old.terrain_id.clone()));
    world
        .resource_mut::<Assets<SceneManifestAsset>>()
        .get_mut(&f.map)
        .unwrap()
        .terrain
        .height_path = Some(old_path.clone());
    world
        .resource_mut::<DynamicSceneRuntimeState>()
        .sparse_height_path = Some(old_path.clone());
    f.advance_until(|f| f.state().path.as_ref() == Some(&old_path) && f.state().applied.is_some());
    assert_eq!(f.state().root, Some(root));
    verify(&f, &old);
    for (key, tile) in from_b {
        assert!(!Arc::ptr_eq(&tile, &f.state().applied_pages.sources[&key]));
    }
}

use crate::scenes::dynamic_scene::sparse_runtime::{
    SparseClipmapRuntime, drive_sparse_clipmap, view_tests,
};

fn shared_height_fixture(native: bool) -> (Fixture, Handle<SparseHeightManifestAsset>) {
    let spec = SparseHeightSpec::new([-4096.; 2], [4096.; 2], 0.125, -64., 128.).unwrap();
    let (mut app, _, height) = view_tests::refresh_fixture_with_events(spec, native);
    let world = app.world_mut();
    let runtime = world.resource::<DynamicSceneRuntimeState>();
    let id = runtime.active_scene_id.clone().unwrap();
    let root = runtime.root.unwrap();
    let path = runtime.sparse_height_path.clone().unwrap();
    let map = world
        .resource::<SceneContentRegistry>()
        .handles(&id)
        .unwrap()
        .manifest
        .clone();
    world
        .resource_mut::<Assets<SceneManifestAsset>>()
        .get_mut(&map)
        .unwrap()
        .terrain
        .collision_lods = small_request().lods.clone();
    // 显示系统已在夹具内安装。只共享同一个真实来源句柄，碰撞必须等显示校验完整目录。
    app.insert_resource(feathrise_scene_terrain::layered::CHUNK_JOBS)
        .init_resource::<Assets<SparseHeightTileAsset>>()
        .init_resource::<SparseHeightSessionCrater>()
        .init_resource::<SceneCollisionLodStatus>()
        .insert_resource(TerrainCollisionRegion {
            enabled: true,
            ..default()
        })
        .insert_resource(LayeredCollisionRuntime {
            scene_id: Some(id),
            root: Some(root),
            path: Some(path),
            manifest: Some(height.clone()),
            ..default()
        })
        .add_systems(PreUpdate, reap_layered_collision)
        .add_systems(Update, drive_layered_collision.after(drive_sparse_clipmap));
    let mut f = Fixture { app, map };
    // 原生通知要在 PostUpdate 发出。启动帧还没有请求时，单凭后台空闲不能认定首载完成。
    f.advance_until(|f| f.state().applied.is_some());
    f.settle();
    assert!(height_checked(&f, &height));
    (f, height)
}

fn height_checked(f: &Fixture, height: &Handle<SparseHeightManifestAsset>) -> bool {
    let world = f.app.world();
    let runtime = world.resource::<DynamicSceneRuntimeState>();
    world.resource::<SparseClipmapRuntime>().validated_height(
        runtime.active_scene_id.as_ref().unwrap(),
        runtime.root.unwrap(),
        runtime.sparse_height_path.as_deref().unwrap(),
        height.id(),
    )
}

fn sculpt_origin(f: &mut Fixture, revision: u64, meters: f32) {
    let request = f.state().applied.clone().unwrap();
    let key = SparseHeightTileKey { x: 128, z: 128 };
    let mut tile = SparseHeightTile::blank(&request.spec, key).unwrap();
    tile.set([0, 0], request.spec.encode_height(meters).unwrap())
        .unwrap();
    let mut live = f.app.world_mut().resource_mut::<SparseHeightLiveOverride>();
    live.retarget(Some(request.scene_id.clone()), revision);
    live.publish_tiles(&request.scene_id, revision, [Arc::new(tile)])
        .unwrap();
}

fn mip_page(i: u32) -> SparseHeightMipTileRef {
    SparseHeightMipTileRef {
        level: 1,
        key: SparseHeightTileKey { x: i / 128, z: i % 128 },
        sha256: "a".repeat(64),
    }
}

#[test]
fn collision_waits_for_the_shared_height_check_and_rejects_the_old_cook() {
    use feathrise_scene_content::{SceneTerrainDisplayLodPhase, SceneTerrainDisplayLodStatus, TerrainId};
    let (mut f, height) = shared_height_fixture(false);
    let previous = f.state().applied.clone().unwrap();
    let path = f.state().path.clone().unwrap();
    sculpt_origin(&mut f, 1, 3.);
    f.wait_for_cooked_result();
    let stale = f.state().ticket;

    let blocked = |f: &Fixture, pending| {
        assert!(!height_checked(f, &height));
        assert_eq!(
            f.app
                .world()
                .resource::<SparseClipmapRuntime>()
                .manifest_dirty,
            pending
        );
        assert!(f.state().task.is_none() && f.state().layout.is_none());
        assert!(Arc::ptr_eq(&previous, f.state().applied.as_ref().unwrap()));
        f.assert_vertex(0., 0., Some(0.));
    };
    let map_path = |f: &mut Fixture, value| {
        let world = f.app.world_mut();
        world
            .resource_mut::<Assets<SceneManifestAsset>>()
            .get_mut(&f.map)
            .unwrap()
            .terrain
            .height_path = Some(value);
        world.write_message(AssetEvent::<SceneManifestAsset>::Modified { id: f.map.id() });
    };
    // 只注入错误总清单，根、运行时路径及高度句柄不变。撤回已烘焙未接收的旧候选。
    map_path(&mut f, "scenes/wrong.scene_height_manifest.json".to_owned());
    f.app.update();
    assert_ne!(f.state().ticket, stale);
    blocked(&f, false);
    map_path(&mut f, path.clone());
    let inject = |f: &mut Fixture, manifest: &SparseHeightManifest| {
        let world = f.app.world_mut();
        world
            .resource_mut::<Assets<SparseHeightManifestAsset>>()
            .get_mut(&height)
            .unwrap()
            .manifest = manifest.clone();
        world.write_message(AssetEvent::<SparseHeightManifestAsset>::Modified { id: height.id() });
        f.app.update();
    };
    let mut source =
        SparseHeightManifest::empty(previous.scene_id.clone(), previous.spec.clone()).unwrap();
    source.terrain_id = Some(TerrainId::parse("other").unwrap());
    inject(&mut f, &source);
    blocked(&f, false);
    source.terrain_id = None;
    source.spec.cells[0] = u64::MAX;
    inject(&mut f, &source);
    blocked(&f, false);

    // 1024 项首批合法，下一批第一项重复前一批末键。修好后仍要等同长度目录校验完毕。
    source.spec = previous.spec.clone();
    source.mip_tiles = (0..1024).map(mip_page).collect();
    source
        .mip_tiles
        .push(source.mip_tiles.last().unwrap().clone());
    inject(&mut f, &source);
    blocked(&f, true);
    f.app.update();
    blocked(&f, false);
    source.mip_tiles.last_mut().unwrap().key = SparseHeightTileKey { x: 8, z: 0 };
    inject(&mut f, &source);
    blocked(&f, true);
    f.settle();
    assert!(height_checked(&f, &height));
    assert_eq!(
        f.state().applied.as_ref().unwrap().manifest_revision,
        f.state().manifest_revision
    );
    f.assert_vertex(0., 0., Some(3.));

    // 仅总清单的显示档位非法。同一份 1025 项索引必须当帧仍可用，独立碰撞不等显示或 GPU。
    let revision = f.state().manifest_revision;
    let world = f.app.world_mut();
    world
        .resource_mut::<Assets<SceneManifestAsset>>()
        .get_mut(&f.map)
        .unwrap()
        .terrain
        .display_lods = Some(vec![]);
    world.write_message(AssetEvent::<SceneManifestAsset>::Modified { id: f.map.id() });
    sculpt_origin(&mut f, 2, 6.);
    f.app.update();
    let world = f.app.world();
    assert_eq!(
        world.resource::<SceneTerrainDisplayLodStatus>().phase,
        SceneTerrainDisplayLodPhase::Failed
    );
    assert!(height_checked(&f, &height));
    assert!(
        world
            .resource::<SparseClipmapRuntime>()
            .desired_display_plan(&previous.scene_id, previous.root, &path, height.id())
            .is_none()
    );
    assert!(f.state().task.is_some());
    f.settle();
    assert_eq!(f.state().manifest_revision, revision);
    f.assert_vertex(0., 0., Some(6.));
}

#[test]
fn scene_handle_swap_rechecks_a_finished_cook_without_display_jobs() {
    check_scene_handle_swap(false);
}

#[test]
fn scene_handle_swap_revokes_a_cook_even_during_unrelated_height_notifications() {
    check_scene_handle_swap(true);
}

fn check_scene_handle_swap(change_unrelated: bool) {
    let (mut f, height) = shared_height_fixture(true);
    let original = f.map.clone();
    let world = f.app.world_mut();
    world.remove_resource::<feathrise_scene_model::pages::HeightPageJobs>().unwrap();
    let alternate = {
        let mut scenes = world.resource_mut::<Assets<SceneManifestAsset>>();
        let mut other = scenes.get(&original).unwrap().clone();
        other.terrain.base_height += 1.; // 同一场景和路径，但与高度清单的编码空间不符。
        scenes.add(other)
    };
    let unrelated = change_unrelated.then(|| {
        let mut heights = world.resource_mut::<Assets<SparseHeightManifestAsset>>();
        let other = heights.get(&height).unwrap().clone();
        heights.add(other)
    });
    world.resource_mut::<Assets<SparseHeightManifestAsset>>()
        .get_mut(&height).unwrap().manifest.mip_tiles = (0..=1024).map(mip_page).collect();
    // 先让原生通知送达，再等正式高度驱动分两批验完。两份总清单的句柄始终保活。
    f.app.update();
    assert!(!height_checked(&f, &height));
    f.app.update();
    assert!(!height_checked(&f, &height));
    f.advance_until(|f| height_checked(f, &height));
    f.settle();
    let ground = f.state().applied.clone().unwrap();
    sculpt_origin(&mut f, 1, 3.);
    f.wait_for_cooked_result();
    let stale = f.state().ticket;

    // 只改注册表，场景、根、路径和高度清单都不动。没有 Modified 消息可替代句柄比对。
    let select = |f: &mut Fixture, map: &Handle<SceneManifestAsset>| {
        f.app.world_mut().resource_mut::<SceneContentRegistry>()
            .scenes.get_mut(&ground.scene_id).unwrap().manifest = map.clone();
        f.app.update();
        assert_eq!(f.state().manifest_revision, ground.manifest_revision);
    };
    select(&mut f, &alternate);
    assert!(!height_checked(&f, &height));
    assert_ne!(f.state().ticket, stale);
    assert!(f.state().desired.is_none() && f.state().task.is_none());
    assert!(Arc::ptr_eq(&ground, f.state().applied.as_ref().unwrap()));
    f.assert_vertex(0., 0., Some(0.));

    select(&mut f, &original);
    f.advance_until(|f| height_checked(f, &height));
    f.settle();
    assert_eq!(f.state().applied.as_ref().unwrap().manifest_revision, ground.manifest_revision);
    assert!(f.app.world().resource::<SparseClipmapRuntime>().desired.is_none());
    f.assert_vertex(0., 0., Some(3.));

    // 验完 A 后改注册表，下一帧开始前切回 A。旁路清单有未送达的通知也不能掩盖这次换柄。
    let applied = f.state().applied.clone().unwrap();
    sculpt_origin(&mut f, 2, 6.);
    f.wait_for_cooked_result();
    let stale = f.state().ticket;
    assert!(height_checked(&f, &height));
    let id = applied.scene_id.clone();
    let expected = alternate.id();
    let swap = move |mut registry: ResMut<SceneContentRegistry>,
                     mut heights: ResMut<Assets<SparseHeightManifestAsset>>| {
        registry.scenes.get_mut(&id).unwrap().manifest = alternate.clone();
        if let Some(other) = &unrelated {
            heights.get_mut(other).unwrap().manifest.height_bounds = Some([0., 0.]);
        }
    };
    f.app.add_systems(
        Update,
        swap.after(drive_sparse_clipmap)
            .before(drive_layered_collision)
            .run_if(run_once),
    );
    f.app.update();
    let registry = f.app.world().resource::<SceneContentRegistry>();
    assert_eq!(registry.scenes[&applied.scene_id].manifest.id(), expected);
    assert_ne!(f.state().ticket, stale);
    assert!(f.state().desired.is_none() && f.state().task.is_none());
    assert!(Arc::ptr_eq(&applied, f.state().applied.as_ref().unwrap()));
    f.assert_vertex(0., 0., Some(3.));

    select(&mut f, &original);
    f.settle();
    f.assert_vertex(0., 0., Some(6.));
}

#[test]
fn native_height_events_hold_a_finished_cook_and_only_cancel_its_own_source() {
    let (mut f, height) = shared_height_fixture(true);
    let previous = f.state().applied.clone().unwrap();
    let other = {
        let mut assets = f
            .app
            .world_mut()
            .resource_mut::<Assets<SparseHeightManifestAsset>>();
        let asset = assets.get(&height).unwrap().clone();
        assets.add(asset)
    };
    sculpt_origin(&mut f, 1, 3.);
    f.wait_for_cooked_result();
    let stale = f.state().ticket;
    let revision = f.state().manifest_revision;

    // 仅通过 Assets 写入。写入帧的 Update 尚不知道哪份清单改变，不能接收完成值或抢先换票。
    let write = |f: &mut Fixture, target: &Handle<SparseHeightManifestAsset>, bounds| {
        let ticket = f.state().ticket;
        let version = f.state().manifest_revision;
        f.app
            .world_mut()
            .resource_mut::<Assets<SparseHeightManifestAsset>>()
            .get_mut(target)
            .unwrap()
            .manifest
            .height_bounds = Some(bounds);
        f.app.update();
        assert!(!height_checked(f, &height));
        assert_eq!(f.state().ticket, ticket);
        assert_eq!(f.state().manifest_revision, version);
        assert!(Arc::ptr_eq(&previous, f.state().applied.as_ref().unwrap()));
        f.assert_vertex(0., 0., Some(0.));
    };
    write(&mut f, &height, [1., -1.]);
    assert!(f.state().task.as_ref().unwrap().is_finished());
    f.app.update(); // 当前句柄的 Modified 此时才抵达显示和碰撞各自的游标。
    assert!(!height_checked(&f, &height));
    assert_eq!(f.state().manifest_revision, revision + 1);
    assert_ne!(f.state().ticket, stale);
    assert!(f.state().task.is_none() && f.state().layout.is_none());
    assert!(Arc::ptr_eq(&previous, f.state().applied.as_ref().unwrap()));
    f.assert_vertex(0., 0., Some(0.));

    let cancelled = f.state().ticket;
    write(&mut f, &height, [0., 0.]);
    f.wait_for_cooked_result();
    let repaired = f.state().desired.clone().unwrap();
    let ticket = f.state().ticket;
    assert!(height_checked(&f, &height));
    assert_ne!(ticket, cancelled);
    assert_eq!(repaired.manifest_revision, revision + 2);

    // 同图另一份清单也触发一帧暂停。收到旁路事件后直接采用原候选，不重新规划或烘焙。
    write(&mut f, &other, [1., -1.]);
    assert!(f.state().task.as_ref().unwrap().is_finished());
    f.app.update();
    assert!(height_checked(&f, &height));
    assert!(Arc::ptr_eq(&repaired, f.state().applied.as_ref().unwrap()));
    f.settle();
    assert_eq!(f.state().ticket, ticket);
    assert_eq!(f.state().manifest_revision, revision + 2);
    f.assert_vertex(0., 0., Some(3.));
}
