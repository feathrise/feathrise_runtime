//! 编辑器、角色工厂和播放器共用节点语义。手动指定随节点走，文件之间不传递节点下标。
pub mod retarget;

use bevy::prelude::{Component, Reflect, ReflectComponent};
use std::collections::{HashMap, HashSet};

pub const KEY: &str = "feathriseJoint";
pub const CORE_JOINTS: &[&str] = &[
    "Hips", "Spine", "Head",
    "LeftArm", "LeftForeArm", "LeftHand", "RightArm", "RightForeArm", "RightHand",
    "LeftUpLeg", "LeftLeg", "LeftFoot", "RightUpLeg", "RightLeg", "RightFoot",
];

/// 只记录作者的显式指派。保留 Name 和真正的动画目标路径，避免修改已绑定的剪辑。
#[derive(Component, Clone, Debug, PartialEq, Eq, Reflect)]
#[reflect(Component)]
#[type_path = "feathrise_scene_content::humanoid"]
pub struct JointRole(pub String);

impl JointRole {
    /// 缺少组件才允许按名称推断。无效定义用不能成为规范部位的空串保留该区别。
    pub fn invalid() -> Self { Self(String::new()) }
}

pub fn explicit(extras: &serde_json::Value) -> Result<Option<&str>, String> {
    extras.get(KEY).map(|value| {
        let name = value.as_str().ok_or("人形关节定义必须是字符串")?;
        validate(name)?;
        Ok(name)
    }).transpose()
}

pub fn parse_extras(raw: &str) -> Result<Option<String>, String> {
    let extras = serde_json::from_str(raw).map_err(|e| format!("读取节点 extras 失败：{e}"))?;
    explicit(&extras).map(|role| role.map(str::to_owned))
}

pub fn validate(role: &str) -> Result<(), String> {
    if known_joint(role).as_deref() != Some(role) {
        return Err(format!("人形关节定义「{role}」不是规范部位名"));
    }
    Ok(())
}

pub fn role(name: &str, explicit: Option<&str>) -> String {
    explicit.map_or_else(|| joint_key(name), str::to_owned)
}

/// 播放器替换真实动画根名后能命中的路径。旧模型可在根与首个 Mixamo 关节之间多一层
/// Armature，关节链内部的辅助骨不能省略。静态校验和运行时目标哈希共用这些候选。
/// 首项标记跨根播放时需要保护骨长的路径，此时只保留旋转等不改变骨长的通道。
pub fn external_paths<T: AsRef<str>>(path: &[T]) -> (bool, impl Iterator<Item = &[T]>) {
    let first = path.iter().position(|name| name.as_ref().starts_with("mixamorig:"));
    let fallback = first.filter(|&i| i != 1).map(|i| &path[i..]);
    (first.is_some(), path.get(1..).into_iter().chain(fallback))
}

// 手动选择可以消解同一部位的多个自动候选。两个手动指派冲突时仍须报歧义。
fn record<T>(roles: &mut HashMap<String, Option<T>>, assigned: &mut HashSet<String>,
    value: T, name: &str, explicit: Option<&str>) {
    let key = role(name, explicit);
    if explicit.is_some() && assigned.insert(key.clone()) {
        roles.insert(key, Some(value));
    } else if explicit.is_some() || !assigned.contains(&key) {
        roles.entry(key).and_modify(|slot| *slot = None).or_insert(Some(value));
    }
}

/// 附件需要兼容任意命名的空节点。增量登记时，模型中无关的重复名称不阻止唯一挂点的使用。
pub struct Bindings<T> {
    names: HashMap<String, Option<T>>,
    roles: HashMap<String, Option<T>>,
    assigned: HashSet<String>,
}

impl<T> Default for Bindings<T> {
    fn default() -> Self { Self { names: HashMap::new(), roles: HashMap::new(), assigned: HashSet::new() } }
}

impl<T: Copy> Bindings<T> {
    /// 挂点原名不存在时允许用手骨，重名则拒绝猜测。
    pub fn exact(&self, name: &str) -> Option<Option<T>> { self.names.get(name).copied() }

    pub fn is_empty(&self) -> bool { self.names.is_empty() && self.roles.is_empty() }

    pub fn insert(&mut self, value: T, name: &str, explicit: Option<&str>) {
        if !name.is_empty() {
            self.names.entry(name.to_owned()).and_modify(|slot| *slot = None).or_insert(Some(value));
        }
        // 角色不依赖节点有无名字；无效指派只保留旧附件对原名的精确引用。
        if explicit.unwrap_or(name).is_empty() { return; }
        record(&mut self.roles, &mut self.assigned, value, name, explicit);
    }

