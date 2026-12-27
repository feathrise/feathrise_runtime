//! 实时求解只访问预编译的依赖子图，使用同帧采样和已暂存的修正。失败时整名角色不发布。
use super::{PoseInput, PoseRig, PoseTarget, WorkingPose};
use crate::rig::{Clock, Drive, Phase};
use bevy::prelude::*;
use std::sync::Arc;

pub(super) fn primary(
    mut actors: Query<(Entity, &mut PoseRig)>,
    mut work: WorkingPose,
    time: Option<Res<Time>>,
) {
    for (actor, mut rig) in &mut actors {
        // 控制器用自身的预览、单步与游戏时钟。无控制器的程序化入口允许仅装 TransformPlugin。
        let dt = if rig.managed.is_some() { rig.sampled.take() } else { Some(time.as_ref().map_or(0., |t| t.delta_secs())) };
        if rig.baked || dt.is_none() {
            if !rig.reset { rig.reset(); }
            continue;
        }
        rig.clock = if rig.reset { Clock::Reset } else if rig.paused || dt == Some(0.) {
            Clock::Paused
        } else {
            Clock::Advance(dt.unwrap_or_default())
        };
        work.solving(actor);
        rig.pending = true;
        rig.error = None;
        if let Err(error) = run(actor, &mut rig, &mut work, Phase::Primary) {
            rig.error = Some(error);
            rig.pending = false;
            work.reject(actor);
        }
    }
}

pub(super) fn secondary(
    mut actors: Query<(Entity, &mut PoseRig)>,
    mut work: WorkingPose,
) {
    for (actor, mut rig) in &mut actors {
        if !rig.pending || !rig.pose.plan().has_secondary() { continue; }
        if let Err(error) = run(actor, &mut rig, &mut work, Phase::Secondary) {
            rig.error = Some(error);
            rig.pending = false;
            work.reject(actor);
        }
    }
}

fn run(
    actor: Entity,
    rig: &mut PoseRig,
    work: &mut WorkingPose,
    phase: Phase,
) -> Result<(), String> {
    let plan = Arc::clone(rig.pose.plan());
    if rig.inputs.len() != plan.rules().len() { return Err("目标槽与当前计划行数不同".into()); }
    work.sample(actor, rig)?;
    let model = work.world(actor, rig.placement).ok_or("实例的外部坐标系已失效")?.to_matrix();
    if model.determinant() == 0. { return Err("实例变换不可逆".into()); }
    let inverse = model.inverse();
    if !inverse.is_finite() { return Err("实例变换不可逆".into()); }
    if phase == Phase::Primary { work.check_history(actor, rig); }
    rig.pose.model_to_world = model;
    for (i, (input, drive)) in rig.inputs.iter().zip(&mut rig.drives).enumerate() {
        let rule = &plan.rules()[i];
        let spring = matches!(rule.kind, crate::rig::RigKind::Spring { .. });
        if !rule.enabled || spring != (phase == Phase::Secondary) { continue; }
        rig.solved_inputs[i] = *input;
        // 已退出的目标不再属于本帧读集。保留时长，从最后一次成功显示姿势淡回正在播放的 FK。
        *drive = if input.weight == 0. {
            Drive { blend_seconds: input.blend_seconds, ..default() }
        } else {
            // 副手之后允许挂点跟随主骨，只排除本阶段会反馈到自身的受控链。
            let excluded = if spring { &rig.spring_nodes } else { &rig.driven };
            resolve(*input, actor, excluded, work, inverse)
        };
        // 退出到零权重时不读取动态目标。旧来源和速度只在成功发布后失效。
        if spring { work.spring_input(*input, drive.weight > 0., &mut rig.springs[i]); }
    }
    rig.pose.solve_with_continuity(&rig.drives, &rig.history, rig.clock, phase,
        &|row| rig.springs[row].continuous)?;
    for &(i, joint, _) in &rig.nodes {
        let local = rig.pose.local[i];
        if work.local(actor, joint) != Some(local) && !work.stage(actor, joint, local) {
            return Err("候选姿势无效或关节已由另一角色认领".into());
        }
    }
    Ok(())
}

fn resolve(input: PoseInput, actor: Entity, driven: &std::collections::HashSet<Entity>,
    work: &mut WorkingPose, inverse: Mat4) -> Drive {
    let mut point = |target| match target {
        PoseTarget::Model(value) => Some(value),
        PoseTarget::World(value) => Some(inverse.transform_point3(value)),
        // 同阶段受控节点必须用静态目标边表达依赖，禁止动态目标经自身后代反馈。
        PoseTarget::Entity(entity) => Some(inverse.transform_point3(
            work.world_except(actor, entity, Some(driven))?.translation(),
        )),
    };
    let target = input.target.and_then(&mut point);
    let pole = input.pole.and_then(point);
    // 被删掉的实体不能回退到文件中的同名目标，丢失极向也不能突然把肘部翻到另一边。
    let lost = input.target.is_some() && target.is_none() || input.pole.is_some() && pole.is_none();
    Drive { target, pole, weight: if lost { 0. } else { input.weight }, blend_seconds: input.blend_seconds }
}
