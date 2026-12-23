//! 显式实例批次的身份撤销、背压排队与固定预算非递归树回收。

#[cfg(test)]
#[path = "retirement/terrain_tests.rs"]
mod terrain_tests;
mod tree_cleanup; // 实体树exclusive回收与规划数据析构使用独立固定预算。

pub(crate) use tree_cleanup::cleanup_retired_placement_trees; // 插件层保持原系统路径不变。

use feathrise_scene_core::residency::{InstanceResMut}; // 每个子场景借用独立状态，父图保留原资源。
use bevy::prelude::*; // 批次显隐、场景根注销、父子关系断边与叶实体回收。

use super::super::resources::{
    ScenePlacementRuntimeState, PendingPlacementPlan, PendingPlacementRevision,
    PlacementPlanItems, PlacementPlanRetirement, PlacementPlanRetirementCursor,
    PlacementPlanning, PlacementSceneLoadTracker, PlacementTreeCleanup,
}; // 活动/候选所有权、规划大容器与退役树精确游标。

pub(super) const PLACEMENT_PLAN_RETIRE_BUDGET_PER_FRAME: usize = 128; // 计划、稳定ID或Scene队列项最多释放一百二十八个。
pub(super) const PLACEMENT_PLAN_RETIRE_STRING_BYTES_PER_FRAME: usize = 32 * 1024; // ID和资产路径合计三十二KiB。
pub(super) const PLACEMENT_TREE_CLEANUP_BUDGET_PER_FRAME: usize = 128; // 退役树每帧只处理固定数量静默、断边或叶销毁操作。
const MAX_RETIRED_PLACEMENT_TREES: usize = 3; // 既有退役树加活动/候选切换场景最多形成三个清理所有权。

/// 单帧退役真实工作量；测试用它证明两组独立预算都没有被嵌套析构绕过。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct PlacementPlanRetireAdvance {
    pub(super) top_level_items: usize, // 完成的计划壳、稳定ID和Scene ID/队列项。
    pub(super) string_bytes: usize,    // 本帧实际释放的作者字符串字节。
}

/// 一帧两组独立剩余额度；合法单个超大字符串只允许在全新帧独占一次。
struct PlacementPlanRetireBudget {
    top_level_items: usize,              // 普通计划和集合条目额度。
    string_bytes: usize,                 // 所有作者字符串累计字节额度。
    released_any: bool,                  // 防止多个超预算单项在同帧连续放行。
    advance: PlacementPlanRetireAdvance, // 对外只发布真实释放计数。
}

impl Default for PlacementPlanRetireBudget {
    fn default() -> Self {
        Self {
            top_level_items: PLACEMENT_PLAN_RETIRE_BUDGET_PER_FRAME,
            string_bytes: PLACEMENT_PLAN_RETIRE_STRING_BYTES_PER_FRAME,
            released_any: false,
            advance: PlacementPlanRetireAdvance::default(),
        }
    }
}

impl PlacementPlanRetireBudget {
    /// 在真正移动字符串前预扣字节；单个合法大项可以独占空白帧而不会永久阻塞。
    fn charge_string(&mut self, bytes: usize) -> bool {
        if bytes <= self.string_bytes {
            self.string_bytes -= bytes; // 普通字符串从三十二KiB额度精确扣减。
        } else if !self.released_any {
            self.string_bytes = 0; // 只让当前单项独占本帧，其余工作将在下一帧继续。
        } else {
            return false; // 本帧已有进展时不再越过字符串字节硬预算。
        }
        self.released_any = true;
        self.advance.string_bytes = self.advance.string_bytes.saturating_add(bytes);
        true
    }

