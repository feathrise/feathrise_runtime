//! 真实 SpawnScene 到定位传播之间，根仍留在分帧清理队列也不能借用退役批次。
use super::super::{
    components::{PlacementInstanceGate, ScenePlacementInstance},
    source_grounding::{self, SourceGroundSolver, SourceGroundingReady, SourceGroundingRequired},
};
use super::SceneSummary;
use bevy::{
    app::SpawnScene,
    asset::io::embedded::EmbeddedAssetRegistry,
    gltf::{
        GltfPlugin,
        gltf::binary::{Glb, Header},
    },
    prelude::*,
    world_serialization::{
        WorldAsset, WorldAssetRoot, WorldInstance, WorldInstanceSpawner, WorldSerializationPlugin,
    },
};
use feathrise_scene_content::{
    MeshLodMode, MeshLodPolicy, SceneContentHandles, SceneContentRegistry, SceneId,
    SceneManifestAsset, ScenePlacementRecord,
};
use feathrise_scene_model::source_mesh_properties::{
    SourceMeshHeight, SourceMeshProperties, placement_lod,
};
use serde_json::json;

pub(in crate::shared::placement_data) fn source_asset(world: &mut World) -> Handle<WorldAsset> {
    let mut source = World::new();
    source.spawn(SceneSummary {
        ground: true,
        ..default()
    });
    world
        .resource_mut::<Assets<WorldAsset>>()
        .add(WorldAsset::new(source))
}

/// 空地表清单让正式定位系统直接等待传播，不依赖后台任务完成速度。
fn grounding_app() -> (App, SceneId, ScenePlacementRecord) {
    let mut app = App::new();
    app.add_plugins((
        MinimalPlugins,
        AssetPlugin::default(),
        WorldSerializationPlugin,
    ))
    .init_resource::<Assets<SceneManifestAsset>>()
    .insert_resource(SourceGroundSolver(|_, _, _| {
        unreachable!("空地表不应发起几何求解")
    }));
    crate::shared::world_asset_lifecycle::install_world_asset_lifecycle(&mut app);
    source_grounding::install(&mut app);
    let world = app.world_mut();
    let manifest: SceneManifestAsset = serde_json::from_value(serde_json::json!({
        "schema_version": 2, "id":"MAP-ground-life", "display_name":"定位回归",
        "runtime_scene":"data_driven", "world_min":[0,0], "world_max":[4,4], "terrains":[]
    }))
    .unwrap();
    let id = manifest.id.clone();
    let handles = SceneContentHandles {
        manifest: world
            .resource_mut::<Assets<SceneManifestAsset>>()
            .add(manifest),
        characters_path: None,
        portals: default(),
        placements: default(),
        surface: None,
        vegetation: None,
        water: None,
        boundaries: None,
    };
    world.insert_resource(SceneContentRegistry {
        scenes: [(id.clone(), handles)].into(),
        ..default()
    });
    let record: ScenePlacementRecord = serde_json::from_value(serde_json::json!({
        "id":"mesh", "asset_path":"tree.glb", "translation":[0,0,0], "yaw_degrees":0, "scale":[1,1,1]
    })).unwrap();
    (app, id, record)
}

pub(in crate::shared::placement_data) fn grounding_receipt(
    gate: PlacementInstanceGate,
    after_spawn: impl FnOnce(&mut World, Entity),
) -> bool {
    let (mut app, id, record) = grounding_app();
    let world = app.world_mut();
    let handle = source_asset(world);
    let root = world
        .spawn((
            ScenePlacementInstance::new_pending(&id, &record, gate),
            WorldAssetRoot(handle),
            GlobalTransform::IDENTITY,
        ))
        .id();
    world.run_schedule(SpawnScene);
    world.flush();
    assert!(world.get::<SourceGroundingRequired>(root).is_some());
    assert!(world.get::<SourceGroundingReady>(root).is_none());
    after_spawn(world, root);
    world.run_schedule(PostUpdate);
    assert!(world.get::<WorldInstance>(root).is_some());
    world.get::<SourceGroundingReady>(root).is_some()
}

