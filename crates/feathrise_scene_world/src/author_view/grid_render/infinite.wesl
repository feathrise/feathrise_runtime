// 当前视图射线与工作平面解析求交，并用同一相机的场景深度裁定遮挡。
import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;
import bevy_render::view::{View, view_z_to_depth_ndc};

@group(0) @binding(0) var<uniform> view: View;
struct Grid {
    origin_stride: vec4<f32>,
    plane: vec4<f32>,
    axis_u: vec4<f32>,
    axis_v: vec4<f32>,
}
@group(0) @binding(1) var<uniform> grid: Grid;

struct GridFragment {
    @location(0) color: vec4<f32>,
    @builtin(frag_depth) depth: f32,
}

fn lines(coordinate: vec2<f32>, footprint: vec2<f32>, spacing: f32) -> f32 {
    let cell = coordinate / spacing;
    let distance = abs(fract(cell + 0.5) - 0.5) * spacing;
    let coverage = clamp(vec2<f32>(1.0) - distance / footprint, vec2<f32>(0.0), vec2<f32>(1.0));
    return max(coverage.x, coverage.y);
}
fn axis_color(direction: vec3<f32>) -> vec3<f32> {
    // 空工作区对照 Blender：水平 XZ 对应其 XY，竖直 Y 对应其 Z。
    @if(WORK_BACKGROUND) {
        return direction.x * vec3<f32>(0.527,0.026,0.051)
             + direction.y * vec3<f32>(0.064,0.186,0.476)
             + direction.z * vec3<f32>(0.133,0.361,0.014);
    }
    // sRGB(0.60,0.21,0.20)、(0.24,0.52,0.28)、(0.25,0.39,0.67)转线性；轴色按延伸方向。
    return direction.x * vec3<f32>(0.318547,0.036306,0.033105)
         + direction.y * vec3<f32>(0.046665,0.233022,0.063724)
         + direction.z * vec3<f32>(0.050876,0.125967,0.406448);
}
fn over(base: vec4<f32>, color: vec3<f32>, alpha: f32) -> vec4<f32> {
    return vec4<f32>(color * alpha + base.rgb * (1.0-alpha), alpha + base.a * (1.0-alpha));
}
@fragment
fn fragment(in: FullscreenVertexOutput) -> GridFragment {
    let uv = (in.position.xy - view.main_pass_viewport.xy) / view.main_pass_viewport.zw;
    let ndc = uv * vec2<f32>(2.0,-2.0) + vec2<f32>(-1.0,1.0);
    // z=0在透视无限反向投影下会落到无穷远，使用1与0.5兼容透视和正交。
    let near_h = view.view_from_clip * vec4<f32>(ndc,1.0,1.0);
    let mid_h = view.view_from_clip * vec4<f32>(ndc,0.5,1.0);
    let near_view = near_h.xyz / near_h.w;
    let mid_view = mid_h.xyz / mid_h.w;
    let view_ray = mid_view - near_view;
    // 先在观察空间相减，避免大坐标抵消不足一米的射线；方向以w=0转世界，不叠加相机平移。
    let near = (view.world_from_view * vec4<f32>(near_view,1.0)).xyz;
    let ray = (view.world_from_view * vec4<f32>(view_ray,0.0)).xyz;
    let denominator = dot(ray,grid.plane.xyz);
    let safe_denominator = select(-1.0,1.0,denominator>=0.0) * max(abs(denominator),0.000001);
    let t = (grid.plane.w - dot(near,grid.plane.xyz)) / safe_denominator;
    let hit = near + ray*t;
    let offset = hit-grid.origin_stride.xyz;
    let coordinate = vec2<f32>(dot(offset,grid.axis_u.xyz),dot(offset,grid.axis_v.xyz)) / grid.origin_stride.w;
    let footprint = max(fwidth(coordinate),vec2<f32>(0.000001));
    // 固定三层十倍层级连续交接；远处保持可读密度，不随可见距离增加线段或CPU工作。
    let lod = max(log2(max(max(footprint.x,footprint.y)*12.0,1.0))/log2(10.0),0.0);
    let spacing = pow(10.0,floor(lod));
    let blend = fract(lod);
    let minor = lines(coordinate,footprint,spacing) * (1.0-blend);
    let major = lines(coordinate,footprint,spacing*10.0);
    let distant = lines(coordinate,footprint,spacing*100.0);
    var color = vec4<f32>(0.0);
    @if(WORK_BACKGROUND) {
        // 线性灰稍亮于空工作区底色，同时让穿过较亮实体面的参考线保持柔和。
        color = over(color,vec3<f32>(0.079),minor * 0.52);
        color = over(color,vec3<f32>(mix(0.100,0.079,blend)),major * 0.58);
        color = over(color,vec3<f32>(0.100),distant * 0.60);
    }
    @if(!WORK_BACKGROUND) {
        color = over(color,vec3<f32>(0.036306),minor);
        color = over(color,vec3<f32>(mix(0.046665,0.036306,blend)),major);
        color = over(color,vec3<f32>(0.046665),distant);
    }
    let axis = clamp(vec2<f32>(1.0)-abs(coordinate)/footprint,vec2<f32>(0.0),vec2<f32>(1.0));
    color = over(color,axis_color(grid.axis_v.xyz),axis.x);
    color = over(color,axis_color(grid.axis_u.xyz),axis.y);
    // 先统一计算导数再裁无交点/近平行射线，避免非一致控制流的导数和地平线闪烁。
    let angle = abs(denominator) / max(length(ray),0.000001);
    let fade = smoothstep(0.0002,0.003,angle);
    // 同一交点在观察空间还原深度，避免世界大坐标来回转换损失精度。
    let depth = view_z_to_depth_ndc(near_view.z + view_ray.z*t, view.clip_from_view);
    // 光栅化会把地形顶点取整到子像素，斜视时同平面的插值深度与解析深度会逐三角形交错。
    // 在反向 Z 比较时补偿两个 1/256 像素的深度变化和浮点舍入，保留真实交点与前景遮挡。
    let bias = fwidth(depth) * (2.0 / 256.0) + depth * 0.0000005;
    let valid = t>=0.0 && depth>=0.0 && depth<=1.0
        && all(uv>=vec2<f32>(0.0)) && all(uv<=vec2<f32>(1.0));
    if !valid { discard; }
    return GridFragment(color * fade, min(1.0, depth + bias));
}
