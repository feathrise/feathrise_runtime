//! 逐行解算本帧工作姿势。历史与局部变换只在整帧成功后交给宿主采用。
use super::{Clock, Drive, JointLimit, Phase, Plan, RigKind, Rule, chain, decompose, dynamics, graph, pose_chain};
use crate::two_bone;
use bevy::prelude::*;
use std::sync::{Arc, Weak};

#[derive(Debug, Default)]
pub struct History {
    source: Weak<Plan>,
    springs: dynamics::Springs,
    blends: Vec<Blend>,
}

#[derive(Debug, Default)]
struct Blend {
    active: bool,
    age: f32,
    start: Vec<Quat>,
    shown: Vec<Quat>,
}

/// 两阶段运行时在中间叠加副手修正。对外只发布成功的局部姿势，临时矩阵不作为传播后的世界值。
pub struct Pose {
    plan: Arc<Plan>,
    pub local: Vec<Transform>,
    world: Vec<Mat4>,
    chain: chain::Scratch,
    next: History,
    ready: Option<Phase>,
    /// 本帧模型到世界的变换，供次级求解读取。离线姿势默认位于模型原点。
    pub model_to_world: Mat4,
}

impl Pose {
    pub fn new(plan: Arc<Plan>) -> Self {
        let local = plan.skeleton.local().to_vec();
        Self { plan, world: vec![Mat4::IDENTITY; local.len()], local, next: History::default(),
            ready: None, chain: default(), model_to_world: Mat4::IDENTITY }
    }

    pub fn plan(&self) -> &Arc<Plan> { &self.plan }

    /// 从切换瞬间的 FK 反求目标。直臂没有唯一极向，此时沿用双骨求解器自己的弯曲平面。
    pub fn match_fk(&self, row: usize) -> Result<Drive, String> {
        let rule = self.plan.rules.get(row).ok_or("约束行已失效")?;
        if !rule.enabled { return Err("停用的约束没有可匹配的运行时骨链".into()); }
        let position = |node: usize| -> Result<Mat4, String> {
            let mut matrix = Mat4::IDENTITY;
            let mut current = Some(node);
            while let Some(i) = current {
                let local = self.local.get(i).ok_or("工作姿势缺失")?;
                if !local.is_finite() || !local.rotation.is_normalized() {
                    return Err("匹配姿势含有无效变换".into());
                }
                matrix = local.to_matrix() * matrix;
                if !matrix.is_finite() { return Err("匹配姿势的父链超出浮点范围".into()); }
                current = self.plan.skeleton.nodes()[i].parent;
            }
            Ok(matrix)
        };
        let end = position(rule.node)?;
        let point = end.w_axis.truncate();
        let mut drive = Drive { weight: 1., target: Some(point), ..Drive::default() };
        match rule.kind {
            RigKind::TwoBoneIk { .. } | RigKind::ChainIk { length: 2 } => {
                let parent = |i: usize| self.plan.skeleton.nodes()[i].parent.ok_or("缺少 IK 父骨");
                let mid = parent(rule.node)?;
                let elbow = position(mid)?.w_axis.truncate();
                let root = position(parent(mid)?)?.w_axis.truncate();
                if let Some(axis) = (point - root).try_normalize() {
                    let first = elbow - root;
                    if first.reject_from_normalized(axis).length_squared() > first.length_squared() * 1e-10 {
                        drive.pole = Some(elbow);
                    }
                }
            }
            RigKind::ChainIk { .. } => {}
            RigKind::Aim { axis } => { drive.target = Some(end.transform_point3(axis)); }
            _ => return Err("当前约束没有可匹配的 IK 或朝向目标".into()),
        }
        Ok(drive)
    }

    pub fn solve(&mut self, drives: &[Drive], previous: &History, clock: Clock, phase: Phase) -> Result<(), String> {
        self.solve_with_continuity(drives, previous, clock, phase, &|_| true)
    }

