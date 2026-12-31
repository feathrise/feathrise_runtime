//! 显式实例隐藏候选的分帧生成、完整复验、原子采用与采用后标记清理。

use feathrise_scene_core::residency::InstanceQuery; // 实例实体查询只借用当前来源域。
use feathrise_scene_core::residency::{InstanceResMut}; // 每个子场景借用独立状态，父图保留原资源。
use bevy::prelude::*; // 候选实体生成、场景根强持有、容器显隐与固定预算标记清理。
use feathrise_scene_model::planning::PlacementSource;
use feathrise_scene_content::SceneId; // 候选容器名称继续使用重建系统已解析的当前场景身份。
use avian3d::prelude::{RigidBody, RigidBodyDisabled}; // 所有内置盒共享禁用候选刚体，采用/退役只切换一次物理门。

use crate::BuildingVegetationClearanceState; // 建筑候选与显式实例在同一原子采用点发布正式净空。

use super::super::building_placement_collision; // 建筑正式根与F12预览共用真实网格静态碰撞。
use super::super::components::{
    ScenePlacementInstance,
    PlacementBuildingCollisionGeneration, PlacementInstanceGate, PlacementPendingInstance,
    PlacementDirectSource, PlacementPendingRevision, PlacementStagingRoot,
}; // 候选批次通过共享门保持作者身份原子切换。
use super::super::{SceneDirectMeshAdvance, SceneDirectMeshBuilder};
use super::super::resources::{
    ScenePlacementGateEpoch, ScenePlacementRuntimePhase, ScenePlacementRuntimeState, ScenePlacementRuntimeStatus,
    PendingPlacementPlan, PlacementActiveBatch, PlacementDirectMeshSpawn, PlacementStaging,
}; // 候选构建游标、联合Ready信用与公开运行时状态。
use super::fail_revision; // 候选身份或容器失效时沿用整份修订失败语义。
use super::retirement::{queue_retired_tree, retire_plan_data}; // 原子采用后旧活动树与大计划分别O(1)转移到固定预算回收器。

mod direct_handoff;
pub(super) use direct_handoff::DirectViews;
mod reuse; // 未变对象保留真实实体及玩法子树，只增量转移容器归属。
pub(super) use reuse::PlacementReuseInputs;

const PLACEMENT_SPAWN_BUDGET_PER_FRAME: usize = 128; // 复杂Scene生成分帧排入隐藏根。
pub(super) const PLACEMENT_READY_VERIFY_BUDGET_PER_FRAME: usize = 128; // 最终Ready身份核对不得在一帧扫描全图根表。
const PLACEMENT_MARKER_CLEANUP_BUDGET_PER_FRAME: usize = 128; // 采用后物理隔离标记只做有界清理。

