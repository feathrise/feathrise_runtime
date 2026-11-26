//! 控制器文档及加载期校验。状态、边和参数的永久身份独立于作者可编辑的显示名。

use std::collections::{HashMap, HashSet};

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
    Movement,
    Action,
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
#[serde(rename_all = "snake_case")]
pub enum Mask {
    FullBody,
    UpperBody,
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
    pub to: String,
    pub conditions: Vec<Condition>,
    pub blend_seconds: f32,
    pub exit_on_finish: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Condition {
    pub parameter: String,
    pub test: ConditionTest,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum ConditionTest {
    Bool(bool),
    Greater(f32),
    Less(f32),
    Triggered,
}

impl ControllerDefinition {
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
        let mut kinds = HashSet::new();
        for layer in &self.layers {
            if !kinds.insert(layer.kind) {
                return Err("每种动画层只能有一份".into());
            }
            layer.validate(&parameters)?;
        }
        if !kinds.contains(&LayerKind::Movement) {
            return Err("控制器缺少移动层".into());
        }
        Ok(())
    }

    /// 通用模板以实际速度和着地作为输入。往返阈值不同，避免边界抖动。
    pub fn humanoid_template() -> Self {
        use ConditionTest::{Bool, Greater, Less, Triggered};
        let signal = |id: &str, test| Condition {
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
            to: to.into(),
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
    fn validate(&self, parameters: &HashMap<&str, Value>) -> Result<(), String> {
        let mut states = HashSet::new();
        for state in &self.states {
            if !valid_identity(&state.id, &state.name)
                || !state.position.into_iter().all(f32::is_finite)
                || !states.insert(state.id.as_str())
            {
                return Err(format!("状态身份、名称或位置无效：{}", state.id));
            }
            if self.kind == LayerKind::Movement && state.mask != Mask::FullBody {
                return Err(format!("移动状态 {} 必须使用全身播放", state.name));
            }
            if let Some(clip) = &state.clip {
                validate_glb_path(&clip.path)?;
                if clip.name.trim().is_empty() {
                    return Err(format!("状态 {} 缺少唯一的 GLB 动画名称", state.name));
                }
            }
        }
        if !states.contains(self.initial.as_str()) {
            return Err(format!("动画层缺少默认状态 {}", self.initial));
        }
        let mut edges = HashSet::new();
        for edge in &self.transitions {
            if edge.id.trim().is_empty()
                || !edges.insert(edge.id.as_str())
                || !states.contains(edge.from.as_str())
                || !states.contains(edge.to.as_str())
                || edge.from == edge.to
                || !edge.blend_seconds.is_finite()
                || edge.blend_seconds < 0.0
            {
                return Err(format!("过渡身份、端点或混合时长无效：{}", edge.id));
            }
            for condition in &edge.conditions {
                let valid = match (parameters.get(condition.parameter.as_str()), condition.test) {
                    (Some(Value::Bool(_)), ConditionTest::Bool(_))
                    | (Some(Value::Trigger), ConditionTest::Triggered) => true,
                    (Some(Value::Float(_)), ConditionTest::Greater(x) | ConditionTest::Less(x)) => {
                        x.is_finite()
                    }
                    _ => false,
                };
                if !valid {
                    return Err(format!(
                        "过渡 {} 的参数 {} 不存在或类型不匹配",
                        edge.id, condition.parameter
                    ));
                }
            }
        }
        Ok(())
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
