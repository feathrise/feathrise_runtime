//! placement正式文件增量规划与Scene依赖队列的大规模回归。

use feathrise_scene_core::residency::{InstanceResMut}; // 每个子场景借用独立状态，父图保留原资源。
use std::collections::{HashSet, VecDeque}; // 加载跟踪夹具与生产资源使用同样的去重集和队列。

use bevy::asset::{AssetId, uuid::Uuid}; // 测试生成不依赖AssetServer的唯一类型化资产ID。
use bevy::prelude::*; // Rect、Handle与App测试世界。
use bevy::world_serialization::WorldAsset; // 规划与轮询的正式Scene资产类型。
use feathrise_scene_content::{
    BuildingPresetRegistry, SceneId, SceneManifestAsset, ScenePlacementAssetTarget,
    ScenePlacementRecord, ScenePlacementsAsset, ResolvedBuildingPresetCatalog,
};

use super::super::{loading, planning, retirement}; // 直接验证三个私有阶段的预算和取消边界。
use crate::BuildingVegetationClearanceState;
use crate::shared::placement_data::resources::{
    ScenePlacementRuntimeState, PendingPlacementPlan,
    PendingPlacementRevision, PlacementSceneLoadTracker,
}; // 新修订取消测试通过唯一写侧资源进行。 // 候选夹具携带“已完成但无建筑”的正式净空快照。

mod reuse;

const LARGE_SCENE_FIXTURE_COUNT: usize = 8_320;
const TEST_BUILDING_PRESET_REVISION: u64 = 17; // 所有规划阶段固定到同一份空建筑目录。

fn empty_building_registry() -> BuildingPresetRegistry {
    BuildingPresetRegistry {
        catalog: Handle::default(), // 纯规划测试不向 AssetServer 注册目录资产。
        revision: TEST_BUILDING_PRESET_REVISION,
        resolved: ResolvedBuildingPresetCatalog::default(), // 普通 placement 不需要建筑条目。
        last_error: None,
    }
}

/// 为类型化资产生成可重现且互不相同的UUID身份。
fn asset_id<A: Asset>(value: u128) -> AssetId<A> {
    AssetId::Uuid {
        uuid: Uuid::from_u128(value), // 测试不把ID注册进Assets，只验证集合和队列算法。
    }
}

/// 构造一条位于测试Rect内的普通placement。
fn record(index: usize) -> ScenePlacementRecord {
    ScenePlacementRecord {
        collision_layer: Default::default(), mesh_lod: None,
        terrain_binding: None,
        editor: Default::default(),
        terrain_patch: None,
        id: format!("placement-{index}"), // 八千条记录拥有各自唯一稳定ID。
        asset_path: "gltf/shared/test.glb".to_owned(), // 所有记录复用同一GLB，额外验证Scene ID去重。
        asset_target: Default::default(),              // 大规模基线全部使用历史Scene0目标。
        building_preset_id: None,                      // 大规模普通资产基线不附带建筑语义。
        courtyard: None,                               // 独立摆放记录不属于任何院落副本。
        translation: [0.0, 0.0, 0.0],                  // 原点位于测试世界范围内。
        height_mode: feathrise_scene_content::ScenePlacementHeightMode::FixedHeight, // 规划预算测试不访问R16。
        terrain_offset: 0.0,        // 固定高度不携带离地偏移。
        yaw_degrees: 0.0,           // 零旋转是有限合法作者值。
        scale: [1.0, 1.0, 1.0],     // 单位缩放处于正式闭区间。
    }
}

#[test]
fn builtin_cuboid_planning_never_tracks_a_fake_scene_dependency() {
    let id = SceneId::parse("MAP-builtin-planning").unwrap();
    let mut cuboid = record(0);
    cuboid.asset_path.clear();
    cuboid.asset_target = ScenePlacementAssetTarget::DEFAULT_CUBOID;
    let document = ScenePlacementsAsset { schema_version: feathrise_scene_content::SCENE_SCHEMA_VERSION, scene_id: id.clone(), placements: vec![cuboid] };
    let mut work = planning::begin_planning(1, 1, id, 1, TEST_BUILDING_PRESET_REVISION,
        asset_id::<SceneManifestAsset>(1), asset_id::<ScenePlacementsAsset>(2),
        Rect::from_corners(Vec2::splat(-10.0), Vec2::splat(10.0)), 1);
    let advance = planning::advance_planning(&mut work, &document, &empty_building_registry(), &mut |_| Handle::default()).unwrap();
    assert!(advance.complete);
    let (pending, tracker) = planning::finish_planning(work);
    assert_eq!(pending.plans.len(), 1);
    assert_eq!(pending.plans[0].route.source, feathrise_scene_model::planning::PlacementSource::BuiltinMesh);
    assert!(pending.plans[0].route.allows_reuse(1, 2));
    assert!(tracker.scene_ids.is_empty());
    assert!(tracker.scene_checks.is_empty());
}