    /// 实体身份只在宿主可见。按行判断连续性，换挂点只断开对应的弹簧，不能抹掉全身 IK 历史。
    pub fn solve_with_continuity(
        &mut self, drives: &[Drive], previous: &History, clock: Clock, phase: Phase,
        continuous: &dyn Fn(usize) -> bool,
    ) -> Result<(), String> {
        let last = self.ready.take();
        if phase == Phase::Secondary && last != Some(Phase::Primary) {
            return Err("次级姿势需要本帧已成功的主骨结果".into());
        }
        let plan = &self.plan;
        if drives.len() != plan.rules.len() || self.local.len() != plan.skeleton.nodes().len() {
            return Err("约束、驱动或姿势与计划不一致".into());
        }
        if matches!(clock, Clock::Advance(dt) if !dt.is_finite() || dt < 0.) {
            return Err("骨骼约束采样间隔必须为非负有限秒数".into());
        }
        // 双骨行会预读尚未遍历到的子骨。无效四元数必须在向量旋转和矩阵分解前被拒绝。
        for i in plan.required() {
            let sample = self.local[i];
            if !sample.is_finite() || !sample.rotation.is_normalized() {
                return Err(format!("关节 {i} 的局部姿势无效"));
            }
        }
        if phase != Phase::Secondary {
            self.next.springs.clear();
            // 两份历史轮换使用。清空本帧有效标记，保留每行起点和显示姿势的容量。
            for blend in &mut self.next.blends { blend.shown.clear(); }
            self.next.source = Arc::downgrade(plan);
        }
        let clock = if previous.source.ptr_eq(&self.next.source) { clock } else { Clock::Reset };
        let mut frame = Frame {
            plan, pose: &mut self.local, world: &mut self.world, previous, next: &mut self.next, clock,
            chain: &mut self.chain,
            model: self.model_to_world, continuous,
        };
        for step in &plan.steps {
            let i = step.node;
            let parent = plan.skeleton.nodes()[i].parent.map_or(Mat4::IDENTITY, |p| frame.world[p]);
            for op in &step.operations {
                let rule = plan.rules[op.row];
                let spring = matches!(rule.kind, RigKind::Spring { .. });
                if phase != Phase::Complete && spring != (phase == Phase::Secondary) { continue; }
                frame.apply(op, rule, drives[op.row], parent)
                    .map_err(|error| format!("第 {} 条约束：{error}", op.row + 1))?;
            }
            let value = frame.pose[i];
            frame.world[i] = parent * value.to_matrix();
            if !frame.world[i].is_finite() { return Err(format!("关节 {i} 的父链超出浮点范围")); }
        }
        self.ready = Some(phase);
        Ok(())
    }

    /// 只在宿主确认全部通道可提交后交换。失败时下一帧从最后一次有效历史继续。
    pub fn publish(&mut self, history: &mut History) {
        if let Some(phase) = self.ready.take()
            && (phase != Phase::Primary || !self.plan.has_secondary())
        {
            std::mem::swap(history, &mut self.next);
        }
    }
}

struct Frame<'a> {
    plan: &'a Plan,
    pose: &'a mut [Transform],
    world: &'a mut [Mat4],
    chain: &'a mut chain::Scratch,
    previous: &'a History,
    next: &'a mut History,
    clock: Clock,
    model: Mat4,
    continuous: &'a dyn Fn(usize) -> bool,
}