    /// 外层空表示没有该部位，内层空表示部位有歧义，不能再回退到同名节点。
    pub fn by_role(&self, role: &str) -> Option<Option<T>> {
        self.roles.get(role).copied()
    }

    pub fn into_roles(self) -> HashMap<String, Option<T>> { self.roles }

    pub fn get(&self, target: &str) -> Option<T> {
        let Some(key) = known_joint(target) else { return self.names.get(target).copied().flatten(); };
        // 原项目默认挂点写成 mixamorig:RightHand，按语义随手动校正。作者指定的其它具体节点优先精确匹配。
        if target != key && !target.starts_with("mixamorig:") && let Some(found) = self.names.get(target) {
            return *found;
        }
        self.by_role(&key).flatten()
    }
}

pub fn joint_map<'a>(joints: impl IntoIterator<Item = (usize, &'a str)>) -> Result<HashMap<String, usize>, String> {
    let index = Index::new(joints)?;
    index.require_unique()?;
    Ok(index.auto.into_iter().filter_map(|(role, i)| Some((role, i?))).collect())
}

pub struct Index {
    pub raw: HashMap<String, usize>,
    pub auto: HashMap<String, Option<usize>>,
}

impl Index {
    pub fn require_unique(&self) -> Result<(), String> {
        if let Some((role, _)) = self.auto.iter().find(|(_, index)| index.is_none()) {
            return Err(format!("骨骼「{role}」不唯一，请明确骨架映射"));
        }
        Ok(())
    }

    pub fn new<'a>(joints: impl IntoIterator<Item = (usize, &'a str)>) -> Result<Self, String> {
        Self::with_roles(joints.into_iter().map(|(i, name)| (i, name, None)))
    }

    pub fn with_roles<'a>(joints: impl IntoIterator<Item = (usize, &'a str, Option<&'a str>)>) -> Result<Self, String> {
        let mut raw = HashMap::new();
        let mut auto = HashMap::new();
        let mut assigned = HashSet::new();
        for (i, name, explicit) in joints {
            if name.trim().is_empty() { return Err("存在未命名关节，请先为骨骼命名".into()); }
            if raw.insert(name.to_owned(), i).is_some() {
                return Err(format!("同一骨架有重名关节「{name}」，请先改名"));
            }
            // 两个别名可能落在同一部位，保留两个原名给作者选，不取先出现的一个。
            if let Some(key) = explicit { validate(key)?; }
            record(&mut auto, &mut assigned, i, name, explicit);
        }
        Ok(Self { raw, auto })
    }
}

pub fn joint_key(name: &str) -> String {
    known_joint(name).unwrap_or_else(|| name.to_owned())
}

fn known_joint(name: &str) -> Option<String> {
    let tail = name.rsplit([':', '|']).next().unwrap_or(name).trim();
    let compact: String = tail.chars().filter(|c| !matches!(c, '.' | '_' | '-' | ' ')).collect();
    let lower = compact.to_lowercase();
    let token = ["mixamorig", "bip001", "bip01", "def", "jbipc", "jbip"]
        .into_iter().find_map(|prefix| lower.strip_prefix(prefix)).unwrap_or(&lower);
    let center = match token {
        "hips" | "hip" | "pelvis" | "骨盆" | "臀部" => "Hips",
        "spine" | "spine01" | "腰" | "脊柱" => "Spine",
        "spine1" | "spine02" | "chest" | "胸" => "Spine1",
        "spine2" | "spine03" | "upperchest" | "上胸" => "Spine2",
        "neck" | "neck01" | "颈" | "脖子" => "Neck",
        "head" | "头" | "头部" => "Head",
        "headtopend" => "HeadTop_End",
        _ => "",
    };
    if !center.is_empty() { return Some(center.to_owned()); }
    // 同时支持 LeftArm、L_UpperArm 和 upper_arm.L。优先识别完整方向词，
    // 避免 lowerarm_r 中的首字母 l 抢先匹配。
    for (side, markers) in [("Left", ["left", "左", "l"]), ("Right", ["right", "右", "r"])] {
        for marker in markers {
            for part in [token.strip_prefix(marker), token.strip_suffix(marker)].into_iter().flatten() {
                if let Some(limb) = limb_name(part) { return Some(format!("{side}{limb}")); }
            }
        }
    }
    None
}

