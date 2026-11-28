// 标准材质预通道保留 alpha 裁切、运动向量及正交深度；仅替换平直法线或标记叠加线。
import bevy_pbr::{
    render::{pbr_prepass_functions, pbr_bindings, pbr_types, pbr_functions, mesh_bindings::mesh},
    prepass::io as prepass_io,
};
@if(BINDLESS)
import bevy_pbr::render::pbr_bindings::material_indices;

@if(PREPASS_FRAGMENT)
@fragment
fn fragment(in: prepass_io::VertexOutput, @builtin(front_facing) is_front: bool) -> prepass_io::FragmentOutput {
@if(BINDLESS)
    let slot = mesh[in.instance_index].material_and_lightmap_bind_group_slot & 0xffffu;
@if(BINDLESS)
    let flags = pbr_bindings::material_array[material_indices[slot].material].flags;
@if(!BINDLESS)
    let flags = pbr_bindings::material.flags;
@if(NORMAL_PREPASS && EDITOR_PREVIEW_FLAT)
    let face_cross = cross(dpdx(in.world_position.xyz), dpdy(in.world_position.xyz));
@if(VISIBILITY_RANGE_DITHER)
    pbr_functions::visibility_range_dither(in.position, in.visibility_range_dither);
    pbr_prepass_functions::prepass_sample_color_and_alpha_discard(in);
    var out: prepass_io::FragmentOutput;
@if(UNCLIPPED_DEPTH_ORTHO_EMULATION)
    out.frag_depth = in.unclipped_depth;
@if(NORMAL_PREPASS) {
    let double_sided = (flags & pbr_types::STANDARD_MATERIAL_FLAGS_DOUBLE_SIDED_BIT) != 0u;
    let logically_front = pbr_functions::winding_corrected_front_facing(mesh[in.instance_index].flags, is_front);
    var normal = pbr_functions::prepare_world_normal(in.world_normal, double_sided, logically_front);
@if(EDITOR_PREVIEW_FLAT) {
    if dot(face_cross, face_cross) > 0.000000000001 {
        var face = normalize(face_cross);
        if dot(face, normal) < 0.0 { face = -face; }
        normal = face;
    }
}
    out.normal = vec4<f32>(normal * 0.5 + vec3<f32>(0.5), 1.0);
@if(EDITOR_PREVIEW_PREPASS_LINES)
    out.normal.a = 0.5;
}
@if(MOTION_VECTOR_PREPASS)
    out.motion_vector = pbr_prepass_functions::calculate_motion_vector(in.world_position, in.previous_world_position);
    return out;
}
@else
@fragment
fn fragment(in: prepass_io::VertexOutput) {
    pbr_prepass_functions::prepass_sample_color_and_alpha_discard(in);
}
