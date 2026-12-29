//! 静水、河流和瀑布的统一外观与波幅。CPU 造面和 GPU 材质必须遵循同一套参数。

use bevy::prelude::*;
use feathrise_scene_content::{
    MIN_STABLE_WATER_DEPTH_METERS, SceneWaterLayer, WATER_MACRO_WAVE_COUNT,
    WATER_MICRO_NORMAL_COUNT, WaterMacroWave, WaterMicroNormalLayer, WaterPresetDescriptor,
}; // 作者材质参数、固定波形与稳定水面身份。

pub const PRIMARY_WAVE_AMPLITUDE: f32 = 0.015; // 背景主波只保留一点五厘米轻微流动，避免宽缓反光覆盖互动同心波。
pub const CROSSING_WAVE_AMPLITUDE: f32 = 0.008; // 斜向次波限制在八毫米，只用于打破完全静止感而不产生大片白面。
pub const PLAYER_RIPPLE_MAX_HEIGHT: f32 = 0.12; // 多个波源最终限制在正负十二厘米，杜绝人物周围形成高大水墙。
pub const PLAYER_RIPPLE_TROUGH_DARKENING: f32 = 0.18; // 只把波谷最多压暗百分之十八，使同心层可读且不会再额外增白。

/// 统一水面实体的正式几何类别；编辑器可用同一marker隐藏湖、河、急流与瀑布。
#[derive(Clone, Copy, Debug, PartialEq, Eq)] // 纯身份枚举随实体marker复制，不持有作者资产。
pub enum WaterSurfaceKind {
    Still,     // R8湖泊与池塘继续使用水平规则网格。
    River,     // 三维样条河流可包含普通河段和急流段。
    Waterfall, // 近竖直幕布只参与视觉动画，不参与玩家波源。
} // 结束统一水面几何类别定义。

/// 一张统一水面的稳定身份、材质参数、变换和互动策略。
#[derive(Clone, Debug)] // 后台完成值携带小型描述，主线程无需重新读取作者资产。
pub struct WaterSurfaceDescriptor {
    pub id: String,                  // 场景内稳定水体ID，兼容原layer_id marker字段。
    pub kind: WaterSurfaceKind,      // 湖、河或瀑布的正式几何类别。
    pub base_color_srgba: [f32; 4],  // 当前水体标准PBR基础颜色和透明度。
    pub perceptual_roughness: f32,   // 当前水体标准PBR感知粗糙度。
    pub reflectance: f32,            // 非金属水面的StandardMaterial反射率。
    pub trough_darkening: f32,       // 玩家波谷对原水色的最大压暗比例。
    pub shore_wave_attenuation: f32, // 静水岸带顶点alpha转为波幅时使用的指数。
    pub macro_waves: [WaterMacroWave; WATER_MACRO_WAVE_COUNT], // 固定四组风浪与水流速度完全分离。
    pub micro_normals: [WaterMicroNormalLayer; WATER_MICRO_NORMAL_COUNT], // 固定两层逐像素滚动法线参数。
    pub micro_normal_textures: [Option<Handle<Image>>; WATER_MICRO_NORMAL_COUNT], // 主世界加载完成的可选强句柄。
    pub flow_direction: Vec2, // 湖面统一XZ流向；样条水从逐顶点切线与静止法线读取方向。
    pub flow_speed: f32,      // 湖面基础流速；样条网格主要读取UV1逐点流速。
    pub translation_y: f32,   // R8静水通过实体Y平移表达绝对水位，样条水保持零。
    pub rest_water_level: f32, // 水平水体的局部静止水位；斜河由带状足迹逐点返回。
    pub interaction_enabled: bool, // 瀑布明确为false，保证不会发射或淘汰玩家八槽波。
} // 结束统一水面描述定义。

