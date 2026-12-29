//! 体积候选通过生产联合发布系统验证，不能用高度完成代替模型、拾取和物理完成。
use super::*;
use crate::shared::placement_data::terrain_topology_test_support::{
    collision_fixture, install_proxy_observers, physical_collider,
};
use avian3d::prelude::Collider;

fn setup() -> (App, Entity, feathrise_scene_content::ScenePlacementRecord) {
    let mut app = App::new();
    app.add_plugins(MinimalPlugins);
    install_proxy_observers(&mut app);
    let map = SceneId("MAP-volume-publication".into());
    let terrain = app.world_mut().spawn_empty().id();
    let record: feathrise_scene_content::ScenePlacementRecord = serde_json::from_value(serde_json::json!({
        "id":"volume-test","asset_path":"scenes/volume/v.glb","translation":[0,0,0],"yaw_degrees":0,"scale":[1,1,1],
        "terrain_patch":{"sculpted_volume":true,"cutout":{"min":[0,0],"max":[8,8]}}
    })).unwrap();
    let root = app
        .world_mut()
        .spawn((
            Visibility::Hidden,
            GlobalTransform::IDENTITY,
            crate::ScenePlacementInstance::new(&map, &record),
        ))
        .id();
    let shape = Collider::trimesh(
        vec![
            Vec3::ZERO,
            Vec3::new(0., 4., 8.),
            Vec3::new(8., 4., 8.),
            Vec3::new(8., 0., 0.),
        ],
        vec![[0, 1, 2], [0, 2, 3]],
    );
    app.world_mut().entity_mut(root).insert(collision_fixture(
        1,
        shape,
        Arc::from([(root, Handle::default())]),
    ));
    let hole = record
        .terrain_cutout(Rect::from_corners(Vec2::ZERO, Vec2::splat(100.)))
        .unwrap()
        .unwrap();
    app.insert_resource(ActiveDynamicScene {
        scene_id: Some(map.clone()),
    })
    .insert_resource(DynamicSceneRuntimeState {
        active_scene_id: Some(map.clone()),
        root: Some(terrain),
        sparse_height_path: Some("scenes/volume/height.json".into()),
        ..default()
    })
    .insert_resource(TerrainVolumePreviewRequest {
        target: Some(TerrainVolumePreviewTarget {
            scene_id: map,
            entity: root,
            record: record.clone(),
            world_cutout: hole,
            removal: false,
        }),
        ..default()
    })
    .init_resource::<TerrainTopologyRuntime>()
    .init_resource::<StaticTerrainRaytracingSources>()
    .add_systems(
        Update,
        (collect_terrain_topology, publish_terrain_topology).chain(),
    );
    (app, root, record)
}
fn adopt_height(app: &mut App) {
    let holes = app
        .world()
        .resource::<TerrainTopologyRuntime>()
        .desired
        .clone();
    app.world_mut()
        .resource_mut::<TerrainTopologyRuntime>()
        .adopt(holes);
}