impl Frame<'_> {
    fn apply(&mut self, op: &graph::Operation, rule: Rule, drive: Drive, parent: Mat4) -> Result<(), String> {
        if !(0.0..=1.).contains(&drive.weight) || !drive.blend_seconds.is_finite() || drive.blend_seconds < 0. {
            return Err("约束权重或切换时长无效".into());
        }
        let target = rule.target.map(|i| self.world[i]);
        let goal = drive.target.or_else(|| target.map(|m| m.w_axis.truncate()));
        let active = drive.weight > 0. && goal.is_some();
        let smooth = drive.blend_seconds > 0. && matches!(rule.kind,
            RigKind::Aim { .. } | RigKind::TwoBoneIk { .. } | RigKind::ChainIk { .. });
        let old = self.previous.blends.get(op.row)
            .filter(|blend| self.clock != Clock::Reset && !blend.shown.is_empty());
        if !active && (!smooth || old.is_none()) { return Ok(()); }
        if !smooth {
            return self.solve_row(op, rule, drive, parent, target, goal.ok_or("目标已失效")?);
        }
        if self.next.blends.len() <= op.row {
            self.next.blends.resize_with(op.row + 1, Blend::default);
        }
        let blend = &mut self.next.blends[op.row];
        blend.active = active;
        blend.age = 0.;
        if let Some(last) = old {
            if last.active == active {
                let dt = match self.clock { Clock::Advance(dt) => dt, _ => 0. };
                blend.age = last.age + dt;
                blend.start.clone_from(&last.start);
            } else {
                // 即使过渡中途反向也从实际显示姿势接续，不能用假定的满权重解当起点。
                blend.start.clone_from(&last.shown);
            }
        } else {
            blend.start.clear();
            blend.start.extend(op.driven.iter().map(|&i| self.pose[i].rotation));
        }
        let t = (blend.age / drive.blend_seconds).min(1.);
        if !active && t >= 1. { return Ok(()); }
        if active {
            self.solve_row(op, rule, drive, parent, target, goal.ok_or("目标已失效")?)?;
        }
        let blend = &mut self.next.blends[op.row];
        let weight = t * t * (3. - 2. * t);
        for (&node, &start) in op.driven.iter().zip(&blend.start) {
            let end = self.pose[node].rotation;
            let shown = if t == 0. { start } else if t == 1. { end } else {
                // 已限制的是求解端点。原动作可以超出限位，过渡中再次投影会在退出末帧跳回 FK。
                start.slerp(end, weight).normalize()
            };
            self.pose[node].rotation = shown;
            blend.shown.push(shown);
        }
        Ok(())
    }

    fn solve_row(&mut self, op: &graph::Operation, rule: Rule, drive: Drive, parent: Mat4,
        target: Option<Mat4>, goal: Vec3) -> Result<(), String> {
        if !goal.is_finite() || drive.pole.is_some_and(|p| !p.is_finite()) {
            return Err("目标或极向不是有限坐标".into());
        }
        let node = rule.node;
        let mut value = self.pose[node];
        match rule.kind {
            RigKind::TwoBoneIk { .. } | RigKind::ChainIk { length: 2 } => {
                let chain = pose_chain(node, self.pose, self.world, Mat4::IDENTITY,
                    |i| self.plan.skeleton.nodes()[i].parent, |_| true)?;
                let pole = drive.pole.or_else(|| match rule.kind {
                    RigKind::TwoBoneIk { pole: Some(i) } => Some(self.world[i].w_axis.truncate()),
                    _ => None,
                }).map(|point| point - parent.transform_point3(chain.local[0].translation));
                let (result, _) = two_bone::solve_with_pole(chain, goal, pole)?;
                for (&i, value) in op.driven.iter().zip(result) {
                    self.write(i, rule.kind, drive.weight, value)?;
                }
                return Ok(());
            }
            RigKind::ChainIk { .. } => {
                chain::rotations(self.chain, &op.driven, node, self.pose, inverse(parent)?.transform_point3(goal))?;
                for (offset, &i) in op.driven.iter().enumerate() {
                    let rotation = self.chain.rotations[offset];
                    self.write(i, rule.kind, drive.weight, Transform::from_rotation(rotation))?;
                }
                return Ok(());
            }
            RigKind::Twist { axis, length } => {
                let axis = axis.normalize();
                let source = rule.target.ok_or("扭转约束缺少目标")?;
                let delta = self.plan.skeleton.local()[source].rotation.inverse()
                    * self.pose[source].rotation;
                let angle = JointLimit::twist_radians(delta, axis).unwrap_or(0.);
                let short =
                    (angle + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI;
                for &i in &op.driven {
                    let rest = self.plan.skeleton.local()[i].rotation;
                    let old =
                        JointLimit::twist_radians(rest.inverse() * self.pose[i].rotation, axis).unwrap_or(0.);
                    // 只替换原有扭转分量，保留 FK 的侧摆与弯曲。
                    let rotation =
                        self.pose[i].rotation * Quat::from_axis_angle(axis, short / length as f32 - old);
                    self.write(i, rule.kind, drive.weight, Transform::from_rotation(rotation))?;
                }
                return Ok(());
            }
            RigKind::Parent => {
                // 目标变换附加在静置相对矩阵上，绑定时保留原偏移。
                let rest = self.plan.skeleton.world();
                let offset = inverse(rest[rule.target.ok_or("父子约束缺少目标")?])? * rest[node];
                value = decompose(inverse(parent)? * target.ok_or("缺少父子目标")? * offset)?;
            }
            RigKind::Copy { rotation: false, scale: false, .. } => {
                value.translation = inverse(parent)?.transform_point3(goal);
            }
            RigKind::Copy { .. } => {
                value = decompose(inverse(parent)? * target.ok_or("缺少复制目标")?)?;
            }
            RigKind::Aim { axis } => {
                let from = (value.rotation * (value.scale * axis)).try_normalize().ok_or("朝向轴缩放为零")?;
                let to = (inverse(parent)?.transform_point3(goal) - value.translation)
                    .try_normalize()
                    .ok_or("朝向目标与受约束关节位置重合")?;
                value.rotation = (two_bone::align(from, to) * value.rotation).normalize();
            }
            RigKind::Spring { .. } => {
                let colliders = &self.plan.colliders;
                let next = &mut self.next.springs;
                next.sample(&self.previous.springs, self.clock, self.model, colliders, self.world)?;
                let clock = if (self.continuous)(op.row) { self.clock } else { Clock::Reset };
                let position = next.follow(&self.previous.springs, op.row, rule.kind, goal, clock,
                    parent.transform_point3(value.translation), drive.weight)?;
                value.translation = inverse(parent)?.transform_point3(position);
                // 无碰撞配方沿用原局部混合。已经解过混合点的穿入时，禁止二次乘权。
                let weight = if colliders.is_empty() { drive.weight } else { 1. };
                return self.write(node, rule.kind, weight, value);
            }
        }
        self.write(node, rule.kind, drive.weight, value)
    }

    fn limit(&self, node: usize, rotation: Quat) -> Quat {
        self.plan.limits[node].map_or(rotation, |limit| {
            limit.project(self.plan.skeleton.local()[node].rotation, rotation)
        })
    }

    fn write(&mut self, node: usize, kind: RigKind, weight: f32, value: Transform) -> Result<(), String> {
        let [translation, rotation, scale] = graph::mask(kind);
        let mut pose = self.pose[node];
        if translation { pose.translation = pose.translation.lerp(value.translation, weight); }
        if scale { pose.scale = pose.scale.lerp(value.scale, weight); }
        if rotation {
            let solved = self.limit(node, value.rotation);
            pose.rotation = pose.rotation.slerp(solved, weight).normalize();
        }
        if !pose.is_finite() { return Err("求解结果包含无效变换".into()); }
        self.pose[node] = pose;
        Ok(())
    }
}

fn inverse(matrix: Mat4) -> Result<Mat4, String> {
    if matrix.is_finite() && matrix.determinant() != 0. {
        let inverse = matrix.inverse();
        if inverse.is_finite() {
            return Ok(inverse);
        }
    }
    Err("约束所需的父空间或目标静置空间不可逆".into())
}