#[test]
fn excluded_glb_and_cube_keep_records_without_preparing_runtime_instances() {
    let id = SceneId::parse("MAP-participation-planning").unwrap();
    let mut glb = record(0);
    std::sync::Arc::make_mut(&mut glb.editor).set_participation(false);
    let mut cube = record(1);
    cube.asset_path.clear();
    cube.asset_target = ScenePlacementAssetTarget::DEFAULT_CUBOID;
    std::sync::Arc::make_mut(&mut cube.editor).set_participation(false);
    let doc = ScenePlacementsAsset {
        schema_version: feathrise_scene_content::SCENE_SCHEMA_VERSION,
        scene_id: id.clone(),
        placements: vec![glb, cube],
    };
    let mut work = planning::begin_planning(1, 1, id, 1, TEST_BUILDING_PRESET_REVISION,
        asset_id::<SceneManifestAsset>(1), asset_id::<ScenePlacementsAsset>(2),
        Rect::from_corners(Vec2::splat(-10.0), Vec2::splat(10.0)), doc.placements.len());
    let mut load = |_: &ScenePlacementRecord| panic!("不参与场景的模型不应请求资产");
    let advance = planning::advance_planning(&mut work, &doc, &empty_building_registry(), &mut load).unwrap();
    assert!(advance.complete);
    let (pending, tracker) = planning::finish_planning(work);
    assert!(pending.plans.is_empty());
    assert!(tracker.scene_checks.is_empty());
    assert_eq!(doc.placements.len(), 2);
}

fn volume_layer(index: usize, owner: Option<feathrise_scene_content::TerrainId>) -> ScenePlacementRecord {
    let mut r = record(index);
    r.terrain_patch = Some(serde_json::from_value(serde_json::json!({
        "terrain_id": owner, "sculpted_volume": true, "streamed_volume": true, "volume_cell_size": 0.25,
        "cutouts": [{"min": [0, 0], "max": [8, 8]}]
    })).unwrap());
    r
}

#[test]
fn volume_stream_carrier_is_validated_without_loading_scene_or_cutting_author_bbox() {
    let id = SceneId::parse("MAP-stream-planning").unwrap();
    let mut r = volume_layer(0, None);
    let doc = ScenePlacementsAsset {
        schema_version: feathrise_scene_content::SCENE_SCHEMA_VERSION,
        scene_id: id.clone(),
        placements: vec![r.clone()],
    };
    let begin = || {
        planning::begin_planning(
            1,
            1,
            id.clone(),
            1,
            TEST_BUILDING_PRESET_REVISION,
            asset_id::<SceneManifestAsset>(1),
            asset_id::<ScenePlacementsAsset>(2),
            Rect::from_corners(Vec2::splat(-10.), Vec2::splat(10.)),
            1,
        )
    };
    let mut work = begin();
    let mut load = |_: &ScenePlacementRecord| panic!("v3载体不能走普通GLB实例化");
    assert!(
        planning::advance_planning(&mut work, &doc, &empty_building_registry(), &mut load)
            .unwrap()
            .complete
    );
    let (pending, tracker) = planning::finish_planning(work);
    assert!(pending.plans.is_empty());
    assert!(pending.terrain_holes.is_empty());
    assert_eq!(pending.terrain_patch_count, 1);
    assert_eq!(pending.streamed_volumes, doc.placements);
    assert!(tracker.scene_ids.is_empty());
    r.terrain_patch.as_mut().unwrap().volume_cell_size = None;
    let bad = ScenePlacementsAsset {
        placements: vec![r],
        ..doc
    };
    assert!(
        planning::advance_planning(&mut begin(), &bad, &empty_building_registry(), &mut load)
            .is_err()
    );
}

fn plan_layers(
    doc: &ScenePlacementsAsset,
    owner: feathrise_scene_content::TerrainId,
) -> Result<PendingPlacementRevision, String> {
    use feathrise_scene_model::planning::TerrainPlacementFilter;

    let mut work = planning::begin_planning(
        1, 1, doc.scene_id.clone(), 1, TEST_BUILDING_PRESET_REVISION,
        asset_id::<SceneManifestAsset>(1), asset_id::<ScenePlacementsAsset>(2),
        Rect::from_corners(Vec2::splat(-10.), Vec2::splat(10.)), doc.placements.len(),
    );
    work.terrain_filter = TerrainPlacementFilter::Terrain(owner);
    let result = planning::advance_planning(&mut work, doc, &empty_building_registry(), &mut |record| {
        assert!(!record.terrain_patch.as_ref().unwrap().streamed_volume, "体积载体不得进入 Scene0 加载");
        Handle::<WorldAsset>::default()
    })?;
    assert!(result.complete);
    Ok(planning::finish_planning(work).0)
}