#[test]
fn pending_and_active_batches_can_finish_source_grounding() {
    for active in [false, true] {
        assert!(grounding_receipt(
            PlacementInstanceGate::new(active),
            |world, _| {
                world.run_schedule(Update);
            }
        ));
    }
    // 复用预案被取消，仍由当前活动批次持有的根必须完成定位。
    assert!(grounding_receipt(
        PlacementInstanceGate::new(true),
        |world, root| {
            let candidate = PlacementInstanceGate::new(false);
            let carried = world
                .get::<ScenePlacementInstance>(root)
                .unwrap()
                .carried_to(candidate.clone())
                .unwrap();
            world.entity_mut(root).insert(carried);
            candidate.retire();
            world.run_schedule(Update);
        }
    ));
}

#[test]
fn retired_batch_cannot_publish_a_late_grounding_receipt() {
    for retire_before_drive in [false, true] {
        let gate = PlacementInstanceGate::new(false);
        let ready = grounding_receipt(gate.clone(), |world, _| {
            if retire_before_drive {
                gate.retire();
            }
            world.run_schedule(Update);
            if !retire_before_drive {
                gate.retire();
            }
        });
        assert!(!ready, "退役后，未被销毁的根也不能接收定位完成回执");
    }
}

/// 两个场景共享一份文件。第二个只有空节点，即使带同样的 extras 也不应取得网格策略或前一场景的摘要。
fn publish_glb(app: &App, properties: serde_json::Value) {
    let vertices: Vec<_> = [0_f32, 0., 0., 1., 0., 0., 0., 1., 0.]
        .into_iter()
        .flat_map(f32::to_le_bytes)
        .collect();
    let extras = json!({"feathrise_mesh_properties": properties});
    let document = json!({
        "asset":{"version":"2.0"}, "scene":0, "scenes":[{"nodes":[0]}, {"nodes":[1]}],
        "nodes":[{"mesh":0,"extras":extras}, {"extras":extras}],
        "meshes":[{"primitives":[{"attributes":{"POSITION":0}}]}],
        "buffers":[{"byteLength":vertices.len()}],
        "bufferViews":[{"buffer":0,"byteLength":vertices.len()}],
        "accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3",
            "min":[0,0,0],"max":[1,1,0]}]
    });
    let bytes = Glb {
        header: Header {
            magic: *b"glTF",
            version: 2,
            length: 0,
        },
        json: serde_json::to_vec(&document).unwrap().into(),
        bin: Some(vertices.into()),
    }
    .to_vec()
    .unwrap();
    let path = std::path::Path::new("tree.glb");
    app.world()
        .resource::<EmbeddedAssetRegistry>()
        .insert_asset(path.into(), path, bytes);
}

fn mesh_policy(world: &World, root: Entity) -> Option<&SourceMeshProperties> {
    let instance = world.get::<WorldInstance>(root)?;
    world
        .resource::<WorldInstanceSpawner>()
        .iter_instance_entities(**instance)
        .find_map(|entity| world.get::<SourceMeshProperties>(entity))
}

