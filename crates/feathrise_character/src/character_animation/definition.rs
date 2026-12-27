//! 控制器文档及加载期校验。状态、边和参数的永久身份独立于作者可编辑的显示名。

use std::collections::{HashMap, HashSet};

use super::blend_graph::{self, BlendGraph};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControllerDefinition {
    pub schema_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview_model: Option<String>,
    /// 骨骼名称或从动画根开始的斜杠路径。缺省尝试识别常用人形脊柱。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upper_body_root: Option<String>,
    pub parameters: Vec<Parameter>,
    pub layers: Vec<Layer>,
    /// 混合规则按列表顺序取优先级，所有成员正在播放时匹配。沿用 groups 字段以兼容旧资产和调用方。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<StateGroup>,
    /// 独立于优先级列表保存共享图。无图的旧控制器不增加 JSON 字段。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blend_graphs: Vec<BlendGraph>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StateGroup {
    pub id: String,
    pub name: String,
    pub layer: LayerKind,
    pub members: Vec<GroupMember>,
    /// 有轴时由浮点输入决定相邻成员的贡献。旧规则仍用成员的固定权重和混合方式。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blend_space: Option<BlendSpace>,
}

/// 旧一维文档仍只写 parameter 和 thresholds。方向与同步可独立启用。
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlendSpace {
    /// 复用控制器的浮点参数 ID，未上报时取该参数默认值。
    pub parameter: String,
    /// 与 members 一一对应，允许按作者顺序保存；准备动画图时才按阈值排邻居。
    pub thresholds: Vec<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direction: Option<DirectionAxis>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync: Option<FootSync>,
}