    /// 完成一个普通顶层条目。
    fn finish_top_level(&mut self) {
        self.top_level_items -= 1;
        self.released_any = true;
        self.advance.top_level_items += 1;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RetirementStep {
    Progress, // 至少释放了一个受预算控制的条目或字符串。
    Complete, // 当前游标完整释放，调用者可丢弃空壳。
    Blocked,  // 当前独立预算耗尽，必须等下一帧。
}

/// 把完整强句柄计划转换为嵌套析构游标；标量字段在当前常数工作内释放。
fn pending_plan_cursor(plan: PendingPlacementPlan) -> PlacementPlanRetirementCursor {
    PlacementPlanRetirementCursor {
        id: Some(plan.record.id),                 // 稳定ID保留到字节预算允许的帧。
        asset_path: Some(plan.record.asset_path), // 资产路径保留到字节预算允许的帧。
        scene: Some(plan.scene),
    }
}

/// 先按字节预算释放作者字符串，再释放强句柄。
fn advance_plan_cursor(
    cursor: &mut PlacementPlanRetirementCursor,
    budget: &mut PlacementPlanRetireBudget,
) -> RetirementStep {
    if budget.top_level_items == 0 {
        return RetirementStep::Blocked; // 第129个计划不能先释放内部字符串再延期计数。
    }
    if let Some(id) = cursor.id.as_ref() {
        if !budget.charge_string(id.len()) {
            return RetirementStep::Blocked; // placement ID等待下一帧字节额度。
        }
        let _ = cursor.id.take(); // 字符串按精确字节计费后释放。
        return RetirementStep::Progress;
    }
    if let Some(path) = cursor.asset_path.as_ref() {
        if !budget.charge_string(path.len()) {
            return RetirementStep::Blocked; // GLB路径等待下一帧字节额度。
        }
        let _ = cursor.asset_path.take(); // 字符串按精确字节计费后释放。
        return RetirementStep::Progress;
    }
    let _ = cursor.scene.take(); // 该计划的作者字符串均已释放。
    budget.finish_top_level();
    RetirementStep::Complete
}

/// 把中途规划的所有大容器O(1)转换为拥有型前向游标。
fn planning_retirement(planning: PlacementPlanning) -> PlacementPlanItems {
    PlacementPlanItems {
        ready_scene_ids: std::collections::HashSet::new().into_iter(),
        plans: planning.plans.into_iter(), // Vec转拥有型游标是O(1)。
        current_plan: None,
        placement_ids: planning.ids.into_iter().peekable(), // Peekable允许读取下一字符串长度后再真正移动。
        scene_ids: planning.scene_ids.into_iter(),
        queued_scene_ids: planning.queued_scene_ids.into_iter(),
        scene_checks: planning.scene_checks.into_iter(),
    }
}

/// 把完整候选计划与Scene跟踪器O(1)转换为同代拥有型游标。
fn candidate_retirement(
    pending: Option<PendingPlacementRevision>,
    tracker: Option<PlacementSceneLoadTracker>,
) -> PlacementPlanItems {
    let plans = pending
        .map(|pending| pending.plans.into_iter())
        .unwrap_or_else(|| Vec::new().into_iter()); // 缺失半边仍构造安全空游标并释放另一半。
    let Some(tracker) = tracker else {
        return PlacementPlanItems {
            plans,
            current_plan: None,
            placement_ids: std::collections::HashSet::new().into_iter().peekable(),
            scene_ids: std::collections::HashSet::new().into_iter(),
            ready_scene_ids: std::collections::HashSet::new().into_iter(),
            queued_scene_ids: std::collections::HashSet::new().into_iter(),
            scene_checks: std::collections::VecDeque::new().into_iter(),
        }; // 防御性不一致状态仍不得同步析构pending计划。
    };
    PlacementPlanItems {
        plans,
        current_plan: None,
        placement_ids: tracker.placement_ids.into_iter().peekable(),
        scene_ids: tracker.scene_ids.into_iter(),
        ready_scene_ids: tracker.ready_scene_ids.into_iter(),
        queued_scene_ids: tracker.queued_scene_ids.into_iter(),
        scene_checks: tracker.scene_checks.into_iter(),
    }
}

/// 释放一个受顶层数量和字符串字节共同约束的placement ID。
fn advance_placement_id(
    ids: &mut std::iter::Peekable<std::collections::hash_set::IntoIter<String>>,
    budget: &mut PlacementPlanRetireBudget,
) -> RetirementStep {
    let Some(id) = ids.peek() else {
        return RetirementStep::Complete; // 拥有型迭代器已耗尽，后续drop只释放空桶壳。
    };
    if budget.top_level_items == 0 || !budget.charge_string(id.len()) {
        return RetirementStep::Blocked;
    }
    let _ = ids.next(); // 已预扣字符串字节后移动并释放当前稳定ID。
    budget.finish_top_level();
    RetirementStep::Progress
}

/// 释放一个无动态作者字符串的Scene ID或轮询队列项。
fn advance_scalar_item<T>(
    entries: &mut impl ExactSizeIterator<Item = T>,
    budget: &mut PlacementPlanRetireBudget,
) -> RetirementStep {
    if entries.len() == 0 {
        return RetirementStep::Complete; // 空迭代器无需消耗顶层预算。
    }
    if budget.top_level_items == 0 {
        return RetirementStep::Blocked;
    }
    let _ = entries.next(); // AssetId是固定大小值，一个顶层额度对应一个条目。
    budget.finish_top_level();
    RetirementStep::Progress
}

/// 中途取消和完整采用共用同一顺序、同一帧预算。
fn advance_plan_items(
    candidate: &mut PlacementPlanItems,
    budget: &mut PlacementPlanRetireBudget,
) -> RetirementStep {
    if candidate.current_plan.is_none() && candidate.plans.len() > 0 {
        candidate.current_plan = candidate.plans.next().map(pending_plan_cursor); // 作者字符串按字节预算释放。
    }
    if let Some(plan) = candidate.current_plan.as_mut() {
        return match advance_plan_cursor(plan, budget) {
            RetirementStep::Complete => {
                candidate.current_plan = None;
                RetirementStep::Progress
            }
            step => step,
        };
    }
    match advance_placement_id(&mut candidate.placement_ids, budget) {
        RetirementStep::Complete => {}
        step => return step,
    }
    match advance_scalar_item(&mut candidate.scene_ids, budget) {
        RetirementStep::Complete => {}
        step => return step,
    }
    match advance_scalar_item(&mut candidate.ready_scene_ids, budget) {
        RetirementStep::Complete => {}
        step => return step,
    }
    match advance_scalar_item(&mut candidate.queued_scene_ids, budget) {
        RetirementStep::Complete => {}
        step => return step,
    }
    match advance_scalar_item(&mut candidate.scene_checks, budget) {
        RetirementStep::Complete => {}
        step => return step,
    }
    RetirementStep::Complete
}

/// 推进一帧退役；返回两组真实计数供严格预算回归使用。
pub(super) fn advance_retired_plan(
    retired: &mut PlacementPlanRetirement,
) -> PlacementPlanRetireAdvance {
    let mut budget = PlacementPlanRetireBudget::default();
    for slot in [&mut retired.planning, &mut retired.candidate] {
        while let Some(items) = slot.as_mut() {
            match advance_plan_items(items, &mut budget) {
                RetirementStep::Progress => continue,
                RetirementStep::Complete => *slot = None,
                RetirementStep::Blocked => return budget.advance,
            }
        }
    }
    budget.advance
}

/// 把当前规划/候选大容器原样移入唯一固定容量退役槽。
pub(super) fn retire_plan_data(state: &mut ScenePlacementRuntimeState) {
    let has_plan_data =
        state.planning.is_some() || state.pending.is_some() || state.scene_load.is_some(); // O(1)判断是否需要占用退役槽。
    if !has_plan_data {
        return; // 重复取消保持幂等，不创建空退役任务。
    }
    assert!(
        state.retired_plan.is_none(),
        "placement规划退役槽已占用；候选背压不变量被破坏",
    ); // 新规划必须等唯一旧代完全释放，因此生产路径绝不能覆盖在途大容器。
    let planning = state.planning.take().map(planning_retirement); // 中途规划各容器只转为拥有型迭代游标。
    let pending = state.pending.take(); // 完整计划所有权O(1)移出活动候选身份。
    let scene_load = state.scene_load.take(); // ID集合和检查队列与对应候选同代移出。
    let candidate = if pending.is_some() || scene_load.is_some() {
        Some(candidate_retirement(pending, scene_load)) // Vec/HashSet/VecDeque只调用into_iter，不遍历内容。
    } else {
        None // 规划中途取消没有完整候选阶段。
    };
    state.retired_plan = Some(PlacementPlanRetirement {
        planning,
        candidate,
    });
}

pub(super) fn queue_retired_tree(
    commands: &mut Commands,
    state: &mut ScenePlacementRuntimeState,
    root: Entity,
    roots: Vec<Entity>,
) {
    commands.entity(root).insert((Visibility::Hidden, avian3d::prelude::RigidBodyDisabled, bevy_tnua::TnuaNotPlatform)); // 同一发布边界撤销整批内置盒物理和角色地面探测，分帧回收期间不再承托玩家。
    debug_assert!(
        state.retired_trees.len() < MAX_RETIRED_PLACEMENT_TREES,
        "placement退役队列容量不变量被破坏"
    ); // 新候选受清理背压，正常路径最多只有既有、活动和候选三棵树。
    state
        .retired_trees
        .push_back(PlacementTreeCleanup::new(root, roots)); // Vec所有权O(1)移动，不在取消帧复制8192根。
}

pub(super) fn retire_candidate(commands: &mut Commands, state: &mut ScenePlacementRuntimeState) {
    if let Some(staging) = state.staging.take() {
        staging.gate.retire(); // 取消候选永久进入退役态，物理Pending标记残留也不能再冒充保存证明。
        queue_retired_tree(commands, state, staging.root, staging.roots);
        let cleanup = state.retired_trees.back_mut().expect("刚登记候选树");
        cleanup.restore_carry = staging.reuse.carry;
        cleanup.prepared = staging.reuse.prepared;
    }
    retire_plan_data(state); // 文件换代或切换场景只做O(1)所有权转移，旧游标和Scene身份立即失效。
    state.asset_retry_requested = false;
}

pub(super) fn retire_active_batch(commands: &mut Commands, state: &mut ScenePlacementRuntimeState) {
    if let Some(active) = state.active.take() {
        active.gate.retire(); // O(1)永久撤销整批正式身份，旧根即使尚未销毁也不再提供保存证据或接受作者写入。
        super::super::terrain_collision::retire_formal_terrain(commands, &active.terrain_roots);
        super::super::terrain_collision::retire_formal_terrain(commands, &active.primitive_collision_roots);
        queue_retired_tree(commands, state, active.root, active.roots);
    }
}

/// 每帧只释放固定数量规划项；完成前唯一退役槽对新候选形成明确背压。
pub(crate) fn cleanup_retired_placement_plan(mut state: InstanceResMut<ScenePlacementRuntimeState>) {
    let Some(retired) = state.retired_plan.as_mut() else {
        return; // 稳定帧无退役所有权时O(1)返回。
    };
    let _ = advance_retired_plan(retired); // 四组预算在内部共同推进同一拥有型游标。
    if retired.planning.is_none() && retired.candidate.is_none() {
        state.retired_plan = None; // 只丢弃已清空的固定大小壳，不触发隐藏全表析构。
    }
}
