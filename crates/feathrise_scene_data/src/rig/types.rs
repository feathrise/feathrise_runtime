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

/// 弹簧共用的身体碰撞体。端点是当前 GLB 的节点编号，半径按模型空间计，不修改玩法碰撞。
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BodyCollider {
    pub start: usize,
    /// 无末端时是球，两个端点重合时胶囊同样退化为球。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end: Option<usize>,
    pub radius: f32,
}

impl BodyCollider {
    pub(super) fn endpoints(self) -> impl Iterator<Item = usize> {
        std::iter::once(self.start).chain(self.end)
    }

    pub(super) fn validate(self, node_count: usize) -> Result<(), String> {
        if self.endpoints().any(|i| i >= node_count) {
            return Err("身体碰撞体的端点已失效".into());
        }
        if !self.radius.is_finite() || self.radius <= 0. {
            return Err("身体碰撞体半径必须为正有限数".into());
        }
        Ok(())
    }
}

#[derive(Clone, Default, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RigDefinition {
    pub constraints: Vec<RigConstraint>,
    pub controllers: Vec<usize>,
    // 旧配方缺少此字段时按原弹簧求解，空列表不改变旧 JSON 的字段集合。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub colliders: Vec<BodyCollider>,
}

impl RigDefinition {
    pub fn decode(json: &Value) -> Result<Self, String> {
        let Some(value) = json["extras"].get("feathriseRig") else { return Ok(Self::default()) };
        serde_json::from_value(value.clone()).map_err(|e| format!("控制骨骼或约束记录无法解析：{e}"))
    }

    pub fn references(&self, contains: impl Fn(usize) -> bool) -> bool {
        self.constraints.iter().any(|c| contains(c.node) || contains(c.target)
            || matches!(c.kind, RigKind::TwoBoneIk { pole: Some(i) } if contains(i)))
            || self.colliders.iter().copied().flat_map(BodyCollider::endpoints).any(contains)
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