#[test]
fn only_streamed_author_roots_require_one_bounding_rectangle_in_the_array() {
    use feathrise_scene_content::TerrainId;
    let mut doc = ScenePlacementsAsset {
        scene_id: SceneId::parse("MAP-author-footprint").unwrap(),
        placements: vec![volume_layer(0, None)],
        ..default()
    };
    // v3 版本根只能用单元素数组表达作者包围，实际驻留形状的多个洞口在别处采用。
    let patch = doc.placements[0].terrain_patch.as_mut().unwrap();
    let bounds = patch.cutouts[0];
    patch.cutouts.push(bounds);
    assert!(plan_layers(&doc, TerrainId::legacy()).is_err());
    let patch = doc.placements[0].terrain_patch.as_mut().unwrap();
    patch.cutouts.clear();
    patch.cutout = Some(bounds);
    assert!(plan_layers(&doc, TerrainId::legacy()).is_err());
    let patch = doc.placements[0].terrain_patch.as_mut().unwrap();
    patch.streamed_volume = false;
    patch.volume_cell_size = None;
    let pending = plan_layers(&doc, TerrainId::legacy()).unwrap();
    assert_eq!(pending.terrain_holes.as_ref(), &[bounds]);
    assert!(pending.streamed_volumes.is_empty() && pending.plans.len() == 1);
}

#[test]
fn volume_layers_share_the_scene_budget_but_use_only_their_own_bounds_and_stream() {
    use feathrise_scene_content::TerrainId;
    let a = TerrainId::parse("a").unwrap();
    let b = TerrainId::parse("b").unwrap();
    let mut rows = vec![volume_layer(0, None), volume_layer(1, Some(a.clone()))];
    // 全图共享 32 个根。两个 ID 与无 ID 的旧记录完全重合，停用项不占预算。
    rows.extend((2..=32).map(|index| volume_layer(index, Some(b.clone()))));
    std::sync::Arc::make_mut(&mut rows[32].editor).set_participation(false);
    let mut doc = ScenePlacementsAsset {
        scene_id: SceneId::parse("MAP-shared-layers").unwrap(), placements: rows, ..default()
    };
    for (owner, range) in [(TerrainId::legacy(), 0..1), (a.clone(), 1..2), (b.clone(), 2..32)] {
        let pending = plan_layers(&doc, owner).unwrap();
        assert_eq!(pending.streamed_volumes, doc.placements[range]);
        assert!(pending.plans.is_empty() && pending.terrain_holes.is_empty());
    }
    std::sync::Arc::make_mut(&mut doc.placements[32].editor).set_participation(true);
    for owner in [TerrainId::legacy(), a.clone(), b.clone()] {
        assert!(plan_layers(&doc, owner).is_err_and(|error| error.contains("32")));
    }
    doc.placements.pop();
    doc.placements[2].translation[0] = 24.;
    assert_eq!(plan_layers(&doc, a).unwrap().streamed_volumes, doc.placements[1..2]);
    assert!(plan_layers(&doc, b).is_err());
}

#[test]
fn volume_bounds_take_one_root_each_but_never_spend_real_hole_budget() {
    use feathrise_scene_content::{SceneTerrainCutout, TerrainId};
    let mut doc = ScenePlacementsAsset {
        scene_id: SceneId::parse("MAP-volume-budget").unwrap(),
        placements: (0..32).map(|index| volume_layer(index, None)).collect(),
        ..default()
    };
    assert_eq!(plan_layers(&doc, TerrainId::legacy()).unwrap().streamed_volumes, doc.placements);
    doc.placements.push(volume_layer(32, None));
    assert!(plan_layers(&doc, TerrainId::legacy()).is_err_and(|error| error.contains("32")));
    doc.placements.pop();

    // 31 个载体与一个具有 32 个真实洞口的雕刻层并存，只有第 33 个真实洞口应被拒绝。
    let patch = doc.placements[0].terrain_patch.as_mut().unwrap();
    patch.streamed_volume = false;
    patch.volume_cell_size = None;
    patch.cutouts = (0..32).map(|i| {
        let (x, z) = ((i % 8) as f32, (i / 8) as f32);
        SceneTerrainCutout { min: [x, z], max: [x + 1., z + 1.] }
    }).collect();
    let pending = plan_layers(&doc, TerrainId::legacy()).unwrap();
    assert_eq!(pending.streamed_volumes.len(), 31);
    assert_eq!(pending.terrain_holes.len(), 32);
    let next = doc.placements[1].terrain_patch.as_mut().unwrap();
    next.streamed_volume = false;
    next.volume_cell_size = None;
    next.cutouts[0] = SceneTerrainCutout { min: [-1., -1.], max: [0., 0.] };
    let other = TerrainId::parse("other").unwrap();
    next.terrain_id = Some(other.clone());
    for owner in [TerrainId::legacy(), other] {
        assert!(plan_layers(&doc, owner).is_err_and(|error| error.contains("32")));
    }
}

