//! 隐藏候选复用未变正式根；分帧索引与搬运，不重建玩法组件或World实例。

use super::super::super::components::{
    BuiltinPlacementVisual, BuiltinPlacementVisualRoot, PlacementBuildingCollisionReady,
    PlacementDirectSource, PlacementWorldInstanceReady,
};
use super::*;
use crate::shared::world_asset_lifecycle::WorldAssetLifecycleIndex;
use avian3d::prelude::ColliderOf;
use bevy::camera::primitives::Aabb;
use std::hash::{Hash, Hasher};

#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct PlacementReuseInputs<'w, 's> {
    pub(super) direct: DirectViews<'w, 's>,
    roots: InstanceQuery<
        'w,
        's,
        (
            &'static ScenePlacementInstance,
            Option<&'static WorldAssetRoot>,
            Option<&'static PlacementDirectSource>,
            Option<&'static PlacementBuildingCollisionGeneration>,
            Option<&'static PlacementBuildingCollisionReady>,
            Option<&'static BuiltinPlacementVisualRoot>,
            Option<&'static super::super::super::motion::MotionPlatform>,
            Option<&'static super::super::super::terrain_collision::SourceSceneCollision>,
            Has<super::super::super::source_grounding::SourceGroundingRequired>,
        ),
    >,
    builtin_visuals: InstanceQuery<
        'w,
        's,
        (&'static ChildOf, Option<&'static ColliderOf>),
        (With<BuiltinPlacementVisual>, With<Mesh3d>, With<Aabb>),
    >,
    lifecycle: Res<'w, WorldAssetLifecycleIndex>,
}

const REUSE_INDEX_BUDGET: usize = 128;

fn id_hash(id: &str) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    id.hash(&mut hasher);
    hasher.finish()
}

/// 只遍历原活动批次自己的已知根，独立作者预览与其他场景永远不会被接管。
pub(super) fn index_active_roots(
    state: &mut ScenePlacementRuntimeState,
    status: &mut ScenePlacementRuntimeStatus,
    roots: &PlacementReuseInputs,
) -> bool {
    let Some(active) = state.active.as_ref() else {
        return true;
    };
    // 旧批次标记清理完成后才给复用根装新候选身份，避免旧清理游标移除新票据。
    if active.marker_cleanup_cursor < active.roots.len() {
        return false;
    }
    let staging = state.staging.as_mut().expect("候选容器已建立");
    let end = (staging.reuse.cursor + REUSE_INDEX_BUDGET).min(active.roots.len());
    for &entity in &active.roots[staging.reuse.cursor..end] {
        let Ok((instance, ..)) = roots.roots.get(entity) else {
            continue;
        };
        if !instance.is_active() {
            continue;
        }
        staging
            .reuse
            .index
            .entry(id_hash(instance.id()))
            .and_modify(|entry| *entry = None)
            .or_insert(Some(entity));
        // Hash碰撞或重复身份一律不复用该桶；后续仍走原完整候选，不会少生成对象。
    }
    if staging.reuse.cursor != end {
        status.advance_progress();
    }
    staging.reuse.cursor = end;
    end == active.roots.len()
}

pub(super) enum Reuse {
    Carried(Entity, bool),
    Refresh(Entity, AssetId<bevy::world_serialization::WorldAsset>),
}

