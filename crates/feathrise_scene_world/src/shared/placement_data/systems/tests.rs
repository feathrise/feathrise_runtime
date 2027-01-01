//! 显式placement校验、修订证据与候选原子采用回归。

mod glb_reload;
mod incremental_planning; // 八千记录分帧、换代取消与Scene轮询预算使用独立大规模夹具。
mod author_preview_ownership; // 真实正式候选采用与退役不能吞掉独立作者根或解除其逐根遮蔽。
mod source_previews; // 冻结来源与普通 Scene0/直接图元共用规划解析。
mod source_collision_handoff; // 内外层真实碰撞门在正式候选采用时的交接。

use feathrise_scene_core::residency::{InstanceResMut}; // 每个子场景借用独立状态，父图保留原资源。
use super::*; // 直接验证私有候选辅助函数和组件生命期。
use bevy::asset::AssetPlugin;
use bevy::world_serialization::{WorldAsset, WorldInstance, WorldSerializationPlugin};

const TEST_BUILDING_PRESET_REVISION: u64 = 17; // 候选夹具固定到同一建筑目录快照。

#[test]
fn placement_container_without_scene_scope_is_retired_with_its_scene() {
    use bevy::state::app::StatesPlugin;
    use feathrise_scene_core::residency::{ResidentSceneEntity, SceneResidencyActivity};
    use crate::shared::scene_residency::{close_resident_scene, mark_resident_document_open, ResidentScenes};
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default(), StatesPlugin))
        .init_state::<ScenePhase>()
        .init_resource::<ActiveDynamicScene>()
        .init_resource::<Assets<Image>>();
    crate::shared::scene_residency::install(&mut app);
    crate::register_resident_scene_root::<PlacementStagingRoot>(&mut app);
    app.world_mut().resource_mut::<SceneResidencyActivity>().enabled = true;
    let map = SceneId::parse("MAP-empty-placement-lifetime").unwrap();
    app.world_mut().resource_mut::<ActiveDynamicScene>().select(map.clone());
    app.world_mut().resource_mut::<NextState<ScenePhase>>().set(ScenePhase::Active);
    app.update();
    mark_resident_document_open(app.world_mut(), map.clone());
    let root = app.world_mut().spawn((PlacementStagingRoot, Transform::default(), Visibility::Inherited)).id();
    let child = app.world_mut().spawn((Transform::default(), ChildOf(root))).id();
    app.update();
    assert!(app.world().get::<ResidentSceneEntity>(root).is_some());
    assert!(app.world().get::<DespawnOnExit<ScenePhase>>(root).is_none());
    close_resident_scene(app.world_mut(), map.clone());
    app.world_mut().resource_mut::<NextState<ScenePhase>>().set(ScenePhase::Idle);
    for _ in 0..100 {
        app.update();
        if !app.world().resource::<ResidentScenes>().contains(&map) { break; }
    }
    assert!(app.world().get_entity(root).is_err() && app.world().get_entity(child).is_err(),
        "空候选根与普通子节点必须由同一场景的固定预算回收");
}

#[test]
fn motion_change_during_warm_adoption_keeps_the_original_placement_candidate() {
    assert_warm_change_applies_once("scenes/MAP-warm-motion/scene.scene_manifest.json", WarmAssetChange::Motion);
}

#[test]
fn shared_motion_change_after_warm_capture_budget_keeps_the_original_placement_candidate() {
    assert_warm_change_applies_once("shared/motion/scene.scene_manifest.json", WarmAssetChange::MotionAfterCaptureBudget);
}