/// 构造一项已经完成校验、等待候选生成的强句柄计划。
fn pending_plan(index: usize) -> PendingPlacementPlan {
    let record = record(index);
    PendingPlacementPlan {
        route: feathrise_scene_placement::reuse_placement(&record, false),
        motion: None,
        record,                                 // 每项拥有独立稳定ID和有界作者快照。
        scene: Handle::<WorldAsset>::default(), // 弱默认句柄足以验证析构预算。
        rotation: Quat::IDENTITY,               // 测试不进入真实实体生成。
    }
}

#[test]
fn waiting_for_binding_resumes_once_and_rejects_a_changed_directory() {
    use feathrise_scene_model::planning::PlacementPlanner;
    use feathrise_scene_placement::planning::BatchPlanner;

    let document = ScenePlacementsAsset {
        schema_version: feathrise_scene_content::SCENE_SCHEMA_VERSION,
        scene_id: SceneId::parse("MAP-planning-resume").unwrap(),
        placements: vec![record(0), record(1)],
    };
    let registry = empty_building_registry();
    let mut work = planning::begin_planning(
        1, 1, document.scene_id.clone(), 1, registry.revision,
        asset_id::<SceneManifestAsset>(1), asset_id::<ScenePlacementsAsset>(2),
        Rect::from_corners(Vec2::splat(-10.0), Vec2::splat(10.0)), 2,
    );
    let mut requested = Vec::new();
    let mut load = |source: &ScenePlacementRecord| {
        requested.push(source.id.clone());
        Handle::default()
    };
    // 第二条等待地面。未取得姿态前不得占用其稳定 ID 或重复请求第一条的句柄。
    let waiting = BatchPlanner::advance_planning_bound(
        &mut work, &document, &registry, &mut load, &mut |source| {
            if source.id == document.placements[1].id { Err("关联地形仍在加载".to_owned()) }
            else { Ok(None) }
        },
    );
    assert_eq!(waiting.unwrap_err(), "关联地形仍在加载");
    assert_eq!((work.next_record, work.ids.len(), work.plans.len()), (1, 1, 1));

    let mut changed = empty_building_registry();
    changed.revision += 1;
    let stale = BatchPlanner::advance_planning_bound(
        &mut work, &document, &changed, &mut load, &mut |_| panic!("目录过期时不得访问地面"),
    );
    assert!(stale.unwrap_err().contains("换代"));
    let resumed = planning::advance_planning(&mut work, &document, &registry, &mut load).unwrap();
    assert!(resumed.complete);
    assert_eq!(resumed.records_completed, 1);
    assert_eq!(requested, ["placement-0", "placement-1"]);
    let (revision, tracker) = planning::finish_planning(work);
    assert_eq!((revision.plans.len(), tracker.placement_ids.len()), (2, 2));
    assert_eq!(tracker.scene_checks.len(), 1);
}

#[test]
fn eight_thousand_records_are_planned_across_frames_with_fixed_budgets() {
    let scene_id = SceneId::parse("MAP-placement-planning-budget").expect("测试场景ID合法"); // 与文档和规划共用同一身份。
    let document = ScenePlacementsAsset {
        schema_version: feathrise_scene_content::SCENE_SCHEMA_VERSION,      // 规划阶段不重复解释loader已接纳的schema。
        scene_id: scene_id.clone(), // 文档必须与当前场景匹配。
        placements: (0..LARGE_SCENE_FIXTURE_COUNT).map(record).collect(), // 覆盖超过旧上限的合法场景。
    };
    let mut work = planning::begin_planning(
        7,                                                         // 测试代次。
        3,                                                         // 测试修订。
        scene_id,                                                    // 冻结文档所属场景。
        11,                                                        // 测试目录修订。
        TEST_BUILDING_PRESET_REVISION,                             // 冻结同一建筑目录修订。
        asset_id::<SceneManifestAsset>(1),                           // 测试清单资产身份。
        asset_id::<ScenePlacementsAsset>(2),                         // 测试摆放资产身份。
        Rect::from_corners(Vec2::splat(-10.0), Vec2::splat(10.0)), // 所有记录原点都在范围内。
        document.placements.len(),                                 // 冻结完整文档长度。
    );
    let building_registry = empty_building_registry(); // 普通记录仍需通过统一建筑目录事务边界。
    let mut frames = 0usize; // 统计达到完整计划所需更新帧。
    let mut handle_requests = 0usize; // 每条记录只请求一次Scene0句柄。
    loop {
        let mut load = |_record: &ScenePlacementRecord| {
            handle_requests += 1; // 关注请求次数，不需要真实AssetServer。
            Handle::<WorldAsset>::default() // 同一默认ID模拟八千个placement复用一份GLB。
        };
        let advance =
            planning::advance_planning(&mut work, &document, &building_registry, &mut load)
                .expect("全部测试记录都应合法");
        assert!(advance.records_completed <= planning::PLACEMENT_PLAN_RECORD_BUDGET_PER_FRAME);
        frames += 1; // 本轮更新帧已完成。
        if advance.complete {
            break; // 只在完整前缀达到文档尾部时退出。
        }
    }

    assert_eq!(
        frames,
        LARGE_SCENE_FIXTURE_COUNT / planning::PLACEMENT_PLAN_RECORD_BUDGET_PER_FRAME,
    ); // 八千一百九十二项必须用六十四帧，不得在首帧全扫。
    assert_eq!(work.plans.len(), LARGE_SCENE_FIXTURE_COUNT); // 完成后计划不丢记录。
    assert_eq!(handle_requests, LARGE_SCENE_FIXTURE_COUNT); // 一条记录对应一个强Scene0句柄请求。
    assert_eq!(work.scene_ids.len(), 1); // 加载门按唯一GLB去重，不重复轮询八千次。
    assert_eq!(work.scene_checks.len(), 1); // 首轮依赖检查队列同样只有一个ID。
}

