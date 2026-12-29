//! 场景局部灯光共用线性 RGB 和米，点光、聚光的光强使用坎德拉，矩形面光的光通量使用流明。

use crate::ScenePlacementAssetTarget;
use serde::{Deserialize, Serialize};

pub type LocalLightParameters = ([f32; 3], f32, Option<f32>, Option<[f32; 2]>);
pub type RectLightParameters = ([f32; 3], f32, f32, f32, f32);

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "LightDefinition", into = "LightDefinition")]
pub struct SceneLocalLight(LightDefinition);

// 只有下方的校验构造可以产生此类型，NaN 和无穷均不会进入需要 Eq 的摆放目标。
impl Eq for SceneLocalLight {}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Spot {
    #[serde(default)]
    inner_cone_angle: f32,
    #[serde(default = "default_cone")]
    outer_cone_angle: f32,
}

const fn white() -> [f32; 3] { [1.0; 3] }
const fn one() -> f32 { 1.0 }
const fn default_cone() -> f32 { std::f32::consts::FRAC_PI_4 }

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
struct PunctualLightDefinition {
    #[serde(default = "white")]
    color: [f32; 3],
    #[serde(default = "one")]
    intensity: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    range: Option<f32>,
}

/// GLB 节点 extras 和摆放 JSON 使用同一矩形参数，避免两份光度值或换算规则。
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct RectLightDefinition {
    color: [f32; 3],
    intensity: f32,
    range: f32,
    width: f32,
    height: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum LightDefinition {
    Point(PunctualLightDefinition),
    Spot {
        #[serde(flatten)]
        punctual: PunctualLightDefinition,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        spot: Option<Spot>,
    },
    Rect(RectLightDefinition),
}

fn positive_finite_meters(value: f32) -> bool {
    value.is_finite() && value > 0.0
}

fn validate_optics(color: [f32; 3], lumens: f32, range: Option<f32>) -> Result<(), String> {
    if !color.iter().all(|v| (0.0..=1.0).contains(v))
        || !(lumens >= 0.0 && lumens.is_finite())
        || range.is_some_and(|value| !positive_finite_meters(value))
    {
        return Err("灯光颜色必须在 0～1 内，光强须非负且有限，照射范围须为正的有限米数".into());
    }
    Ok(())
}

fn validate_rect_luminance(lumens: f32, width: f32, height: f32) -> Result<(), String> {
    if !positive_finite_meters(width) || !positive_finite_meters(height) {
        return Err("矩形面光源的宽度和高度须为正的有限米数".into());
    }
    // Bevy 按有效面积乘 π 换算亮度。拦截实际浮点异常，无需另定作者尺寸上限。
    let divisor = width * height * std::f32::consts::PI;
    if !positive_finite_meters(divisor) || !(lumens / divisor).is_finite() {
        return Err("矩形面光源的面积与光通量无法换算为有限亮度".into());
    }
    Ok(())
}

impl TryFrom<LightDefinition> for SceneLocalLight {
    type Error = String;
    fn try_from(mut light: LightDefinition) -> Result<Self, String> {
        match &mut light {
            LightDefinition::Point(punctual) | LightDefinition::Spot { punctual, .. } => {
                // 保证 Bevy 的流明换算仍为有限值，保存继续采用 glTF 坎德拉。
                let lumens = punctual.intensity * (4.0 * std::f32::consts::PI);
                validate_optics(punctual.color, lumens, punctual.range)?;
            }
            LightDefinition::Rect(rect) => {
                validate_optics(rect.color, rect.intensity, Some(rect.range))?;
                validate_rect_luminance(rect.intensity, rect.width, rect.height)?;
            }
        }
        if let LightDefinition::Spot { spot, .. } = &mut light {
            let cone = spot.get_or_insert(Spot { inner_cone_angle: 0.0, outer_cone_angle: default_cone() });
            if !(cone.inner_cone_angle >= 0.0 && cone.inner_cone_angle < cone.outer_cone_angle
                && cone.outer_cone_angle <= std::f32::consts::FRAC_PI_2) {
                return Err("聚光灯须满足 0° ≤ 内锥半角 < 外锥半角 ≤ 90°".into());
            }
        }
        Ok(Self(light))
    }
}

impl From<SceneLocalLight> for LightDefinition {
    fn from(value: SceneLocalLight) -> Self { value.0 }
}

impl SceneLocalLight {
    /// GLB 节点和作者记录共用矩形灯的有效范围校验。
    pub fn from_rect_definition(rect: RectLightDefinition) -> Result<Self, String> {
        LightDefinition::Rect(rect).try_into()
    }

    /// 返回原始作者参数，写入 GLB 时不将矩形灯转换为点光源。
    pub fn rect_definition(self) -> Option<RectLightDefinition> {
        match self.0 {
            LightDefinition::Rect(rect) => Some(rect),
            _ => None,
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self.0 {
            LightDefinition::Point(_) => "点光源",
            LightDefinition::Spot { .. } => "聚光灯",
            LightDefinition::Rect(_) => "矩形面光源",
        }
    }
}

impl ScenePlacementAssetTarget {
    /// 已发行旧 SDK 可通过作者侧兼容入口隐藏此项；同一标准参数也适用于外部 GLB 工具。
    pub const SUPPORTS_LOCAL_LIGHTS: bool = true;
    /// 矩形面光源使用主场景 GLB 私有节点属性，由支持该格式的 SDK 读取。
    pub const SUPPORTS_RECT_LIGHTS: bool = true;

    pub fn from_local_light(color: [f32; 3], intensity: f32, range: Option<f32>, cone: Option<[f32; 2]>) -> Result<Self, String> {
        let punctual = PunctualLightDefinition { color, intensity, range };
        let light = match cone {
            Some([inner_cone_angle, outer_cone_angle]) => LightDefinition::Spot {
                punctual,
                spot: Some(Spot { inner_cone_angle, outer_cone_angle }),
            },
            None => LightDefinition::Point(punctual),
        };
        Ok(Self::Light { light: light.try_into()? })
    }

    pub fn local_light_parameters(&self) -> Option<LocalLightParameters> {
        let Self::Light { light } = self else { return None; };
        let (punctual, cone) = match light.0 {
            LightDefinition::Point(punctual) => (punctual, None),
            LightDefinition::Spot { punctual, spot } => (punctual, spot.map(|s| [s.inner_cone_angle, s.outer_cone_angle])),
            LightDefinition::Rect(_) => return None,
        };
        Some((punctual.color, punctual.intensity, punctual.range, cone))
    }

    pub fn from_rect_light(color: [f32; 3], lumens: f32, range: f32, width: f32, height: f32) -> Result<Self, String> {
        let rect = RectLightDefinition { color, intensity: lumens, range, width, height };
        Ok(Self::Light { light: SceneLocalLight::from_rect_definition(rect)? })
    }

    /// 线性 RGB、流明、射程、宽度和高度，长度均以米计。
    pub fn rect_light_parameters(&self) -> Option<RectLightParameters> {
        let Self::Light { light } = self else { return None; };
        let rect = light.rect_definition()?;
        Some((rect.color, rect.intensity, rect.range, rect.width, rect.height))
    }

    pub(crate) fn validate_light_scale(&self, [scale_x, scale_y]: [f32; 2]) -> Result<(), String> {
        if let Some((_, lumens, _, width, height)) = self.rect_light_parameters() {
            validate_rect_luminance(lumens, width * scale_x, height * scale_y)?;
        }
        Ok(())
    }
}
