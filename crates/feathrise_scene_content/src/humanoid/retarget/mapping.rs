//! 从编辑器 mapped 迁移静置校正。每对骨架只算一次父链与局部基，播放和烘焙共用乘法顺序。
use super::{MotionAxes, Plan, RootChain, Skeleton, mapped_parent};
use bevy::prelude::*;
use std::collections::{BTreeSet, HashMap, HashSet};

#[derive(Clone, Debug)]
pub struct MappedJoint {
    pub source: usize,
    pub target: usize,
    pub before: Quat,
    pub after: Quat,
    /// 最近已配对祖先到本节点之间的来源辅助骨，按从父到子的顺序。
    pub bridges: Vec<usize>,
}

#[derive(Clone, Copy, Debug)]
pub struct JointPose {
    pub source: usize,
    pub target: usize,
    pub local: Transform,
}

#[derive(Debug)]
pub struct Mapping {
    pub source: Skeleton,
    pub target: Skeleton,
    pairs: Vec<MappedJoint>,
    by_source: Vec<Option<usize>>,
    by_target: Vec<Option<usize>>,
    contributing: Vec<bool>,
    omitted: HashSet<usize>,
    /// 这些目标辅助骨的静置姿势已计入校正，不能叠加上一个动作的采样。
    pub rest_helpers: BTreeSet<usize>,
    pub(super) motion: Result<MotionAxes, String>,
}

#[derive(Clone, Debug, Default)]
pub struct Coverage {
    pub contributing: Vec<usize>,
    pub omitted: Vec<usize>,
}

impl Coverage {
    pub fn supports(&self) -> bool { !self.contributing.is_empty() }
}

impl MappedJoint {
    pub fn prefix(&self, mut local: impl FnMut(usize) -> Quat) -> Quat {
        self.bridges.iter().fold(self.before, |q, &i| q * local(i))
    }

    pub fn rotation(&self, mut local: impl FnMut(usize) -> Quat) -> Quat {
        let before = self.prefix(&mut local);
        (before * local(self.source) * self.after).normalize()
    }
}

pub fn rotation_of(matrix: Mat4) -> Result<Quat, String> {
    // 只有正比例且无剪切的骨架能用四元数转换局部轴。拒绝镜像或退化变换，避免产生反向蒙皮。
    let axes = [
        matrix.x_axis.truncate(),
        matrix.y_axis.truncate(),
        matrix.z_axis.truncate(),
    ];
    let lengths = Vec3::new(axes[0].length(), axes[1].length(), axes[2].length());
    let max = lengths.max_element();
    if !lengths.is_finite()
        || lengths.min_element() <= 1e-8
        || max - lengths.min_element() > max * 0.001
        || matrix.determinant() <= 0.0
    {
        return Err("骨架的镜像、非等比缩放或退化变换需要先应用到源模型".into());
    }
    let basis = Mat3::from_cols(
        axes[0] / lengths.x,
        axes[1] / lengths.y,
        axes[2] / lengths.z,
    );
    if basis
        .x_axis
        .dot(basis.y_axis)
        .abs()
        .max(basis.y_axis.dot(basis.z_axis).abs())
        .max(basis.z_axis.dot(basis.x_axis).abs())
        > 0.001
    {
        return Err("骨架含剪切变换，无法安全重定向".into());
    }
    Ok(Quat::from_mat3(&basis).normalize())
}

pub fn lateral(left: Vec3, right: Vec3) -> Option<Vec3> {
    let delta = left - right;
    Vec3::new(delta.x, 0., delta.z).try_normalize()
}

impl Skeleton {
    /// 最近配对祖先和需要折入当前关节的来源父链，严格直贴预检也使用同一判定。
    pub(super) fn source_link(&self, node: usize, mapped: impl Fn(usize) -> bool) -> (Option<usize>, Vec<usize>) {
        let mut bridges = Vec::new();
        let parent = mapped_parent(self.nodes().len(), |i| self.nodes()[i].parent, node, mapped, |i| bridges.push(i));
        // 外包装静置变换已计入朝向，不搬入角色根运动。
        if parent.is_some() { bridges.reverse(); } else { bridges.clear(); }
        (parent, bridges)
    }

    pub(super) fn has_animated_transform(&self, node: usize) -> bool {
        self.nodes()[node].animated_rotation || self.animated_fields(node) != (false, false)
    }