fn streamed_collision_app() -> (App, SceneId, Entity) {
    use super::super::{clipmap, layered_collision, resources::DynamicSceneRuntimeStatus, sparse_runtime, volume_stream};
    use bevy::asset::io::{AssetSourceBuilder, AssetSourceId, memory::{Dir, MemoryAssetReader}};
    use feathrise_scene_content::{
        SceneCollisionLodStatus, SceneContentHandles, SceneContentRegistry, SceneManifestAsset, SceneTerrainDisplayLodStatus,
        SparseHeightManifest, SparseHeightSessionCrater, SparseHeightSpec, sparse_height_manifest_asset_path,
    };
    use feathrise_scene_core::{residency::TerrainCollisionRegion, state::ScenePhase};

    let id = SceneId::parse("MAP-volume-collision").unwrap();
    let path = sparse_height_manifest_asset_path(&id);
    let spec = SparseHeightSpec::new([-32.; 2], [32.; 2], 1., -8., 16.).unwrap();
    let height = SparseHeightManifest::empty(id.clone(), spec).unwrap();
    let files = Dir::default();
    files.insert_asset(std::path::Path::new(&path), serde_json::to_vec(&height).unwrap());
    let mut app = App::new();
    app.register_asset_source(AssetSourceId::Default, AssetSourceBuilder::new(move || {
        Box::new(MemoryAssetReader { root: files.clone() })
    }))
    .add_plugins((
        MinimalPlugins, TransformPlugin, bevy::state::app::StatesPlugin,
        bevy::asset::AssetPlugin { watch_for_changes_override: Some(false), ..default() },
        feathrise_scene_content_facade::SceneContentPlugin,
    ))
    .insert_state(ScenePhase::Active)
    .init_asset::<Mesh>()
    .init_resource::<Assets<StandardMaterial>>()
    .init_resource::<DynamicSceneRuntimeState>()
    .init_resource::<DynamicSceneRuntimeStatus>()
    .init_resource::<SparseHeightSessionCrater>()
    .init_resource::<SceneTerrainDisplayLodStatus>()
    .init_resource::<clipmap::SparseHeightPageRuntime>()
    .init_resource::<sparse_runtime::SparseClipmapRuntime>()
    .init_resource::<SceneCollisionLodStatus>()
    .init_resource::<TerrainCollisionRegion>()
    .init_resource::<layered_collision::LayeredCollisionRuntime>()
    .init_resource::<TerrainVolumePreviewRequest>()
    .init_resource::<TerrainTopologyRuntime>()
    .init_resource::<StaticTerrainRaytracingSources>()
    .add_systems(Update, (
        sparse_runtime::drive_sparse_clipmap,
        collect_terrain_topology.in_set(TerrainTopologySystems::Collect),
        layered_collision::drive_layered_collision.in_set(TerrainTopologySystems::Collision),
        publish_terrain_topology.in_set(TerrainTopologySystems::Publish),
    ).chain());
    feathrise_scene_terrain::install(&mut app);
    // 用正式双清单及原生资产通知校验高度。移除显示任务，确保碰撞不依赖网格或 GPU。
    app.world_mut().remove_resource::<feathrise_scene_model::pages::HeightPageJobs>().unwrap();
    sparse_runtime::install_manifest_events(&mut app);
    volume_stream::install(&mut app);
    crate::shared::placement_data::terrain_topology_test_support::install_stream_collision(&mut app);
    // 仅为体积任务提供小型读入结果。跨出 8 米窗口后返回空网格，上传、两种碰撞和撤销走原系统。
    app.world_mut().resource_mut::<volume_stream::Jobs>().start = |pool, _, input, _| {
        pool.spawn(async move {
            let meshes = if input.center[0] == 0 {
                vec![Plane3d::default().mesh().size(4., 4.).build()]
            } else {
                Vec::new()
            };
            Ok(feathrise_scene_model::volume::VolumeBuilt { record: input.record, meshes, fields: default() })
        })
    };
    app.update(); // 先由正式目录插件建立注册表，再装入本图清单。
    let world = app.world_mut();
    let map: SceneManifestAsset = serde_json::from_value(serde_json::json!({
        "schema_version":feathrise_scene_content::SCENE_SCHEMA_VERSION, "id":id,
        "display_name":"体积碰撞联验", "runtime_scene":"data_driven",
        "world_min":[-32,-32], "world_max":[32,32], "default_spawn":[6,0,0],
        "terrain":{"kind":"sparse_clipmap", "glb_path":"", "height_path":path,
            "resolution":[65,65], "base_height":-8, "height_scale":16,
            "collision_lods":[{"max_distance_meters":16,"spacing_multiplier":1}]}
    })).unwrap();
    let manifest = world.resource_mut::<Assets<SceneManifestAsset>>().add(map);
    world.resource_mut::<SceneContentRegistry>().scenes.insert(id.clone(), SceneContentHandles {
        manifest, placements: default(), portals: default(), characters_path: None,
        surface: None, vegetation: None, water: None, boundaries: None,
    });
    world.resource_mut::<ActiveDynamicScene>().select(id.clone());
    let root = world.spawn(Transform::IDENTITY).id();
    world.insert_resource(DynamicSceneRuntimeState {
        active_scene_id: Some(id.clone()), root: Some(root), sparse_height_path: Some(path), ..default()
    });
    let observer = world.spawn((crate::SceneRuntimeObserver, Transform::from_xyz(6., 0., 0.))).id();
    (app, id, observer)
}

