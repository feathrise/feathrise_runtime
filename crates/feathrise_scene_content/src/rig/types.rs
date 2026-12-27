//! 文件配方保留原字段。计划只保存关节和依赖，实际权重与空间目标由每个实例逐帧提供。
use bevy::prelude::Vec3;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
pub enum RigKind {
    TwoBoneIk { pole: Option<usize> },
    Parent,
    Copy { translation: bool, rotation: bool, scale: bool },
    Aim { axis: Vec3 },
    /// 从末端往上解算 length 条骨段，写入 length 个祖先的旋转。
    ChainIk { length: usize },
    /// 从所选关节开始，向上共 length 个关节分担目标的局部扭转。
    Twist { length: usize, axis: Vec3 },
    Spring { stiffness: f32, damping: f32 },
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RigConstraint {
    pub node: usize,
    pub target: usize,
    pub weight: f32,
    pub enabled: bool,
    pub kind: RigKind,
}

#[derive(Clone, Default, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RigDefinition {
    pub constraints: Vec<RigConstraint>,
    pub controllers: Vec<usize>,
}

impl RigDefinition {
    pub fn decode(json: &Value) -> Result<Self, String> {
        let Some(value) = json["extras"].get("feathriseRig") else { return Ok(Self::default()) };
        serde_json::from_value(value.clone()).map_err(|e| format!("控制骨骼或约束记录无法解析：{e}"))
    }

    pub fn references(&self, contains: impl Fn(usize) -> bool) -> bool {
        self.constraints.iter().any(|c| contains(c.node) || contains(c.target)
            || matches!(c.kind, RigKind::TwoBoneIk { pole: Some(i) } if contains(i)))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rule {
    pub node: usize,
    /// None 代表由宿主提供模型空间目标，不占用假关节或伪造节点下标。
    pub target: Option<usize>,
    pub kind: RigKind,
    pub enabled: bool,
}

impl Rule {
    pub fn point(node: usize, kind: RigKind) -> Self {
        Self { node, target: None, kind, enabled: true }
    }

    /// 保存、预览与运行均保留启用的零权重行。仅查询实际烘焙通道或轨迹时才跳过它们。
    pub fn from_row(c: RigConstraint, live: bool) -> Result<Self, String> {
        if !(0.0..=1.0).contains(&c.weight) { return Err("约束权重须在 0 到 1 之间".into()); }
        Ok(Self { node: c.node, target: Some(c.target), kind: c.kind,
            enabled: c.enabled && (live || c.weight > 0.) })
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Drive {
    /// 外部目标和极向均为模型空间的点。外部行缺少目标时，平滑回到本帧 FK。
    pub target: Option<Vec3>,
    pub pole: Option<Vec3>,
    pub weight: f32,
    pub blend_seconds: f32,
}

impl From<RigConstraint> for Drive {
    fn from(c: RigConstraint) -> Self {
        Self { weight: if c.enabled { c.weight } else { 0. }, ..Self::default() }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Clock {
    Reset,
    Paused,
    Advance(f32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// 作者预览、轨迹和烘焙沿用文档原来的拓扑顺序。
    Complete,
    Primary,
    Secondary,
}
