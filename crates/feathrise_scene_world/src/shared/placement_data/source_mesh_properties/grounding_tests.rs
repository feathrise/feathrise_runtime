//! 真实 SpawnScene 到定位传播之间，根仍留在分帧清理队列也不能借用退役批次。
use super::super::{
    components::{PlacementInstanceGate, ScenePlacementInstance},
    source_grounding::{self, SourceGroundSolver, SourceGroundingReady, SourceGroundingRequired},
};
use super::SceneSummary;
use bevy::{
    app::SpawnScene,
    prelude::*,
    world_serialization::{WorldAsset, WorldAssetRoot, WorldInstance, WorldSerializationPlugin},
};
use feathrise_scene_content::{
    SceneContentHandles, SceneContentRegistry, SceneManifestAsset, ScenePlacementRecord,
};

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
pub(in crate::shared::placement_data) fn grounding_receipt(
    gate: PlacementInstanceGate,
    after_spawn: impl FnOnce(&mut World, Entity),
) -> bool {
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
