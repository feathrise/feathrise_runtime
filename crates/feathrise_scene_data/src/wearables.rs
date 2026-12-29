//! 独立服装 GLB 的节点标记。供绑定页、预设校验和实际装配使用。

use bevy::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

pub const KEY: &str = "feathriseGarment";

/// 复用原逆绑定矩阵要求身体和衣物在同一静置模型空间。给多级 f32 矩阵连乘
/// 留出舍入误差，近零值用绝对误差，大坐标按量级缩放，不接受退化变换。
pub fn rest_matches(body: Mat4, garment: Mat4) -> bool {
    [body, garment].into_iter().all(|m| {
        let det = m.determinant();
        m.is_finite() && det.is_finite() && det != 0.
    }) && body.to_cols_array().into_iter().zip(garment.to_cols_array())
        .all(|(a, b)| (a - b).abs() <= 128. * f32::EPSILON * a.abs().max(b.abs()).max(1.))
}

/// 仅挂在要装配的蒙皮节点。空对象即启用，无需隐藏身体或覆盖原材质。
#[derive(Component, Clone, Default, Debug, PartialEq, Reflect, Serialize, Deserialize)]
#[reflect(Component)]
#[type_path = "feathrise_scene_content::wearables"]
#[serde(default, deny_unknown_fields)]
pub struct Garment {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub hide: Vec<String>,
    /// 每个通道按 sRGB 乘原色，材质副本只属于当前实例。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tint: Option<[f32; 4]>,
}

/// 非法标记不能当作未选择。装配前须拒绝整个部件，保留之前的穿戴。
#[derive(Component, Clone, Debug, Reflect)]
#[reflect(Component)]
#[type_path = "feathrise_scene_content::wearables"]
pub struct InvalidGarment(pub String);

impl Garment {
    pub fn validate(&self) -> Result<(), String> {
        let mut names = HashSet::new();
        for name in &self.hide {
            if name.trim().is_empty() || name.chars().any(char::is_control) || !names.insert(name) {
                return Err(format!("隐藏身体节点「{name}」为空、重复或含控制字符"));
            }
        }
        if self.tint.is_some_and(|rgba| rgba.into_iter().any(|v| !(0.0..=1.0).contains(&v))) {
            return Err("服装染色各通道应在 0 到 1 之间".into());
        }
        Ok(())
    }
}

pub fn read(extras: &serde_json::Value) -> Result<Option<Garment>, String> {
    extras.get(KEY).map(|value| {
        let garment = Garment::deserialize(value).map_err(|e| format!("服装标记无效：{e}"))?;
        garment.validate()?;
        Ok(garment)
    }).transpose()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn absent_default_and_broken_markers_are_distinct() {
        assert_eq!(read(&json!({})).unwrap(), None);
        assert_eq!(read(&json!({(KEY):{}})).unwrap(), Some(Garment::default()));
        for bad in [json!(null), json!({"hides":[]}), json!({"hide":["arm","arm"]}),
            json!({"hide":[" "]}), json!({"tint":[0,1,2,1]})] {
            assert!(read(&json!({(KEY):bad})).is_err());
        }
        let marker = Garment { hide: vec!["衣袖".into()], tint: Some([0.5,0.25,0.0,1.0]) };
        assert_eq!(read(&json!({(KEY):marker})).unwrap(), Some(marker));
    }
}
