//! 场景动画的材质关键帧和连续采样，供场景作者与 SDK 共用。

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use crate::{ScenePlacementAssetTarget, ScenePlacementRecord};

pub const SCENE_MOTION_MATERIAL_TRACKS_EXTRA: &str = "feathrise_material_tracks";
pub type SceneMotionMaterialTracks = BTreeMap<String, SceneMotionMaterialTrack>;

impl ScenePlacementRecord {
    /// 材质轨道只作用于独立摆放自己登记的图元。完整场景、建筑等子树不能按名字猜测目标。
    pub fn supports_scene_motion_material(&self) -> bool {
        self.terrain_patch.is_none() && self.building_preset_id.is_none() && self.courtyard.is_none()
            && (self.asset_target.is_builtin_mesh() || self.asset_target.is_direct_mesh())
    }
}

impl ScenePlacementAssetTarget {
    pub(super) fn is_direct_mesh(&self) -> bool {
        matches!(self, Self::Primitive { .. } | Self::Mesh { .. })
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
pub struct SceneMotionKey {
    pub time: f32,
    pub value: [f32; 3],
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
pub struct SceneMotionMaterialTrack {
    /// 与属性栏相同的 sRGB 色值，存储时归一化到 0–1。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub color: Vec<SceneMotionKey>,
    /// 粗糙度存首分量，便于与其他通道共用关键帧选择、拖动和剪贴板。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub roughness: Vec<SceneMotionKey>,
}

impl SceneMotionMaterialTrack {
    /// 独立模型使用节点索引。旧场景只允许接管按摆放 ID 寻址的片段。
    pub fn is_model_target(id: &str) -> bool {
        id.strip_prefix("node:").is_some_and(|index| index.parse::<usize>().is_ok())
    }

    /// 文件内普通网格和配方网格都归当前节点。外链只接受指定图元，不展开整份场景。
    pub fn supports_node(has_mesh: bool, skinned: bool, placement: Option<&str>) -> bool {
        #[derive(Deserialize)]
        struct LinkedPlacement {
            asset_target: ScenePlacementAssetTarget,
        }
        !skinned && (has_mesh || placement.is_some_and(|raw|
            serde_json::from_str::<LinkedPlacement>(raw).is_ok_and(|link| link.asset_target.is_direct_mesh())))
    }

    pub fn is_empty(&self) -> bool { self.color.is_empty() && self.roughness.is_empty() }

    pub fn validate(&self) -> Result<(), String> {
        for keys in [&self.color, &self.roughness] {
            if keys.iter().any(|key| !key.time.is_finite() || key.time < 0.0
                || key.value.iter().any(|value| !(0.0..=1.0).contains(value)))
                || keys.windows(2).any(|pair| pair[0].time >= pair[1].time)
            {
                return Err("场景动画材质关键帧的时间或取值无效".into());
            }
        }
        Ok(())
    }

    pub fn end_seconds(&self) -> f32 {
        self.color.last().into_iter().chain(self.roughness.last())
            .map(|key| key.time).fold(0.0, f32::max)
    }

    pub fn sample(&self, seconds: f64) -> SceneMotionMaterialSample {
        SceneMotionMaterialSample {
            color: sample(&self.color, seconds as f32),
            roughness: sample(&self.roughness, seconds as f32).map(|value| value[0]),
        }
    }
}

fn sample(keys: &[SceneMotionKey], time: f32) -> Option<[f32; 3]> {
    let first = keys.first()?;
    let upper = keys.partition_point(|key| key.time <= time);
    if upper == 0 { return Some(first.value); }
    let left = keys[upper - 1];
    let Some(right) = keys.get(upper) else { return Some(left.value); };
    let t = (time - left.time) / (right.time - left.time);
    Some(std::array::from_fn(|i| left.value[i] + (right.value[i] - left.value[i]) * t))
}

/// 未键控的通道保留基础值。作者与 SDK 按同一时刻应用各自有键的分量。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SceneMotionMaterialSample {
    pub color: Option<[f32; 3]>,
    pub roughness: Option<f32>,
}

impl SceneMotionMaterialSample {
    pub fn is_empty(&self) -> bool { self.color.is_none() && self.roughness.is_none() }

    pub fn base(target: &ScenePlacementAssetTarget) -> Self {
        let (color, roughness) = match target {
            ScenePlacementAssetTarget::Cuboid { color_srgb, roughness_milli, .. }
            | ScenePlacementAssetTarget::EditableCuboid { color_srgb, roughness_milli, .. }
            | ScenePlacementAssetTarget::EditableMesh { color_srgb, roughness_milli, .. } => (color_srgb, roughness_milli),
            _ => return Self::default(),
        };
        Self {
            color: Some(color.map(|value| f32::from(value) / 255.0)),
            roughness: Some(f32::from(*roughness) / 1_000.0),
        }
    }
}