/// 命中ID仅是线索，正式作者记录必须完全一致才有权沿用原Entity。
pub(super) fn reuse_placement(
    commands: &mut Commands,
    map: &SceneId,
    plan: &PendingPlacementPlan,
    staging: &mut PlacementStaging,
    active: Option<&PlacementActiveBatch>,
    roots: &PlacementReuseInputs,
) -> Option<Reuse> {
    let active = active?;
    // 地形根依赖本批次洞口/碰撞发布票据，仍由原完整地形候选处理；普通对象沿用运行状态。
    if plan.record.terrain_patch.is_some()
        || (plan.motion.is_none() && plan.record.asset_target.has_gltf_collision()) // 静态 GLB 碰撞仍须对应新网格。
        || plan.record.terrain_binding.is_some()
        || (plan.record.building_preset_id.is_some()
            && active.building_preset_revision != staging.building_preset_revision)
    {
        return None;
    }
    let entity = staging
        .reuse
        .index
        .get(&id_hash(&plan.record.id))
        .copied()
        .flatten()?;
    let (instance, asset, direct_source, collision_generation, collision_ready, builtin_visual, motion, source_collision, source_grounding) =
        roots.roots.get(entity).ok()?;
    // 作者记录没变也可能换成冻结来源；旧 WorldAsset 不能借新候选的身份继续复用。
    if plan.record.asset_target.is_scene0() && asset.is_none_or(|asset| asset.0.id() != plan.scene.id()) {
        return None;
    }
    if source_grounding || source_collision.is_some_and(|source| source.is_tracked()) {
        return None; // 这两类根的节点结果绑定当前地形或完整源碰撞代次，不能借用旧物理门。
    }
    match (motion, plan.motion.as_ref()) {
        (None, None) => {}
        (Some(platform), Some(track)) if platform.motion.shares_definition(track) => {}
        _ => return None, // 同批动画更新一起更换相位。未更新的动画根保留当前相位。
    }
    // 组件值属于工程运行态。仅组件变化也要经候选采用，不能让旧玩法状态覆盖新的配置。
    if instance.editor_components() != &plan.record.editor.components || !instance.matches_record(map, &plan.record) {
        return None;
    }
    if matches!(&plan.record.asset_target,
        feathrise_scene_content::ScenePlacementAssetTarget::Mesh { .. }
            | feathrise_scene_content::ScenePlacementAssetTarget::Primitive { .. })
    {
        let source = direct_source?;
        if source.0.id() != plan.scene.id() {
            // 换源仍必须逐图元等待新资产。没有原始图元地址或依赖碰撞的对象走完整候选。
            return (!instance.is_building() && roots.direct.registered(entity))
                .then_some(Reuse::Refresh(entity, source.0.id()));
        }
    }
    // Avian 会连同旧刚体销毁仍由它持有的 ColliderOf 实体，即使网格的 ChildOf 已经搬走。
    // 缺网格或碰撞仍属于将退役批次时，走原隐藏候选，在新批次下准备完整网格和碰撞后再交接。
    if plan.record.asset_target.is_builtin_mesh()
        && !builtin_visual
            .and_then(|visual| roots.builtin_visuals.get(visual.0).ok())
            .is_some_and(|(parent, collider)| {
                parent.parent() == entity && collider.is_none_or(|link| link.body != active.root)
            })
    {
        return None;
    }
    carry(commands, entity, instance, staging, active)?;
    let ready = if let Some(asset) = asset {
        // 复用不是伪造World Ready。当前真实World epoch重投原联合结算；热更间隙继续等真实observer。
        if let Some(epoch) = roots.lifecycle.current_ready_epoch(entity, asset.0.id()) {
            commands
                .entity(entity)
                .insert(PlacementWorldInstanceReady(epoch));
        }
        false
    } else if instance.is_building() {
        collision_generation
            .zip(collision_ready)
            .is_some_and(|(generation, ready)| {
                generation.world_ready > 0 && ready.0 == generation.world_ready
            })
    } else {
        true
    };
    Some(Reuse::Carried(entity, ready))
}

/// 同源复用和完成准备的换源共用一个父节点。未完成的换源不能提前挂到 carry，
/// 否则取消时根还不在 staging.roots 中，清理游标无法归还它。
pub(super) fn carry(
    commands: &mut Commands, entity: Entity, instance: &ScenePlacementInstance,
    staging: &mut PlacementStaging, active: &PlacementActiveBatch,
) -> Option<()> {
    let carried = instance.carried_to(staging.gate.clone())?;
    let (carry, _) = *staging.reuse.carry.get_or_insert_with(|| {
        let carry = commands
            .spawn((
                Name::new("未变摆放运行实例"),
                Transform::IDENTITY,
                Visibility::Inherited,
                ChildOf(active.root), // 候选未采用时保留旧画面与原共享刚体，不出现隐藏或双重实例。
            ))
            .id();
        (carry, active.root)
    });
    commands.entity(entity).insert((
        carried,
        ChildOf(carry),
        PlacementPendingInstance,
        PlacementPendingRevision {
            generation: staging.generation,
            revision: staging.revision,
        },
    ));
    Some(())
}
