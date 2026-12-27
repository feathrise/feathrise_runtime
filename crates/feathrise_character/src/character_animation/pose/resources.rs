//! 工作姿势只覆盖修改过的局部通道。提交前检查整名角色的候选，卸装或删掉播放器后仍能恢复。
use super::{PoseInput, PoseRig, PoseTarget};
use bevy::{ecs::system::SystemParam, prelude::*, world_serialization::{InstanceId, WorldInstance}};
use crate::{humanoid::retarget::Skeleton, rig::JointProjection};
use feathrise_scene_content::gltf_source::EmbeddedNodeIndex;
use std::collections::{HashMap, HashSet};

type SourceNode<'a> = (Option<&'a ChildOf>, Option<&'a EmbeddedNodeIndex>, Option<&'a Skeleton>, Option<&'a WorldInstance>);

/// 辅助挂点自身常无 Skeleton。每一级都记录实际来源和实例，不用姿势数值或资源内容推断换代。
#[derive(Clone)]
pub(super) struct Origin {
    parent: Option<Entity>,
    index: Option<usize>,
    source: Option<Skeleton>,
    instance: Option<InstanceId>,
}

impl Origin {
    fn read((parent, index, source, instance): SourceNode<'_>) -> Self {
        Self { parent: parent.map(ChildOf::parent), index: index.map(|id| id.0),
            source: source.cloned(), instance: instance.map(|id| **id) }
    }

    fn matches(&self, (parent, index, source, instance): SourceNode<'_>) -> bool {
        self.parent == parent.map(ChildOf::parent) && self.index == index.map(|id| id.0)
            && self.instance == instance.map(|id| **id)
            && self.source.as_ref().map(Skeleton::asset_token) == source.map(Skeleton::asset_token)
    }
}

struct Sample {
    origin: Origin,
    // 仅为追溯归属读过的父节点不要求带 Transform，也不占用它的变换通道。
    local: Option<Transform>,
    valid: bool,
}

/// 仅保留成功提交的外部来源链。目标点移动时连续积分，实体或任一祖先换代时仅重启对应行。
#[derive(Clone, Default)]
pub(super) struct SpringSlot {
    accepted: Option<PoseTarget>,
    origins: Vec<(Entity, Origin)>,
    pub(super) continuous: bool,
}

/// 放置实体和外部目标均已通过 world 的完整性检查。只复用已采集的父链，不再查一遍实体层级。
fn origin_chain(
    reads: &HashMap<(Entity, Entity), Sample>, actor: Entity, start: Entity,
) -> impl Iterator<Item = (Entity, Origin)> + '_ {
    let item = move |id| (id, reads[&(actor, id)].origin.clone());
    std::iter::successors(Some(item(start)), move |(_, origin)| origin.parent.map(item))
}

struct Change {
    actor: Entity,
    after: Transform,
}

#[derive(Resource, Default)]
pub struct PoseWrites {
    changes: HashMap<Entity, Change>,
    // 同一祖先可以被多名角色读取，各自持有第一次读取的原值。只跟踪本帧用到的父链和目标。
    reads: HashMap<(Entity, Entity), Sample>,
    // 父先子后。恢复时只核对读过的链，共用祖先在每名角色上只判定一次。
    order: Vec<(Entity, Entity)>,
    accepted: HashSet<Entity>,
    failed: HashSet<Entity>,
    solving: HashSet<Entity>,
}

impl PoseWrites {
    /// 仅在 Commit 后读。平地零差姿势也能得到成功回执，不能依赖是否移动过髋。
    pub fn committed(&self, actor: Entity) -> bool {
        self.accepted.contains(&actor) && !self.failed.contains(&actor)
    }
}

#[derive(SystemParam)]
pub struct WorkingPose<'w, 's> {
    writes: ResMut<'w, PoseWrites>,
    nodes: Query<'w, 's, (&'static Transform, Option<&'static JointProjection>)>,
    sources: Query<'w, 's, SourceNode<'static>>,
}

impl WorkingPose<'_, '_> {
    pub fn local(&mut self, actor: Entity, node: Entity) -> Option<Transform> {
        let (local, _) = self.nodes.get(node).ok()?;
        if !local.is_finite() || !local.rotation.is_normalized() { return None; }
        // 即使调用方只暂存局部值、从未请求世界矩阵，也要追到实际实例根。遇到已记录的链即停止。
        let writes = &mut *self.writes;
        let first = writes.order.len();
        let mut cursor = Some(node);
        while let Some(id) = cursor {
            let Ok(source) = self.sources.get(id) else {
                writes.failed.insert(actor);
                return None;
            };
            if let Some(sample) = writes.reads.get(&(actor, id)) {
                // 指回尚未完成的这一段是环，不能把它当作已核对的公共父链。
                if !sample.origin.matches(source) || writes.order[first..].contains(&(actor, id)) {
                    writes.failed.insert(actor);
                    return None;
                }
                break;
            }
            let origin = Origin::read(source);
            cursor = origin.parent;
            writes.reads.insert((actor, id), Sample { origin, local: None, valid: false });
            writes.order.push((actor, id));
        }
        writes.order[first..].reverse();
        let sample = writes.reads.get_mut(&(actor, node))?;
        if *sample.local.get_or_insert(*local) != *local {
            self.reject(actor);
            return None;
        }
        let staged = self.writes.changes.get(&node).filter(|change| change.actor == actor);
        Some(staged.map_or(*local, |change| change.after))
    }

