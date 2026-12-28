//! 真实资产句柄参与摆放规划；作者覆盖不得改变正式记录或串到别的场景。

use super::*;
use bevy::asset::AssetApp;
use feathrise_scene_content::ScenePlacementAssetTarget;

#[test]
fn placement_source_resolves_only_the_matching_scene_and_original_path() {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default())).init_asset::<WorldAsset>();
    let server = app.world().resource::<AssetServer>();
    let frozen: Handle<WorldAsset> = server.load("embedded://fixture/frozen.glb#Scene0");
    let scene = SceneId::parse("MAP-source-owner").unwrap();
    let other = SceneId::parse("MAP-source-other").unwrap();
    let mut record = placement_record("source");
    let original = placement_scene_source(server, None, &scene, &record);
    let mut previews = SceneSourcePreviews::default();
    previews.set(scene.clone(), record.asset_path.clone(), frozen.clone()).unwrap();
    assert_eq!(placement_scene_source(server, Some(&previews), &scene, &record).id(), frozen.id());
    assert_eq!(placement_scene_source(server, Some(&previews), &other, &record).id(), original.id());
    record.asset_target = ScenePlacementAssetTarget::Primitive { mesh: 0, primitive: 0, material: None, collision: false };
    assert_eq!(placement_scene_source(server, Some(&previews), &scene, &record).id(), frozen.id());
    record.asset_path = "gltf/different.glb".into();
    assert_ne!(placement_scene_source(server, Some(&previews), &scene, &record).id(), frozen.id());
    record.asset_path = "gltf/test-placement.glb".into();
    record.asset_target = ScenePlacementAssetTarget::DEFAULT_CUBOID;
    assert_eq!(placement_scene_source(server, Some(&previews), &scene, &record).id(), Handle::<WorldAsset>::default().id());
}

#[test]
fn source_set_remove_between_frames_retires_the_real_planning_prefix() {
    use crate::shared::world_asset_lifecycle::WorldAssetLifecycleIndex;
    use feathrise_scene_content::{BuildingPresetRegistry, ResolvedBuildingPresetCatalog, SceneContentHandles,
        SceneContentRegistry, SceneManifestAsset, ScenePlacementsAsset, SCENE_SCHEMA_VERSION};

    let scene = SceneId::parse("MAP-source-epoch").unwrap();
    let manifest: SceneManifestAsset = serde_json::from_value(serde_json::json!({
        "schema_version": SCENE_SCHEMA_VERSION, "id": scene, "display_name": "来源代次",
        "runtime_scene": "data_driven", "world_min": [-10, -10], "world_max": [10, 10], "default_spawn": [0, 0, 0]
    })).unwrap();
    let records: Vec<_> = (0..130).map(|index| placement_record(format!("source-{index}"))).collect();
    let document = ScenePlacementsAsset { schema_version: SCENE_SCHEMA_VERSION, scene_id: scene.clone(), placements: records };
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default()))
        .init_asset::<WorldAsset>().init_asset::<Mesh>().init_asset::<SceneManifestAsset>().init_asset::<ScenePlacementsAsset>()
        .init_resource::<WorldAssetLifecycleIndex>().init_resource::<ScenePlacementGateEpoch>()
        .insert_resource(crate::PlacementPlanningDriver::new::<feathrise_scene_placement::planning::BatchPlanner>())
        .init_resource::<ScenePlacementRuntimeStatus>().init_resource::<BuildingVegetationClearanceState>()
        .init_resource::<SceneSourcePreviews>()
        .insert_resource(State::new(ScenePhase::Active))
        .insert_resource(ActiveDynamicScene { scene_id: Some(scene.clone()) })
        .insert_resource(BuildingPresetRegistry { catalog: default(), revision: 0,
            resolved: ResolvedBuildingPresetCatalog::default(), last_error: None });
    let manifest = app.world_mut().resource_mut::<Assets<SceneManifestAsset>>().add(manifest);
    let placements = app.world_mut().resource_mut::<Assets<ScenePlacementsAsset>>().add(document);
    app.insert_resource(SceneContentRegistry {
        scenes: [(scene.clone(), SceneContentHandles { manifest, placements, portals: default(),
            characters_path: None, surface: None, vegetation: None, water: None, boundaries: None })].into(),
        ..default()
    });
    app.insert_resource(ScenePlacementRuntimeState { active_scene: Some(ScenePhase::Active),
        active_scene_id: Some(scene.clone()), ..default() });
    app.add_systems(Update, rebuild_data_driven_placements);
    app.update(); // 真实规划系统每帧只取得前 128 条，后缀尚未读取。
    let before = app.world().resource::<ScenePlacementRuntimeState>();
    assert_eq!(before.planning.as_ref().unwrap().next_record, 128);
    let attempt = before.revision;
    let frozen: Handle<WorldAsset> = app.world().resource::<AssetServer>().load("embedded://fixture/source.glb#Scene0");
    {
        let mut previews = app.world_mut().resource_mut::<SceneSourcePreviews>();
        previews.set(scene.clone(), "gltf/test-placement.glb".into(), frozen).unwrap();
        previews.remove(&scene, "gltf/test-placement.glb").unwrap();
    }
    app.update(); // 同帧增删不能把旧前缀接到新一帧的剩余记录。
    let state = app.world().resource::<ScenePlacementRuntimeState>();
    assert_ne!(state.source_previews_revision, 0);
    assert_eq!(state.revision, attempt);
    assert!(state.planning.is_none() && state.pending.is_none() && state.retired_plan.is_some());
}
