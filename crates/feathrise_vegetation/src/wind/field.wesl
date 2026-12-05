// 草根和树木原点共用盒形局部风场。每个快照的索引和叶负载按深度优先存放在连续 GPU 字中。

struct VegetationWindWeather {
    wind: vec4<f32>,
    slot: vec4<u32>,
}

struct VegetationWindSample {
    direction: vec2<f32>,
    strength: f32,
    seconds_offset: f32,
}

// 轻风也有可见响应，12 至 20 级仍连续增强。满风达到各预设的摆幅上限。
fn wind_response(strength: f32) -> f32 {
    let root = sqrt(clamp(strength, 0.0, 1.0));
    return root / (0.45 + 0.55 * root);
}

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
) -> VegetationWindSample {
    let weather = vegetation_wind_weather[select(0u, 1u, previous)];
    let slot = weather.slot.x;
    if slot == 0u {
        return VegetationWindSample(vec2<f32>(1.0, 0.0), 0.0, 0.0);
    }
    if slot < 3u {
        let local = sample_wind_boxes(slot, root_world);
        if local.z > 0.0 {
            // 按向量混合，反向重叠可以抵消；最大边缘权重决定背景风仍占多少。
            let vector = mix(weather.wind.xy * weather.wind.z, local.xy, local.z);
            let speed = length(vector);
            if speed <= 0.000001 {
                return VegetationWindSample(weather.wind.xy, 0.0, weather.wind.w);
            }
            return VegetationWindSample(vector / speed, min(speed, 1.0), weather.wind.w);
        }
    }
    // 盒外仍直接使用已解析的背景风，草、Mesh 和风声共享同一风速比例。
    return VegetationWindSample(weather.wind.xy, weather.wind.z, weather.wind.w);
}
