//! 用真实主 GLB 热重载验证暖恢复只采用一份完整的摆放和动画。

use super::*;
use bevy::{
    asset::{AssetEvent, io::{
        AssetReader, AssetReaderError, AssetSourceBuilder, AssetSourceId, PathStream, Reader,
        memory::{Dir, MemoryAssetReader},
    }},
    gltf::GltfPlugin,
    state::app::StatesPlugin,
    world_serialization::WorldAsset,
};
use crate::shared::{
    scene_residency::{ResidentScenePreparation, ResidentScenes, arm_resident_scene_transition,
        mark_resident_document_open, prepare_resident_scene},
    world_asset_lifecycle::WorldAssetLifecycleIndex,
};
use feathrise_scene_content_facade::{SceneContentHandles, SceneContentPlugin, SceneContentRegistry, SCENE_SCHEMA_VERSION};
use feathrise_scene_core::residency::{SceneResidencyActivity, SceneResidencyAppExt};
use serde_json::json;
use std::{
    future::poll_fn, path::Path, sync::{Arc, Mutex}, task::{Poll, Waker}, time::{Duration, Instant},
};

const GLB_PATH: &str = "scenes/MAP-glb-reload/scene.glb";
const MANIFEST_PATH: &str = "scenes/MAP-glb-reload/scene.scene_manifest.json";

#[derive(Default)]
struct ReloadGate {
    reads: usize,
    hold: bool,
    waiter: Option<Waker>,
}

struct StaggeredGlbReader {
    inner: MemoryAssetReader,
    gate: Arc<Mutex<ReloadGate>>,
}

impl AssetReader for StaggeredGlbReader {
    async fn read<'a>(&'a self, path: &'a Path) -> Result<impl Reader + 'a, AssetReaderError> {
        if path == Path::new(GLB_PATH) {
            let park = {
                let mut gate = self.gate.lock().unwrap();
                gate.reads += 1;
                gate.hold && gate.reads > 1
            };
            if park {
                // 两个加载器按正常 AssetServer 顺序工作，只把第二次 IO 完成推迟到后面的帧。
                poll_fn(|cx| {
                    let mut gate = self.gate.lock().unwrap();
                    if !gate.hold { return Poll::Ready(()); }
                    gate.waiter = Some(cx.waker().clone());
                    Poll::Pending
                }).await;
            }
        }
        self.inner.read(path).await
    }

    async fn read_meta<'a>(&'a self, path: &'a Path) -> Result<impl Reader + 'a, AssetReaderError> {
        self.inner.read_meta(path).await
    }

    async fn read_directory<'a>(&'a self, path: &'a Path) -> Result<Box<PathStream>, AssetReaderError> {
        self.inner.read_directory(path).await
    }

    async fn is_directory<'a>(&'a self, path: &'a Path) -> Result<bool, AssetReaderError> {
        self.inner.is_directory(path).await
    }
}

fn glb(scene: &SceneId, origin: f32, end: f32) -> Vec<u8> {
    let bin: Vec<_> = [
        0.0, 1.0,
        origin, 1.0, 0.0, origin, end, 0.0,
    ].into_iter().flat_map(f32::to_le_bytes).collect();
    let mut document = serde_json::to_vec(&json!({
        "asset": {"version": "2.0"}, "scene": 0, "scenes": [{"nodes": [0, 1]}],
        "nodes": [
            {"extras": {"feathrise_scene_id": scene, "feathrise_scene_version": SCENE_SCHEMA_VERSION}},
            {"translation": [origin, 1.0, 0.0], "extras": {"feathrise_id": "lift"},
                "extensions": {"KHR_lights_punctual": {"light": 0}}},
        ],
        "extensionsUsed": ["KHR_lights_punctual"],
        "extensions": {"KHR_lights_punctual": {"lights": [{"type": "point", "intensity": 1.0}]}},
        "buffers": [{"byteLength": bin.len()}],
        "bufferViews": [
            {"buffer": 0, "byteOffset": 0, "byteLength": 8},
            {"buffer": 0, "byteOffset": 8, "byteLength": 24},
        ],
        "accessors": [
            {"bufferView": 0, "componentType": 5126, "count": 2, "type": "SCALAR", "min": [0], "max": [1]},
            {"bufferView": 1, "componentType": 5126, "count": 2, "type": "VEC3"},
        ],
        "animations": [{"name": "lift", "extras": {"feathrise_scene_animation": true, "feathrise_clip_id": "lift"},
            "samplers": [{"input": 0, "output": 1}],
            "channels": [{"sampler": 0, "target": {"node": 1, "path": "translation"}}],
        }],
    })).unwrap();
    document.resize(document.len().next_multiple_of(4), b' ');
    let mut bytes = b"glTF".to_vec();
    bytes.extend(2_u32.to_le_bytes());
    bytes.extend(((28 + document.len() + bin.len()) as u32).to_le_bytes());
    bytes.extend((document.len() as u32).to_le_bytes());
    bytes.extend(b"JSON");
    bytes.extend(document);
    bytes.extend((bin.len() as u32).to_le_bytes());
    bytes.extend(b"BIN\0");
    bytes.extend(bin);
    bytes
}

