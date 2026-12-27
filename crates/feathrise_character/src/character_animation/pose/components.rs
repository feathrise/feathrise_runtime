//! 角色使用共享计划绑定本实例的真实实体。工作姿势、切换历史、目标与时钟由当前角色独占。
use crate::rig::{Clock, Drive, History, Plan, Pose, RigSource};
use bevy::{ecs::change_detection::Tick, prelude::*};
use std::{collections::HashSet, sync::Arc};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PoseTarget {
    Model(Vec3),
    World(Vec3),
    Entity(Entity),
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PoseInput {
    pub target: Option<PoseTarget>,
    pub pole: Option<PoseTarget>,
    pub weight: f32,
    pub blend_seconds: f32,
}

impl From<Drive> for PoseInput {
    fn from(drive: Drive) -> Self {
        Self {
            weight: drive.weight, blend_seconds: drive.blend_seconds,
            target: drive.target.map(PoseTarget::Model), pole: drive.pole.map(PoseTarget::Model),
        }
    }
}

#[derive(Component)]
pub struct PoseRig {
    pub inputs: Vec<PoseInput>,
    pub paused: bool,
    pub baked: bool,
    pub error: Option<String>,
    pub(super) placement: Entity,
    pub(super) nodes: Vec<(usize, Entity, Entity)>,
    pub(super) embedded: bool,
    pub(super) driven: HashSet<Entity>,
    pub(super) spring_nodes: HashSet<Entity>,
    // 只有自动绑定持有播放器身份。换动作图保留同实例输入，换来源或实例不得继承操作目标。
    pub(in crate::character_animation) managed: Option<Entity>,
    pub(super) layout_tick: Option<Tick>,
    pub(super) instances: Vec<(Entity, bevy::world_serialization::InstanceId)>,
    pub(in crate::character_animation) sampled: Option<f32>,
    pub(super) pose: Pose,
    pub(super) history: History,
    pub(super) origins: Vec<(Entity, super::resources::Origin)>,
    pub(super) drives: Vec<Drive>,
    // 记录每行实际求解时的输入。主骨与次级之间允许宿主提供新的挂点，不能提前整表快照。
    pub(super) solved_inputs: Vec<PoseInput>,
    pub(super) springs: Vec<super::resources::SpringSlot>,
    pub(super) clock: Clock,
    pub(super) reset: bool,
    pub(super) pending: bool,
}

impl PoseRig {
    /// placement 是文件根外的实例变换。节点号与实体来自这个实例的 EmbeddedNodeIndex，不能用骨名猜。
    pub fn from_source(source: &RigSource, placement: Entity, nodes: impl IntoIterator<Item = (usize, Entity)>)
        -> Result<Self, String> {
        if source.defaults.len() != source.plan.rules().len() {
            return Err("来源默认值与约束行数不一致".into());
        }
        let mut rig = Self::bind(Arc::clone(&source.plan), placement, nodes)?;
        rig.embedded = true;
        for (input, drive) in rig.inputs.iter_mut().zip(source.defaults.iter()) {
            *input = (*drive).into();
        }
        Ok(rig)
    }

    pub fn bind(plan: Arc<Plan>, placement: Entity, nodes: impl IntoIterator<Item = (usize, Entity)>)
        -> Result<Self, String> {
        plan.check_phases()?;
        let mut mapping = vec![None; plan.skeleton().nodes().len()];
        let mut seen = HashSet::new();
        for (node, entity) in nodes {
            let slot = mapping.get_mut(node).ok_or("实例节点超出本骨架范围")?;
            if slot.replace(entity).is_some() || !seen.insert(entity) || entity == placement {
                return Err("实例关节重复或被误用为模型外部坐标系".into());
            }
        }
        let required = |i: usize| mapping[i].ok_or_else(|| format!("实例缺少关节 {i} 或其辅助父骨"));
        let mut nodes = Vec::new();
        for i in plan.required() {
            let parent = plan.skeleton().nodes()[i].parent.map(&required).transpose()?.unwrap_or(placement);
            nodes.push((i, required(i)?, parent));
        }
        let rows = plan.rules().len();
        let springs = if plan.has_secondary() { vec![default(); rows] } else { Vec::new() };
        // 副手完成后允许读取主骨下的当帧武器挂点。只排除会反馈到次级求解的受控链。
        let spring_nodes = plan.rules().iter()
            .filter(|rule| rule.enabled && matches!(rule.kind, crate::rig::RigKind::Spring { .. }))
            .map(|rule| required(rule.node)).collect::<Result<_, _>>()?;
        let driven = plan.driven_nodes().map(required).collect::<Result<_, _>>()?;
        Ok(Self {
            inputs: vec![PoseInput::default(); rows], paused: false, baked: false, error: None,
            driven, spring_nodes, springs, managed: None, layout_tick: None, instances: Vec::new(), sampled: None,
            placement, nodes, embedded: false, pose: Pose::new(plan), history: History::default(), origins: Vec::new(),
            drives: vec![Drive::default(); rows], solved_inputs: vec![default(); rows],
            clock: Clock::Reset, reset: true, pending: false,
        })
    }

    /// 在 Ground 后、Primary 前按这一帧的 FK 匹配目标与极向。调用方可保留匹配点再移动目标。
    pub fn match_fk(&mut self, actor: Entity, row: usize, work: &mut super::WorkingPose)
        -> Result<PoseInput, String> {
        if self.pending { return Err("主骨已经开始求解，请在下一帧采样后匹配".into()); }
        work.sample(actor, self)?;
        let mut matched = PoseInput::from(self.pose.match_fk(row)?);
        matched.blend_seconds = self.inputs.get(row).ok_or("目标槽已失效")?.blend_seconds;
        Ok(matched)
    }

    /// 跳帧、换片段或传送使用显式信号。暂停不清除历史，重新绑定必须换整个组件。
    pub fn reset(&mut self) {
        self.reset = true;
        self.pending = false;
        self.history = History::default();
        self.springs.fill_with(default);
    }
}