#[test]
fn mesh_lod_policy_and_collision_layer_enter_the_complete_plan() {
    let layer = feathrise_scene_content::CollisionLayerId(5);
    let map = SceneId::parse("MAP-lod-plan").unwrap();
    let policy = feathrise_scene_content::MeshLodPolicy {
        display: feathrise_scene_content::MeshLodMode::Override(feathrise_scene_content::MeshDisplayLodSettings { max_error_pixels: 0.5, ..Default::default() }),
        collision: feathrise_scene_content::MeshLodMode::Disabled,
    };
    let mut first = record(0);
    first.mesh_lod = Some(policy);
    first.collision_layer = layer;
    let document = ScenePlacementsAsset { schema_version: feathrise_scene_content::SCENE_SCHEMA_VERSION, scene_id: map.clone(), placements: vec![first] };
    let mut work = planning::begin_planning(1, 1, map, 1, TEST_BUILDING_PRESET_REVISION,
        asset_id::<SceneManifestAsset>(71), asset_id::<ScenePlacementsAsset>(72),
        Rect::from_corners(Vec2::splat(-10.0), Vec2::splat(10.0)), document.placements.len());
    let registry = empty_building_registry();
    let mut load = |value: &ScenePlacementRecord| {
        assert_eq!(value.mesh_lod, Some(policy));
        assert_eq!(value.collision_layer, layer);
        Handle::<WorldAsset>::default()
    };
    assert!(planning::advance_planning(&mut work, &document, &registry, &mut load).unwrap().complete);
    let (prepared, _) = planning::finish_planning(work);
    assert_eq!(prepared.plans.len(), 1);
    assert_eq!(prepared.plans[0].record.mesh_lod, Some(policy));
    assert_eq!(prepared.plans[0].record.collision_layer, layer);
}

#[test]
fn primitive_target_enters_plan_without_losing_source_identity() {
    let scene_id = SceneId::parse("MAP-placement-primitive-plan").expect("测试场景ID合法");
    let mut primitive_record = record(0);
    primitive_record.asset_target = ScenePlacementAssetTarget::Primitive {
        mesh: 6,
        primitive: 0,
        material: Some(2),
        collision: false,
    };
    let document = ScenePlacementsAsset {
        schema_version: feathrise_scene_content::SCENE_SCHEMA_VERSION,
        scene_id: scene_id.clone(),
        placements: vec![primitive_record],
    };
    let mut work = planning::begin_planning(
        1,
        1,
        scene_id,
        1,
        TEST_BUILDING_PRESET_REVISION,
        asset_id::<SceneManifestAsset>(41),
        asset_id::<ScenePlacementsAsset>(42),
        Rect::from_corners(Vec2::splat(-10.0), Vec2::splat(10.0)),
        1,
    );
    let building_registry = empty_building_registry(); // primitive 记录同样绑定建筑目录修订。
    let mut load = |record: &ScenePlacementRecord| {
        assert!(matches!(
            record.asset_target,
            ScenePlacementAssetTarget::Primitive {
                mesh: 6,
                primitive: 0,
                material: Some(2),
                collision: false,
            }
        ));
        Handle::<WorldAsset>::default()
    };

    let advance = planning::advance_planning(&mut work, &document, &building_registry, &mut load)
        .expect("合法primitive记录应完成规划");
    assert!(advance.complete);
    assert_eq!(
        work.plans[0].record.asset_target,
        document.placements[0].asset_target
    ); // 候选不能退化回Scene0。
}