#[test]
fn document_change_during_warm_adoption_keeps_the_original_placement_candidate() {
    assert_warm_change_applies_once("scenes/MAP-warm-motion/scene.scene_manifest.json", WarmAssetChange::Document);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WarmAssetChange { Motion, MotionAfterCaptureBudget, Document }

fn assert_warm_change_applies_once(path: &str, change: WarmAssetChange) {
    use bevy::{asset::io::{AssetSourceBuilder, AssetSourceId, memory::{Dir, MemoryAssetReader}},
        state::app::StatesPlugin};
    use crate::shared::scene_residency::{ResidentScenePreparation, ResidentScenes,
        arm_resident_scene_transition, mark_resident_document_open, prepare_resident_scene};
    use crate::shared::world_asset_lifecycle::WorldAssetLifecycleIndex;
    use feathrise_scene_content_facade::{SceneContentHandles, SceneContentPlugin, SceneContentRegistry, SCENE_SCHEMA_VERSION};
    use feathrise_scene_core::residency::{SceneResidencyActivity, SceneResidencyAppExt};
    use std::{path::Path, time::{Duration, Instant}};

    let map = SceneId::parse("MAP-warm-motion").unwrap();
    let other = SceneId::parse("MAP-warm-other").unwrap();
    const UNRELATED_PATH: &str = "shared/other/scene.scene_manifest.json";
    const PLACEMENTS_PATH: &str = "scenes/MAP-warm-motion/placements.scene_placements.json";
    let delayed_capture = change == WarmAssetChange::MotionAfterCaptureBudget;
    let files = Dir::default();
    if change == WarmAssetChange::Document {
        let document = ScenePlacementsAsset { scene_id: map.clone(), ..default() };
        files.insert_asset(Path::new(PLACEMENTS_PATH), serde_json::to_vec(&document).unwrap());
    }
    for (path, scene) in [(path, &map), (UNRELATED_PATH, &other)] {
        files.insert_asset(Path::new(path), serde_json::to_vec(&serde_json::json!({
            "schema_version": SCENE_SCHEMA_VERSION, "id": scene, "display_name": "动画暖采用回归",
            "runtime_scene": "data_driven", "world_min": [0, 0], "world_max": [10, 10],
            "default_spawn": [0, 0, 0]
        })).unwrap());
    }
    let mut app = App::new();
    app.register_asset_source(AssetSourceId::from("warm-fixture"), AssetSourceBuilder::new(move || {
        Box::new(MemoryAssetReader { root: files.clone() })
    }));
    app.add_plugins((MinimalPlugins, AssetPlugin::default(), StatesPlugin, SceneContentPlugin))
        .insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(1.0 / 60.0)))
        .init_state::<ScenePhase>().init_asset::<Mesh>()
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
        rebuild_data_driven_placements, cleanup_retired_placement_plan, cleanup_retired_placement_trees)
        .chain().run_if(in_state(ScenePhase::Active)));
    app.world_mut().resource_mut::<SceneResidencyActivity>().enabled = true;
    app.update(); // 正式目录启动后为本轮测试登记唯一的空摆放文件与实际作者清单。
    let server = app.world().resource::<AssetServer>();
    let manifest = server.load::<SceneManifestAsset>(format!("warm-fixture://{path}"));
    let unrelated_manifest = delayed_capture.then(|| server.load::<SceneManifestAsset>(
        format!("warm-fixture://{UNRELATED_PATH}")));
    let load_motion = |app: &mut App, manifest: &Handle<SceneManifestAsset>| {
        let deadline = Instant::now() + Duration::from_secs(5);
        // 等父清单首载完成后显式持有标签，避免父清单和标签同时重复加载。
        while !app.world().resource::<Assets<SceneManifestAsset>>().contains(manifest.id()) {
            assert!(Instant::now() < deadline, "场景清单未完成初次载入");
            app.update();
            std::thread::sleep(Duration::from_millis(1));
        }
        let motion = app.world().resource::<AssetServer>().load::<SceneMotionAsset>(
            SceneMotionAsset::path(manifest).unwrap());
        while !app.world().resource::<Assets<SceneMotionAsset>>().contains(motion.id()) {
            assert!(Instant::now() < deadline, "场景清单未发布运动标签资产");
            app.update();
            std::thread::sleep(Duration::from_millis(1));
        }
        motion
    };
    let motion = load_motion(&mut app, &manifest);
    let unrelated = unrelated_manifest.as_ref().map(|manifest| load_motion(&mut app, manifest));
    for _ in 0..4 { app.update(); }
    let placements = if change == WarmAssetChange::Document {
        app.world().resource::<AssetServer>().load(format!("warm-fixture://{PLACEMENTS_PATH}"))
    } else {
        app.world_mut().resource_mut::<Assets<ScenePlacementsAsset>>()
            .add(ScenePlacementsAsset { scene_id: map.clone(), ..default() })
    };
    app.insert_resource(SceneContentRegistry {
        scenes: [(map.clone(), SceneContentHandles { manifest, placements: placements.clone(), portals: default(),
            characters_path: None, surface: None, vegetation: None, water: None, boundaries: None })].into(),
        ..default()
    });
    app.world_mut().resource_mut::<ActiveDynamicScene>().select(map.clone());
    app.world_mut().resource_mut::<NextState<ScenePhase>>().set(ScenePhase::Active);
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let status = app.world().resource::<ScenePlacementRuntimeStatus>();
        if status.phase == ScenePlacementRuntimePhase::Ready { break; }
        assert!(Instant::now() < deadline && status.phase != ScenePlacementRuntimePhase::Failed,
            "正式摆放系统应完成初次空批次采用，当前进度：{}", status.detail);
        app.update();
        std::thread::sleep(Duration::from_millis(1));
    }
    mark_resident_document_open(app.world_mut(), map.clone());
    let attempt = app.world().resource::<ScenePlacementRuntimeStatus>().attempt_revision;
    let prepare = |app: &mut App, target: &SceneId, expected| {
        prepare_resident_scene(app.world_mut(), target.clone(), ScenePhase::Active);
        for _ in 0..8 {
            app.update();
            if app.world().resource::<ResidentScenes>().preparation(target) == expected { return; }
        }
        panic!("驻留准备未完成");
    };
    prepare(&mut app, &other, ResidentScenePreparation::ColdReady);
    app.world_mut().resource_mut::<ActiveDynamicScene>().select(other.clone());
    arm_resident_scene_transition(app.world_mut());
    app.world_mut().resource_mut::<NextState<ScenePhase>>().set(ScenePhase::Loading);
    app.update();
    app.world_mut().resource_mut::<NextState<ScenePhase>>().set(ScenePhase::Active);
    app.update();
    mark_resident_document_open(app.world_mut(), other);

    prepare(&mut app, &map, ResidentScenePreparation::WarmReady);
    if let Some(unrelated) = unrelated.as_ref() {
        let mut assets = app.world_mut().resource_mut::<Assets<SceneMotionAsset>>();
        // 真实修改占满本帧128条采集额度，随后同一共享源的更新仍通过原生通道到达。
        for _ in 0..128 { assets.get_mut(unrelated).unwrap().authoritative ^= true; }
    }
    let publish = |app: &mut App, authoritative| {
        if change == WarmAssetChange::Document {
            // 同一句柄的资产替换会发布真正的 Modified，源文件归属由夹具路径登记。
            let mut assets = app.world_mut().resource_mut::<Assets<ScenePlacementsAsset>>();
            let document = assets.get(&placements).unwrap().clone();
            assets.insert(placements.id(), document).unwrap();
        } else {
            app.world_mut().resource_mut::<Assets<SceneMotionAsset>>().get_mut(&motion).unwrap().authoritative = authoritative;
        }
    };
    publish(&mut app, true);
    app.update(); // PostUpdate 发布真实 Modified，随后暖采用帧的 PreUpdate 把它记入原场景回放。
    app.world_mut().resource_mut::<ActiveDynamicScene>().select(map.clone());
    arm_resident_scene_transition(app.world_mut());
    app.world_mut().resource_mut::<NextState<ScenePhase>>().set(ScenePhase::Active);
    app.update();
    let candidate_root = |app: &App| {
        app.world().resource::<ScenePlacementRuntimeState>().staging.as_ref().map(|staging| staging.root)
    };
    let first = candidate_root(&app);
    assert_eq!(first.is_some(), delayed_capture, "预算外消息应直达，已采集修改由暖回放接管");
    app.update();
    let candidate = first.or_else(|| candidate_root(&app)).expect("热更必须创建一次真实隐藏候选");
    app.update();
    assert_eq!(app.world().resource::<ScenePlacementRuntimeState>().active.as_ref().unwrap().root, candidate,
        "暖采用期的一次真实变更必须采用最初启动的隐藏候选");
    assert_eq!(app.world().resource::<ScenePlacementRuntimeStatus>().attempt_revision, attempt + 1);

    // 同一句柄的下一条原生消息拥有新序号，不能被暖采用水位永久屏蔽。
    publish(&mut app, false);
    for _ in 0..3 { app.update(); }
    assert_eq!(app.world().resource::<ScenePlacementRuntimeStatus>().attempt_revision, attempt + 2);
    assert_ne!(app.world().resource::<ScenePlacementRuntimeState>().active.as_ref().unwrap().root, candidate);
}

