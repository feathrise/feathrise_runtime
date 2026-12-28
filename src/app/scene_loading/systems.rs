//! 通用加载事务：应用提交关键清单后才允许跨状态，场景内真实启动门仍由scene领域完成。

use bevy::prelude::*;
use feathrise_scene_core::state::{
    ScenePhase, LoadingProgress, LoadingStage, PendingSceneTransition, SceneStartupGate,
};

use super::{CriticalSceneAssets, SceneLoadingPrerequisites, has_failed_asset};

pub(super) fn begin_scene_loading(
    mut commands: Commands,
    pending: Option<Res<PendingSceneTransition>>,
    mut prerequisites: ResMut<SceneLoadingPrerequisites>,
) {
    commands.insert_resource(
        pending
            .as_deref()
            .map(LoadingProgress::for_transition)
            .unwrap_or_default(),
    );
    commands.remove_resource::<CriticalSceneAssets>();
    commands.remove_resource::<SceneStartupGate>();
    prerequisites.block_application(); // 角色等应用资源的退出状态只由原领域更新。
}

/// 同处 Loading 时可以换单。先替换整份旧进度，再让应用写入本次准备结果与目录名称。
pub(super) fn refresh_scene_request(
    mut commands: Commands,
    pending: Option<Res<PendingSceneTransition>>,
    progress: Option<Res<LoadingProgress>>,
    critical: Option<Res<CriticalSceneAssets>>,
    mut prerequisites: ResMut<SceneLoadingPrerequisites>,
) {
    let Some(request) = pending else { return; };
    if progress.is_some_and(|value| value.transaction() == request.transaction()) {
        return;
    }
    commands.insert_resource(LoadingProgress::for_transition(&request));
    commands.remove_resource::<SceneStartupGate>();
    // 调用方可以随请求一起提交新清单和许可，不能把它们当作旧事务的残留回收。
    if critical.is_some_and(|assets| !assets.is_for(&request)) {
        commands.remove_resource::<CriticalSceneAssets>();
    }
    if !prerequisites.ready_for(&request) {
        prerequisites.block_application();
    }
}

pub(super) fn clear_scene_loading(
    mut commands: Commands,
    pending: Option<Res<PendingSceneTransition>>,
    mut prerequisites: ResMut<SceneLoadingPrerequisites>,
) {
    prerequisites.block_application();
    commands.remove_resource::<LoadingProgress>();
    commands.remove_resource::<CriticalSceneAssets>();
    commands.remove_resource::<SceneStartupGate>();
    if pending.is_some() {
        // 仅退回 Idle 时可能还有待处理请求。正常完成不能排队删除随后提交的新请求。
        commands.remove_resource::<PendingSceneTransition>();
    }
}

/// 场景专用入口明确不安装应用角色域；空关键清单仍需后续真实场景/碰撞启动门。
pub(super) fn prepare_project_scene_assets(
    mut commands: Commands,
    pending: Option<Res<PendingSceneTransition>>,
    critical: Option<Res<CriticalSceneAssets>>,
    mut prerequisites: ResMut<SceneLoadingPrerequisites>,
) {
    prerequisites.block_application();
    let Some(pending) = pending else { return; };
    if critical.as_deref().is_none_or(|assets| !assets.is_for(&pending)) {
        commands.insert_resource(CriticalSceneAssets::for_transition(&pending, Vec::new()));
    }
    prerequisites.allow_transition(&pending);
}

pub(super) fn poll_scene_loading(
    mut commands: Commands,
    pending: Option<Res<PendingSceneTransition>>,
    critical: Option<Res<CriticalSceneAssets>>,
    prerequisites: Res<SceneLoadingPrerequisites>,
    assets: Res<AssetServer>,
    progress: Option<ResMut<LoadingProgress>>,
    mut next: ResMut<NextState<ScenePhase>>,
) {
    let Some(transition) = pending else { return; };
    // Prepare 已请求取消或重新进入 Loading 时，旧清单恰好就绪也不能覆盖该决定。
    if matches!(*next, NextState::Pending(ScenePhase::Idle | ScenePhase::Loading)
        | NextState::PendingIfDifferent(ScenePhase::Idle)) {
        return;
    }
    let Some(mut progress) = progress.filter(|value| value.transaction() == transition.transaction()) else {
        return; // Prepare 期间换单，等下一轮 Initialize 绑定新进度后再交接。
    };
    if !prerequisites.ready_for(&transition) { return; }
    let Some(critical) = critical.filter(|assets| assets.is_for(&transition)) else {
        return; // 同为Loading时也必须等当前请求清单，上一请求已就绪不能放行后来的场景。
    };
    let target = transition.target;
    let name = progress.target_display_name(target);
    let total = critical.handles.len(); // 有效空清单必须通过；不能将进度条的占位分母作为加载门。
    let completed = critical
        .handles
        .iter()
        .filter(|handle| assets.is_loaded_with_dependencies(*handle))
        .count();
    let (stage, label) = if has_failed_asset(&assets, &critical.handles) {
        (
            LoadingStage::Failed,
            format!("{name}关键资源加载失败，请查看日志。"),
        )
    } else if completed < total {
        (
            LoadingStage::CriticalAssets,
            format!("正在预加载{name}关键资源..."),
        )
    } else if prerequisites.retirement_pending {
        (
            LoadingStage::CriticalAssets,
            "正在等待上一场景的应用资源退出...".to_owned(),
        )
    } else {
        commands.insert_resource(SceneStartupGate::waiting_for_collision(target));
        commands.remove_resource::<PendingSceneTransition>();
        next.set(target);
        (LoadingStage::SceneInit, format!("正在初始化{name}场景..."))
    };
    progress.stage = stage;
    progress.completed = if stage == LoadingStage::SceneInit { 0 } else { completed };
    progress.total = if stage == LoadingStage::SceneInit { 1 } else { total.max(1) };
    progress.label = label;
}

/// 场景与应用遮罩共用的冷启动或驻留恢复完成条件。
/// 应用在 Last 的 [`super::SceneLoadingSet::Finish`] 之前以此条件回收自己的过场界面。
pub fn scene_loading_complete(
    pending: Option<Res<PendingSceneTransition>>,
    progress: Option<Res<LoadingProgress>>,
    gate: Option<Res<SceneStartupGate>>,
    scene: Option<Res<State<ScenePhase>>>,
    residency: Option<Res<feathrise_scene_core::state::SceneResidencyActivity>>,
) -> bool {
    // 新请求尚未交接时，旧场景的完成证明不能收走新清单与进度。
    pending.is_none() && progress.as_deref().zip(scene.as_deref()).is_some_and(|(progress, scene)| {
        progress.completion_ready(*scene.get(), gate.as_deref(), residency.as_deref())
    })
}