fn adopted_pose(app: &App) -> Option<(Entity, f32, f32)> {
    let world = app.world();
    let active = world.resource::<ScenePlacementRuntimeState>().active.as_ref()?;
    let (origin, end) = crate::sample_placement_clip(world, *active.roots.first()?, "lift", 1.0).unwrap();
    Some((active.root, origin.translation.x, end.translation.y))
}

#[test]
fn main_glb_reload_waits_for_matching_placement_and_motion_before_staging() {
    let map = SceneId::parse("MAP-glb-reload").unwrap();
    let other = SceneId::parse("MAP-glb-other").unwrap();
    let files = Dir::default();
    files.insert_asset(Path::new(GLB_PATH), glb(&map, 1.0, 3.0));
    files.insert_asset(Path::new(MANIFEST_PATH), serde_json::to_vec(&json!({
        "schema_version": SCENE_SCHEMA_VERSION, "id": map, "display_name": "主 GLB 热加载回归",
        "runtime_scene": "data_driven", "world_min": [0, 0], "world_max": [10, 10], "default_spawn": [0, 0, 0],
    })).unwrap());

    let gate = Arc::new(Mutex::new(ReloadGate::default()));
    let reader_files = files.clone();
    let reader_gate = gate.clone();
    let mut app = App::new();
    app.register_asset_source(AssetSourceId::Default, AssetSourceBuilder::new(move || {
        Box::new(StaggeredGlbReader {
            inner: MemoryAssetReader { root: reader_files.clone() }, gate: reader_gate.clone(),
        })
    }));
    app.add_plugins((MinimalPlugins, AssetPlugin::default(), StatesPlugin, GltfPlugin::default(), SceneContentPlugin))
        .insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(1.0 / 60.0)))
        .init_state::<ScenePhase>()
        .init_asset::<AnimationClip>().init_asset::<Mesh>()
        .init_asset::<StandardMaterial>().init_asset::<WorldAsset>()
        .init_resource::<WorldAssetLifecycleIndex>()
        .init_resource::<ScenePlacementGateEpoch>()
        .insert_resource(crate::PlacementPlanningDriver::new::<feathrise_scene_placement::planning::BatchPlanner>())
        .init_resident_resource::<ScenePlacementRuntimeState>()
        .init_resident_resource::<ScenePlacementRuntimeStatus>()
        .init_resident_resource::<BuildingVegetationClearanceState>()
        .add_message::<crate::ScenePlacementRebuildRequest>();
    crate::shared::scene_residency::install(&mut app);
    crate::register_resident_scene_root::<PlacementStagingRoot>(&mut app);
    app.add_resident_systems(Update, (observe_placement_scene_scope, observe_placement_data_events,
        rebuild_data_driven_placements, cleanup_active_placement_markers, cleanup_retired_placement_plan, cleanup_retired_placement_trees)
        .chain().run_if(in_state(ScenePhase::Active)));
    app.world_mut().resource_mut::<SceneResidencyActivity>().enabled = true;
    app.finish();
    app.cleanup();
    app.update();

    let server = app.world().resource::<AssetServer>().clone();
    let manifest = server.load(MANIFEST_PATH);
    let placements = server.load::<ScenePlacementsAsset>(GLB_PATH);
    let motion = server.load::<SceneMotionAsset>(GLB_PATH);
    app.insert_resource(SceneContentRegistry {
        scenes: [(map.clone(), SceneContentHandles { manifest, placements: placements.clone(), portals: default(),
            characters_path: None, surface: None, vegetation: None, water: None, boundaries: None })].into(),
        ..default()
    });
    app.world_mut().resource_mut::<ActiveDynamicScene>().select(map.clone());
    app.world_mut().resource_mut::<NextState<ScenePhase>>().set(ScenePhase::Active);
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        app.update();
        let status = app.world().resource::<ScenePlacementRuntimeStatus>();
        if status.phase == ScenePlacementRuntimePhase::Ready { break; }
        assert!(Instant::now() < deadline && status.phase != ScenePlacementRuntimePhase::Failed,
            "主 GLB 正式摆放首载应就绪，当前进度：{}", status.detail);
        std::thread::sleep(Duration::from_millis(1));
    }
    for _ in 0..4 { app.update(); }
    let original = adopted_pose(&app).unwrap();
    assert_eq!((original.1, original.2), (1.0, 3.0));
    mark_resident_document_open(app.world_mut(), map.clone());
    let attempt = app.world().resource::<ScenePlacementRuntimeStatus>().attempt_revision;
    let prepare = |app: &mut App, scene: &SceneId, expected| {
        prepare_resident_scene(app.world_mut(), scene.clone(), ScenePhase::Active);
        for _ in 0..8 {
            app.update();
            if app.world().resource::<ResidentScenes>().preparation(scene) == expected { return; }
        }
        panic!("驻留准备未完成");
    };
    prepare(&mut app, &other, ResidentScenePreparation::ColdReady);
    app.world_mut().resource_mut::<ActiveDynamicScene>().select(other);
    arm_resident_scene_transition(app.world_mut());
    app.world_mut().resource_mut::<NextState<ScenePhase>>().set(ScenePhase::Loading);
    app.update();
    app.world_mut().resource_mut::<NextState<ScenePhase>>().set(ScenePhase::Active);
    app.update();
    prepare(&mut app, &map, ResidentScenePreparation::WarmReady);

    let mut documents = app.world().resource::<Messages<AssetEvent<ScenePlacementsAsset>>>().get_cursor_current();
    let mut motions = app.world().resource::<Messages<AssetEvent<SceneMotionAsset>>>().get_cursor_current();
    let mut frame = 0;
    let mut first_candidate = None;
    let mut last_state = None;
    let mut update = |app: &mut App| {
        frame += 1;
        app.update();
        let world = app.world();
        let doc = documents.read(world.resource()).filter(|e| e.is_modified(placements.id()) ||
            e.is_loaded_with_dependencies(placements.id())).copied().collect::<Vec<_>>();
        let animation = motions.read(world.resource()).filter(|e| e.is_modified(motion.id()) ||
            e.is_loaded_with_dependencies(motion.id())).copied().collect::<Vec<_>>();
        let state = world.resource::<ScenePlacementRuntimeState>();
        let candidate = state.staging.as_ref().map(|staging| staging.root);
        let active = adopted_pose(app);
        if let Some((_, origin, end)) = active {
            assert!(matches!((origin, end), (1.0, 3.0) | (2.0, 7.0)),
                "帧 {frame} 的摆放和动画来自不同版本：{origin}, {end}");
        }
        let observed_attempt = world.resource::<ScenePlacementRuntimeStatus>().attempt_revision;
        if let Some(candidate) = candidate { first_candidate.get_or_insert(candidate); }
        let current = (candidate, active, observed_attempt);
        if !doc.is_empty() || !animation.is_empty() || last_state != Some(current) {
            last_state = Some(current);
            println!("frame={frame} placements={doc:?} motion={animation:?} candidate={candidate:?} active={active:?} attempt={observed_attempt}");
        }
    };

    *gate.lock().unwrap() = ReloadGate { hold: true, ..default() };
    files.insert_asset(Path::new(GLB_PATH), glb(&map, 2.0, 7.0));
    server.reload(GLB_PATH);
    let deadline = Instant::now() + Duration::from_secs(5);
    while gate.lock().unwrap().reads < 2 {
        update(&mut app);
        assert!(Instant::now() < deadline, "真实 GLB 重载应同时覆盖兼容摆放和正式同包资产");
        std::thread::sleep(Duration::from_millis(1));
    }
    update(&mut app); // 一侧已入库，另一侧 IO 刻意跨过暖恢复。
    app.world_mut().resource_mut::<ActiveDynamicScene>().select(map.clone());
    arm_resident_scene_transition(app.world_mut());
    app.world_mut().resource_mut::<NextState<ScenePhase>>().set(ScenePhase::Active);
    for _ in 0..8 { update(&mut app); }
    let waiter = {
        let mut gate = gate.lock().unwrap();
        gate.hold = false;
        gate.waiter.take()
    };
    if let Some(waiter) = waiter { waiter.wake(); }
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        update(&mut app);
        if adopted_pose(&app).is_some_and(|(_, origin, end)| (origin, end) == (2.0, 7.0)) { break; }
        assert!(Instant::now() < deadline, "两个真实加载器完成后应采用新坐标和新动画");
        std::thread::sleep(Duration::from_millis(1));
    }
    for _ in 0..8 { update(&mut app); }
    let latest = adopted_pose(&app).unwrap();
    let final_attempt = app.world().resource::<ScenePlacementRuntimeStatus>().attempt_revision;
    assert_eq!((latest, final_attempt), ((first_candidate.unwrap(), 2.0, 7.0), attempt + 1),
        "一次 GLB 保存只发布一次完整候选");
}