#[test]
fn placement_paths_stay_inside_assets_and_use_scene_formats() {
    assert!(validate_asset_path("gltf/树木/tree.glb"));
    assert!(validate_asset_path("scenes/MAP-1/private.gltf"));
    assert!(validate_asset_path("root1://models/山..谷/tree#青.gltf"));
    for invalid in ["root0://tree.glb", "root01://tree.glb", "root+1://tree.glb", "root1://../tree.glb",
        "root1:///tree.glb", "root1://root2://tree.glb", "file://tree.glb", "root1://tree#青.gltf#Scene0"] {
        assert!(!validate_asset_path(invalid), "{invalid}");
    }
    assert!(!validate_asset_path("../secret.glb"));
    assert!(!validate_asset_path("textures/tree.png"));
}

#[test]
fn placement_attempt_revision_advances_before_a_candidate_can_become_ready() {
    let mut state = ScenePlacementRuntimeState::default();
    let mut status = ScenePlacementRuntimeStatus::default();

    begin_placement_revision(&mut state, &mut status);

    assert_eq!(state.revision, 1); // 私有候选取得本次完整构建身份。
    assert_eq!(status.attempt_revision, 1); // 保存门可立即区分发布后的新尝试。
    assert_eq!(status.progress_revision, 1); // 新计划尝试同时形成一次真实停滞门推进。
    assert_eq!(status.revision, 0); // 公开采用修订只能由完整候选原子替换后推进。
}

