//! 在原有记录预算内校验摆放、解析地形绑定，冻结建筑净空、碰撞与运动身份。
use bevy::{prelude::*, world_serialization::WorldAsset};
use feathrise_scene_content::{
    BuildingPresetRegistry, BuildingWorldQuad, SceneId, ScenePlacementAssetTarget,
    ScenePlacementRecord, ScenePlacementsAsset, valid_building_preset_id,
};
use feathrise_scene_model::planning::{
    PendingPlacementPlan, PlacementMotion, PlacementPlanner, PlacementPlanning, PlacementPlanningAdvance,
};

pub const PLACEMENT_PLAN_RECORD_BUDGET_PER_FRAME: usize = 128; // 普通记录的校验、拷贝和句柄请求不得超过本额度。

/// 使用场景资产根内的相对 GLB/GLTF 路径，并直接比较扩展名以避免复制路径。
pub fn validate_asset_path(path: &str) -> bool {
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

/// 正式场景和独立系统回归共用的批次规划器。
pub struct BatchPlanner;

impl PlacementPlanner for BatchPlanner {
    fn advance_planning_bound(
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
            // 作者层包围矩形不是实际洞口。按同一输入逐条累计全图预算，不能让多个地形各自放过第 33 项。
            let enabled = source.editor.participates();
            if enabled && let Some(patch) = &source.terrain_patch {
                planning.map_terrain_roots += 1;
                if planning.map_terrain_roots > 32 {
                    return Err("场景三维地形实例超过32项预算，请拆分场景内容".into());
                }
                if !patch.streamed_volume {
                    planning.map_terrain_holes += patch.cutouts.len() + usize::from(patch.cutout.is_some());
                    if planning.map_terrain_holes > feathrise_scene_content::MAX_TERRAIN_CUTOUTS {
                        return Err("场景三维地形洞口超过32项预算".into());
                    }
                }
            }
            if !enabled || !planning.terrain_filter.accepts(source) {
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
            planning.terrain_patch_count += usize::from(record.terrain_patch.is_some());
            if let Some(patch) = record.terrain_patch.as_ref().filter(|p| p.streamed_volume) {
                // v3 作者根只声明一个包围矩形，驻留完成后才换成真实洞口列表。
                // 若沿用旧单值格式或多个洞口，后台的版本根校验必失败，应在交接前拒绝整批。
                if patch.cutout.is_some() || patch.cutouts.len() != 1 {
                    return Err(format!("流送地形 {} 必须以 cutouts 声明一个作者包围矩形", record.id));
                }
                planning.streamed_volumes.push(record);
                planning.next_record += 1;
                advance.records_completed += 1;
                continue;
            }
            planning.terrain_holes.extend(holes);
            let scene = load_assets(&record); // 每帧请求次数不超过记录预算。
            let scene_id = scene.id(); // 复用同一GLB的所有记录共享一个依赖身份。
            if !record.asset_target.is_builtin() && planning.scene_ids.insert(scene_id) {
                planning.queued_scene_ids.insert(scene_id); // 初始检查队列与去重集同步建立。
                planning.scene_checks.push_back(scene_id); // 收尾时只移动队列，不遍历全部计划。
            }
            let automatic = planning.motion_tracks.as_ref().and_then(|tracks| tracks.get(&record.id));
            // 地形、建筑和院落仍由各自的系统持有。没有合法移动碰撞盒的旧手动对象保留原正式碰撞。
            let independent = record.terrain_patch.is_none() && record.building_preset_id.is_none()
                && record.courtyard.is_none();
            if !independent && automatic.is_some() {
                return Err(format!("场景动画对象 {} 必须是独立的普通摆放", record.id));
            }
            let motion = if let Some(clips) = &planning.motion_clips {
                if let Some(tracks) = clips.placement(&record.id) {
                    let motion = PlacementMotion::Glb(tracks.clone());
                    let needs_collider = record.asset_target.has_gltf_collision()
                        || matches!(&record.asset_target, ScenePlacementAssetTarget::EditableCuboid { collision: true, .. }
                            | ScenePlacementAssetTarget::EditableMesh { collision: true, .. });
                    // 材质片段沿用静态碰撞。来源与轨道不再匹配时不能把带键的材质静默丢掉。
                    let available = motion.transform_track().is_none_or(|first| {
                        automatic.is_some_and(|track| track.has_transform()) || !needs_collider || first.collider_for(&record).is_some()
                    });
                    if motion.has_material() && (!record.supports_scene_motion_material() || !available) {
                        return Err(format!("场景动画的材质目标 {} 与当前摆放类型或运动碰撞不兼容", record.id));
                    }
                    (independent && available).then_some(motion)
                } else { None }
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
                route: crate::reuse_placement(&record, motion.as_ref().and_then(PlacementMotion::transform_track).is_some()),
                motion,
                record,       // 已校验完整快照移入候选计划。
                scene,                        // Scene0锚点与上述记录的asset_path精确对应。
                rotation: transform.rotation, // 平移和缩放取上方同一份已解析记录。
            });
            planning.next_record += 1; // 只有计划所有权完整存入后才推进文档游标。
            advance.records_completed += 1;
        }

        advance.complete = planning.next_record == planning.total_records; // 空文档与全部成功的文档都能明确收尾。
        Ok(advance) // 失败不会移出半成品，由调用者保留旧活动批次。
    }
}
