//! 文件预检与真实剪辑在这里选择同源、严格兼容或人形校正。通道数与根名均不能证明兼容。
use super::{Mapping, Plan, Skeleton};
use crate::humanoid::{CORE_JOINTS, external_paths, known_joint};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Property { Translation, Rotation, Scale, Other }

impl Property {
    pub(super) fn from_target(entry: &Value) -> Self {
        match entry["path"].as_str() {
            Some("translation") => Self::Translation,
            Some("rotation") => Self::Rotation,
            Some("scale") => Self::Scale,
            _ => Self::Other,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Track {
    pub node: usize,
    pub property: Property,
}

#[derive(Debug)]
pub enum ClipPlan {
    /// 同文件保留全部原属性。旧动作只有包装根不同且静置一致时仍保护目标骨长。
    Direct { pairs: Vec<(usize, usize)>, rotation_only: bool, rest_helpers: BTreeSet<usize> },
    Mapped(Mapping),
}

const NO_TARGET: &str = "动作与模型没有共同的人形骨骼目标";

pub fn validate_animation(
    source: &Skeleton, target: &Skeleton, animation: &Value, partial_bones: bool,
) -> Result<(), String> {
    let channels = animation["channels"].as_array().ok_or("动作缺少通道列表")?;
    let tracks = channels.iter().map(|channel| {
        let entry = &channel["target"];
        let node = entry["node"].as_u64().and_then(|i| usize::try_from(i).ok()).ok_or("动作含无节点目标")?;
        let property = Property::from_target(entry);
        Ok(Track { node, property })
    }).collect::<Result<Vec<_>, String>>()?;
    resolve_clip(source, target, &tracks, partial_bones).map(|_| ())
}

pub fn resolve_clip(
    source: &Skeleton, target: &Skeleton, channels: &[Track], partial_bones: bool,
) -> Result<ClipPlan, String> {
    let mut seen = HashSet::new();
    for &Track { node, property } in channels {
        let joint = source.nodes().get(node).ok_or("动作目标节点越界")?;
        if property != Property::Other && !seen.insert((node, property)) {
            return Err(format!("动作节点「{}」含重复变换轨", joint.name));
        }
    }
    if source.same_asset(target) {
        return same_asset(source, channels, partial_bones);
    }
    let plan = Plan::build(source, target, true, false)?;
    let declared = source.nodes().iter().enumerate().any(|(i, _)| source.member(i).declared_joint);
    let [from, to] = plan.resolve_pairs(false)?;
    let pairs: HashMap<_, _> = from.iter().map(|(&name, &i)| (i, to[name])).collect();
    // 轨道之外的关节也能决定静置轴。即使文件路径相同，也必须核对肩线及实际子骨方向。
    let mut direct = !plan.saved;
    let mut rotation_only = false;
    for (&i, &j) in &pairs {
        if !direct { break; }
        // 目标也带同名静置辅助骨时，路径比较会全中，但按蒙皮关节直贴会丢失中间的旋转。
        let (_, helpers) = source.source_link(i, |node| pairs.contains_key(&node));
        if helpers.iter().any(|&node| seen.contains(&(node, Property::Rotation))) {
            direct = false;
            break;
        }
        match compatible_chain(source, target, i, j) {
            Some(wrapper_changed) => rotation_only |= wrapper_changed,
            None => { direct = false; break; }
        }
    }
    let mut selected = BTreeMap::new();
    let mut has_transform = false;
    let mut first_mismatch = None;
    for &Track { node, property } in channels {
        let joint = &source.nodes()[node];
        let member = source.member(node);
        if !member.reachable {
            if partial_bones { continue; }
            return Err(format!("动作目标「{}」不属于可加载的场景", joint.name));
        }
        if let Some(&target_index) = pairs.get(&node) {
            if declared && !member.declared_joint && !plan.saved && joint.role.is_none()
                && !source.is_skin_ancestor(node)
            {
                return Err(format!("动作目标「{}」没有参与来源蒙皮", joint.name));
            }
            if !rotation_only || property == Property::Rotation {
                selected.insert(node, target_index);
                has_transform |= property != Property::Other;
            }
        } else if property == Property::Rotation || is_bone(source, node) {
            // 具名包装根也可能转动。未配对旋转统一交给映射检查，不能因手臂有轨就静默丢掉根轨。
            // 只允许旧主角忽略末端额外骨。核心骨或有后代参与的辅助链不能静默截断。
            if !partial_bones || !source.can_skip_extra(node) {
                direct = false;
                first_mismatch.get_or_insert(joint.name.as_str());
            }
        }
    }
    if direct {
        if !has_transform { return Err(NO_TARGET.into()); }
        // 只换外包装的兼容动作也会跨文件，沿用姿势校正的目标父链复位规则。
        let mapped: HashSet<_> = pairs.values().copied().collect();
        let mut rest_helpers = BTreeSet::new();
        for (&from, &to) in &pairs {
            // 即使本段没有髋轨，也要让上一段写过的髋部退回静置。补轨不能使空动作通过校验。
            if target.has_animated_transform(to) { selected.insert(from, to); }
            let _ = target.target_parent(to, |j| mapped.contains(&j), &mut rest_helpers);
        }
        return Ok(ClipPlan::Direct { pairs: selected.into_iter().collect(), rotation_only, rest_helpers });
    }
    let mapping = Mapping::new(source.clone(), target.clone(), &plan).map_err(|error| {
        let name = first_mismatch.or_else(|| channels.first().map(|c| source.nodes()[c.node].name.as_str()))
            .unwrap_or_default();
        format!("骨骼「{name}」层级、角色或静置姿势需要重定向：{error}")
    })?;
    // 明确适配时把每条有键旋转交给同一覆盖检查，过期方案和未指派自定义骨不能被吞掉。
    let rotations = channels.iter().filter(|c| c.property == Property::Rotation).map(|c| c.node);
    let coverage = mapping.check_coverage(rotations, partial_bones && !plan.saved)?;
    if !coverage.supports() { return Err(NO_TARGET.into()); }
    Ok(ClipPlan::Mapped(mapping))
}

fn is_bone(rig: &Skeleton, i: usize) -> bool {
    let node = &rig.nodes()[i];
    node.skin || rig.member(i).declared_joint || node.role.is_some() || known_joint(&node.name).is_some()
}

impl Skeleton {
    pub(super) fn can_skip_extra(&self, i: usize) -> bool {
        let joint = &self.nodes()[i];
        let role = crate::humanoid::role(&joint.name, joint.role.as_deref());
        !self.member(i).unnamed && is_bone(self, i) && !self.is_skin_ancestor(i)
            && !CORE_JOINTS.contains(&role.as_str())
    }
}

fn same_asset(rig: &Skeleton, channels: &[Track], partial: bool) -> Result<ClipPlan, String> {
    let has_skin = rig.nodes().iter().any(|node| node.skin);
    let mut matched = false;
    let mut direct = BTreeMap::new();
    for &Track { node, property } in channels {
        let joint = &rig.nodes()[node];
        // 同一文件可以只给包装根或中间载体打键。灯光、道具或未启用皮肤的父级不能替代身体。
        let member = rig.member(node);
        if member.scene0 && (joint.skin || member.scene0_skin_ancestor || !has_skin) {
            matched |= property != Property::Other;
        } else if property != Property::Other && is_bone(rig, node) {
            if !partial { return Err(format!("动作需要模型缺少的骨骼{}", joint.name)); }
            continue;
        }
        if member.scene0 { direct.insert(node, node); }
    }
    if !matched { return Err(NO_TARGET.into()); }
    Ok(ClipPlan::Direct { pairs: direct.into_iter().collect(), rotation_only: false, rest_helpers: BTreeSet::new() })
}

/// 返回是否需要过滤包装根引入的位移和缩放。真实关节链内部不允许跳过一级。
fn compatible_chain(source: &Skeleton, target: &Skeleton, i: usize, j: usize) -> Option<bool> {
    let a = source.ancestors(i);
    let b = target.ancestors(j);
    let exact = a.len() == b.len() && a.iter().zip(&b).all(|(&u, &v)| {
        source.nodes()[u].name == target.nodes()[v].name
    });
    let (left, right) = if exact {
        (&a[..], &b[..])
    } else {
        // 旧 Mixamo 文件允许多一层 Armature。包装层合成后的静置坐标仍必须一致。
        let path = target.path(j);
        let (_, mut suffixes) = external_paths(&path);
        let source_path = source.path(i);
        let suffix = suffixes.find(|s| !s.is_empty() && *s == &source_path[1..])?;
        let start = b.len() - suffix.len();
        if start == 0 || !source.world()[a[0]].abs_diff_eq(target.world()[b[start - 1]], 1e-5) {
            return None;
        }
        (&a[1..], &b[start..])
    };
    for (&u, &v) in left.iter().zip(right) {
        let from = &source.nodes()[u];
        let to = &target.nodes()[v];
        if source.member(u).unnamed || target.member(v).unnamed || from.role != to.role
            || !from.rest.to_matrix().abs_diff_eq(to.rest.to_matrix(), 1e-5)
        {
            return None;
        }
    }
    Some(!exact)
}