#[test]
fn world_asset_root_retirement_completes_pending_placement_invalidation() {
    use super::super::resources::PlacementSceneLoadTracker;
    use crate::shared::world_asset_lifecycle::{
        WORLD_ASSET_ROOT_INVALIDATION_BUDGET_PER_FRAME, WorldAssetLifecycleSystems,
        install_world_asset_lifecycle,
    };

    let mut app = App::new();
    app.add_plugins((
        MinimalPlugins,
        AssetPlugin::default(),
        WorldSerializationPlugin,
    ))
    .init_resource::<ScenePlacementRuntimeStatus>();
    install_world_asset_lifecycle(&mut app);
    let (other_asset, asset) = {
        let mut assets = app.world_mut().resource_mut::<Assets<WorldAsset>>();
        (
            assets.add(WorldAsset::new(World::new())),
            assets.add(WorldAsset::new(World::new())),
        )
    };
    let retired = app.world_mut().spawn_empty().id();
    let staging = app.world_mut().spawn((PlacementStagingRoot, Visibility::Hidden)).id();
    app.world_mut().spawn((WorldAssetRoot(other_asset.clone()), PlacementPendingInstance));
    let roots: Vec<_> = (0..WORLD_ASSET_ROOT_INVALIDATION_BUDGET_PER_FRAME)
        .map(|_| {
            app.world_mut().spawn((
                WorldAssetRoot(asset.clone()),
                PlacementPendingInstance,
                ChildOf(retired),
            )).id()
        })
        .collect();
    app.insert_resource(ScenePlacementRuntimeState {
        scene_load: Some(PlacementSceneLoadTracker {
            generation: 1,
            revision: 1,
            placement_ids: Default::default(),
            scene_ids: [asset.id()].into(),
            ready_scene_ids: [asset.id()].into(),
            queued_scene_ids: Default::default(),
            scene_checks: Default::default(),
        }),
        staging: Some(PlacementStaging {
            root: staging,
            gate: PlacementInstanceGate::new(false),
            generation: 1,
            revision: 1,
            direct_mesh: None,
            direct_built: false,
            reuse: Default::default(),
            terrain_roots: Vec::new(),
            primitive_collision_roots: Vec::new(),
            roots: Vec::new(),
            building_preset_revision: TEST_BUILDING_PRESET_REVISION,
            building_clearances: BuildingVegetationClearanceState::empty_regions(),
            building_clearance_floor_heights: Default::default(),
            next_plan: 0,
            ready_roots: Default::default(),
            blocked_scene_assets: Default::default(),
            total_instances: 1,
            container_observed: true,
            eligibility_epoch: 0,
            verification_epoch: 0,
            verification_cursor: 0,
        }),
        ..Default::default()
    });
    app.update();
    {
        let mut assets = app.world_mut().resource_mut::<Assets<WorldAsset>>();
        assert!(assets.remove(other_asset.id()).is_some());
        assert!(assets.remove(asset.id()).is_some());
    }
    app.update(); // 真实 Assets 在 PostUpdate 发出删除通知，下一帧的 Update 才消费。
    app.world_mut().resource_mut::<ScenePlacementRuntimeState>()
        .retired_trees.push_back(PlacementTreeCleanup::new(retired, roots.clone()));
    app.add_systems(Update,
        cleanup_retired_placement_trees.after(WorldAssetLifecycleSystems::InvalidateRoots));
    app.update(); // 另一资产用掉一个撤销额度，退役系统仍能在本帧注销全部目标根。

    let blocked = |app: &App| app.world().resource::<ScenePlacementRuntimeState>()
        .staging.as_ref().unwrap().blocked_scene_assets.get(&asset.id()).copied();
    assert_eq!(blocked(&app), Some(1));
    assert!(roots.iter().all(|&root| app.world().get::<WorldAssetRoot>(root).is_none()));
    app.update();
    assert_eq!(blocked(&app), None, "最后一根退役后仍须交付原资产代次的撤销回执");
}

#[test]
fn world_asset_lifecycle_revokes_ready_credit_before_candidate_finish() {
    let mut app = App::new();
    app.add_plugins((
        MinimalPlugins,
        AssetPlugin::default(),
        WorldSerializationPlugin,
    )); // 用Bevy公开Spawner真实生成两个不可伪造的InstanceId。
    let (first, second) = {
        let mut assets = app.world_mut().resource_mut::<Assets<WorldAsset>>();
        (
            assets.add(WorldAsset::new(World::new())),
            assets.add(WorldAsset::new(World::new())),
        )
    };
    let staging_root = app
        .world_mut()
        .spawn((PlacementStagingRoot, Visibility::Hidden))
        .id();
    let candidate = app
        .world_mut()
        .spawn((
            WorldAssetRoot(first),
            PlacementPendingInstance,
            PlacementPendingRevision {
                generation: 17,
                revision: 4,
            },
            ChildOf(staging_root),
        ))
        .id();
    app.update(); // SpawnScene首次给根安装WorldInstance；本测试不触发ready observer。
    let first_instance = **app
        .world()
        .get::<WorldInstance>(candidate)
        .expect("首个WorldInstance必须已经安装");
    let scene_id = SceneId::parse("MAP-world-instance-revision").expect("测试场景ID合法");
    let gate = PlacementInstanceGate::new(false);
    let mut state = ScenePlacementRuntimeState::default();
    state.active_scene_id = Some(scene_id.clone());
    state.pending = Some(PendingPlacementRevision {
        motion_clips: None,
        terrain_holes: Default::default(),
        terrain_patch_count: 0,
        streamed_volumes: Vec::new(),
        generation: 17,
        revision: 4,
        scene_id,
        building_preset_revision: TEST_BUILDING_PRESET_REVISION,
        building_clearances: BuildingVegetationClearanceState::empty_regions(),
        building_clearance_floor_heights: Default::default(),
        plans: Vec::new(),
    });
    state.staging = Some(PlacementStaging {
        direct_mesh: None,
        direct_built: false,
        reuse: Default::default(),
        terrain_roots: Vec::new(),
        primitive_collision_roots: Vec::new(),
        root: staging_root,
        roots: vec![candidate],
        gate,
        generation: 17,
        revision: 4,
        building_preset_revision: TEST_BUILDING_PRESET_REVISION,
        building_clearances: BuildingVegetationClearanceState::empty_regions(),
        building_clearance_floor_heights: Default::default(),
        next_plan: 1,
        ready_roots: std::iter::once(candidate).collect(),
        blocked_scene_assets: Default::default(),
        total_instances: 1,
        container_observed: true,
        eligibility_epoch: 3,
        verification_epoch: 3,
        verification_cursor: 1, // 模拟旧信用已经走完最终复验，下一次finish本可直接采用。
    });
    app.insert_resource(state)
        .init_resource::<ScenePlacementRuntimeStatus>()
        .init_resource::<BuildingVegetationClearanceState>()
        .init_resource::<super::super::resources::PlacementSettlementQueue>()
        .init_resource::<super::super::resources::PlacementWorldAssetInvalidations>()
        .add_observer(super::super::settlement::invalidate_discarded_candidate_world_asset)
        .add_observer(super::super::settlement::cancel_removed_candidate_world_asset); // 根替换事件必须在Spawner改写WorldInstance前同步撤销旧信用。

    app.world_mut()
        .entity_mut(candidate)
        .insert(WorldAssetRoot(second));
    app.update(); // SpawnScene先换成新InstanceId；故意没有新WorldInstanceReady observer。
    let second_instance = **app
        .world()
        .get::<WorldInstance>(candidate)
        .expect("换代后的WorldInstance必须仍存在");
    assert_ne!(first_instance, second_instance);

    app.add_systems(Update, finish_once); // 生命周期observer已经在根替换操作发生时完成失效，无需稳定帧查询。
    app.update();

    let state = app.world().resource::<ScenePlacementRuntimeState>();
    let staging = state
        .staging
        .as_ref()
        .expect("新实例尚未Ready，候选必须保留");
    assert!(!staging.ready_roots.contains(&candidate)); // 旧实例信用已经立即撤销。
    assert_eq!(staging.verification_cursor, 0); // 已完成的旧复验前缀也必须作废。
    assert!(state.active.is_none()); // 新Ready到达前绝不能原子采用旧信用候选。
}

