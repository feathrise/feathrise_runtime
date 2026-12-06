// 对选中模型的投影遮罩做外向扩张。矩形范围框、网格背边和三角对角线都不会成为物体轮廓。
@if(SELECTION_MASK) import bevy_render::view::View;
@if(SELECTION_HEIGHT) import feathrise_scene::scenes::dynamic_scene::clipmap::shaders::height as height;
@if(SELECTION_MASK) @group(0) @binding(0) var<uniform> view: View;
@if(SELECTION_MASK) @group(0) @binding(1) var<uniform> world_from_model: mat4x4<f32>;
@if(SELECTION_MASK) struct MaskOutput {
    @builtin(position) position: vec4<f32>,
    @if(SELECTION_HEIGHT) @location(0) world: vec3<f32>,
}
@if(SELECTION_MASK) @vertex
fn mask_vertex(
    @location(0) position: vec3<f32>,
    @if(SELECTION_HEIGHT) @location(1) lod: vec2<f32>,
) -> MaskOutput {
    var out: MaskOutput;
    let flat = world_from_model * vec4<f32>(position, 1.0);
    @if(SELECTION_HEIGHT) let xz = height::surface_xz(flat.xyz, world_from_model[3].xyz, lod);
    @if(SELECTION_HEIGHT) let world = height::surface_position(xz, lod);
    @if(!SELECTION_HEIGHT) let world = flat;
    @if(SELECTION_HEIGHT) out.world = world.xyz;
    out.position = view.clip_from_world * world;
    return out;
}
@if(SELECTION_MASK) @fragment
fn mask_fragment(input: MaskOutput) -> @location(0) f32 {
    @if(SELECTION_HEIGHT) if !height::inside_surface(height::source_position(input.world).xz) { discard; }
    return 1.0;
}

@if(!SELECTION_MASK) @group(0) @binding(0) var coverage: texture_2d<f32>;
@if(!SELECTION_MASK) @group(0) @binding(1) var<uniform> outline_color: vec4<f32>;
@if(!SELECTION_MASK)
fn sample_coverage(p: vec2<i32>, edge: vec2<i32>) -> f32 {
    return textureLoad(coverage, clamp(p, vec2<i32>(0), edge), 0).r;
}
@if(!SELECTION_MASK)
fn neighbor_coverage(p: vec2<i32>, edge: vec2<i32>, offset: vec2<i32>) -> f32 {
    let rotated = vec2<i32>(-offset.y, offset.x);
    return max(max(sample_coverage(p + offset, edge), sample_coverage(p - offset, edge)),
               max(sample_coverage(p + rotated, edge), sample_coverage(p - rotated, edge)));
}
@if(!SELECTION_MASK) @fragment
fn outline_fragment(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let p = vec2<i32>(position.xy);
    let edge = vec2<i32>(textureDimensions(coverage)) - 1;
    if sample_coverage(p, edge) > 0.5 { discard; }
    // 两像素实线加一像素过渡。对称采样让斜边连续，缩放视角时描边宽度保持稳定。
    let core = max(max(neighbor_coverage(p, edge, vec2<i32>(1, 0)),
                       neighbor_coverage(p, edge, vec2<i32>(1, 1))),
                   neighbor_coverage(p, edge, vec2<i32>(2, 0)));
    let transition = max(neighbor_coverage(p, edge, vec2<i32>(2, 1)),
                         neighbor_coverage(p, edge, vec2<i32>(1, 2)));
    let outer = max(neighbor_coverage(p, edge, vec2<i32>(2, 2)),
                    neighbor_coverage(p, edge, vec2<i32>(3, 0)));
    let alpha = max(max(core, transition * 0.92), outer * 0.78);
    if alpha == 0.0 { discard; }
    return vec4<f32>(outline_color.rgb, alpha);
}