#[test]
fn new_input_identity_cancels_an_old_partial_plan() {
    let scene_id = SceneId::parse("MAP-placement-cancel").expect("测试场景ID合法"); // 旧规划所属场景。
    let manifest_id = asset_id::<SceneManifestAsset>(21); // 旧新规划共用清单。
    let old_document_id = asset_id::<ScenePlacementsAsset>(22); // 旧JSON资产身份。
    let new_document_id = asset_id::<ScenePlacementsAsset>(23); // 热更后新JSON资产身份。
    let old = planning::begin_planning(
        5,                                                       // 旧代次。
        8,                                                       // 旧尝试修订。
        scene_id.clone(),                                          // 场景ID未变，只替换JSON。
        13,                                                      // 目录修订未变。
        TEST_BUILDING_PRESET_REVISION,                           // 建筑目录修订未变。
        manifest_id,                                             // 清单句柄未变。
        old_document_id,                                         // 冻结旧JSON句柄。
        Rect::from_corners(Vec2::splat(-1.0), Vec2::splat(1.0)), // 合法范围。
        256,                                                     // 模拟已规划一部分的文档。
    );
    assert!(planning::planning_matches_inputs(
        &old,                          // 旧规划。
        5,                             // 同代次。
        &scene_id,                       // 同场景。
        13,                            // 同目录修订。
        TEST_BUILDING_PRESET_REVISION, // 同建筑目录修订。
        manifest_id,                   // 同清单。
        old_document_id,               // 同摆放JSON。
    )); // 身份未变时允许下帧继续。
    assert!(!planning::planning_matches_inputs(
        &old,                          // 旧规划。
        5,                             // 同代次。
        &scene_id,                       // 同场景。
        13,                            // 同目录修订。
        TEST_BUILDING_PRESET_REVISION, // 同建筑目录修订。
        manifest_id,                   // 同清单。
        new_document_id,               // 新JSON句柄必须使旧游标失效。
    ));

    let mut app = App::new(); // 通过生产取消函数验证资源不保留旧规划。
    let mut state = ScenePlacementRuntimeState::default(); // 构造唯一写侧状态。
    state.planning = Some(old); // 模拟旧修订已在跨帧规划。
    app.insert_resource(state).add_systems(
        Update,
        |mut commands: Commands, mut state: InstanceResMut<ScenePlacementRuntimeState>| {
            retirement::retire_candidate(&mut commands, &mut state); // 新身份检测后生产路径使用同一取消边界。
        },
    );
    app.update(); // 执行一帧取消。
    assert!(
        app.world()
            .resource::<ScenePlacementRuntimeState>()
            .planning
            .is_none()
    ); // 旧游标不能在新JSON上继续。
    assert!(
        app.world()
            .resource::<ScenePlacementRuntimeState>()
            .retired_plan
            .is_some()
    ); // 取消只移交所有权，旧规划由后续固定预算系统释放。
}

#[test]
fn cancelled_large_planning_prefix_is_released_with_a_fixed_budget() {
    let scene_id = SceneId::parse("MAP-placement-retire-planning").expect("测试场景ID合法"); // 构造中途取消的最大规划前缀。
    let mut work = planning::begin_planning(
        6,                                                       // 测试代次。
        4,                                                       // 测试修订。
        scene_id,                                                  // 规划所属场景。
        2,                                                       // 测试目录修订。
        TEST_BUILDING_PRESET_REVISION,                           // 测试建筑目录修订。
        asset_id::<SceneManifestAsset>(31),                        // 测试清单身份。
        asset_id::<ScenePlacementsAsset>(32),                      // 测试摆放身份。
        Rect::from_corners(Vec2::splat(-1.0), Vec2::splat(1.0)), // 本测试不再推进记录，仅保留合法冻结范围。
        LARGE_SCENE_FIXTURE_COUNT,                        // 大场景夹具记录总量。
    );
    work.plans = (0..LARGE_SCENE_FIXTURE_COUNT)
        .map(pending_plan)
        .collect(); // 模拟已完成八千一百九十二条的计划前缀。
    work.ids = (0..LARGE_SCENE_FIXTURE_COUNT)
        .map(|index| format!("placement-{index}"))
        .collect(); // 重复ID门已持有同规模稳定身份集合。

    let mut state = ScenePlacementRuntimeState::default(); // 唯一写侧资源接管待取消规划。
    state.planning = Some(work); // 模拟输入在规划收尾前换代。
    retirement::retire_plan_data(&mut state); // 取消帧只做O(1)所有权转移。
    assert!(state.planning.is_none()); // 旧输入游标立即从活动状态失效。
    assert_eq!(
        state
            .retired_plan
            .as_ref()
            .and_then(|retired| retired.planning.as_ref())
            .expect("旧规划进入唯一退役槽")
            .plans
            .len(),
        LARGE_SCENE_FIXTURE_COUNT,
    ); // O(1)移交帧尚未同步析构任何计划项。

    let mut app = App::new(); // 独立运行生产固定预算清理系统。
    app.insert_resource(state)
        .add_systems(Update, retirement::cleanup_retired_placement_plan);
    app.update(); // 第一帧只能释放计划Vec尾部的固定前缀。
    let retired_planning = app
        .world()
        .resource::<ScenePlacementRuntimeState>()
        .retired_plan
        .as_ref()
        .and_then(|retired| retired.planning.as_ref())
        .expect("首帧预算不足以释放完整大规划");
    let remaining_plans =
        retired_planning.plans.len() + usize::from(retired_planning.current_plan.is_some()); // 下一个计划可O(1)移入游标，但未计费前仍属于未释放总数。
    assert_eq!(
        remaining_plans,
        LARGE_SCENE_FIXTURE_COUNT - retirement::PLACEMENT_PLAN_RETIRE_BUDGET_PER_FRAME,
    ); // 单帧绝不能多释放第一个一百二十八项计划。

    let mut frames = 1usize; // 已经执行首个退役帧。
    while app
        .world()
        .resource::<ScenePlacementRuntimeState>()
        .retired_plan
        .is_some()
    {
        app.update(); // 每次Update继续消费同一固定预算。
        frames += 1; // 统计完整释放所需帧数。
        assert!(frames <= 130); // 防御回归：游标必须持续前进而非卡住。
    }
    assert_eq!(frames, (2 * LARGE_SCENE_FIXTURE_COUNT).div_ceil(retirement::PLACEMENT_PLAN_RETIRE_BUDGET_PER_FRAME)); // 计划和稳定 ID 都按原定帧预算退役。
}