fn finish_once(
    mut commands: Commands,
    mut state: InstanceResMut<ScenePlacementRuntimeState>,
    mut status: InstanceResMut<ScenePlacementRuntimeStatus>,
    mut building_clearances: InstanceResMut<BuildingVegetationClearanceState>,
    mut visibilities: feathrise_scene_core::residency::InstanceQuery<&mut Visibility, With<PlacementStagingRoot>>,
    direct: candidate::DirectViews,
) {
    finish_placement_candidate(
        &mut commands,
        &mut state,
        &mut status,
        &mut building_clearances,
        &mut visibilities,
        &direct,
    );
}

fn placement_record(id: impl Into<String>) -> ScenePlacementRecord {
    ScenePlacementRecord {
        collision_layer: Default::default(), mesh_lod: None,
        terrain_binding: None,
        editor: Default::default(),
        terrain_patch: None,
        id: id.into(), // 测试根使用调用方指定的稳定记录ID。
        asset_path: "gltf/test-placement.glb".to_owned(), // 合法Scene0来源供根证据冻结。
        asset_target: Default::default(), // 默认目标保持既有Scene0候选语义。
        building_preset_id: None, // 普通批次夹具不声明建筑预设身份。
        courtyard: None, // 独立摆放记录不属于任何院落副本。
        translation: [0.0, 0.0, 0.0], // 候选生命周期测试不需要位移。
        height_mode: feathrise_scene_content::ScenePlacementHeightMode::FixedHeight, // 运行时批次测试使用确定世界Y。
        terrain_offset: 0.0,        // 固定高度不携带离地偏移。
        yaw_degrees: 0.0,           // 候选生命周期测试不需要旋转。
        scale: [1.0, 1.0, 1.0],     // 单位缩放保持记录有效。
    }
}

#[test]
fn placement_batch_gate_distinguishes_pending_active_and_retired_roots() {
    let scene_id = SceneId::parse("MAP-placement-gate").expect("测试场景ID合法");
    let record = placement_record("gate-root"); // 三态变化期间不可变来源证据保持同一快照。
    let gate = PlacementInstanceGate::new(false); // 正式隐藏候选从Pending开始。
    let instance = ScenePlacementInstance::new_pending(&scene_id, &record, gate.clone());

    assert!(instance.is_pending()); // 当前候选可以参与同快照保存等待。
    assert!(!instance.is_active()); // 候选尚不可被F12写回。
    gate.activate(); // 模拟整批容器可见后的O(1)正式采用。
    assert!(!instance.is_pending()); // 已采用根不再冒充隐藏候选。
    assert!(instance.is_active()); // 整批根同时成为作者活动集合。
    gate.retire(); // 模拟切换场景或新修订替换后的O(1)退役。
    assert!(!instance.is_pending()); // 物理Pending标记即使残留也不能恢复候选信用。
    assert!(!instance.is_active()); // 退役根不再提供保存或作者写回资格。
}

