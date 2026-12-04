// 草根和树木原点共用盒形局部风场。每个快照的索引和叶负载按深度优先存放在连续 GPU 字中。

struct VegetationWindWeather {
    wind: vec4<f32>,
    phase: vec4<f32>,
    background: vec4<f32>, // x 为背景摆幅，y 为该帧的作者累计秒。
}

struct VegetationWindSample {
    direction: vec2<f32>,
    tip: f32,
    speed: f32,
    phase_offset: f32,
    author_seconds: f32,
}

const VEGETATION_WIND_MAX_TIP: f32 = 0.35;

// 草叶 group3 与共享 Mesh 材质 group3 使用同一 ABI，统一由本库声明。
@group(3) @binding(103) var<storage, read> wind_box_first: array<vec4<u32>>;
@group(3) @binding(104) var<storage, read> wind_box_second: array<vec4<u32>>;
@group(3) @binding(105) var<storage, read> vegetation_wind_weather: array<VegetationWindWeather, 2>;

fn wind_box_word(slot: u32, index: u32) -> vec4<u32> {
    if slot == 1u {
        return wind_box_first[index];
    }
    return wind_box_second[index];
}

fn wind_box_distance(slot: u32, index: u32, delta: vec3<f32>) -> f32 {
    let x = bitcast<vec4<f32>>(wind_box_word(slot, index));
    let y = bitcast<vec4<f32>>(wind_box_word(slot, index + 1u));
    let z = bitcast<vec4<f32>>(wind_box_word(slot, index + 2u));
    return min(x.w - abs(dot(delta, x.xyz)), min(y.w - abs(dot(delta, y.xyz)), z.w - abs(dot(delta, z.xyz))));
}

fn sample_wind_boxes(slot: u32, root_world: vec3<f32>) -> vec3<f32> {
    let end = wind_box_word(slot, 0u).x;
    var cursor = 1u;
    var sum = vec2<f32>(0.0);
    var total = 0.0;
    var strongest = 0.0;
    while cursor < end {
        let lower = wind_box_word(slot, cursor);
        let upper = wind_box_word(slot, cursor + 1u);
        if any(root_world < bitcast<vec3<f32>>(lower.xyz)) || any(root_world > bitcast<vec3<f32>>(upper.xyz)) {
            cursor = lower.w; // 包围盒拒绝时跳过完整子树。
            continue;
        }
        cursor += 2u;
        if upper.w == 0u {
            continue;
        }
        let center = bitcast<vec4<f32>>(wind_box_word(slot, cursor));
        let distance = wind_box_distance(slot, cursor + 1u, root_world - center.xyz);
        if distance >= 0.0 {
            var influence = 1.0;
            if center.w > 0.0 {
                influence = smoothstep(0.0, center.w, distance);
            }
            let vector = bitcast<vec4<f32>>(wind_box_word(slot, cursor + 4u)).xy;
            sum += influence * vector;
            total += influence;
            strongest = max(strongest, influence);
        }
        cursor = lower.w;
    }
    if total > 0.0 {
        return vec3<f32>(sum / total, strongest);
    }
    return vec3<f32>(0.0);
}

fn sample_vegetation_wind(
    root_world: vec3<f32>,
    previous: bool,
    fallback: VegetationWindSample,
) -> VegetationWindSample {
    let weather = vegetation_wind_weather[select(0u, 1u, previous)];
    let slot = u32(weather.phase.w);
    if slot == 0u {
        return fallback; // 独立草地和 Mesh 风示例可以继续直接设置旧风参数。
    }
    if weather.wind.w <= 0.0 {
        return VegetationWindSample(weather.wind.xy, 0.0, 0.0, 0.0, weather.background.y);
    }
    var local = vec3<f32>(0.0);
    if slot < 3u {
        local = sample_wind_boxes(slot, root_world);
    } // 退役的场景等待完整替代场时只读天气风。
    if local.z == 0.0 {
        return VegetationWindSample(weather.wind.xy, weather.background.x, weather.phase.x, weather.phase.y, weather.background.y);
    }
    // 按向量混合，反向重叠可以抵消；最大边缘权重决定背景风仍占多少。
    let vector = mix(weather.wind.xy * weather.wind.z, local.xy, local.z);
    let strength = min(length(vector), 1.0);
    if strength <= 0.000001 {
        return VegetationWindSample(weather.wind.xy, 0.0, 0.0, 0.0, weather.background.y);
    }
    let direction = vector / strength;
    // 晴天保持原 0.15 对应的基线。局部风的时钟在天气无风时仍可独立推进。
    let tip = min(weather.wind.w * (2.0 * strength / (strength + 0.15)), VEGETATION_WIND_MAX_TIP);
    let speed = mix(weather.phase.x, 1.10, local.z);
    let phase_offset = mix(weather.phase.y, weather.phase.z, local.z);
    return VegetationWindSample(direction, tip, speed, phase_offset, weather.background.y);
}
