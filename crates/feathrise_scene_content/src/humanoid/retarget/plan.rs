//! 沿用编辑器骨架映射表的名称键和留空语义。角色定义、服装与动作复用同一索引。
use super::Skeleton;
use crate::humanoid::{CORE_JOINTS, Index};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

pub const MAPPINGS_KEY: &str = "feathriseHumanoidMappings";
pub type JointProfile = BTreeMap<String, [String; 2]>;

/// 持久化方案继续按排序后的原名查找。此键不用于运行时姿势缓存。
pub fn humanoid_key<'a>(names: impl IntoIterator<Item = &'a str>) -> String {
    let mut names: Vec<_> = names.into_iter().collect();
    names.sort_unstable();
    let mut digest = Sha256::new();
    for name in names {
        digest.update((name.len() as u64).to_le_bytes());
        digest.update(name.as_bytes());
    }
    digest.finalize().iter().map(|byte| format!("{byte:02x}")).collect()
}

pub fn humanoid_profile(profiles: &Value, key: &str) -> Result<Option<JointProfile>, String> {
    if !profiles.is_null() && !profiles.is_object() {
        return Err("角色文件中的人形映射方案格式不受支持".into());
    }
    profiles.get(key)
        .map(|value| serde_json::from_value(value.clone())
            .map_err(|_| "角色文件中的人形映射方案格式不受支持".to_owned()))
        .transpose()
}

pub const OPTIONAL: &[&str] = &[
    "Spine1", "Spine2", "Neck", "LeftShoulder", "RightShoulder", "LeftToeBase", "RightToeBase",
];

/// 角色定义和动作映射共用最近祖先查询。未核对的作者草稿也不能因环无限遍历。
pub fn mapped_parent(
    len: usize,
    parent: impl Fn(usize) -> Option<usize>,
    node: usize,
    mapped: impl Fn(usize) -> bool,
    mut skipped: impl FnMut(usize),
) -> Option<usize> {
    let mut cursor = parent(node);
    for _ in 0..len {
        let index = cursor.filter(|&i| i < len)?;
        if mapped(index) { return Some(index); }
        skipped(index);
        cursor = parent(index);
    }
    None
}

pub struct Pair {
    pub role: String,
    pub chosen: [Option<usize>; 2],
}

pub struct Plan {
    pub key: String,
    pub choices: [Vec<usize>; 2],
    pub rows: Vec<Pair>,
    pub saved: bool,
    /// 只有明确保存为空的目标才授权忽略来源旋转。目标改名导致查询落空不能视为作者主动清空。
    pub omitted: HashSet<usize>,
    taken: [HashMap<usize, usize>; 2],
}

fn candidates(rig: &Skeleton, source: bool) -> Vec<usize> {
    let pure_motion = source && !rig.nodes().iter().any(|node| node.skin);
    rig.nodes().iter().enumerate().filter_map(|(i, node)| {
        (node.skin || source && (pure_motion || node.animated_rotation)).then_some(i)
    }).collect()
}

fn joint_index<'a>(rig: &'a Skeleton, nodes: &[usize], reuse: bool) -> Result<(Index, BTreeSet<&'a str>), String> {
    let mut assigned = BTreeSet::new();
    let joints = nodes.iter().map(|&i| {
        let node = &rig.nodes()[i];
        let role = node.role.as_deref()
            .filter(|r| reuse || !CORE_JOINTS.contains(r) && !OPTIONAL.contains(r));
        assigned.extend(role);
        (i, node.name.as_str(), role)
    });
    let index = Index::with_roles(joints)?;
    Ok((index, assigned))
}

impl Plan {
    /// 单个角色只占用原映射表的右列。作者可先校正不完整的自动识别，提交时再核对必需项。
    pub fn definition(doc: &Skeleton, reuse: bool) -> Result<Self, String> {
        let joints = candidates(doc, false);
        if joints.is_empty() { return Err("请打开已蒙皮的目标角色".into()); }
        let (index, assigned) = joint_index(doc, &joints, reuse)?;
        let mut plan = Self { choices: [Vec::new(), joints], rows: Vec::new(), key: String::new(),
            saved: reuse && !assigned.is_empty(), omitted: HashSet::new(), taken: Default::default() };
        let extra = assigned.into_iter().filter(|r| !CORE_JOINTS.contains(r) && !OPTIONAL.contains(r));
        for role in CORE_JOINTS.iter().chain(OPTIONAL).copied().chain(extra) {
            let row = plan.rows.len();
            plan.rows.push(Pair { role: role.to_owned(), chosen: [None, None] });
            plan.assign(row, 1, index.auto.get(role).copied().flatten());
        }
        Ok(plan)
    }

    pub fn is_taken(&self, side: usize, node: usize) -> bool {
        self.taken[side].contains_key(&node)
    }