fn candidate_app(total: usize, ready: bool) -> (App, Vec<Entity>) {
    let mut app = App::new();
    let staging_root = app
        .world_mut()
        .spawn((PlacementStagingRoot, Visibility::Hidden))
        .id();
    let gate = PlacementInstanceGate::new(false);
    let scene_id = SceneId::parse("MAP-pending-adoption").expect("测试场景ID合法");
    let roots = (0..total)
        .map(|index| {
            let record = placement_record(format!("candidate-{index}")); // 每根冻结自己的完整作者记录。
            app.world_mut()
                .spawn((
                    ScenePlacementInstance::new_pending(&scene_id, &record, gate.clone()),
                    PlacementPendingInstance,
                    PlacementPendingRevision {
                        generation: 5,
                        revision: 9,
                    },
                    ChildOf(staging_root),
                ))
                .id()
        })
        .collect::<Vec<_>>();
    let mut state = ScenePlacementRuntimeState::default();
    state.staging = Some(PlacementStaging {
        direct_mesh: None,
        direct_built: false,
        reuse: Default::default(),
        terrain_roots: Vec::new(),
        primitive_collision_roots: Vec::new(),
        root: staging_root,
        roots: roots.clone(),
        gate,
        generation: 5,
        revision: 9,
        building_preset_revision: TEST_BUILDING_PRESET_REVISION,
        building_clearances: BuildingVegetationClearanceState::empty_regions(),
        building_clearance_floor_heights: Default::default(),
        next_plan: total,
        ready_roots: ready
            .then(|| roots.iter().copied().collect())
            .unwrap_or_default(),
        blocked_scene_assets: Default::default(),
        total_instances: total,
        container_observed: true, // 测试容器已由World直接spawn，可立即进入复验。
        eligibility_epoch: u64::from(ready),
        verification_epoch: u64::from(ready),
        verification_cursor: 0,
    });
    state.active_scene_id = Some(scene_id.clone());
    state.pending = Some(PendingPlacementRevision {
        motion_clips: None,
        terrain_holes: Default::default(),
        terrain_patch_count: 0,
        streamed_volumes: Vec::new(),
        generation: 5,
        revision: 9,
        scene_id,
        building_preset_revision: TEST_BUILDING_PRESET_REVISION,
        building_clearances: BuildingVegetationClearanceState::empty_regions(),
        building_clearance_floor_heights: Default::default(),
        plans: Vec::new(), // finish只消费已建立候选的场景身份，不回读计划。
    });
    app.insert_resource(state)
        .init_resource::<ScenePlacementRuntimeStatus>()
        .init_resource::<BuildingVegetationClearanceState>();
    (app, roots)
}

fn spawn_and_finish_zero_candidate(
    mut commands: Commands,
    mut state: InstanceResMut<ScenePlacementRuntimeState>,
    mut status: InstanceResMut<ScenePlacementRuntimeStatus>,
    mut building_clearances: InstanceResMut<BuildingVegetationClearanceState>,
    mut visibilities: feathrise_scene_core::residency::InstanceQuery<&mut Visibility, With<PlacementStagingRoot>>,
    direct: candidate::DirectViews,
) {
    if state.staging.is_none() && state.active.is_none() {
        let scene_id = SceneId::parse("MAP-empty-placement").expect("测试场景ID合法");
        let root = commands
            .spawn((PlacementStagingRoot, Visibility::Hidden))
            .id(); // 生产路径同样只拿到Commands预留Entity，本帧Query尚不可见。
        state.active_scene_id = Some(scene_id.clone());
        state.pending = Some(PendingPlacementRevision {
            motion_clips: None,
            terrain_holes: Default::default(),
            terrain_patch_count: 0,
            streamed_volumes: Vec::new(),
            generation: 2,
            revision: 4,
            scene_id,
            building_preset_revision: TEST_BUILDING_PRESET_REVISION,
            building_clearances: BuildingVegetationClearanceState::empty_regions(),
            building_clearance_floor_heights: Default::default(),
            plans: Vec::new(),
        });
        state.staging = Some(PlacementStaging {
            direct_mesh: None,
            direct_built: false,
            reuse: Default::default(),
            terrain_roots: Vec::new(),
            primitive_collision_roots: Vec::new(),
            root,
            roots: Vec::new(),
            gate: PlacementInstanceGate::new(false),
            generation: 2,
            revision: 4,
            building_preset_revision: TEST_BUILDING_PRESET_REVISION,
            building_clearances: BuildingVegetationClearanceState::empty_regions(),
            building_clearance_floor_heights: Default::default(),
            next_plan: 0,
            ready_roots: Default::default(),
            blocked_scene_assets: Default::default(),
            total_instances: 0,
            container_observed: false,
            eligibility_epoch: 0,
            verification_epoch: 0,
            verification_cursor: 0,
        });
    }
    finish_placement_candidate(
        &mut commands,
        &mut state,
        &mut status,
        &mut building_clearances,
        &mut visibilities,
        &direct,
    );
}

#[test]
fn zero_placement_candidate_waits_until_deferred_container_really_exists() {
    let mut app = App::new();
    app.init_resource::<ScenePlacementRuntimeState>()
        .init_resource::<ScenePlacementRuntimeStatus>()
        .init_resource::<BuildingVegetationClearanceState>()
        .add_systems(Update, spawn_and_finish_zero_candidate);

    app.update();
    assert_eq!(
        app.world().resource::<ScenePlacementRuntimeStatus>().phase,
        ScenePlacementRuntimePhase::Building
    ); // 首帧只创建Commands实体，不得把Query不可见误报Failed或提前Ready。
    assert!(
        app.world()
            .resource::<ScenePlacementRuntimeState>()
            .staging
            .is_some()
    );

    app.update();
    assert_eq!(
        app.world().resource::<ScenePlacementRuntimeStatus>().phase,
        ScenePlacementRuntimePhase::Ready
    ); // 下一帧真实观察到容器后，空批次以常数时间安全采用。
    assert_eq!(
        app.world().resource::<ScenePlacementRuntimeStatus>().revision,
        1
    );
}

