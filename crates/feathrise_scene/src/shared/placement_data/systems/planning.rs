//! 正式placement文件的固定预算增量校验与Scene0计划。
//!
//! 【功能设计】主线程每帧最多处理一百二十八条记录，按顺序冻结有效记录。
//! 全部记录成功后才把完整计划交给隐藏候选根。

use std::collections::{HashSet, VecDeque}; // 实例ID唯一性与Scene首轮检查队列均按公开上限有界。
use std::sync::Arc; // 完整建筑净空只在规划收尾冻结一次并移交候选。

use bevy::prelude::*; // Rect、Transform、Handle与GLTF Scene0资产标签。
use bevy::world_serialization::WorldAsset; // 规划为每条记录建立强WorldAsset句柄。
use feathrise_scene_content::{
    BuildingPresetRegistry, BuildingWorldQuad, SceneId, ScenePlacementAssetTarget,
    ScenePlacementRecord, ScenePlacementsAsset, valid_building_preset_id,
};

use super::super::resources::{
    PendingPlacementPlan, PendingPlacementRevision, PlacementPlanning,
    PlacementSceneLoadTracker,
}; // 规划游标存入唯一运行时事务。

pub(super) const PLACEMENT_PLAN_RECORD_BUDGET_PER_FRAME: usize = 128; // 普通记录的校验、拷贝和句柄请求不得超过本额度。

/// 本帧增量规划实际推进的小型证据。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct PlacementPlanningAdvance {
    pub(super) records_completed: usize,
    pub(super) complete: bool,         // 只有全部记录变成强句柄计划时为true。
}

impl PlacementPlanningAdvance {
    /// 稳定轮询不得冒充保存交接的进度心跳。
    pub(super) fn made_progress(self) -> bool {
        self.records_completed > 0
    }
}

/// 使用场景资产根内的相对 GLB/GLTF 路径，并直接比较扩展名以避免复制路径。
pub(super) fn validate_asset_path(path: &str) -> bool {
    !path.starts_with('/')
        && !path.contains("..")
        && !path.contains('\\')
        && path.rsplit_once('.').is_some_and(|(_, extension)| {
            extension.eq_ignore_ascii_case("glb") || extension.eq_ignore_ascii_case("gltf")
        })
}

/// 校验单条摆放的变换和来源，不拷贝整条记录。
fn validate_record_transform(
    record: &ScenePlacementRecord, // 当前资产中即将被单条冻结的记录。
    scene_id: &SceneId,              // 诊断与范围冻结所属场景。
    bounds: Rect,                // 规划启动时已校验的世界XZ范围。
) -> Result<Transform, String> {
    if record.id.trim().is_empty()
        || !(if record.asset_target.is_builtin() { record.asset_path.is_empty() } else { validate_asset_path(&record.asset_path) })
        || record
            .building_preset_id
            .as_deref()
            .is_some_and(|id| !valid_building_preset_id(id))
    {
        return Err(format!("实例{}的ID、模型路径或建筑预设ID无效", record.id));
    }
    record.validated_transform(scene_id, bounds) // 公共入口保证F12、保存预检和运行时不存在边界分叉。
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
        terrain_patch_count: 0,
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
    advance_planning_bound(planning,document,building_registry,load_assets,&mut |_|Ok(None))
}