/// 依赖全部Ready后创建隐藏容器，并在同一候选事务内推进分帧生成和最终采用。
pub(super) fn advance_placement_candidate(
    commands: &mut Commands,
    asset_server: &AssetServer, // 单primitive在生成前非阻塞确认网格及原材质完整Ready。
    primitive_meshes: &Assets<Mesh>, // 已采用Mesh只做常数次属性查询，禁止裸生成蒙皮primitive。
    gate_epoch: &ScenePlacementGateEpoch, // 各场景域的正式批次共用一份变化凭据。
    scene_id: &SceneId,
    state: &mut ScenePlacementRuntimeState,
    status: &mut ScenePlacementRuntimeStatus,
    building_clearances: &mut BuildingVegetationClearanceState,
    container_visibilities: &mut InstanceQuery<&mut Visibility, With<PlacementStagingRoot>>,
    reusable_roots: &PlacementReuseInputs,
) {
    if state.staging.is_none() {
        let pending = state.pending.as_ref().expect("上方已确认候选计划存在");
        let gate = PlacementInstanceGate::new_with_epoch(false, gate_epoch); // 正式候选关闭作者门并接入跨域凭据。
        let mut root = commands
            .spawn((
                Name::new(format!("场景显式实例候选_{scene_id}")),
                PlacementStagingRoot,
                Transform::IDENTITY,
                Visibility::Hidden,
                RigidBody::Static,
                RigidBodyDisabled, // 候选期所有内置盒均无玩法碰撞；原子采用时才解除共享刚体门。
                bevy_tnua::TnuaNotPlatform, // Tnua按ColliderOf读取共享刚体门，隐藏候选不参与角色悬浮地面探测。
            ));
        if let Some(clips) = &pending.motion_clips {
            root.insert(super::super::motion::MotionController::new(scene_id.clone(), clips.clone(), gate.clone()));
        }
        let root = root.id();
        state.staging = Some(PlacementStaging {
            direct_mesh: None,
            direct_built: false,
            reuse: Default::default(),
            terrain_roots: Vec::new(),
            primitive_collision_roots: Vec::new(),
            root,
            roots: Vec::with_capacity(pending.plans.len()), // 已受全图8192项硬门限制，采用后直接移动给活动批次。
            gate,
            generation: pending.generation,
            revision: pending.revision,
            building_preset_revision: pending.building_preset_revision, // 候选采用前持续绑定原目录快照。
            building_clearances: pending.building_clearances.clone(), // 完整数组只增加一个Arc引用。
            building_clearance_floor_heights: pending.building_clearance_floor_heights.clone(),
            next_plan: 0,
            ready_roots: Default::default(), // Entity去重集合最多增长到已校验的全图placement总数。
            blocked_scene_assets: Default::default(), // 首次候选没有尚待根级扫尾的Scene epoch。
            total_instances: pending.plans.len(),
            container_observed: false, // Commands预留Entity不算已生成，至少等下一帧Query确认容器存在。
            eligibility_epoch: 0,
            verification_epoch: 0,
            verification_cursor: 0,
        });
        status.advance_progress(); // 全部Scene依赖已Ready并建立了真实隐藏候选容器。
    }
    if !reuse::index_active_roots(state, status, reusable_roots) { return; }
    if let Err(detail) = spawn_placement_batch(
        // 任一蒙皮或加载错误都沿用整批失败托底。
        commands,         // 所有实体修改仍留在主世界。
        asset_server,     // 非阻塞检查两个精确子资产句柄。
        primitive_meshes, // 最终生成前读取当前Mesh顶点布局。
        state,            // 当前唯一候选事务。
        status,           // 只在真实进展或失败时更新公开诊断。
        reusable_roots,
    ) {
        fail_revision(state, status, detail); // 任一子资产失败保留上一完整活动批次。
        return;
    }
    finish_placement_candidate(
        commands,
        state,
        status,
        building_clearances,
        container_visibilities,
        &reusable_roots.direct,
    );
}

/// 单图元和完整网格共用同一个实例根；多图元未完整建立前不得启动碰撞或授信。
fn spawn_direct_root(
    commands: &mut Commands, scene_id: &SceneId, plan: &PendingPlacementPlan,
    staging_root: Entity, gate: &PlacementInstanceGate, generation: u32, revision: u32,
) -> Entity {
    let transform = plan.transform();
    let mut root = commands.spawn((
        Name::new(format!("场景子资产实例_{}", plan.record.id)),
        transform, Visibility::Inherited,
        ScenePlacementInstance::new_pending(scene_id, &plan.record, gate.clone()),
        PlacementDirectSource(plan.scene.clone()), // 直接图元同样由真实活动根保活完整来源。
        PlacementPendingInstance, PlacementPendingRevision { generation, revision }, ChildOf(staging_root),
    ));
    if let Some(track) = &plan.motion {
        super::super::motion::spawn(&mut root, transform, &plan.record, track.clone());
    }
    root.id()
}

/// 只在完整图元组生成之后启动真实网格碰撞；此前候选保持隐藏且没有 Ready 信用。
fn finish_direct_root(commands: &mut Commands, root: Entity, plan: &PendingPlacementPlan) -> bool {
    let static_collision = plan.route.static_gltf_collision
        || (plan.motion.is_none() && plan.record.terrain_patch.is_some());
    let requires_collision = static_collision || plan.record.building_preset_id.is_some();
    let mut root_commands = commands.entity(root);
    if let Some(collision) = building_placement_collision(&plan.record) {
        root_commands.insert(collision).insert(PlacementBuildingCollisionGeneration::default())
            .observe(super::super::settlement::on_placement_building_collision_ready);
    }
    if static_collision && let Some(collision) = super::super::terrain_placement_collision(&plan.record) {
        root_commands.insert(collision).insert(PlacementBuildingCollisionGeneration::default())
            .observe(super::super::settlement::on_placement_building_collision_ready);
    }
    !requires_collision
}