#[test]
fn whole_candidate_adoption_releases_pending_marker_from_every_known_root() {
    let (mut app, roots) = candidate_app(1, true);
    let candidate = roots[0];
    let staging_root = app
        .world()
        .resource::<ScenePlacementRuntimeState>()
        .staging
        .as_ref()
        .expect("测试候选存在")
        .root;
    app.add_systems(
        Update,
        (
            finish_once,
            cleanup_active_placement_markers.after(finish_once),
        ),
    );

    app.update();

    assert!(
        app.world()
            .get::<PlacementPendingInstance>(candidate)
            .is_none()
    ); // 只有整批就绪后才对F12暴露为已采用正式根。
    assert!(
        app.world()
            .get::<PlacementPendingRevision>(candidate)
            .is_none()
    );
    assert_eq!(
        app.world()
            .resource::<ScenePlacementRuntimeState>()
            .active
            .as_ref()
            .map(|active| active.root),
        Some(staging_root),
    );
    assert_eq!(
        app.world().resource::<ScenePlacementRuntimeStatus>().phase,
        ScenePlacementRuntimePhase::Ready,
    );
    let scene_id = SceneId::parse("MAP-pending-adoption").expect("测试场景ID合法");
    let clearance = app
        .world()
        .resource::<BuildingVegetationClearanceState>()
        .snapshot_for(&scene_id)
        .expect("无建筑批次也必须发布已完成的空净空快照");
    assert!(clearance.regions.is_empty()); // 删除最后建筑后消费者据此恢复全部植被。
}

#[test]
fn candidate_adoption_and_retirement_toggle_the_single_shared_builtin_body() {
    use avian3d::prelude::{RigidBody, RigidBodyDisabled};
    let (mut app, _) = candidate_app(1, true);
    let root = app.world().resource::<ScenePlacementRuntimeState>().staging.as_ref().unwrap().root;
    app.world_mut().entity_mut(root).insert((RigidBody::Static, RigidBodyDisabled));
    app.add_systems(Update, finish_once);
    assert!(app.world().get::<RigidBodyDisabled>(root).is_some());
    app.update();
    assert!(app.world().get::<RigidBodyDisabled>(root).is_none());
    app.add_systems(Update, |mut commands: Commands, mut state: InstanceResMut<ScenePlacementRuntimeState>| {
        retirement::retire_active_batch(&mut commands, &mut state);
    });
    app.update();
    assert!(app.world().get::<RigidBodyDisabled>(root).is_some());
    assert_eq!(app.world().get::<Visibility>(root), Some(&Visibility::Hidden));
}

#[test]
fn instance_placement_hot_updates_keep_adopted_layer_but_allow_the_initial_candidate() {
    let (mut app, roots) = candidate_app(1, true);
    assert!(!keep_adopted_instance_placements(true, app.world().resource::<ScenePlacementRuntimeState>()));
    app.add_systems(Update, finish_once);
    app.update(); // 真正经过完整候选复验和原子采用后，才开始冻结旧子实例的内容层。
    app.world_mut().resource_mut::<ScenePlacementRuntimeState>().dirty = true;
    let state = app.world().resource::<ScenePlacementRuntimeState>();
    assert!(keep_adopted_instance_placements(true, state));
    assert!(!keep_adopted_instance_placements(false, state), "父场景继续采用原有热更新事务");
    assert!(app.world().get::<ScenePlacementInstance>(roots[0]).unwrap().is_active());
    assert_eq!(app.world().resource::<ScenePlacementRuntimeStatus>().phase, ScenePlacementRuntimePhase::Ready);
}

#[test]
fn candidate_with_missing_current_root_credit_cannot_be_adopted() {
    let (mut app, roots) = candidate_app(1, false); // 构造数量已排入但当前根Ready信用被热更撤销的候选。
    let candidate = roots[0];
    app.add_systems(Update, finish_once); // 只运行最终原子采用门。

    app.update(); // 缺失当前根信用时必须继续Building。

    let world = app.world(); // 读取本帧候选与公开状态。
    assert!(
        world
            .resource::<ScenePlacementRuntimeState>()
            .staging
            .is_some()
    ); // 候选未被提前消费。
    assert_eq!(
        world
            .resource::<ScenePlacementRuntimeState>()
            .active
            .as_ref()
            .map(|active| active.root),
        None
    ); // 旧Ready标量不得导致新根采用。
    assert!(world.get::<PlacementPendingInstance>(candidate).is_some()); // 隔离标记仍保留。
    assert!(world.get::<PlacementPendingRevision>(candidate).is_some()); // 修订身份仍可接纳后续World ready。
    assert_eq!(
        world.resource::<ScenePlacementRuntimeStatus>().phase,
        ScenePlacementRuntimePhase::Building
    ); // 可见状态准确表示尚在联合就绪。
}