#[test]
fn adopted_large_candidate_moves_plans_and_ids_into_the_same_retirement_slot() {
    let scene_id = SceneId::parse("MAP-placement-retire-adopted").expect("测试场景ID合法"); // 模拟完整候选原子采用后的大数据所有权。
    let pending = PendingPlacementRevision {
        motion_clips: None,
        terrain_holes: Default::default(),
        terrain_patch_count: 0,
        streamed_volumes: Vec::new(),
        generation: 9, // 候选代次仅作为固定大小壳保留。
        revision: 7,   // 候选修订仅作为固定大小壳保留。
        scene_id,        // 场景身份与计划同代退役。
        building_preset_revision: TEST_BUILDING_PRESET_REVISION, // 退役夹具仍保留候选目录身份。
        building_clearances: BuildingVegetationClearanceState::empty_regions(), // 无建筑也表示完整净空快照。
        building_clearance_floor_heights: Default::default(),
        plans: (0..LARGE_SCENE_FIXTURE_COUNT)
            .map(pending_plan)
            .collect(), // 最大合法候选含八千一百九十二个强句柄计划。
    };
    let tracker = PlacementSceneLoadTracker {
        generation: 9, // Scene跟踪身份与候选一致。
        revision: 7,   // Scene跟踪身份与候选一致。
        placement_ids: (0..LARGE_SCENE_FIXTURE_COUNT)
            .map(|index| format!("placement-{index}"))
            .collect(), // 规划唯一性集合不得在采用帧整表析构。
        scene_ids: HashSet::new(), // 本测试聚焦最大placement集合。
        ready_scene_ids: HashSet::new(), // 无额外Scene信用即可验证计划退役。
        queued_scene_ids: HashSet::new(), // 无额外排队身份。
        scene_checks: VecDeque::new(), // 无额外检查队列。
    };
    let mut state = ScenePlacementRuntimeState::default(); // 构造采用前的正式候选阶段。
    state.pending = Some(pending); // 完整计划仍供候选根生成使用。
    state.scene_load = Some(tracker); // Scene身份仍用于采用前热更事件门。
    retirement::retire_plan_data(&mut state); // 采用边界只移动两份所有权。
    assert!(state.pending.is_none() && state.scene_load.is_none()); // 采用后旧候选身份立即失效。
    let retired = state.retired_plan.as_ref().expect("候选进入唯一退役槽");
    assert_eq!(
        retired
            .candidate
            .as_ref()
            .expect("强计划仍由退役槽持有")
            .plans
            .len(),
        LARGE_SCENE_FIXTURE_COUNT,
    ); // 采用调用本身没有同步析构大Vec。
    assert_eq!(
        retired
            .candidate
            .as_ref()
            .expect("Scene跟踪器与计划同代退役")
            .placement_ids
            .len(),
        LARGE_SCENE_FIXTURE_COUNT,
    ); // 稳定ID集合同样完整转移。

    let mut app = App::new(); // 使用生产清理系统验证采用后的退役预算。
    app.insert_resource(state)
        .add_systems(Update, retirement::cleanup_retired_placement_plan);
    app.update(); // 第一帧优先释放pending计划。
    let retired_candidate = app
        .world()
        .resource::<ScenePlacementRuntimeState>()
        .retired_plan
        .as_ref()
        .and_then(|retired| retired.candidate.as_ref())
        .expect("首帧后仍有强计划");
    let remaining_plans =
        retired_candidate.plans.len() + usize::from(retired_candidate.current_plan.is_some()); // O(1)取出的下一计划仍由嵌套游标完整持有。
    assert_eq!(
        remaining_plans,
        LARGE_SCENE_FIXTURE_COUNT - retirement::PLACEMENT_PLAN_RETIRE_BUDGET_PER_FRAME,
    ); // 最坏候选采用后每帧只释放一百二十八条计划。
}