    pub(super) fn sample(&mut self, actor: Entity, rig: &mut PoseRig) -> Result<(), String> {
        for &(i, joint, parent) in &rig.nodes {
            let local = self.local(actor, joint).ok_or("实例关节已失效")?;
            let sample = &self.writes.reads[&(actor, joint)].origin;
            if sample.parent != Some(parent) { return Err(format!("关节 {i} 的父级已变更，请重新绑定")); }
            if rig.embedded && (sample.index != Some(i)
                || parent == rig.placement && !sample.source.as_ref().is_some_and(|s| s.same_asset(rig.pose.plan().skeleton())))
            {
                return Err(format!("关节 {i} 所属的骨架或来源代次已改变"));
            }
            rig.pose.local[i] = local;
        }
        Ok(())
    }

    fn origins_current(&self, origins: &[(Entity, Origin)]) -> bool {
        !origins.is_empty() && origins.iter().all(|(node, origin)|
            self.sources.get(*node).is_ok_and(|current| origin.matches(current))
        )
    }

    pub(super) fn spring_input(&self, input: PoseInput, active: bool, slot: &mut SpringSlot) {
        use PoseTarget::{Model, World};
        slot.continuous = active && match (slot.accepted, input.target) {
            (None, None) | (Some(Model(_)), Some(Model(_))) | (Some(World(_)), Some(World(_))) => true,
            (Some(PoseTarget::Entity(a)), Some(PoseTarget::Entity(b))) => a == b && self.origins_current(&slot.origins),
            _ => false,
        };
    }

    /// 主骨与弹簧使用同一次身份核对。仅在首次绑定或实例换代时重建历史归属，普通动画和位移不触发。
    pub(super) fn check_history(&self, actor: Entity, rig: &mut PoseRig) {
        if self.origins_current(&rig.origins) { return; }

        rig.history = default();
        rig.clock = crate::rig::Clock::Reset;
        rig.reset = true;
        rig.origins.clear();
        // required 已含文件内全部依赖父骨。world(placement) 已检查外层链完整、无环。
        let reads = &self.writes.reads;
        for &(_, id, _) in &rig.nodes {
            rig.origins.push((id, reads[&(actor, id)].origin.clone()));
        }
        rig.origins.extend(origin_chain(reads, actor, rig.placement));
    }

    pub fn parent(&self, node: Entity) -> Option<Entity> {
        self.sources.get(node).ok()?.0.map(ChildOf::parent)
    }

    /// 外部挂点和武器可能不属于角色的 GLB。沿当前 ChildOf 读取，优先使用本帧已经修正的祖先。
    pub fn world(&mut self, actor: Entity, node: Entity) -> Option<GlobalTransform> {
        self.world_except(actor, node, None)
    }

    pub(super) fn world_except(&mut self, actor: Entity, node: Entity, driven: Option<&HashSet<Entity>>)
        -> Option<GlobalTransform> {
        if driven.is_some_and(|set| set.contains(&node)) { return None; }
        let mut result = GlobalTransform::from(self.local(actor, node)?);
        let mut cursor = node;
        let mut slow = node;
        let mut advance = false;
        while let Some(parent) = self.parent(cursor) {
            if driven.is_some_and(|set| set.contains(&parent)) { return None; }
            result = GlobalTransform::from(self.local(actor, parent)?) * result;
            cursor = parent;
            // 无需为每次查询分配祖先集合，遇到损坏的层级直接丢弃本次读取。
            if advance { slow = self.parent(slow)?; }
            advance = !advance;
            if slow == cursor { return None; }
        }
        result.affine().is_finite().then_some(result)
    }

    pub fn constrain(&self, joint: Entity, rotation: Quat) -> Quat {
        match self.nodes.get(joint) {
            Ok((_, Some(projection))) => projection.project(rotation),
            _ => rotation,
        }
    }

    pub fn reject(&mut self, actor: Entity) {
        self.writes.failed.insert(actor);
    }

    pub(super) fn solving(&mut self, actor: Entity) {
        self.writes.solving.insert(actor);
        self.writes.accepted.insert(actor);
    }