    /// 目标上一次播放可能写过髋部以上的包装根。来源不折入这段根运动，目标仍须恢复自身静置字段。
    pub(super) fn target_parent(
        &self, node: usize, matched: impl Fn(usize) -> bool, restore: &mut BTreeSet<usize>,
    ) -> Option<usize> {
        mapped_parent(self.nodes().len(), |i| self.nodes()[i].parent, node, matched, |i| {
            if self.has_animated_transform(i) { restore.insert(i); }
        })
    }

    fn rotation(&self, index: usize) -> Result<Quat, String> { rotation_of(self.world()[index]) }
    fn position(&self, index: usize) -> Vec3 { self.world()[index].w_axis.truncate() }

    fn forward(&self, names: &HashMap<&str, usize>) -> Option<Vec3> {
        let side = lateral(self.position(names["LeftArm"]), self.position(names["RightArm"]))?;
        Some(side.cross(Vec3::Y))
    }
}

impl Mapping {
    pub fn new(source: Skeleton, target: Skeleton, plan: &Plan) -> Result<Self, String> {
        let [source_names, target_names] = plan.resolve()?;
        for (names, rig) in [(&source_names, &source), (&target_names, &target)] {
            if names.values().any(|&i| i >= rig.nodes().len()) {
                return Err("映射引用的关节已经失效".into());
            }
        }
        let a = source.forward(&source_names).ok_or("源骨架的两肩无法确定朝向")?;
        let b = target.forward(&target_names).ok_or("角色骨架的两肩无法确定朝向")?;
        // 正反相对时仍绕 Y 轴，避免通用最短弧把角色翻倒。
        let facing = Quat::from_rotation_y(a.cross(b).y.atan2(a.dot(b)));
        let motion = RootChain::read(&source, &source_names, a).and_then(|from| {
            let to = RootChain::read(&target, &target_names, b)?;
            MotionAxes::new(from, to, facing)
        });
        let mut offsets = vec![None; source.nodes().len()];
        let mut source_to_target = vec![None; source.nodes().len()];
        let mut primary = vec![None; source.nodes().len()];
        let mut matched_target = vec![false; target.nodes().len()];
        for (&name, &index) in &source_names {
            source_to_target[index] = Some(target_names[name]);
            matched_target[target_names[name]] = true;
        }
        // 只比较实际匹配的最近祖先。肩部、脊柱等额外辅助关节保持原层级，静置方向计入前置校正。
        let mut ancestors = vec![None; source.nodes().len()];
        let mut bridges = vec![Vec::new(); source.nodes().len()];
        let mut rest_helpers = BTreeSet::new();
        for (&name, &index) in &source_names {
            let target_index = target_names[name];
            let (parent, helpers) = source.source_link(index, |i| source_to_target[i].is_some());
            // 两段非等比缩放在静置时可能相互抵消，转动中间轴后却无法用四元数表示。
            for &helper in &helpers {
                source.rotation(helper).map_err(|e| format!("辅助关节「{}」：{e}", source.nodes()[helper].name))?;
            }
            bridges[index] = helpers;
            let target_parent = target.target_parent(target_index, |i| matched_target[i], &mut rest_helpers);
            if parent.and_then(|p| source_to_target[p]) != target_parent {
                return Err(format!("关节 {name} 的父级与动作骨架不兼容"));
            }
            ancestors[index] = parent;
            if let Some(parent) = parent {
                // 省略颈骨的角色仍以头部延续躯干轴，不能因一侧肩膀在文件里排得更早就把整条脊柱转向它。
                let axial = matches!(name, "Spine" | "Spine1" | "Spine2" | "Neck" | "Head"
                    | "LeftHandMiddle1" | "RightHandMiddle1");
                let priority = (!axial, name);
                if primary[parent].is_none_or(|(_, _, old)| priority < old) {
                    primary[parent] = Some((index, target_names[name], priority));
                }
            }
        }
        for (&name, &index) in &source_names {
            let target_index = target_names[name];
            let source_rotation = source.rotation(index)?;
            let target_rotation = target.rotation(target_index)?;
            let swing = primary[index]
                .and_then(|(source_child, target_child, _)| {
                    let a = (target.position(target_child) - target.position(target_index)).try_normalize()?;
                    let b = (source.position(source_child) - source.position(index)).try_normalize()?;
                    Some(Quat::from_rotation_arc(a, facing * b))
                })
                .unwrap_or(Quat::IDENTITY);
            // 目标世界转动 = 朝向 × 源世界转动 × 静止偏移。静止关节线校正让 T 姿势
            // 的手臂不把 A 姿势的下垂角重复叠加；骨骼长度仍来自目标的本地位移。
            offsets[index] =
                Some(source_rotation.inverse() * facing.inverse() * swing * target_rotation);
        }
        let mut pairs = Vec::with_capacity(source_names.len());
        for (&name, &index) in &source_names {
            let Some(after) = offsets[index] else {
                continue;
            };
            let target_index = target_names[name];
            let source_parent = source.nodes()[index].parent;
            let before = if let Some(parent) = ancestors[index] {
                let target_parent = target.nodes()[target_index].parent.ok_or("映射关节缺少模型父级")?;
                let target_ancestor = source_to_target[parent].ok_or("映射关节缺少模型祖先")?;
                target.rotation(target_parent)?.inverse() * target.rotation(target_ancestor)?
                    * offsets[parent].ok_or("缺少祖先轴向")?.inverse()
            } else {
                let source_parent = source_parent.map_or(Ok(Quat::IDENTITY), |p| source.rotation(p))?;
                let target_parent = target.nodes()[target_index]
                    .parent
                    .map_or(Ok(Quat::IDENTITY), |p| target.rotation(p))?;
                // 包装根只参与坐标基线，忽略其动画位移与缩放。父骨偏移抵消后采样只需两个四元数。
                target_parent.inverse() * facing * source_parent
            };
            pairs.push(MappedJoint {
                source: index,
                target: target_index,
                bridges: std::mem::take(&mut bridges[index]),
                before,
                after,
            });
        }
        // 发布稳定的来源顺序，同时保留两个索引空间的反查表。
        pairs.sort_unstable_by_key(|pair| pair.source);
        let mut by_source = vec![None; source.nodes().len()];
        let mut by_target = vec![None; target.nodes().len()];
        let mut contributing = vec![false; source.nodes().len()];
        for (slot, pair) in pairs.iter().enumerate() {
            by_source[pair.source] = Some(slot);
            by_target[pair.target] = Some(pair.source);
            contributing[pair.source] = true;
            for &i in &pair.bridges { contributing[i] = true; }
        }
        Ok(Self { source, target, pairs, by_source, by_target, contributing,
            omitted: plan.omitted.clone(), rest_helpers, motion })
    }