/// 保留一维空间的公开路径，构造时可用 ..Default::default() 省略两项扩展。
pub type BlendSpace1D = BlendSpace;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DirectionAxis {
    pub parameter: String,
    /// 以角色前方为 0°，向右为正。与速度阈值和成员同序，允许负角和跨圈输入。
    pub degrees: Vec<f32>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FootSync {
    /// 同一角色内跨规则共用步态相位。空标记用于待机等不参与同步的成员。
    pub group: String,
    pub markers: Vec<Option<FootMarkers>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FootMarkers {
    /// 片段一轮中左、右脚着地的归一化时刻，右脚可以在下一轮才出现。
    pub left: f32,
    pub right: f32,
}

impl DirectionAxis {
    pub(super) fn angle(&self, member: usize) -> f64 {
        Self::normalize(self.degrees[member])
    }

    pub(super) fn normalize(degrees: f32) -> f64 {
        // 极小负角取余可能舍入为 360，必须和正零落在同一个位置。
        f64::from(degrees).rem_euclid(360.) % 360.
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GroupMember {
    pub layer: LayerKind,
    pub state: String,
    pub mask: GroupMask,
    pub weight: f32,
    pub blend: GroupBlend,
    pub looping: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GroupBlend { Blend, Add }

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum GroupMask {
    FullBody,
    UpperBody,
    LowerBody,
    /// 骨名或完整路径；可包含子树或反选。运行前解析为 Bevy 的排除遮罩。
    Custom { bones: Vec<String>, descendants: bool, invert: bool },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Layer {
    pub kind: LayerKind,
    pub initial: String,
    pub states: Vec<State>,
    /// 列表顺序就是优先级，运行时按起始状态建立索引。
    pub transitions: Vec<Transition>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LayerKind {
    /// 通用状态机的主体轨，可以与动作轨组合。
    Base,
    Movement,
    Action,
}

impl LayerKind {
    pub(super) fn is_primary(self) -> bool {
        matches!(self, Self::Base | Self::Movement)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct State {
    pub id: String,
    pub name: String,
    /// 空片段可作为动作层的停止状态，模板也可先创建空槽。
    pub clip: Option<ClipRef>,
    pub looping: bool,
    pub position: [f32; 2],
    pub mask: Mask,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClipRef {
    pub path: String,
    /// 使用 GLB 的唯一动画名称，避免重新导出改变片段索引后误播其他动作。
    pub name: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Mask {
    FullBody,
    UpperBody,
    LowerBody,
    /// 对整套骨骼按比例保留基础姿势；切换规则仍决定进入和退出动作的过渡时长。
    FullBodyBlend { action_percent: u8 },
    UpperBodyBlend { action_percent: u8 },
    LowerBodyBlend { action_percent: u8 },
}

impl Mask {
    /// 三种范围都可以设置权重；100% 沿用旧文件的简单枚举格式。
    pub fn weight(self) -> u8 {
        match self {
            Self::FullBodyBlend { action_percent } | Self::UpperBodyBlend { action_percent }
            | Self::LowerBodyBlend { action_percent } => action_percent,
            _ => 100,
        }
    }
    pub fn with_weight(self, action_percent: u8) -> Self {
        match (self, action_percent) {
            (Self::FullBody | Self::FullBodyBlend { .. }, 100) => Self::FullBody,
            (Self::UpperBody | Self::UpperBodyBlend { .. }, 100) => Self::UpperBody,
            (Self::LowerBody | Self::LowerBodyBlend { .. }, 100) => Self::LowerBody,
            (Self::FullBody | Self::FullBodyBlend { .. }, action_percent) => Self::FullBodyBlend { action_percent },
            (Self::UpperBody | Self::UpperBodyBlend { .. }, action_percent) => Self::UpperBodyBlend { action_percent },
            (Self::LowerBody | Self::LowerBodyBlend { .. }, action_percent) => Self::LowerBodyBlend { action_percent },
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Parameter {
    pub id: String,
    pub name: String,
    pub default: Value,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum Value {
    Bool(bool),
    Float(f32),
    Trigger,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Transition {
    pub id: String,
    pub from: String,
    /// 指定目标可以匹配任意一项。自动切换使用首项，顺序随存档保留。
    #[serde(rename = "to", serialize_with = "serialize_targets", deserialize_with = "deserialize_targets")]
    pub targets: Vec<String>,
    pub conditions: Vec<Condition>,
    pub blend_seconds: f32,
    pub exit_on_finish: bool,
}

// 旧文件的空字符串和单目标字符串保持原样，只有多目标才需要数组。
fn serialize_targets<S: serde::Serializer>(targets: &[String], serializer: S) -> Result<S::Ok, S::Error> {
    match targets {
        [] => serializer.serialize_str(""),
        [target] => serializer.serialize_str(target),
        _ => targets.serialize(serializer),
    }
}

fn deserialize_targets<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Vec<String>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum StoredTargets { Single(String), Multiple(Vec<String>) }
    Ok(match StoredTargets::deserialize(deserializer)? {
        StoredTargets::Single(target) if target.is_empty() => Vec::new(),
        StoredTargets::Single(target) => vec![target],
        StoredTargets::Multiple(targets) => targets,
    })
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum Condition {
    Parameter {
        parameter: String,
        test: ConditionTest,
    },
    /// 比较玩法报告的状态活动值。未报告时条件尚未满足。
    State {
        layer: LayerKind,
        state: String,
        #[serde(default = "default_state_active")]
        active: bool,
    },
}

fn default_state_active() -> bool {
    true
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum ConditionTest {
    Bool(bool),
    Greater(f32),
    Less(f32),
    Triggered,
}

impl BlendSpace {
    fn validate(&self, rule: &StateGroup, parameters: &HashMap<&str, Value>) -> Result<(), String> {
        let name = &rule.name;
        let count = rule.members.len();
        for id in std::iter::once(&self.parameter).chain(self.direction.iter().map(|axis| &axis.parameter)) {
            if !matches!(parameters.get(id.as_str()), Some(Value::Float(_))) {
                return Err(format!("混合空间 {name} 需要浮点参数 {id}"));
            }
        }
        if count < 2 || self.thresholds.len() != count || self.thresholds.iter().any(|x| !x.is_finite()) {
            return Err(format!("混合空间 {name} 至少需要两个成员，每个成员须有一个有限阈值"));
        }
        if rule.members.iter().any(|member| member.blend != GroupBlend::Blend) {
            return Err(format!("混合空间 {name} 只允许权重混合，不能使用加法成员"));
        }
        if let Some(axis) = &self.direction {
            if axis.parameter == self.parameter {
                return Err(format!("二维混合空间 {name} 的速度和方向须使用不同参数"));
            }
            if axis.degrees.len() != count || axis.degrees.iter().any(|x| !x.is_finite())
                || self.thresholds.iter().any(|x| *x < 0.) {
                return Err(format!("二维混合空间 {name} 每个成员须有非负速度和有限方向角"));
            }
        }
        // 正负零是同一点。静止没有朝向，移动时允许同速不同向，±180° 等价。
        let mut points = HashSet::with_capacity(count);
        for (i, &speed) in self.thresholds.iter().enumerate() {
            let angle = self.direction.as_ref().filter(|_| speed != 0.).map_or(0., |axis| axis.angle(i));
            if !points.insert(((speed + 0.).to_bits(), (angle + 0.).to_bits())) {
                return Err(if self.direction.is_some() {
                    format!("二维混合空间 {name} 的速度方向采样点重复，零速只能有一个样本")
                } else { format!("一维混合空间 {name} 的阈值不能重复") });
            }
        }
        if let Some(sync) = &self.sync {
            if sync.group.trim().is_empty() || sync.markers.len() != count || sync.markers.iter().all(Option::is_none) {
                return Err(format!("混合空间 {name} 需要同步组名、与成员一一对应的标记和至少一对落脚点"));
            }
            for (member, markers) in rule.members.iter().zip(&sync.markers) {
                let Some(feet) = markers else { continue; };
                if !member.looping || !(0.0..1.0).contains(&feet.left) || !(0.0..1.0).contains(&feet.right)
                    || feet.left == feet.right {
                    return Err(format!("同步成员 {} 必须循环，左右落脚点须在 [0,1) 内且不能相同", member.state));
                }
            }
        }
        Ok(())
    }
}

impl ControllerDefinition {
    /// 新文档从真正的空状态机开始；首个状态和入口都由作者显式创建。
    pub fn empty() -> Self {
        Self { schema_version: 1, preview_model: None, upper_body_root: None, parameters: Vec::new(), layers: Vec::new(), groups: Vec::new(), blend_graphs: Vec::new() }
    }

    pub fn state(&self, kind: LayerKind, id: &str) -> Option<&State> {
        self.layers.iter().find(|layer| layer.kind == kind)?.states.iter().find(|state| state.id == id)
    }

    pub fn group(&self, kind: LayerKind, id: &str) -> Option<&StateGroup> {
        self.groups.iter().find(|group| group.layer == kind && group.id == id)
    }

    pub fn targets(&self, kind: LayerKind) -> impl Iterator<Item = (&str, &str)> {
        self.layers.iter().filter(move |layer| layer.kind == kind).flat_map(|layer| &layer.states)
            .map(|state| (state.id.as_str(), state.name.as_str()))
            .chain(self.groups.iter().filter(move |group| group.layer == kind)
                .map(|group| (group.id.as_str(), group.name.as_str())))
    }

    pub fn target_name(&self, kind: LayerKind, id: &str) -> Option<&str> {
        self.targets(kind).find_map(|(target, name)| (target == id).then_some(name))
    }

    pub fn target_has_clip(&self, kind: LayerKind, id: &str) -> bool {
        self.state(kind, id).is_some_and(|state| state.clip.is_some())
            || self.group(kind, id).is_some_and(|group| group.members.iter()
                .any(|member| (group.blend_space.is_some() || member.weight != 0.)
                    && self.state(member.layer, &member.state).is_some_and(|state| state.clip.is_some())))
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version != 1 {
            return Err(format!("不支持控制器版本 {}", self.schema_version));
        }
        if let Some(path) = &self.preview_model {
            validate_glb_path(path)?;
        }
        if self
            .upper_body_root
            .as_ref()
            .is_some_and(|root| root.trim().is_empty())
        {
            return Err("上半身的根骨骼名称为空".into());
        }
        let mut parameters = HashMap::new();
        for parameter in &self.parameters {
            if !valid_identity(&parameter.id, &parameter.name)
                || parameters
                    .insert(parameter.id.as_str(), parameter.default)
                    .is_some()
            {
                return Err(format!("参数身份或名称无效：{}", parameter.id));
            }
            if matches!(parameter.default, Value::Float(value) if !value.is_finite()) {
                return Err(format!("参数 {} 的默认值必须是有限数字", parameter.name));
            }
        }
        let mut states_by_layer = HashMap::new();
        for layer in &self.layers {
            if states_by_layer.insert(layer.kind, layer.validate_states()?).is_some() {
                return Err("每种动画层只能有一份".into());
            }
        }
        // `set_next` 只有一个主体目标。动作轨独立求值，通用基础轨和旧移动轨共用主体入口。
        if states_by_layer.contains_key(&LayerKind::Base) && states_by_layer.contains_key(&LayerKind::Movement) {
            return Err("通用基础轨和旧版移动轨不能同时作为主体轨".into());
        }
        let mut targets = states_by_layer.clone();
        for group in &self.groups {
            let ids = targets.get_mut(&group.layer).ok_or("状态组的播放轨不存在")?;
            if !valid_identity(&group.id, &group.name) || !ids.insert(group.id.as_str()) || group.members.is_empty() {
                return Err(format!("状态组身份、名称或成员无效：{}", group.id));
            }
            if let Some(space) = &group.blend_space {
                space.validate(group, &parameters)?;
            }
            let mut members = HashSet::new();
            for member in &group.members {
                if !states_by_layer.get(&member.layer).is_some_and(|ids| ids.contains(member.state.as_str()))
                    || !members.insert((member.layer, member.state.as_str())) {
                    return Err(format!("状态组 {} 的成员不存在或重复：{}", group.name, member.state));
                }
                if !member.weight.is_finite() || (member.blend == GroupBlend::Blend && member.weight < 0.) {
                    return Err(format!("状态组 {} 的混合权重无效", group.name));
                }
                if let GroupMask::Custom { bones, .. } = &member.mask
                    && (bones.is_empty() || bones.iter().any(|bone| bone.trim().is_empty())) {
                    return Err(format!("状态组 {} 需要指定自定义骨骼", group.name));
                }
            }
        }
        blend_graph::validate(self, &states_by_layer)?;
        for layer in &self.layers {
            if !layer.initial.is_empty() && !targets[&layer.kind].contains(layer.initial.as_str()) {
                return Err(format!("动画层缺少默认目标 {}", layer.initial));
            }
            layer.validate_transitions(&parameters, &states_by_layer, &targets[&layer.kind])?;
        }
        Ok(())
    }

    /// 通用模板以实际速度和着地作为输入。往返阈值不同，避免边界抖动。
    pub fn humanoid_template() -> Self {
        use ConditionTest::{Bool, Greater, Less, Triggered};
        let signal = |id: &str, test| Condition::Parameter {
            parameter: id.into(),
            test,
        };
        let state = |id: &str, name: &str, looping, position, mask| State {
            id: id.into(),
            name: name.into(),
            clip: None,
            looping,
            position,
            mask,
        };
        let edge = |from: &str, to: &str, conditions, exit_on_finish| Transition {
            id: format!("{from}-{to}"),
            from: from.into(),
            targets: vec![to.into()],
            conditions,
            blend_seconds: 0.15,
            exit_on_finish,
        };
        let airborne = || vec![signal("grounded", Bool(false))];
        let grounded = || signal("grounded", Bool(true));
        Self {
            schema_version: 1,
            preview_model: None,
            upper_body_root: None,
            groups: Vec::new(),
            blend_graphs: Vec::new(),
            parameters: vec![
                Parameter {
                    id: "speed".into(),
                    name: "速度".into(),
                    default: Value::Float(0.0),
                },
                Parameter {
                    id: "grounded".into(),
                    name: "着地".into(),
                    default: Value::Bool(true),
                },
                Parameter {
                    id: "attack".into(),
                    name: "攻击".into(),
                    default: Value::Trigger,
                },
            ],
            layers: vec![
                Layer {
                    kind: LayerKind::Movement,
                    initial: "idle".into(),
                    states: vec![
                        state("idle", "待机", true, [36.0, 48.0], Mask::FullBody),
                        state("walk", "行走", true, [236.0, 48.0], Mask::FullBody),
                        state("run", "跑步", true, [436.0, 48.0], Mask::FullBody),
                        state("jump", "腾空", false, [236.0, 186.0], Mask::FullBody),
                    ],
                    transitions: vec![
                        edge("idle", "jump", airborne(), false),
                        edge("walk", "jump", airborne(), false),
                        edge("run", "jump", airborne(), false),
                        edge(
                            "jump",
                            "run",
                            vec![grounded(), signal("speed", Greater(3.5))],
                            false,
                        ),
                        edge(
                            "jump",
                            "walk",
                            vec![grounded(), signal("speed", Greater(0.15))],
                            false,
                        ),
                        edge("jump", "idle", vec![grounded()], false),
                        edge("idle", "walk", vec![signal("speed", Greater(0.15))], false),
                        edge("walk", "idle", vec![signal("speed", Less(0.08))], false),
                        edge("walk", "run", vec![signal("speed", Greater(3.5))], false),
                        edge("run", "idle", vec![signal("speed", Less(0.08))], false),
                        edge("run", "walk", vec![signal("speed", Less(3.0))], false),
                    ],
                },
                Layer {
                    kind: LayerKind::Action,
                    initial: "none".into(),
                    states: vec![
                        state("none", "无动作", true, [36.0, 48.0], Mask::FullBody),
                        state("attack", "攻击", false, [236.0, 48.0], Mask::UpperBody),
                    ],
                    transitions: vec![
                        edge("none", "attack", vec![signal("attack", Triggered)], false),
                        edge("attack", "none", Vec::new(), true),
                    ],
                },
            ],
        }
    }
}

impl Layer {
    fn validate_states(&self) -> Result<HashSet<&str>, String> {
        let mut states = HashSet::new();
        for state in &self.states {
            if !valid_identity(&state.id, &state.name)
                || !state.position.into_iter().all(f32::is_finite)
                || !states.insert(state.id.as_str())
            {
                return Err(format!("状态身份、名称或位置无效：{}", state.id));
            }
            if state.mask.weight() > 100 {
                return Err(format!("状态 {} 的动作权重必须在 0% 到 100% 之间", state.name));
            }
            if let Some(clip) = &state.clip {
                validate_glb_path(&clip.path)?;
                if clip.name.trim().is_empty() {
                    return Err(format!("状态 {} 缺少唯一的 GLB 动画名称", state.name));
                }
            }
        }
        Ok(states)
    }

    fn validate_transitions(
        &self,
        parameters: &HashMap<&str, Value>,
        states_by_layer: &HashMap<LayerKind, HashSet<&str>>,
        states: &HashSet<&str>,
    ) -> Result<(), String> {
        let mut edges = HashSet::new();
        for edge in &self.transitions {
            let mut targets = HashSet::new();
            if edge.id.trim().is_empty()
                || !edges.insert(edge.id.as_str())
                || !states.contains(edge.from.as_str())
                || edge.targets.iter().any(|target| {
                    *target == edge.from || !states.contains(target.as_str()) || !targets.insert(target)
                })
                || !edge.blend_seconds.is_finite()
                || edge.blend_seconds < 0.0
            {
                return Err(format!("过渡身份、端点或混合时长无效：{}", edge.id));
            }
            for condition in &edge.conditions {
                match condition {
                    Condition::Parameter { parameter, test } => {
                        let valid = match (parameters.get(parameter.as_str()), *test) {
                            (Some(Value::Bool(_)), ConditionTest::Bool(_))
                            | (Some(Value::Trigger), ConditionTest::Triggered) => true,
                            (Some(Value::Float(_)), ConditionTest::Greater(x) | ConditionTest::Less(x)) => {
                                x.is_finite()
                            }
                            _ => false,
                        };
                        if !valid {
                            return Err(format!("过渡 {} 的参数 {} 不存在或类型不匹配", edge.id, parameter));
                        }
                    }
                    Condition::State { layer, state, .. } => {
                        if !states_by_layer.get(layer).is_some_and(|states| states.contains(state.as_str())) {
                            return Err(format!("过渡 {} 引用的 {:?} 层状态 {} 不存在", edge.id, layer, state));
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn empty_document_has_no_implicit_character_template() {
        let definition = ControllerDefinition::empty();
        definition.validate().unwrap();
        let json = serde_json::to_value(&definition).unwrap();
        assert_eq!(json, json!({"schema_version":1,"parameters":[],"layers":[]}));
        let reopened: ControllerDefinition = serde_json::from_value(json).unwrap();
        reopened.validate().unwrap();
        assert_eq!(reopened, definition);
    }

    #[test]
    fn action_masks_preserve_old_json_and_validate_authored_composition() {
        for (mask, stored) in [
            (Mask::FullBody, json!("full_body")),
            (Mask::UpperBody, json!("upper_body")),
            (Mask::LowerBody, json!("lower_body")),
            (Mask::FullBodyBlend { action_percent: 25 }, json!({"full_body_blend": {"action_percent": 25}})),
            (Mask::UpperBodyBlend { action_percent: 25 }, json!({"upper_body_blend": {"action_percent": 25}})),
            (Mask::LowerBodyBlend { action_percent: 25 }, json!({"lower_body_blend": {"action_percent": 25}})),
        ] {
            assert_eq!(serde_json::from_value::<Mask>(stored.clone()).unwrap(), mask);
            assert_eq!(serde_json::to_value(mask).unwrap(), stored);
        }

        let mut definition = ControllerDefinition::humanoid_template();
        let movement = definition.layers[0].clone();
        definition.layers[0].kind = LayerKind::Base;
        definition.layers[1].states[1].mask = Mask::FullBodyBlend { action_percent: 25 };
        assert!(definition.validate().is_ok());
        definition.layers[1].states[1].mask = Mask::FullBodyBlend { action_percent: 101 };
        assert!(definition.validate().unwrap_err().contains("动作权重"));
        definition.layers[1].states[1].mask = Mask::LowerBody;
        definition.layers[0].states[0].mask = Mask::LowerBody;
        assert!(definition.validate().is_ok());
        definition.layers[0].states[0].mask = Mask::FullBody;
        definition.layers.push(movement);
        assert!(definition.validate().unwrap_err().contains("不能同时"));
    }

    #[test]
    fn condition_json_preserves_parameters_and_validates_state_references() {
        let legacy = json!({"parameter": "grounded", "test": {"kind": "bool", "value": true}});
        let parameter: Condition = serde_json::from_value(legacy.clone()).unwrap();
        assert_eq!(serde_json::to_value(parameter).unwrap(), legacy);

        let state: Condition = serde_json::from_value(json!({"layer": "action", "state": "attack"})).unwrap();
        assert_eq!(serde_json::to_value(&state).unwrap(), json!({"layer": "action", "state": "attack", "active": true}));
        let mut definition = ControllerDefinition::humanoid_template();
        definition.layers[0].transitions[0].conditions.push(state);
        assert!(definition.validate().is_ok());
        definition.layers[1].states.retain(|state| state.id != "attack");
        assert!(definition.validate().unwrap_err().contains("层状态 attack 不存在"));
    }
}

fn valid_identity(id: &str, name: &str) -> bool {
    !id.trim().is_empty() && !name.trim().is_empty()
}

fn validate_glb_path(path: &str) -> Result<(), String> {
    let glb = path
        .rsplit_once('.')
        .is_some_and(|(_, extension)| extension.eq_ignore_ascii_case("glb"));
    if !glb
        || path.contains(['\\', ':', '#'])
        || path
            .split('/')
            .any(|part| part.is_empty() || matches!(part, "." | ".."))
    {
        return Err(format!("控制器需要工程资产根下的相对 GLB 路径：{path}"));
    }
    Ok(())
}
