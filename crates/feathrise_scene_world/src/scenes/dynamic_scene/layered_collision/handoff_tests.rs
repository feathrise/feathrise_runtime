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
    SparseHeightManifestAsset, SparseHeightSessionCrater, SparseHeightTileAsset,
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
            .add_systems(Update, drive_layered_collision);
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