    pub fn build(source: &Skeleton, target: &Skeleton, reuse: bool, strict: bool) -> Result<Self, String> {
        let mut choices = [candidates(source, true), candidates(target, false)];
        if choices[1].is_empty() { return Err("请打开已蒙皮的目标角色".into()); }
        // 旧方案的键包括文件内保留的孤立节点，但玩家无法加载它们，重名也不应污染候选。
        let key = source.key(&choices[0]);
        choices[0].retain(|&i| source.member(i).reachable);
        let saved = if reuse { humanoid_profile(target.profiles(), &key)? } else { None };
        let indices = [joint_index(source, &choices[0], true)?.0, joint_index(target, &choices[1], true)?.0];
        if strict && saved.is_none() {
            for index in &indices { index.require_unique()?; }
        }
        let others = indices[0].auto.keys()
            .filter(|role| !CORE_JOINTS.contains(&role.as_str())).map(String::as_str).collect::<BTreeSet<_>>();
        let mut rows = Vec::new();
        let mut taken = [HashMap::new(), HashMap::new()];
        let mut omitted = HashSet::new();
        for name in CORE_JOINTS.iter().copied().chain(others) {
            let mut automatic = indices.each_ref().map(|index| index.auto.get(name).copied().flatten());
            // “节点 i”仅是显示名。保留来源行供手动选择，未指派角色的无名节点不能按显示名跨文件配对。
            let unnamed = [source, target].into_iter().zip(automatic).any(|(rig, node)| {
                node.is_some_and(|i| rig.member(i).unnamed && rig.nodes()[i].role.is_none())
            });
            if unnamed { automatic[1] = None; }
            let chosen = match saved.as_ref().and_then(|profile| profile.get(name)) {
                Some(pair) => {
                    let chosen = [0, 1].map(|side| indices[side].raw.get(&pair[side]).copied());
                    if pair[1].is_empty() && let Some(node) = chosen[0] { omitted.insert(node); }
                    chosen
                }
                None => automatic,
            };
            for side in [0, 1] {
                if let Some(index) = chosen[side] {
                    taken[side].insert(index, rows.len());
                }
            }
            rows.push(Pair { role: name.to_owned(), chosen });
        }
        Ok(Self { choices, rows, key, saved: saved.is_some(), omitted, taken })
    }

    /// 改绑一个候选时，清除它在其他部位的占用；必需项不完整时禁止将方案交给预览。
    pub fn assign(&mut self, row: usize, side: usize, selected: Option<usize>) {
        if let Some(index) = self.rows[row].chosen[0] {
            self.omitted.remove(&index);
        }
        if side == 0 && let Some(node) = selected {
            self.omitted.remove(&node);
        }
        if let Some(previous) = self.rows[row].chosen[side] {
            self.taken[side].remove(&previous);
        }
        if let Some(node) = selected && let Some(previous) = self.taken[side].insert(node, row) {
            self.rows[previous].chosen[side] = None;
        }
        self.rows[row].chosen[side] = selected;
        // 仅主动清空右列才授权丢弃旋转，重新分配来源不能沿用原骨的授权。
        if side == 1 && selected.is_none() && let Some(index) = self.rows[row].chosen[0] {
            self.omitted.insert(index);
        }
    }

    pub fn resolve(&self) -> Result<[HashMap<&str, usize>; 2], String> {
        self.resolve_pairs(true)
    }

    pub fn resolve_pairs(&self, require_humanoid: bool) -> Result<[HashMap<&str, usize>; 2], String> {
        let mut source = self.resolve_side(0, require_humanoid)?;
        let mut target = self.resolve_side(1, require_humanoid)?;
        source.retain(|role, _| target.contains_key(role));
        target.retain(|role, _| source.contains_key(role));
        Ok([source, target])
    }

    pub fn resolve_side(&self, side: usize, require_humanoid: bool) -> Result<HashMap<&str, usize>, String> {
        let mut roles = HashMap::new();
        let mut used = HashSet::new();
        for row in &self.rows {
            let Some(node) = row.chosen[side] else { continue; };
            if !used.insert(node) || roles.insert(row.role.as_str(), node).is_some() {
                return Err(format!("「{}」的关节分配重复，请检查映射", row.role));
            }
        }
        if require_humanoid && let Some(&name) = CORE_JOINTS.iter().find(|&&role| !roles.contains_key(role)) {
            if self.key.is_empty() {
                return Err(format!("角色缺少唯一的「{name}」，请在「人形定义」中指定"));
            }
            let side = if side == 0 { "动作" } else { "角色" };
            return Err(format!("{side}缺少唯一的「{name}」，请在「骨架映射」中指定"));
        }
        Ok(roles)
    }
}