fn limb_name(part: &str) -> Option<String> {
    let limb = match part {
        "shoulder" | "clavicle" | "锁骨" | "肩" => "Shoulder",
        "upperarm" | "arm" | "uparm" | "大臂" | "上臂" => "Arm",
        "lowerarm" | "forearm" | "elbow" | "小臂" | "前臂" => "ForeArm",
        "wrist" | "hand" | "手腕" | "手" => "Hand",
        "thigh" | "upleg" | "upperleg" | "大腿" => "UpLeg",
        "calf" | "leg" | "lowerleg" | "shin" | "knee" | "小腿" => "Leg",
        "ankle" | "foot" | "脚" | "足" => "Foot",
        "toe" | "toes" | "toebase" | "ball" | "脚趾" => "ToeBase",
        "toeend" => "Toe_End",
        _ => {
            let finger = part.strip_prefix("hand").unwrap_or(part);
            let i = finger.find(|c: char| c.is_ascii_digit())?;
            let name = match &finger[..i] {
                "thumb" => "Thumb",
                "index" | "findex" => "Index",
                "middle" | "fmiddle" => "Middle",
                "ring" | "fring" => "Ring",
                "pinky" | "little" | "fpinky" => "Pinky",
                _ => return None,
            };
            return Some(format!("Hand{name}{}", finger[i..].parse::<u32>().ok()?));
        }
    };
    Some(limb.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_roles_keep_custom_names_without_guessing_and_unnamed_nodes_can_be_assigned() {
        let mut nodes = Bindings::default();
        nodes.insert(0, "", None);
        assert!(nodes.is_empty());
        nodes.insert(1, "", Some("LeftHand"));
        assert!(!nodes.is_empty());
        assert_eq!(nodes.get(""), None);
        assert_eq!(nodes.get("mixamorig:LeftHand"), Some(1));
        let invalid = JointRole::invalid();
        nodes.insert(2, "hand_r", Some(&invalid.0));
        assert_eq!(nodes.get("hand_r"), Some(2));
        assert_eq!(nodes.get("mixamorig:RightHand"), None);
        nodes.insert(3, "RightHand", None);
        assert_eq!(nodes.get("mixamorig:RightHand"), Some(3));
    }

    #[test]
    fn manual_mapping_wins_in_either_order_and_duplicate_assignments_are_ambiguous() {
        for entries in [[(0, "hand_r", None), (1, "arm.end", Some("RightHand"))],
                        [(1, "arm.end", Some("RightHand")), (0, "hand_r", None)]] {
            let mut nodes = Bindings::default();
            for (i, name, explicit) in entries { nodes.insert(i, name, explicit); }
            assert_eq!(Index::with_roles(entries).unwrap().auto["RightHand"], Some(1));
            assert_eq!(nodes.get("mixamorig:RightHand"), Some(1));
            assert_eq!(nodes.get("hand_r"), Some(0));
            assert_eq!(nodes.get("arm.end"), Some(1));
            nodes.insert(2, "hand.extra", Some("RightHand"));
            assert_eq!(nodes.by_role("RightHand"), Some(None));
            assert_eq!(nodes.get("mixamorig:RightHand"), None);
        }
        assert_eq!(parse_extras(r#"{"feathriseJoint":"LeftFoot","custom":1}"#).unwrap().as_deref(), Some("LeftFoot"));
        assert!(parse_extras(r#"{"feathriseJoint":1}"#).is_err());
        assert!(validate("LeftHnad").is_err());
    }

    #[test]
    fn joint_keys_support_mixed_rig_dialects_without_guessing_accessories() {
        for (name, role) in [
            ("mixamorig:LeftHandRing1", "LeftHandRing1"), ("DEF-upper_arm.L", "LeftArm"),
            ("J_Bip_R_LowerArm", "RightForeArm"), ("Bip001 L Calf", "LeftLeg"),
            ("spine_01", "Spine"), ("index_01_r", "RightHandIndex1"),
            ("Rig:右手", "RightHand"), ("L_HandSocket", "L_HandSocket"),
            ("LeftArmTwist", "LeftArmTwist"), ("Rig:Unknown", "Rig:Unknown"),
        ] {
            assert_eq!(joint_key(name), role, "{name}");
        }
        assert!(joint_map([(0, "Arm.L"), (2, "leftUpperArm")]).is_err());
        assert_eq!(joint_map([(8, "forearm_r")]).unwrap()["RightForeArm"], 8);
    }
}