#[test]
fn plan_paths_and_ids_share_the_string_byte_budget() {
    let scene_id = SceneId::parse("MAP-placement-retire-string-bytes").unwrap();
    // 计划数低于每帧额度，确保仅字节预算能阻塞退役。
    let plans = (0..32).map(|index| {
        let mut plan = pending_plan(index);
        plan.record.id = format!("{}{index}", "a".repeat(511));
        plan.record.asset_path = format!("{}.glb", "面".repeat(1022));
        plan
    }).collect();
    let mut state = ScenePlacementRuntimeState::default(); // 构造采用终止边界。
    state.pending = Some(PendingPlacementRevision {
        motion_clips: None,
        terrain_holes: Default::default(),
        terrain_patch_count: 0,
        streamed_volumes: Vec::new(),
        generation: 1,                                           // 测试代次。
        revision: 1,                                             // 测试修订。
        scene_id,                                                  // 测试场景。
        building_preset_revision: TEST_BUILDING_PRESET_REVISION, // 候选目录身份随计划退役。
        building_clearances: BuildingVegetationClearanceState::empty_regions(), // 本测试不包含建筑。
        building_clearance_floor_heights: Default::default(),
        plans,
    });
    retirement::retire_plan_data(&mut state); // 转成不析构内部字符串的游标。
    let advance = retirement::advance_retired_plan(
        state
            .retired_plan
            .as_mut()
            .expect("长字符串计划已进入退役槽"),
    );
    assert!(advance.string_bytes <= retirement::PLACEMENT_PLAN_RETIRE_STRING_BYTES_PER_FRAME); // 多个普通合法字符串不能合计越过三十二KiB。
    assert!((1..32).contains(&advance.top_level_items));
}

#[test]
fn scene_load_polling_never_scans_the_full_plan_in_one_frame() {
    let ids = (1..=LARGE_SCENE_FIXTURE_COUNT)
        .map(|index| asset_id::<WorldAsset>(1_000 + index as u128))
        .collect::<Vec<_>>(); // 最坏情况下每条placement引用不同GLB。
    let mut tracker = PlacementSceneLoadTracker {
        generation: 3,                                                 // 测试代次。
        revision: 9,                                                   // 测试修订。
        placement_ids: HashSet::new(), // 本测试只验证Scene轮询，规划ID退役另有专项回归。
        scene_ids: ids.iter().copied().collect::<HashSet<_>>(), // O(1)事件归属全集。
        ready_scene_ids: HashSet::new(), // 初始没有任何Ready信用。
        queued_scene_ids: ids.iter().copied().collect::<HashSet<_>>(), // 首轮全部ID都已去重排队。
        scene_checks: ids.iter().copied().collect::<VecDeque<_>>(), // 队列总量可大，单帧弹出量必须小。
    };
    let mut calls = 0usize; // 统计实际状态查询次数。
    let first = loading::poll_scene_loads(&mut tracker, &mut |_id| {
        calls += 1; // 每个弹出ID只查询一次。
        loading::PlacementSceneDependencyState::Waiting // Waiting ID回到队尾，但同帧不再弹出。
    });
    assert_eq!(
        first.checked,
        loading::PLACEMENT_SCENE_LOAD_CHECK_BUDGET_PER_FRAME,
    ); // 首帧精确只查一百二十八项。
    assert_eq!(calls, loading::PLACEMENT_SCENE_LOAD_CHECK_BUDGET_PER_FRAME); // 闭包证明没有隐藏第二遍。
    assert_eq!(tracker.scene_checks.len(), LARGE_SCENE_FIXTURE_COUNT); // Waiting轮转不丢ID，也不同帧缩短全队列。

    let mut frames = 0usize; // 所有ID变成Ready必须跨足够多帧。
    while tracker.ready_scene_ids.len() < tracker.scene_ids.len() {
        let advance = loading::poll_scene_loads(&mut tracker, &mut |_id| {
            loading::PlacementSceneDependencyState::Ready // 本轮弹出的唯一ID全部首次Ready。
        });
        assert!(advance.checked <= loading::PLACEMENT_SCENE_LOAD_CHECK_BUDGET_PER_FRAME); // 后续每帧同样受硬预算限制。
        frames += 1; // 统计Ready扫描帧数。
    }
    assert_eq!(
        frames,
        LARGE_SCENE_FIXTURE_COUNT / loading::PLACEMENT_SCENE_LOAD_CHECK_BUDGET_PER_FRAME,
    ); // 八千一百九十二个唯一Scene同样需要六十四帧。
    assert!(tracker.scene_checks.is_empty()); // 全Ready后稳定帧不再轮询任何ID。
}