pub(super) fn advance_planning_bound(
    planning: &mut PlacementPlanning,
    document: &ScenePlacementsAsset,
    building_registry: &BuildingPresetRegistry,
    load_assets: &mut impl FnMut(&ScenePlacementRecord)->Handle<WorldAsset>,
    resolve_binding: &mut impl FnMut(&ScenePlacementRecord)->Result<Option<feathrise_scene_content::TerrainObjectTransform>,String>,
) -> Result<PlacementPlanningAdvance, String> {
    if building_registry.revision != planning.building_preset_revision {
        return Err("建筑预设目录在显式实例增量规划期间换代".to_owned()); // 不把两个目录修订的净空拼成同一候选。
    }
    if document.scene_id != planning.scene_id || document.placements.len() != planning.total_records {
        return Err(format!(
            "场景{}的摆放文件在增量规划期间换代",
            planning.scene_id,
        )); // 不将新旧文档的记录前缀组成候选。
    }
    let mut advance = PlacementPlanningAdvance::default(); // 本帧真实工作量供heartbeat与测试读取。
    while planning.next_record < planning.total_records
        && advance.records_completed < PLACEMENT_PLAN_RECORD_BUDGET_PER_FRAME
    {
        let source = &document.placements[planning.next_record];
        if !source.editor.participates() || !planning.terrain_filter.accepts(source) {
            planning.next_record += 1;
            advance.records_completed += 1;
            continue;
        }
        let source_pose = validate_record_transform(source, &planning.scene_id, planning.world_bounds)?;
        let resolved = resolve_binding(source)?;
        let transform = resolved.map_or(source_pose, |pose| pose.as_transform());
        if !planning.ids.insert(source.id.clone()) {
            return Err(format!("场景{}包含重复实例ID {}", planning.scene_id, source.id));
        }
        // 可编辑网格共享不可变来源，单条快照只覆盖当前地形绑定解析出的变换。
        let mut record = source.clone();
        record.translation = transform.translation.to_array();
        record.scale = transform.scale.to_array();
        if resolved.is_some() {
            record.set_rotation(transform.rotation)?;
        }
        if let Some(building_preset_id) = record.building_preset_id.as_deref() {
            let preset = building_registry
                .resolve(building_preset_id)
                .ok_or_else(|| {
                    format!(
                        "摆放实例{}引用不存在的建筑预设{}",
                        record.id, building_preset_id,
                    )
                })?; // 旧别名由目录统一解析，真正失效的身份拒绝整份修订。
            if preset.asset_path != record.asset_path
                || preset.asset_target != record.asset_target
            {
                return Err(format!(
                    "摆放实例{}的模型来源与建筑预设{}不一致",
                    record.id, building_preset_id,
                )); // 防止只借用另一预设净空却实例化不对应的模型。
            }
            planning
                .building_clearances
                .push(BuildingWorldQuad::from_local_rect(
                    preset.vegetation_clearance, // 净空独立于实体占地与门前空间。
                    record.translation,  // 与正式根使用同一世界平移。
                    record.yaw_degrees,  // 与正式根使用同一Y轴旋转。
                    record.scale,        // 非均匀X/Z缩放同样保留为精确四边形。
                )); // 每条建筑只追加一个固定大小值，完整规划后再统一冻结。
            planning.building_clearance_floor_heights.push(
                record.translation[1]
                    + preset.foundation.model_base_y * record.scale[1],
            ); // 模型根Y不一定是地基Y，必须沿用建筑实际模型基准。
        }
        let holes = record.terrain_cutouts(planning.world_bounds)?;
        if record
            .terrain_patch
            .as_ref()
            .is_some_and(|p| p.streamed_volume)
        {
            // v3载体只记录作者包围范围。附近真实网格由流送域授信，不能整体开洞或实例化标记三角。
            planning.terrain_patch_count += 1;
            if planning.terrain_patch_count > 32 {
                return Err("场景三维地形作者层超过32项".into());
            }
            planning.next_record += 1;
            advance.records_completed += 1;
            continue;
        }
        for hole in holes {
            if planning.terrain_holes.len() >= feathrise_scene_content::MAX_TERRAIN_CUTOUTS {
                return Err("场景三维地形洞口超过32项预算".into());
            }
            planning.terrain_holes.push(hole);
        }
        if record.terrain_patch.is_some() {
            planning.terrain_patch_count += 1;
            if planning.terrain_patch_count > 32 {
                return Err("场景三维地形实例超过32项预算，请拆分场景内容".into());
            }
        }
        let scene = load_assets(&record); // 每帧请求次数不超过记录预算。
        let scene_id = scene.id(); // 复用同一GLB的所有记录共享一个依赖身份。
        if !record.asset_target.is_builtin() && planning.scene_ids.insert(scene_id) {
            planning.queued_scene_ids.insert(scene_id); // 初始检查队列与去重集同步建立。
            planning.scene_checks.push_back(scene_id); // 收尾时只移动队列，不遍历全部计划。
        }
        use super::super::motion::PlacementMotion;
        let automatic = planning.motion_tracks.as_ref().and_then(|tracks| tracks.get(&record.id));
        // 地形、建筑和院落仍由各自的系统持有。没有合法移动碰撞盒的旧手动对象保留原正式碰撞。
        let independent = record.terrain_patch.is_none() && record.building_preset_id.is_none()
            && record.courtyard.is_none();
        if !independent && automatic.is_some() {
            return Err(format!("场景动画对象 {} 必须是独立的普通摆放", record.id));
        }
        let motion = if let Some(clips) = &planning.motion_clips {
            clips.placement(&record.id).and_then(|tracks| {
                let motion = PlacementMotion::Glb(tracks.clone());
                let needs_collider = record.asset_target.has_gltf_collision()
                    || matches!(&record.asset_target, ScenePlacementAssetTarget::EditableCuboid { collision: true, .. }
                        | ScenePlacementAssetTarget::EditableMesh { collision: true, .. });
                // 材质片段沿用静态碰撞。仅有被外部工具保留的旧配方标记时，以正式摆放类型为准。
                let available = motion.transform_track().map_or(record.asset_target.is_builtin_mesh(), |first| {
                    automatic.is_some_and(|track| track.has_transform()) || !needs_collider || first.collider_for(&record).is_some()
                });
                (independent && available).then_some(motion)
            })
        } else {
            automatic.cloned().map(PlacementMotion::Legacy)
        };
        if let Some(track) = motion.as_ref().and_then(PlacementMotion::transform_track) {
            // 普通对象的绑定只提供已解析底姿；位置通道在播放时仍是场景轴绝对位置。
            if !track.compatible_origin(transform.translation)
                || track.collider_for(&record).is_some_and(|shape| !(shape.center / transform.scale).is_finite())
            {
                return Err(format!("对象 {} 的运动端点或碰撞中心超出有效变换范围", record.id));
            }
        }
        planning.plans.push(PendingPlacementPlan {
            motion,
            record,       // 已校验完整快照移入候选计划。
            scene,                        // Scene0锚点与上述记录的asset_path精确对应。
            transform, // 变换不在候选生成帧重新校验或转换。
        });
        planning.next_record += 1; // 只有计划所有权完整存入后才推进文档游标。
        advance.records_completed += 1;
    }

    advance.complete = planning.next_record == planning.total_records; // 空文档与全部成功的文档都能明确收尾。
    Ok(advance) // 失败不会移出半成品，由调用者保留旧活动批次。
}

/// 将完整规划O(1)移交给候选记录与去重Scene加载跟踪器。
pub(super) fn finish_planning(
    planning: PlacementPlanning, // 调用前必须已确认complete。
) -> (PendingPlacementRevision, PlacementSceneLoadTracker) {
    debug_assert_eq!(planning.next_record, planning.total_records); // 内部误用不能发布半份计划。
    let pending = PendingPlacementRevision {
        motion_clips: planning.motion_clips,
        terrain_patch_count: planning.terrain_patch_count,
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