/// 生成一条依赖已经完整Ready的候选根；返回值说明是否可立即获得Ready信用。
fn spawn_ready_placement(
    commands: &mut Commands,
    scene_id: &SceneId,
    plan: &PendingPlacementPlan,
    staging_root: Entity,
    gate: &PlacementInstanceGate,
    generation: u32,
    revision: u32,
) -> Result<(Entity, bool), String> {
    let transform = plan.transform();
    if matches!(plan.route.source, PlacementSource::BuiltinMesh | PlacementSource::LightOrWind) {
        let mut root_commands = commands.spawn((
            Name::new(format!("场景内置摆放_{}", plan.record.id)),
            transform,
            Visibility::Inherited,
            ScenePlacementInstance::new_pending(scene_id, &plan.record, gate.clone()),
            PlacementPendingInstance,
            PlacementPendingRevision { generation, revision },
            ChildOf(staging_root),
        ));
        if let Some(track) = &plan.motion {
            super::super::motion::spawn(&mut root_commands, transform, &plan.record, track.clone());
        }
        let root = root_commands.observe(super::super::settlement::on_builtin_visual_ready).id();
        super::super::builtin::spawn_builtin_placement_visual(commands, root, plan.record.asset_target.clone());
        // 灯光与风区组件随根的同一批命令安装；网格须等实际几何与碰撞的完成回执。
        return Ok((root, plan.route.source == PlacementSource::LightOrWind));
    }
    {
        let mut root_commands = commands.spawn((
            Name::new(format!("场景实例_{}", plan.record.id)),
            WorldAssetRoot(plan.scene.clone()),
            transform,
            ScenePlacementInstance::new_pending(scene_id, &plan.record, gate.clone()),
            PlacementPendingInstance,
            PlacementPendingRevision {
                generation,
                revision,
            },
            ChildOf(staging_root),
        ));
        if plan.motion.is_none() && plan.route.source == PlacementSource::Scene
            && plan.record.terrain_patch.is_none() && plan.record.building_preset_id.is_none()
            && std::path::Path::new(&plan.record.asset_path).extension().is_some_and(|ext| ext.eq_ignore_ascii_case("glb"))
        {
            // 正式普通 GLB 首载和换代都能从自己的 World 读取源子网格碰撞。未保存预览不创建物理代理。
            let tracked = plan.record.asset_target.has_scene_collision();
            root_commands.insert(super::super::terrain_collision::SourceSceneCollision::new(tracked.then_some(staging_root)));
            root_commands.observe(super::super::terrain_collision::sync_source_world_collision);
            if !tracked {
                root_commands.insert(PlacementBuildingCollisionGeneration::default())
                    .observe(super::super::settlement::on_placement_building_collision_ready);
            }
        }
        if let Some(collision) = building_placement_collision(&plan.record) {
            root_commands
                .insert(collision)
                .insert(PlacementBuildingCollisionGeneration::default()) // Scene热更后必须等待同代新碰撞。
                .observe(super::super::settlement::on_placement_building_collision_ready);
        }
        if let Some(track) = &plan.motion {
            super::super::motion::spawn(&mut root_commands, transform, &plan.record, track.clone());
        } else if let Some(collision) = super::super::terrain_placement_collision(&plan.record) {
            root_commands
                .insert(collision)
                .insert(PlacementBuildingCollisionGeneration::default())
                .observe(super::super::settlement::on_placement_building_collision_ready);
        }
        let entity = root_commands
            .observe(super::super::settlement::on_placement_instance_ready) // 实例完成只写门标记，下一Update再与碰撞结果合并结算。
            .observe(super::super::settlement::on_placement_progress) // 来源贴地任务只用定向真实推进脉冲续接同一候选门。
            .id();
        Ok((entity, false)) // Scene0必须等待World与碰撞联合门发送真实Ready信用。
    }
}