impl WaterSurfaceDescriptor {
    /// 从现有静水层建立保持旧资产身份和绝对水位语义的统一描述。
    pub fn from_layer(layer: &SceneWaterLayer) -> Self {
        let raw_direction = Vec2::from_array(layer.flow_direction); // 作者XZ数组转换为Shader与组件共用向量。
        let flow_direction = if raw_direction.length_squared() <= f32::EPSILON {
            Vec2::X // 零向量继续使用历史东西向默认值。
        } else {
            raw_direction.normalize() // 非零作者流向在CPU归一化，GPU不接收幅度污染方向。
        };
        Self {
            id: layer.id.clone(),                     // 静水稳定层ID直接成为统一水体ID。
            kind: WaterSurfaceKind::Still,            // 现有R8层保持湖泊/池塘水平水体类别。
            base_color_srgba: layer.base_color_srgba, // 复用当前正式水色与透明度。
            perceptual_roughness: layer.perceptual_roughness, // 复用当前正式水面粗糙度。
            reflectance: 0.5, // 旧文件没有独立反射字段，保留StandardMaterial常用非金属基准。
            trough_darkening: PLAYER_RIPPLE_TROUGH_DARKENING,
            shore_wave_attenuation: 1.0,
            macro_waves: legacy_macro_waves(), // 旧水层继续得到固定成本背景缓波。
            micro_normals: legacy_micro_normals(), // 旧水层没有微法线资源，因此两层强度均为零。
            micro_normal_textures: [None, None],
            flow_direction,                   // 发布归一化静水流向。
            flow_speed: layer.flow_speed,     // 发布受检静水流速。
            translation_y: layer.water_level, // 实体平移继续表达绝对世界Y水位。
            rest_water_level: 0.0,            // 水面子实体局部静止高度保持零。
            interaction_enabled: true,        // 湖泊与池塘继续允许踏水和跳跃波纹。
        }
    }

    /// 从静水层和当前全局预设快照建立完整描述；目录别名在调用前已经规范化。
    pub fn from_layer_with_preset(
        layer: &SceneWaterLayer,
        preset: &WaterPresetDescriptor,
        textures: [Option<Handle<Image>>; WATER_MICRO_NORMAL_COUNT],
    ) -> Self {
        let mut descriptor = Self::from_layer(layer);
        descriptor.base_color_srgba = preset.base_color_srgba;
        descriptor.perceptual_roughness = preset.perceptual_roughness;
        descriptor.reflectance = preset.reflectance;
        descriptor.trough_darkening = preset.trough_darkening;
        descriptor.shore_wave_attenuation = preset.shore_wave_attenuation;
        descriptor.macro_waves = preset.macro_waves;
        descriptor.micro_normals = preset.micro_normals.clone();
        descriptor.micro_normal_textures = textures;
        descriptor
    }

    /// 根据本外观最大风浪和固定玩家波源上限派生不会露底的安全水深。
    pub fn minimum_stable_depth(&self) -> f32 {
        let macro_depth = self
            .macro_waves
            .iter()
            .map(|wave| wave.amplitude_meters)
            .sum::<f32>();
        MIN_STABLE_WATER_DEPTH_METERS.max(macro_depth + PLAYER_RIPPLE_MAX_HEIGHT + 0.02)
    }
}

/// 河流与无独立预设的水面使用的固定缓波；新静水由目录完全覆盖。
#[doc(hidden)]
pub fn legacy_macro_waves() -> [WaterMacroWave; WATER_MACRO_WAVE_COUNT] {
    [
        WaterMacroWave {
            direction: [1.0, 0.33],
            amplitude_meters: PRIMARY_WAVE_AMPLITUDE,
            wavelength_meters: 56.0,
            speed_meters_per_second: 1.0,
            steepness: 0.0,
        },
        WaterMacroWave {
            direction: [0.32, -1.0],
            amplitude_meters: CROSSING_WAVE_AMPLITUDE,
            wavelength_meters: 42.0,
            speed_meters_per_second: 0.7,
            steepness: 0.0,
        },
        WaterMacroWave {
            direction: [-0.8, 1.0],
            amplitude_meters: 0.0,
            wavelength_meters: 18.0,
            speed_meters_per_second: 0.4,
            steepness: 0.0,
        },
        WaterMacroWave {
            direction: [-1.0, -0.2],
            amplitude_meters: 0.0,
            wavelength_meters: 8.0,
            speed_meters_per_second: 0.25,
            steepness: 0.0,
        },
    ]
}

/// 未配置滚动图片时的两层安全中性参数。
#[doc(hidden)]
pub fn legacy_micro_normals() -> [WaterMicroNormalLayer; WATER_MICRO_NORMAL_COUNT] {
    std::array::from_fn(|_| WaterMicroNormalLayer {
        texture_path: None,
        tile_meters: 1.0,
        velocity_meters_per_second: [0.0, 0.0],
        strength: 0.0,
    })
}
