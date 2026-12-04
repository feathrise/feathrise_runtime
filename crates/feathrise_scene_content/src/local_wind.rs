//! 盒形局部风区的摆放数据和场景采样组件。

use bevy::prelude::Component;
use serde::{Deserialize, Serialize};

use crate::ScenePlacementAssetTarget;

/// 摆放根的变换将单位立方体变为风区，本地 -Z 为风向。
#[derive(Clone, Copy, Debug, Component, PartialEq, Serialize, Deserialize)]
pub struct LocalWindZone {
    /// 盒内的局部归一化风力，范围 0 到 1。
    pub strength: f32,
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
        if !(0.0..=1.0).contains(&zone.strength) {
            return Err("局部风区强度必须在 0 到 1 之间".into());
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
    pub fn from_wind_zone(strength: f32, edge_fade: f32) -> Result<Self, String> {
        Ok(Self::WindZone { zone: LocalWindZone { strength, edge_fade }.try_into()? })
    }

    /// 返回归一化强度和以米计的边缘过渡距离。
    pub fn wind_zone_parameters(&self) -> Option<(f32, f32)> {
        let Self::WindZone { zone } = self else { return None; };
        Some((zone.0.strength, zone.0.edge_fade))
    }
}