/// 每帧只向隐藏根排入固定数量场景实例。
fn spawn_placement_batch(
    commands: &mut Commands,
    asset_server: &AssetServer,
    primitive_meshes: &Assets<Mesh>, // 每个计划最多查询一个已经Ready的Mesh资产。
    state: &mut ScenePlacementRuntimeState,
    status: &mut ScenePlacementRuntimeStatus,
    reusable_roots: &PlacementReuseInputs,
) -> Result<(), String> {
    let active = state.active.as_ref();
    let (Some(pending), Some(staging)) = (state.pending.as_ref(), state.staging.as_mut()) else {
        return Ok(());
    };
    let mut budget = PLACEMENT_SPAWN_BUDGET_PER_FRAME;
    while staging.next_plan < pending.plans.len() && budget > 0 {
        let plan = &pending.plans[staging.next_plan];
        let mut refresh = None;
        if staging.direct_mesh.is_none()
            && let Some(found) = reuse::stage_reused_placement(commands, &pending.scene_id, plan, staging, active, reusable_roots) {
            match found {
                reuse::Reuse::Carried(entity, ready) => {
                    if ready { staging.ready_roots.insert(entity); }
                    staging.roots.push(entity);
                    staging.next_plan += 1;
                    budget -= 1;
                    status.advance_progress();
                    continue;
                }
                reuse::Reuse::Refresh(root, source) => refresh = Some((root, source)),
            }
        }
        let (entity, immediately_ready) = if plan.route.source == PlacementSource::DirectMesh {
            if staging.direct_mesh.is_none() {
                let (root, previous) = match refresh {
                    Some((root, source)) => (root, Some(source)),
                    None => (spawn_direct_root(commands, &pending.scene_id, plan, staging.root, &staging.gate,
                        staging.generation, staging.revision), None),
                };
                let builder = SceneDirectMeshBuilder::for_scene_asset(&plan.record, &plan.scene).ok_or("GLB 图元来源无效")?;
                staging.direct_mesh = Some(PlacementDirectMeshSpawn {
                    root, builder, previous, visuals: default(),
                });
                staging.direct_built = true;
                status.advance_progress();
            }
            let direct = staging.direct_mesh.as_mut().expect("刚建立或延续的完整网格候选");
            match reusable_roots.direct.advance(commands, asset_server, primitive_meshes, direct, &mut staging.reuse)? {
                SceneDirectMeshAdvance::Waiting => break,
                SceneDirectMeshAdvance::Requested => { status.advance_progress(); break; }
                SceneDirectMeshAdvance::Advanced => {
                    budget -= 1; // 每帧按图元而不是节点计费，任意多材质不会集中到一帧。
                    status.advance_progress();
                    continue;
                }
                SceneDirectMeshAdvance::Finished => {
                    budget -= 1;
                    status.advance_progress();
                }
            }
            let direct = staging.direct_mesh.take().unwrap();
            let root = direct.root;
            if let Some(previous) = direct.previous {
                reusable_roots.direct.carry(commands, staging, active, root, previous)?;
                (root, true)
            } else {
                commands.entity(root).insert(direct.visuals);
                (root, finish_direct_root(commands, root, plan))
            }
        } else {
            budget -= 1;
            spawn_ready_placement(commands, &pending.scene_id, plan, staging.root,
                &staging.gate, staging.generation, staging.revision)?
        };
        if immediately_ready {
            staging.ready_roots.insert(entity); // 两个依赖已Ready，可直接取得候选信用。
        }
        staging.roots.push(entity); // 采用时不扫描世界，只解除本候选已知根的隔离标记。
        if plan.record.terrain_patch.is_some() {
            staging.terrain_roots.push(entity);
        } else if plan.route.static_gltf_collision {
            staging.primitive_collision_roots.push(entity);
        }
        staging.next_plan += 1; // 根及全部图元、observer命令完整建立后才推进。
        status.advance_progress();
    }
    Ok(())
}