    pub fn pairs(&self) -> &[MappedJoint] { &self.pairs }

    pub fn pair(&self, source: usize) -> Option<&MappedJoint> {
        self.by_source.get(source)?.map(|slot| &self.pairs[slot])
    }

    pub fn source_for_target(&self, target: usize) -> Option<usize> {
        self.by_target.get(target).copied().flatten()
    }

    /// 片段只传有键的来源旋转轨。某段缺少对应不阻止同库其他段，不能把部分命中当作全段可播。
    pub fn coverage(&self, rotations: impl IntoIterator<Item = usize>) -> Result<Coverage, String> {
        self.check_coverage(rotations, false)
    }

    pub(super) fn check_coverage(&self, rotations: impl IntoIterator<Item = usize>, partial: bool)
        -> Result<Coverage, String>
    {
        let mut coverage = Coverage::default();
        let mut seen = HashSet::new();
        for i in rotations {
            let node = self.source.nodes().get(i).ok_or("旋转通道的来源节点已失效")?;
            if !seen.insert(i) { return Err(format!("关节「{}」有重复旋转轨", node.name)); }
            if self.contributing[i] {
                coverage.contributing.push(i);
            } else if self.omitted.contains(&i) || partial && self.source.can_skip_extra(i) {
                coverage.omitted.push(i);
            } else {
                return Err(format!("旋转通道「{}」缺少对应关节，请在「骨架映射」指定或确认留空", node.name));
            }
        }
        Ok(coverage)
    }

    pub fn sample(&self, local: &[Transform]) -> Result<Vec<JointPose>, String> {
        if local.len() != self.source.nodes().len() {
            return Err("局部姿势与动作骨架节点数不一致".into());
        }
        self.pairs.iter().map(|pair| {
            let rotation = pair.rotation(|i| local[i].rotation);
            if !rotation.is_finite() { return Err(format!("关节 {} 的旋转无效", pair.source)); }
            let local = Transform { rotation, ..self.target.local()[pair.target] };
            Ok(JointPose { source: pair.source, target: pair.target, local })
        }).collect()
    }
}
