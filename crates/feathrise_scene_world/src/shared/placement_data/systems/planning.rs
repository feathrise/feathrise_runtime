//! 世界持有摆放输入身份和计划交接，逐记录校验与取源由装配的规划器推进。
//!
//! 【功能设计】主线程每帧最多处理一百二十八条记录，按顺序冻结有效记录。
//! 全部记录成功后才把完整计划交给隐藏候选根。

use std::collections::{HashSet, VecDeque}; // 实例ID唯一性与Scene首轮检查队列均按公开上限有界。
use std::sync::Arc; // 完整建筑净空只在规划收尾冻结一次并移交候选。

use bevy::prelude::*; // Rect、Transform、Handle与GLTF Scene0资产标签。
use feathrise_scene_content::{BuildingPresetRegistry, SceneId, ScenePlacementsAsset, SceneSourcePreviews};
use feathrise_scene_model::planning::{PlacementPlanner, PlacementPlanning, PlacementPlanningAdvance};
use super::super::resources::{PendingPlacementRevision, PlacementSceneLoadTracker};
#[cfg(test)]
use bevy::world_serialization::WorldAsset;
#[cfg(test)]
use feathrise_scene_content::ScenePlacementRecord;
#[cfg(test)]
pub(super) use feathrise_scene_placement::planning::PLACEMENT_PLAN_RECORD_BUDGET_PER_FRAME;

/// 世界只在真实规划帧调用一次已装配的实现。源句柄和绑定姿态由当前实例域提供，
/// 两个逐记录操作在装配时静态确定，不在记录循环中动态派发。
#[derive(Resource)]
pub struct PlacementPlanningDriver(pub(super) fn(
    &mut PlacementPlanning,
    &ScenePlacementsAsset,
    &BuildingPresetRegistry,
    &AssetServer,
    Option<&SceneSourcePreviews>,
    &SceneId,
    &super::terrain_scope::TerrainDomainInputs,
) -> Result<PlacementPlanningAdvance, String>);

impl PlacementPlanningDriver {
    pub fn new<P: PlacementPlanner>() -> Self {
        Self(|work, document, buildings, server, previews, scene, terrain| {
            P::advance_planning_bound(
                work,
                document,
                buildings,
                &mut |record| super::placement_scene_source(server, previews, scene, record),
                &mut |record| record.terrain_binding.as_ref()
                    .filter(|_| record.terrain_patch.is_none())
                    .map(|binding| terrain.binding_pose(binding, scene))
                    .transpose(),
            )
        })
    }
}

/// 从已确认完整的清单和摆放资产建立空增量事务。
#[allow(clippy::too_many_arguments)]
pub(super) fn begin_planning(
    generation: u32,               // 当前场景代次。
    revision: u32,                 // 新尝试修订。
    scene_id: SceneId,                 // 当前场景稳定ID。
    catalog_revision: u64,         // 当前目录修订。
    building_preset_revision: u64, // 当前建筑目录修订；净空必须与这一快照一致。
    manifest_id: bevy::asset::AssetId<feathrise_scene_content::SceneManifestAsset>, // 清单输入身份。
    document_id: bevy::asset::AssetId<ScenePlacementsAsset>, // 摆放JSON输入身份。
    world_bounds: Rect,            // 已校验世界范围。
    total_records: usize,          // 启动时冻结的记录数。
) -> PlacementPlanning {
    PlacementPlanning {
        terrain_filter: Default::default(),
        motion_tracks: None,
        motion_clips: None,
        map_terrain_roots: 0,
        map_terrain_holes: 0,
        terrain_patch_count: 0,
        streamed_volumes: Vec::new(),
        terrain_holes: Vec::new(),
        generation,                      // 迟到规划必须同时匹配代次。
        revision,                        // 迟到规划必须同时匹配修订。
        scene_id,                          // 迟到规划必须同时匹配场景。
        catalog_revision,                // 目录换句柄时取消本事务。
        building_preset_revision,        // 建筑净空参数换代时取消本事务。
        manifest_id,                     // 清单身份不在跨帧通过场景ID重新猜测。
        document_id,                     // 摆放身份不在跨帧通过路径重新猜测。
        world_bounds,                    // 后续记录仅执行廉价Rect包含检查。
        total_records,                   // 跨帧长度变化不能被混入旧计划。
        next_record: 0,                  // 从文档首条开始。
        ids: HashSet::new(),             // 不在启动帧为八千一百九十二项预先建全表。
        plans: Vec::new(),               // 按完成顺序增量增长，不一次克隆文档。
        building_clearances: Vec::new(), // 只在建筑记录完整通过后追加，不发布规划前缀。
        building_clearance_floor_heights: Vec::new(),
        scene_ids: HashSet::new(),        // 只在首次见到Scene0句柄时增长。
        queued_scene_ids: HashSet::new(), // 与去重ID同帧增量建立。
        scene_checks: VecDeque::new(),    // 每个唯一Scene只排入一次首轮检查。
    }
}