    /// 同角色按阶段覆盖。若两个角色误认领同一关节，双方本帧均退回采样，避免查询顺序决定结果。
    pub fn stage(&mut self, actor: Entity, joint: Entity, mut value: Transform) -> bool {
        if self.local(actor, joint).is_none() {
            self.reject(actor);
            return false;
        };
        if !value.is_finite() || !value.rotation.is_normalized() {
            self.reject(actor);
            return false;
        }
        if let Some(change) = self.writes.changes.get(&joint) && change.actor != actor {
            let other = change.actor;
            self.reject(other);
            self.reject(actor);
            return false;
        }
        self.writes.accepted.insert(actor);
        let before = self.writes.reads[&(actor, joint)].local.expect("已取局部姿势");
        if value == before {
            self.writes.changes.remove(&joint);
            return true;
        }
        if value.rotation != before.rotation { value.rotation = value.rotation.normalize(); }
        self.writes.changes.insert(joint, Change { actor, after: value });
        true
    }
}

pub(super) fn restore(
    mut writes: ResMut<PoseWrites>, mut nodes: Query<&mut Transform>, sources: Query<SourceNode<'_>>,
) {
    let PoseWrites { changes, reads, order, .. } = &mut *writes;
    // 只传播身份是否有效。父节点移动、关节被用户局部改写都不能误判成来源换代。
    if !changes.is_empty() {
        for &(actor, node) in order.iter() {
            let origin = &reads[&(actor, node)].origin;
            let valid = origin.parent.is_none_or(|parent| reads.get(&(actor, parent)).is_some_and(|s| s.valid))
                && sources.get(node).is_ok_and(|current| origin.matches(current));
            reads.get_mut(&(actor, node)).unwrap().valid = valid;
        }
    }
    for (node, Change { actor, after }) in changes.drain() {
        let Some(sample) = reads.get(&(actor, node)).filter(|sample| sample.valid) else { continue };
        let Ok(mut local) = nodes.get_mut(node) else { continue };
        let before = sample.local.expect("仅恢复已暂存的局部姿势");
        if before.translation != after.translation && local.translation == after.translation {
            local.translation = before.translation;
        }
        if before.rotation != after.rotation && local.rotation == after.rotation {
            local.rotation = before.rotation;
        }
        if before.scale != after.scale && local.scale == after.scale {
            local.scale = before.scale;
        }
    }
    writes.order.clear();
    writes.reads.clear();
    writes.accepted.clear();
    writes.failed.clear();
    writes.solving.clear();
}

pub(super) fn commit(
    mut writes: ResMut<PoseWrites>,
    mut nodes: Query<&mut Transform>,
    sources: Query<SourceNode<'_>>,
    owners: Query<()>,
    mut rigs: Query<&mut PoseRig>,
) {
    let PoseWrites { reads, changes, failed, solving, accepted, .. } = &mut *writes;
    for &actor in accepted.iter() {
        if !owners.contains(actor) { failed.insert(actor); }
    }
    for &actor in solving.iter() {
        // 主骨换目标也会使依赖它的挂件失效。逐行核对输入，不重新读取零权重行的动态目标。
        let valid = rigs.get(actor).is_ok_and(|rig| rig.pending && !rig.baked
            && rig.inputs.len() == rig.solved_inputs.len()
            && rig.pose.plan().rules().iter().enumerate().all(|(i, rule)|
                !rule.enabled || rig.inputs[i] == rig.solved_inputs[i]));
        if !valid { failed.insert(actor); }
    }
    for (&(actor, node), sample) in reads.iter() {
        if !sources.get(node).is_ok_and(|current| sample.origin.matches(current))
            || sample.local.is_some_and(|local| !nodes.get(node).is_ok_and(|current| *current == local)
                || changes.get(&node).is_some_and(|other| other.actor != actor))
        {
            failed.insert(actor);
        }
    }
    // 同一系统持有 Transform 的独占查询。预检与提交之间不会插入其他系统或延迟命令。
    changes.retain(|joint, change| {
        if failed.contains(&change.actor) { return false; }
        let mut current = nodes.get_mut(*joint).expect("已预检全部关节");
        *current = change.after;
        true
    });
    for &actor in solving.iter() {
        if let Ok(mut rig) = rigs.get_mut(actor) {
            let rig = &mut *rig;
            if rig.pending && !failed.contains(&actor) {
                rig.pose.publish(&mut rig.history);
                // 预检成功后才接替旧目标。连续播放复用上次的来源链，不逐帧复制祖先快照。
                for (i, slot) in rig.springs.iter_mut().enumerate() {
                    if slot.continuous || !matches!(rig.pose.plan().rules()[i].kind, crate::rig::RigKind::Spring { .. }) {
                        continue;
                    }
                    slot.accepted = if rig.drives[i].weight > 0. { rig.solved_inputs[i].target } else { None };
                    slot.origins.clear();
                    if let Some(PoseTarget::Entity(target)) = slot.accepted {
                        slot.origins.extend(origin_chain(reads, actor, target));
                    }
                }
                rig.reset = false;
            } else if rig.error.is_none() {
                rig.error = Some("本帧依赖或归属在提交前发生变化，保留上次成功历史".into());
            }
            rig.pending = false;
        }
    }
}