#[test]
fn volume_stream_layered_collision_handoff_survives_cancellation_and_removal() {
    use super::super::layered_collision::LayeredCollisionRuntime;
    use super::super::volume_stream::{TerrainVolumeStreamControl, TerrainVolumeStreamStatus};
    use feathrise_scene_core::residency::TerrainCollisionRegion;
    use std::time::{Duration, Instant};

    fn wait(app: &mut App, mut done: impl FnMut(&World) -> bool) {
        let mut shapes = app.world_mut().query::<(&Collider, &GlobalTransform)>();
        let started_ready = app.world().resource::<DynamicSceneRuntimeState>().collision_ready;
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            app.update();
            let world = app.world();
            let topology = world.resource::<TerrainTopologyRuntime>();
            let request = world.resource::<TerrainVolumePreviewRequest>();
            let open = !topology.applied.is_empty();
            let stream = world.resource::<TerrainVolumeStreamStatus>();
            assert!(Instant::now() < deadline, "{} / {}", stream.detail,
                world.resource::<feathrise_scene_content::SceneCollisionLodStatus>().detail);
            let ready = world.resource::<DynamicSceneRuntimeState>().collision_ready;
            assert!(ready || !started_ready, "切换期间不得撤回上一版地面");
            if ready {
                // 每帧查真实形状，洞内只能命中原高度面或下方 2 米的洞底，洞外始终有承托。
                for (x, expected) in [(0.25, if open { 10. } else { 8. }), (3.25, 8.)] {
                    let point = Vec3::new(x, 8., 0.625);
                    let mut hits = shapes.iter(world).filter_map(|(shape, global)| {
                        let ray = avian3d::parry::query::Ray::new(point - global.translation(), Vec3::NEG_Y);
                        shape.shape().cast_local_ray(&ray, 16., false)
                    });
                    assert!((hits.next().expect("缺少承托") - expected).abs() < 0.001);
                    assert!(hits.next().is_none(), "新旧碰撞不能同时承托");
                }
                assert_eq!(topology.surfaces.len(), usize::from(open));
                assert_eq!(world.resource::<StaticTerrainRaytracingSources>().meshes().count(), usize::from(open));
                assert_eq!(request.adopted_root().is_some_and(|r| request.is_adopted(r, false)), open);
                if let Some(target) = &request.target {
                    let visibility = if open { Visibility::Inherited } else { Visibility::Hidden };
                    assert_eq!(world.get::<Visibility>(target.entity), Some(&visibility));
                    assert_eq!(physical_collider(world, target.entity).is_some(), open);
                    if open {
                        assert_eq!(topology.applied.as_ref(), &[target.world_cutout]);
                        assert_eq!(topology.surfaces[0].ray(Vec3::new(0.25, 8., 0.625), Vec3::NEG_Y, 16.), Some(10.));
                    }
                }
                if done(world) { break; }
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    let (mut app, id, observer) = streamed_collision_app();
    let busy = |w: &World| w.resource::<LayeredCollisionRuntime>().background_busy(w.resource());
    let fields = |w: &World, root| Arc::downgrade(&w.get::<crate::VolumeSurfaceFields>(root).unwrap().0);
    wait(&mut app, |w| !busy(w));
    // 只读已加载的句柄，确认首份承托来自当前根的受检高度，且尚无显示计划。
    let world = app.world();
    let runtime = world.resource::<DynamicSceneRuntimeState>();
    let path = runtime.sparse_height_path.as_deref().unwrap();
    let height = world.resource::<AssetServer>()
        .get_handle::<feathrise_scene_content::SparseHeightManifestAsset>(path.to_owned()).unwrap();
    let source = world.resource::<super::super::sparse_runtime::SparseClipmapRuntime>();
    assert!(source.validated_height(&id, runtime.root.unwrap(), path, height.id()));
    assert!(source.desired.is_none() && source.applied.is_none());
    let revision = app.world().resource::<TerrainCollisionRegion>().revision;
    let record = serde_json::from_value(serde_json::json!({
        "id":"volume", "asset_path":"scenes/volume/volume_sculpt/v-test.glb",
        "translation":[0,-2,0], "yaw_degrees":0, "scale":[1,1,1],
        "terrain_patch":{"sculpted_volume":true, "streamed_volume":true, "volume_cell_size":0.25,
            "cutouts":[{"min":[-2,-2],"max":[2,2]}]}
    })).unwrap();
    app.world_mut().resource_mut::<TerrainVolumeStreamControl>().draft = Some((id, record));
    // 从空闲到收到开洞请求，确认后台任务确实占槽。观察者未移动，过期结果不得推进碰撞区修订。
    wait(&mut app, |w| !w.resource::<TerrainTopologyRuntime>().desired.is_empty());
    assert!(busy(app.world()));
    assert!(app.world().resource::<TerrainTopologyRuntime>().applied.is_empty());
    let request = app.world().resource::<TerrainVolumePreviewRequest>();
    assert!(request.adopted_root().is_none());
    let cancelled = request.target.as_ref().unwrap().entity;
    let cancelled_fields = fields(app.world(), cancelled);
    app.world_mut().resource_mut::<TerrainVolumeStreamControl>().editing = true;
    wait(&mut app, |w| {
        let topology = w.resource::<TerrainTopologyRuntime>();
        assert_eq!(w.resource::<TerrainCollisionRegion>().revision, revision);
        assert!(topology.applied.is_empty());
        assert!(w.resource::<TerrainVolumePreviewRequest>().adopted_root().is_none());
        topology.desired.is_empty() && !busy(w)
            && w.get_entity(cancelled).is_err() && cancelled_fields.upgrade().is_none()
    });
    app.world_mut().resource_mut::<TerrainVolumeStreamControl>().editing = false;
    let move_window = |app: &mut App, x, removal| {
        app.world_mut().get_mut::<Transform>(observer).unwrap().translation.x = x;
        let mut pending = false;
        wait(app, |w| {
            let topology = w.resource::<TerrainTopologyRuntime>();
            if topology.desired != topology.applied {
                assert_eq!(topology.desired.is_empty(), removal);
                assert_ne!(topology.applied.is_empty(), removal);
                pending = true;
            }
            let request = w.resource::<TerrainVolumePreviewRequest>();
            // 草稿没有正式摆放修订，须等本根回执与流送任务一起结清。
            request.target.as_ref().is_some_and(|t| request.is_adopted(t.entity, removal))
                && !w.resource::<TerrainVolumeStreamControl>().native_busy
                && w.resource::<TerrainVolumeStreamStatus>().ready
        });
        assert!(pending, "开洞和移除都须经过实际碰撞准备期");
        // 开洞、隐藏和重入都须收到本图本根的回执，草稿采用不能替正式摆放放行首屏。
        let world = app.world();
        let stream = world.resource::<TerrainVolumeStreamStatus>();
        let map = world.resource::<DynamicSceneRuntimeState>();
        assert_eq!((&stream.scene_id, stream.root), (&map.active_scene_id, map.root));
        assert!(stream.placement_revision.is_none() && !stream.ready_for(map, world.resource()));
        world.resource::<TerrainVolumePreviewRequest>().adopted_root().unwrap()
    };
    let first = move_window(&mut app, 6., false);
    assert_ne!(first, cancelled);
    let first_fields = fields(app.world(), first);
    // 空网格借用原根作隐藏移除令牌，重新进入窗口并采用新根后，旧实体和字段才应退役。
    assert_eq!(move_window(&mut app, 9., true), first);
    assert!(first_fields.upgrade().is_some());
    let replacement = move_window(&mut app, 6., false);
    assert_ne!(replacement, first);
    wait(&mut app, |w| {
        assert!(w.resource::<TerrainVolumePreviewRequest>().is_adopted(replacement, false));
        !busy(w) && w.get_entity(first).is_err() && first_fields.upgrade().is_none()
    });
}

#[test]
fn volume_stream_formal_save_keeps_resident_root_and_rebases_formal_generation() {
    use crate::shared::placement_data::terrain_topology_test_support::closing_candidate;
    let (mut app, root, mut record) = setup();
    let patch = record.terrain_patch.as_mut().unwrap();
    patch.streamed_volume = true;
    patch.volume_cell_size = Some(0.25);
    let map = app
        .world()
        .resource::<ActiveDynamicScene>()
        .scene_id
        .clone()
        .unwrap();
    app.world_mut()
        .entity_mut(root)
        .insert(crate::ScenePlacementInstance::new(&map, &record));
    app.world_mut()
        .resource_mut::<TerrainVolumePreviewRequest>()
        .target
        .as_mut()
        .unwrap()
        .record = record;
    app.update();
    adopt_height(&mut app);
    app.update();
    let container = app.world_mut().spawn(Visibility::Hidden).id();
    app.insert_resource(closing_candidate(map, container));
    app.update();
    assert!(app.world().get_entity(root).is_ok());
    assert!(physical_collider(app.world(), root).is_some());
    assert!(
        app.world()
            .resource::<TerrainVolumePreviewRequest>()
            .is_adopted(root, false)
    );
    let topology = app.world().resource::<TerrainTopologyRuntime>();
    assert_eq!(topology.applied_candidate, Some(([4, 9], 0)));
    assert!(!topology.applied.is_empty());
    let placement = app.world().resource::<ScenePlacementRuntimeState>();
    assert!(placement.terrain_holes_applied.is_empty());
    assert_eq!(placement.terrain_mesh_generation, Some([4, 9]));
    {
        let mut state = app.world_mut().resource_mut::<ScenePlacementRuntimeState>();
        state.revision = 10;
        state.pending.as_mut().unwrap().revision = 10;
        state.scene_load.as_mut().unwrap().revision = 10;
        state.staging.as_mut().unwrap().revision = 10;
    }
    app.update();
    assert_eq!(
        app.world().get::<Visibility>(root),
        Some(&Visibility::Inherited)
    );
    assert!(physical_collider(app.world(), root).is_some());
    assert_eq!(
        app.world()
            .resource::<StaticTerrainRaytracingSources>()
            .meshes()
            .count(),
        1
    );
    assert_eq!(
        app.world()
            .resource::<TerrainTopologyRuntime>()
            .applied_candidate,
        Some(([4, 10], 0))
    );
}

#[test]
fn volume_scene_exit_clears_pending_or_active_physics_pick_and_ray_sources() {
    for adopted in [false, true] {
        let (mut app, root, _) = setup();
        app.update();
        if adopted {
            adopt_height(&mut app);
            app.update();
            assert!(physical_collider(app.world(), root).is_some());
        }
        app.add_systems(Last, clear_terrain_topology);
        app.update();
        assert!(app.world().get_entity(root).is_err());
        assert!(physical_collider(app.world(), root).is_none());
        let world = app.world_mut();
        assert_eq!(
            world
                .query_filtered::<Entity, With<Collider>>()
                .iter(world)
                .count(),
            0,
            "离场不得遗留脱离作者根的独立物理实体"
        );
        let topology = app.world().resource::<TerrainTopologyRuntime>();
        assert!(topology.scene_id.is_none() && topology.root.is_none());
        assert!(topology.applied.is_empty() && topology.desired.is_empty());
        assert!(topology.surfaces.is_empty() && topology.volume.pending.is_none());
        assert!(topology.volume.base.is_none());
        assert_eq!(
            app.world()
                .resource::<StaticTerrainRaytracingSources>()
                .meshes()
                .count(),
            0
        );
        let request = app.world().resource::<TerrainVolumePreviewRequest>();
        assert!(request.target.is_none() && request.adopted_root().is_none());
    }
}

#[test]
fn volume_preview_waits_for_height_and_jointly_publishes_mesh_pick_and_physics() {
    let (mut app, root, _) = setup();
    app.update();
    assert!(
        !app.world()
            .resource::<TerrainTopologyRuntime>()
            .desired
            .is_empty()
    );
    assert_eq!(
        app.world().get::<Visibility>(root),
        Some(&Visibility::Hidden)
    );
    assert!(physical_collider(app.world(), root).is_none());
    assert_eq!(
        app.world()
            .resource::<StaticTerrainRaytracingSources>()
            .meshes()
            .count(),
        0
    );
    adopt_height(&mut app);
    app.update();
    assert!(
        app.world()
            .resource::<TerrainVolumePreviewRequest>()
            .is_adopted(root, false)
    );
    assert_eq!(
        app.world().get::<Visibility>(root),
        Some(&Visibility::Inherited)
    );
    assert!(physical_collider(app.world(), root).is_some());
    assert_eq!(
        app.world()
            .resource::<StaticTerrainRaytracingSources>()
            .meshes()
            .count(),
        1
    );
    let query = &app.world().resource::<TerrainTopologyRuntime>().surfaces[0];
    assert!(query.ray(Vec3::new(4., 10., 4.), -Vec3::Y, 100.).is_some());
}

#[test]
fn volume_creation_undo_restores_height_before_removing_pick_rt_and_real_collider() {
    let (mut app, root, _) = setup();
    app.update();
    adopt_height(&mut app);
    app.update();
    app.world_mut()
        .resource_mut::<TerrainVolumePreviewRequest>()
        .target
        .as_mut()
        .unwrap()
        .removal = true;
    app.update();
    assert!(
        app.world()
            .resource::<TerrainTopologyRuntime>()
            .desired
            .is_empty()
    );
    assert!(
        !app.world()
            .resource::<TerrainVolumePreviewRequest>()
            .is_adopted(root, true)
    );
    assert!(physical_collider(app.world(), root).is_some()); // 脚下旧支撑保留到高度面恢复。
    adopt_height(&mut app);
    app.update();
    assert!(
        app.world()
            .resource::<TerrainVolumePreviewRequest>()
            .is_adopted(root, true)
    );
    assert!(physical_collider(app.world(), root).is_none());
    assert!(
        app.world()
            .resource::<TerrainTopologyRuntime>()
            .surfaces
            .is_empty()
    );
    assert_eq!(
        app.world()
            .resource::<StaticTerrainRaytracingSources>()
            .meshes()
            .count(),
        0
    );
    assert_eq!(
        app.world().get::<Visibility>(root),
        Some(&Visibility::Hidden)
    );
}

#[test]
fn volume_pending_hot_reload_is_rejected_even_when_hole_rect_is_unchanged() {
    let (mut app, root, _) = setup();
    app.update();
    app.world_mut()
        .entity_mut(root)
        .remove::<TerrainPatchColliderReady>();
    adopt_height(&mut app);
    app.update();
    let topology = app.world().resource::<TerrainTopologyRuntime>();
    assert!(topology.volume.pending.is_none());
    assert!(topology.desired.is_empty());
    assert!(
        !app.world()
            .resource::<TerrainVolumePreviewRequest>()
            .is_adopted(root, false)
    );
    assert!(physical_collider(app.world(), root).is_none());
    assert_eq!(
        app.world().get::<Visibility>(root),
        Some(&Visibility::Hidden)
    );
}

#[test]
fn volume_cancel_waits_for_height_restoration_and_then_retires_owned_root() {
    let (mut app, root, _) = setup();
    app.update();
    adopt_height(&mut app);
    app.update();
    app.world_mut()
        .resource_mut::<TerrainVolumePreviewRequest>()
        .target = None;
    app.update();
    assert!(physical_collider(app.world(), root).is_some());
    adopt_height(&mut app);
    app.update();
    assert!(app.world().get_entity(root).is_err());
    assert!(
        app.world()
            .resource::<TerrainTopologyRuntime>()
            .applied
            .is_empty()
    );
    assert!(
        app.world()
            .resource::<TerrainVolumePreviewRequest>()
            .adopted_root()
            .is_none()
    );
}

#[test]
fn volume_expanded_coverage_and_undo_replace_formal_holes_with_one_joint_mesh_root() {
    let (mut app, preview, original) = setup();
    let map = app
        .world()
        .resource::<ActiveDynamicScene>()
        .scene_id
        .clone()
        .unwrap();
    let terrain = app
        .world()
        .resource::<DynamicSceneRuntimeState>()
        .root
        .unwrap();
    let bounds = Rect::from_corners(Vec2::splat(-128.), Vec2::splat(128.));
    let old_holes = original.terrain_cutouts(bounds).unwrap();
    let shape = app
        .world()
        .get::<TerrainPatchColliderReady>(preview)
        .unwrap()
        .collider
        .clone();
    let formal = app
        .world_mut()
        .spawn((
            Visibility::Inherited,
            GlobalTransform::IDENTITY,
            crate::ScenePlacementInstance::new(&map, &original),
        ))
        .id();
    app.world_mut().entity_mut(formal).insert(collision_fixture(
        2,
        shape.clone(),
        Arc::from([(formal, Handle::default())]),
    ));
    app.world_mut()
        .entity_mut(formal)
        .insert(crate::shared::placement_data::InstallTerrainPatchCollider);
    let formal_ready = app
        .world()
        .get::<TerrainPatchColliderReady>(formal)
        .unwrap();
    let query = TerrainMeshQuery::new(formal_ready.collider.clone(), Mat4::IDENTITY).unwrap();
    let batch = formal_ready.meshes.clone();
    {
        let mut topology = app.world_mut().resource_mut::<TerrainTopologyRuntime>();
        topology.scene_id = Some(map.clone());
        topology.root = Some(terrain);
        topology.applied = old_holes.clone().into();
        topology.surfaces = Arc::from([query]);
        topology.active_roots = vec![formal];
    }
    app.world_mut()
        .resource_mut::<StaticTerrainRaytracingSources>()
        .batches = vec![batch];
    let mut expanded = original.clone();
    let patch = expanded.terrain_patch.as_mut().unwrap();
    patch.cutout = None;
    patch.cutouts = vec![
        old_holes[0],
        SceneTerrainCutout {
            min: [32., 0.],
            max: [40., 8.],
        },
    ];
    app.world_mut()
        .entity_mut(preview)
        .insert(crate::ScenePlacementInstance::new(&map, &expanded));
    let hole = expanded.terrain_cutout(bounds).unwrap().unwrap();
    {
        let mut request = app
            .world_mut()
            .resource_mut::<TerrainVolumePreviewRequest>();
        let target = request.target.as_mut().unwrap();
        target.record = expanded.clone();
        target.world_cutout = hole;
    }
    app.update();
    assert_eq!(
        app.world()
            .resource::<TerrainTopologyRuntime>()
            .desired
            .as_ref(),
        expanded.terrain_cutouts(bounds).unwrap()
    );
    assert!(physical_collider(app.world(), formal).is_some());
    assert!(physical_collider(app.world(), preview).is_none());
    adopt_height(&mut app);
    app.update();
    assert!(physical_collider(app.world(), formal).is_none());
    assert!(physical_collider(app.world(), preview).is_some());
    assert_eq!(
        app.world()
            .resource::<StaticTerrainRaytracingSources>()
            .meshes()
            .count(),
        1
    );
    assert!(
        !app.world()
            .resource::<TerrainTopologyRuntime>()
            .applied
            .iter()
            .any(|h| h.contains(Vec2::new(20., 4.))),
        "断开覆盖之间保留基础地表"
    );

    let restored = app
        .world_mut()
        .spawn((
            Visibility::Hidden,
            GlobalTransform::IDENTITY,
            crate::ScenePlacementInstance::new(&map, &original),
        ))
        .id();
    app.world_mut()
        .entity_mut(restored)
        .insert(collision_fixture(
            3,
            shape,
            Arc::from([(restored, Handle::default())]),
        ));
    app.world_mut()
        .resource_mut::<TerrainVolumePreviewRequest>()
        .target = Some(TerrainVolumePreviewTarget {
        scene_id: map,
        entity: restored,
        record: original.clone(),
        world_cutout: old_holes[0],
        removal: false,
    });
    app.update();
    assert_eq!(
        app.world()
            .resource::<TerrainTopologyRuntime>()
            .desired
            .as_ref(),
        old_holes
    );
    assert!(
        physical_collider(app.world(), preview).is_some(),
        "撤销扩展须等基础地表恢复"
    );
    adopt_height(&mut app);
    app.update();
    assert!(app.world().get_entity(preview).is_err());
    assert!(physical_collider(app.world(), restored).is_some());
    assert_eq!(
        app.world()
            .resource::<TerrainTopologyRuntime>()
            .applied
            .as_ref(),
        old_holes
    );
    app.world_mut()
        .resource_mut::<TerrainVolumePreviewRequest>()
        .target = None;
    app.update();
    adopt_height(&mut app);
    app.update();
    assert!(physical_collider(app.world(), formal).is_some());
    assert!(app.world().get_entity(restored).is_err());
    assert_eq!(
        app.world()
            .resource::<StaticTerrainRaytracingSources>()
            .meshes()
            .count(),
        1
    );
}