/// 确认跨帧事务仍然对应当前目录和资产句柄。
pub(super) fn planning_matches_inputs(
    planning: &PlacementPlanning,  // 进行中事务的冻结身份。
    generation: u32,               // 当前场景代次。
    scene_id: &SceneId,                // 当前场景ID。
    catalog_revision: u64,         // 当前目录修订。
    building_preset_revision: u64, // 当前建筑目录修订。
    manifest_id: bevy::asset::AssetId<feathrise_scene_content::SceneManifestAsset>, // 当前清单句柄ID。
    document_id: bevy::asset::AssetId<ScenePlacementsAsset>, // 当前摆放句柄ID。
) -> bool {
    planning.generation == generation
        && planning.scene_id == *scene_id
        && planning.catalog_revision == catalog_revision
        && planning.building_preset_revision == building_preset_revision
        && planning.manifest_id == manifest_id
        && planning.document_id == document_id // 任一身份变化都必须由新事务从头规划。
}

/// 无地形绑定时仍走正式增量规划。
#[cfg(test)]
pub(super) fn advance_planning(
    planning: &mut PlacementPlanning, // 本帧只改动精确游标和已完成前缀。
    document: &ScenePlacementsAsset,    // 当前Assets内与冻结ID相同的资产。
    building_registry: &BuildingPresetRegistry, // 建筑引用、模型来源和净空都从同一原子目录快照解析。
    load_assets: &mut impl FnMut(
        &ScenePlacementRecord,
    ) -> Handle<WorldAsset>, // 生产路径请求Scene0锚点；直接网格由公共构建器逐帧请求。
) -> Result<PlacementPlanningAdvance, String> {
    feathrise_scene_placement::planning::BatchPlanner::advance_planning_bound(
        planning, document, building_registry, load_assets, &mut |_| Ok(None),
    )
}

/// 将完整规划O(1)移交给候选记录与去重Scene加载跟踪器。
pub(super) fn finish_planning(
    planning: PlacementPlanning, // 调用前必须已确认complete。
) -> (PendingPlacementRevision, PlacementSceneLoadTracker) {
    debug_assert_eq!(planning.next_record, planning.total_records); // 内部误用不能发布半份计划。
    let pending = PendingPlacementRevision {
        motion_clips: planning.motion_clips,
        terrain_patch_count: planning.terrain_patch_count,
        streamed_volumes: planning.streamed_volumes,
        terrain_holes: Arc::from(planning.terrain_holes),
        generation: planning.generation, // 候选根继承规划代次。
        revision: planning.revision,     // 候选根继承规划修订。
        scene_id: planning.scene_id,         // 候选根继承规划场景身份。
        building_preset_revision: planning.building_preset_revision, // 候选携带生成净空的目录身份。
        building_clearances: Arc::from(planning.building_clearances), // Vec零拷贝冻结，后台消费者只浅克隆Arc。
        building_clearance_floor_heights: Arc::from(planning.building_clearance_floor_heights),
        plans: planning.plans, // 已校验记录和强句柄整体移动，不深拷贝。
    };
    let tracker = PlacementSceneLoadTracker {
        generation: pending.generation,  // 加载结果必须对应同一代次。
        revision: pending.revision,      // 加载结果必须对应同一修订。
        placement_ids: planning.ids, // 已完成唯一性校验的稳定ID随候选移动，最终由固定预算退役器逐项释放。
        scene_ids: planning.scene_ids, // 事件归属集直接移动。
        ready_scene_ids: HashSet::new(), // 只有AssetServer实际证明完整依赖后才增加。
        queued_scene_ids: planning.queued_scene_ids, // 首轮队列去重集直接移动。
        scene_checks: planning.scene_checks, // 首轮检查队列直接移动。
    };
    (pending, tracker) // 两份结果在同一系统帧一起安装。
}
