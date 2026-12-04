//! 环境与盒形局部风区使用的风级、速度换算和摆放数据。

use bevy::prelude::Component;
use serde::{Deserialize, Serialize};

use crate::ScenePlacementAssetTarget;

/// 风级延伸到 20 级，0 级表示静风。
pub const MAX_WIND_GRADE: f32 = 20.0;

/// 蒲福风级的代表风速，单位米每秒。游戏延续同一曲线至 20 级。
pub fn wind_grade_speed_mps(grade: f32) -> f32 {
    let grade = if grade.is_finite() { grade.clamp(0.0, MAX_WIND_GRADE) } else { 0.0 };
    0.836 * grade * grade.sqrt()
}

/// 以最高风级的风速为一。背景与局部风按同一速度比例合成向量。
pub fn wind_grade_strength(grade: f32) -> f32 {
    wind_grade_speed_mps(grade) / wind_grade_speed_mps(MAX_WIND_GRADE)
}

pub(crate) fn valid_authored_wind_grade(grade: f32) -> bool {
    (0.0..=MAX_WIND_GRADE).contains(&grade) && (grade * 100.0).round() / 100.0 == grade
}

/// 摆放根的变换将单位立方体变为风区，本地 -Z 为风向。
#[derive(Clone, Copy, Debug, Component, PartialEq, Serialize, Deserialize)]
pub struct LocalWindZone {
    /// 盒内的风级，范围 0 到 20，作者值最多两位小数。
    pub wind_grade: f32,
    /// 从盒壁向内的过渡距离，单位米。
    pub edge_fade: f32,
}

/// 作者只保存有限的风区参数，保持摆放快照可以精确比较。
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "LocalWindZone", into = "LocalWindZone")]
pub struct SceneLocalWindZone(LocalWindZone);

// 作者数据只能通过有限值校验构造，浮点参数的比较满足自反性。
impl Eq for SceneLocalWindZone {}

impl TryFrom<LocalWindZone> for SceneLocalWindZone {
    type Error = String;

    fn try_from(zone: LocalWindZone) -> Result<Self, Self::Error> {
        if !valid_authored_wind_grade(zone.wind_grade) {
            return Err("局部风区风级必须在 0.00 到 20.00 之间并保留最多两位小数".into());
        }
        if !zone.edge_fade.is_finite() || zone.edge_fade < 0.0 {
            return Err("局部风区边缘过渡必须是非负的有限米数".into());
        }
        Ok(Self(zone))
    }
}

impl From<SceneLocalWindZone> for LocalWindZone {
    fn from(zone: SceneLocalWindZone) -> Self {
        zone.0
    }
}

impl ScenePlacementAssetTarget {
    /// 允许同时支持旧 SDK 的编辑器查询局部风区能力。
    pub const SUPPORTS_WIND_ZONES: bool = true;

    /// 用同一个校验构造作者风区和读回主场景的风区。
    pub fn from_wind_zone(wind_grade: f32, edge_fade: f32) -> Result<Self, String> {
        Ok(Self::WindZone { zone: LocalWindZone { wind_grade, edge_fade }.try_into()? })
    }

    /// 返回风级和以米计的边缘过渡距离。
    pub fn wind_zone_parameters(&self) -> Option<(f32, f32)> {
        let Self::WindZone { zone } = self else { return None; };
        Some((zone.0.wind_grade, zone.0.edge_fade))
    }
}