#[test]
fn shared_glb_reload_only_grounds_live_references_and_clears_removed_overrides() {
    use crate::shared::world_asset_lifecycle::WorldAssetLifecycleIndex;
    use std::time::{Duration, Instant};

    let (mut app, id, mut record) = grounding_app();
    app.add_plugins((TransformPlugin, GltfPlugin::default()))
        .init_asset::<Mesh>()
        .init_asset::<Image>()
        .init_asset::<StandardMaterial>()
        .init_asset::<AnimationClip>()
        .init_asset::<bevy::mesh::skinning::SkinnedMeshInverseBindposes>();
    super::install(
        &mut app,
        feathrise_scene_placement::source_mesh_properties::from_extras,
    );
    app.finish();
    app.cleanup();

    const PATH: &str = "embedded://tree.glb";
    let fixed = json!({"height":{"mode":"fixed_height"}});
    publish_glb(&app, fixed.clone());
    let server = app.world().resource::<AssetServer>().clone();
    let glb = server.load::<Gltf>(PATH);
    let source = server.load::<WorldAsset>("embedded://tree.glb#Scene0");
    let retiring = PlacementInstanceGate::new(true);
    // 两份引用使用不同的 LOD，缺省分别继承摆放，显式 inherit 只覆盖指定通道。
    let custom = MeshLodPolicy {
        display: MeshLodMode::Override(default()),
        collision: MeshLodMode::Disabled,
    };
    let [live, retired] = [
        ("live", PlacementInstanceGate::new(true), Some(custom)),
        ("retired", retiring.clone(), None),
    ]
    .map(|(name, gate, lod)| {
        record.id = name.into();
        record.mesh_lod = lod;
        let placement = ScenePlacementInstance::new_pending(&id, &record, gate);
        app.world_mut()
            .spawn((placement, WorldAssetRoot(source.clone())))
            .id()
    });
    let policies = |world: &World| {
        [live, retired].map(|root| {
            let instance = world.get::<ScenePlacementInstance>(root).unwrap();
            let node = mesh_policy(world, root).unwrap();
            placement_lod(
                instance.mesh_lod_policy(),
                node.display_lod,
                node.collision_lod,
            )
        })
    };
    let wait = |app: &mut App, expected: SourceMeshHeight| {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            app.update();
            let world = app.world();
            if [live, retired].into_iter().all(|root| {
                mesh_policy(world, root).is_some_and(|node| node.height == Some(expected))
            }) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "同源两个实例未重建为 {expected:?}"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        // 穿过 Bevy 的 Added/Modified 合并窗口，并让定位命令走完 Update 和变换传播。
        for _ in 0..4 {
            app.update();
        }
    };
    wait(&mut app, SourceMeshHeight::FixedHeight);
    assert_eq!(policies(app.world()), [custom, default()]);

    // 退役实例尚未物理销毁。Bevy 仍会替换它的节点，但不得给它签发本代贴地回执。
    retiring.retire();
    publish_glb(
        &app,
        json!({
            "height":{"mode":"snap_to_ground"}, "collision":true,
            "display_lod":{"mode":"disabled"}, "collision_lod":{"mode":"inherit"}
        }),
    );
    server.reload(PATH);
    wait(&mut app, SourceMeshHeight::SnapToGround);
    let world = app.world();
    let assets = world.resource::<Assets<WorldAsset>>();
    let scenes = &world.resource::<Assets<Gltf>>().get(&glb).unwrap().scenes;
    assert_eq!(scenes[0], source);
    assert!(super::collision_summary(assets.get(&source).unwrap()).any_enabled);
    let empty = assets.get(&scenes[1]).unwrap();
    assert!(!super::requires_source_grounding(empty));
    assert!(!super::collision_summary(empty).has_overrides);
    let ready = world.get::<SourceGroundingReady>(live).unwrap();
    assert!(ready.0 > 0, "重载后不能复用初载信用");
    assert_eq!(
        world
            .resource::<WorldAssetLifecycleIndex>()
            .current_ready_epoch(live, source.id()),
        Some(ready.0)
    );
    assert!(world.get::<SourceGroundingRequired>(retired).is_none());
    assert!(world.get::<SourceGroundingReady>(retired).is_none());
    assert_eq!(mesh_policy(world, live).unwrap().collision, Some(true));
    let explicit = MeshLodPolicy {
        display: MeshLodMode::Disabled,
        ..default()
    };
    assert_eq!(policies(world), [explicit; 2]);

    publish_glb(&app, fixed);
    server.reload(PATH);
    wait(&mut app, SourceMeshHeight::FixedHeight);
    let world = app.world();
    assert!(world.get::<SourceGroundingRequired>(live).is_none());
    assert!(world.get::<SourceGroundingReady>(live).is_none());
    let asset = world.resource::<Assets<WorldAsset>>().get(&source).unwrap();
    assert!(!super::collision_summary(asset).has_overrides);
    assert_eq!(mesh_policy(world, live).unwrap().collision, None);
    assert_eq!(policies(world), [custom, default()]);
}