#[test]
fn large_candidate_verifies_and_cleans_markers_across_frames_without_partial_author_identity() {
    let total = PLACEMENT_READY_VERIFY_BUDGET_PER_FRAME + 1;
    let (mut app, roots) = candidate_app(total, true);
    app.add_systems(
        Update,
        (
            finish_once,
            cleanup_active_placement_markers.after(finish_once),
        ),
    );

    app.update(); // 第一帧只核对固定前缀，不能采用。
    assert_eq!(
        app.world().resource::<ScenePlacementRuntimeStatus>().phase,
        ScenePlacementRuntimePhase::Building
    );
    assert_eq!(
        app.world().resource::<ScenePlacementRuntimeStatus>().revision,
        0
    );
    assert!(roots.iter().all(|root| {
        !app.world()
            .get::<ScenePlacementInstance>(*root)
            .expect("候选根仍存在")
            .is_active()
    })); // 复验中全部根共享关闭门，不按已核对前缀逐根暴露。

    app.update(); // 第二帧完成复验并O(1)采用，随后只清首批物理标记。
    assert_eq!(
        app.world().resource::<ScenePlacementRuntimeStatus>().phase,
        ScenePlacementRuntimePhase::Ready
    );
    assert_eq!(
        app.world().resource::<ScenePlacementRuntimeStatus>().revision,
        1
    );
    assert!(roots.iter().all(|root| {
        app.world()
            .get::<ScenePlacementInstance>(*root)
            .expect("活动根仍存在")
            .is_active()
    })); // 即使物理标记只清了一部分，F12看到的整批作者身份也已同时切换。
    assert_eq!(
        roots
            .iter()
            .filter(|root| app
                .world()
                .get::<PlacementPendingInstance>(**root)
                .is_some())
            .count(),
        1
    ); // 证明测试确实处于部分物理清理的中间帧。

    app.update(); // 剩余标记收口不得重复推进公开采用修订。
    assert_eq!(
        app.world().resource::<ScenePlacementRuntimeStatus>().revision,
        1
    );
    assert!(
        roots
            .iter()
            .all(|root| app.world().get::<PlacementPendingInstance>(*root).is_none())
    );
}

#[test]
fn hot_reload_revokes_an_in_progress_full_ready_verification() {
    let total = PLACEMENT_READY_VERIFY_BUDGET_PER_FRAME + 1;
    let (mut app, roots) = candidate_app(total, true);
    app.add_systems(Update, finish_once);

    app.update(); // 已核对前128根，但尚未完成整批证明。
    {
        let mut state = app.world_mut().resource_mut::<ScenePlacementRuntimeState>();
        let staging = state.staging.as_mut().expect("候选仍在复验");
        assert!(staging.ready_roots.remove(&roots[0])); // 模拟新WorldInstanceReady先撤销旧就绪信用。
        staging.eligibility_epoch = staging.eligibility_epoch.wrapping_add(1);
    }
    app.update(); // 缺失最新信用时必须复位游标且保持隐藏。
    assert_eq!(
        app.world().resource::<ScenePlacementRuntimeStatus>().revision,
        0
    );
    assert!(
        !app.world()
            .get::<ScenePlacementInstance>(roots[0])
            .expect("热更根仍在候选中")
            .is_active()
    );

    {
        let mut state = app.world_mut().resource_mut::<ScenePlacementRuntimeState>();
        let staging = state.staging.as_mut().expect("候选等待最新Ready");
        assert!(staging.ready_roots.insert(roots[0])); // 模拟最新World和碰撞重新联合Ready。
        staging.eligibility_epoch = staging.eligibility_epoch.wrapping_add(1);
    }
    app.update(); // 新epoch第一帧仍只复验固定前缀。
    assert_eq!(
        app.world().resource::<ScenePlacementRuntimeStatus>().revision,
        0
    );
    app.update(); // 只有新epoch完整跨帧复验后才允许采用一次。
    assert_eq!(
        app.world().resource::<ScenePlacementRuntimeStatus>().revision,
        1
    );
    app.update();
    assert_eq!(
        app.world().resource::<ScenePlacementRuntimeStatus>().revision,
        1
    ); // 候选已被消费，稳定帧不能重复采用。
}

#[test]
fn retired_wide_tree_is_detached_and_destroyed_with_a_fixed_multiframe_budget() {
    let mut app = App::new();
    let root = app.world_mut().spawn(Visibility::Hidden).id();
    let children = (0..=PLACEMENT_TREE_CLEANUP_BUDGET_PER_FRAME)
        .map(|_| {
            app.world_mut()
                .spawn((Visibility::Inherited, ChildOf(root)))
                .id()
        })
        .collect::<Vec<_>>();
    let before = app.world().iter_entities().count();
    let mut state = ScenePlacementRuntimeState::default();
    state
        .retired_trees
        .push_back(PlacementTreeCleanup::new(root, Vec::new()));
    app.insert_resource(state)
        .add_systems(Update, cleanup_retired_placement_trees);

    app.update();
    let after_first = app.world().iter_entities().count();
    assert!(app.world().get_entity(root).is_ok()); // 宽根不能在第一帧借linked_spawn递归销毁整树。
    assert!(after_first < before);
    assert!(before - after_first <= PLACEMENT_TREE_CLEANUP_BUDGET_PER_FRAME); // 单帧销毁实体数不会超过总操作预算。
    assert!(
        children
            .iter()
            .any(|child| app.world().get_entity(*child).is_ok())
    ); // 超预算子节点明确留到后续帧。

    for _ in 0..8 {
        app.update(); // 固定预算最终仍能完整收敛，不遗留脱离父级的孤儿。
    }
    assert!(app.world().get_entity(root).is_err());
    assert!(
        children
            .iter()
            .all(|child| app.world().get_entity(*child).is_err())
    );
    assert!(
        app.world()
            .resource::<ScenePlacementRuntimeState>()
            .retired_trees
            .is_empty()
    );
}