/// 所有场景都已排入且实例化完成后，分帧复验根表并以O(1)批次门原子采用。
pub(super) fn finish_placement_candidate(
    commands: &mut Commands,
    state: &mut ScenePlacementRuntimeState,
    status: &mut ScenePlacementRuntimeStatus,
    building_clearances: &mut BuildingVegetationClearanceState,
    container_visibilities: &mut InstanceQuery<&mut Visibility, With<PlacementStagingRoot>>,
    direct: &DirectViews,
) {
    let asset_events_caught_up = state.world_asset_events_caught_up && state.collision_mesh_events_caught_up;
    let Some(staging) = state.staging.as_mut() else {
        return;
    };
    status.phase = ScenePlacementRuntimePhase::Building;
    status.detail = format!(
        "正在隐藏生成显式实例：已排入{}/{}，就绪{}/{}，复验{}/{}",
        staging.next_plan,
        staging.total_instances,
        staging.ready_roots.len(),
        staging.total_instances,
        staging.verification_cursor,
        staging.total_instances,
    );
    if !staging.container_observed {
        if container_visibilities.get_mut(staging.root).is_err() {
            return; // 尤其零placement首帧，Commands::spawn尚未apply，不能误报容器失效。
        }
        staging.container_observed = true; // 后续同一Entity若消失才属于真实生命周期错误。
        status.advance_progress(); // Commands预留Entity首次变成可查询容器是独立真实进展。
    }
    if staging.next_plan < staging.total_instances
        || staging.roots.len() != staging.total_instances
        || staging.ready_roots.len() != staging.total_instances
        || !staging.blocked_scene_assets.is_empty()
        || !asset_events_caught_up
    {
        staging.verification_cursor = 0; // 尚未全Ready时不保留旧轮次的前缀信用。
        staging.verification_epoch = staging.eligibility_epoch;
        return;
    }
    if staging.verification_epoch != staging.eligibility_epoch {
        staging.verification_epoch = staging.eligibility_epoch;
        staging.verification_cursor = 0; // 任一热更事件都让已经检查的前缀失效，必须整批重新读取。
    }
    let end = (staging.verification_cursor + PLACEMENT_READY_VERIFY_BUDGET_PER_FRAME)
        .min(staging.total_instances);
    if staging.roots[staging.verification_cursor..end]
        .iter()
        .any(|root| !staging.ready_roots.contains(root))
    {
        staging.verification_cursor = 0;
        staging.verification_epoch = staging.eligibility_epoch;
        return; // 每帧只核对固定前缀；异常Entity不能靠相同集合长度冒充当前根。
    }
    if end > staging.verification_cursor {
        staging.verification_cursor = end;
        status.advance_progress(); // 最终根表复验按固定预算推进，长事务持续提供真实heartbeat。
    }
    if end < staging.total_instances {
        return; // 大场景跨多帧完成稳定Ready证明，候选和活动门仍保持关闭。
    }
    let (generation, revision, staging_root) = (staging.generation, staging.revision, staging.root); // 释放候选借用后核对当前输入事务。
    let pending_matches = state.pending.as_ref().is_some_and(|pending| {
        pending.generation == generation
            && pending.revision == revision
            && state.active_scene_id.as_ref() == Some(&pending.scene_id)
    });
    if !pending_matches {
        fail_revision(
            state,
            status,
            "显式实例候选完成时场景或修订身份已经换代".to_owned(),
        );
        return; // 切换场景或新JSON修订绝不能采用刚完成复验的旧批次。
    }
    if state
        .pending
        .as_ref()
        .is_some_and(|pending| pending.terrain_holes != state.terrain_holes_applied)
    {
        // 候选 Mesh/碰撞已完整 Ready，下一轮地形后台任务才有权打开或关闭洞口。
        // 保留旧实例容器，地形发布系统与本系统按顺序在同一 Update 中完成切换。
        return;
    }
    if state.pending.as_ref().is_some_and(|pending| {
        (pending.terrain_patch_count > 0 || state.terrain_patch_active)
            && state.terrain_mesh_generation != Some([generation, revision])
    }) {
        return;
    }
    if container_visibilities.get_mut(staging_root).is_err() {
        fail_revision(
            state,
            status,
            "显式实例隐藏候选容器在原子采用前已经失效".to_owned(),
        );
        return; // 容器被外部删除时保留旧完整活动批次并发布可见失败。
    }
    let pending = state.pending.as_mut().expect("候选根必须对应完整计划");
    if let Err(detail) = direct.adopt(commands, staging, pending) {
        fail_revision(state, status, detail);
        return;
    }
    let adopted_scene_id = pending.scene_id.clone();
    let staging = state.staging.take().expect("候选已经满足完整采用门");
    state.terrain_patch_active = pending.terrain_patch_count > 0;
    // 通过所有候选门后再交接；旧载体随计划一起退役，主帧只交换容器。
    std::mem::swap(&mut state.streamed_volumes, &mut pending.streamed_volumes);
    // 形状已在后台完成。洞口、查询和新容器在本帧共同发布，候选期间没有隐形地形碰撞。
    for &root in staging.terrain_roots.iter().chain(&staging.primitive_collision_roots) {
        commands
            .entity(root)
            .insert(super::super::terrain_collision::InstallTerrainPatchCollider);
    }
    retire_plan_data(state); // 采用只撤销计划身份并O(1)转移所有权，不在本帧析构最多八千一百九十二项。
    if let Some((carry, _)) = staging.reuse.carry {
        // 完整复验后只转挂一个Identity父节点，所有未变实体/子树在同一采用点保持原状态。
        commands.entity(carry).insert(ChildOf(staging.root));
    }
    if let Some(old) = state.active.take() {
        super::super::motion::carry_playback(commands, old.root, staging.root);
        old.gate.retire(); // 先O(1)永久撤销旧批次作者与保存证据身份。
        super::super::terrain_collision::retire_formal_terrain(commands, &old.terrain_roots);
        super::super::terrain_collision::retire_formal_terrain(commands, &old.primitive_collision_roots);
        if let Ok(mut visibility) = container_visibilities.get_mut(old.root) {
            *visibility = Visibility::Hidden; // 同一系统内直接隐藏旧容器，不让公开Ready领先延迟命令。
        }
        queue_retired_tree(commands, state, old.root, old.roots); // 旧树只转移所有权，后续exclusive系统逐边清理。
    }
    *container_visibilities
        .get_mut(staging.root)
        .expect("上方已确认候选容器存在") = Visibility::Inherited;
    staging.gate.activate(); // 新容器可见后一次Release让全部根同时成为F12正式目标。
    commands.entity(staging.root).remove::<(RigidBodyDisabled, bevy_tnua::TnuaNotPlatform)>(); // 只解除共享刚体，内置盒整批同时进入玩法物理和角色地面探测。
    state.active = Some(PlacementActiveBatch {
        building_preset_revision: staging.building_preset_revision,
        terrain_roots: staging.terrain_roots,
        primitive_collision_roots: staging.primitive_collision_roots,
        root: staging.root,
        roots: staging.roots, // Vec O(1)移动；物理标记由独立固定预算系统清理。
        gate: staging.gate,
        marker_cleanup_cursor: 0,
    });
    state.failure_logged_revision = None;
    status.phase = ScenePlacementRuntimePhase::Ready;
    status.revision = status.revision.wrapping_add(1);
    building_clearances.set_formal_layered(
        adopted_scene_id.clone(),           // 净空只服务本次原子采用的场景。
        status.revision,                  // 与公开placement采用修订保持同一提交点。
        staging.building_preset_revision, // 后台消费者可拒绝旧目录派生结果。
        staging.building_clearances,      // Arc完整移交，不复制全部四边形。
        staging.building_clearance_floor_heights,
    );
    status.advance_progress(); // 原子采用是本候选最后一次真实进展。
    status.placement_count = staging.total_instances;
    status.detail = format!("场景{adopted_scene_id}显式实例已原子应用");
    info!(
        "{}：{}项，修订{}",
        status.detail, status.placement_count, status.revision
    );
}

/// 已采用批次的物理Pending标记只做固定预算清理；公开作者身份已经由共享门同时切换。
pub(crate) fn cleanup_active_placement_markers(
    mut commands: Commands,
    mut state: InstanceResMut<ScenePlacementRuntimeState>,
) {
    let Some(active) = state.active.as_mut() else {
        return;
    };
    let end = (active.marker_cleanup_cursor + PLACEMENT_MARKER_CLEANUP_BUDGET_PER_FRAME)
        .min(active.roots.len());
    for &root in &active.roots[active.marker_cleanup_cursor..end] {
        commands
            .entity(root)
            .try_remove::<(PlacementPendingInstance, PlacementPendingRevision)>(); // 根被外部提前移除时保持幂等，不影响其余批次。
    }
    active.marker_cleanup_cursor = end;
}

#[cfg(test)]
#[path = "candidate/tests.rs"]
mod tests; // Scene0与直接primitive实体形态用独立ECS夹具锁定。

#[cfg(test)]
#[path = "candidate/reuse_tests.rs"]
mod reuse_tests;
