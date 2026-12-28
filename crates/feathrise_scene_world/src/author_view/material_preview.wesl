// 派生自 Bevy 0.20 的标准 PBR 片元入口：保留标准材质采样、灯光、透明和 Deferred 输出。
// 平直只替换受光法线；三角叠加复用相同绑定和裁切，不更改源材质或网格。
import bevy_pbr::{
    render::{pbr_types, pbr_functions::alpha_discard, pbr_fragment::pbr_input_from_standard_material},
    decal::clustered::apply_decals,
};
@if(PREPASS_PIPELINE)
import bevy_pbr::{prepass::io::{VertexOutput, FragmentOutput}, deferred::functions::deferred_output};
@else
import bevy_pbr::render::{forward_io::{VertexOutput, FragmentOutput},
    pbr_functions::{apply_pbr_lighting, main_pass_post_lighting_processing}};
import bevy_pbr::render::pbr_types::STANDARD_MATERIAL_FLAGS_UNLIT_BIT;
@if(VISIBILITY_RANGE_DITHER)
import bevy_pbr::render::pbr_functions::visibility_range_dither;
@if(MESHLET_MESH_MATERIAL_PASS)
import bevy_pbr::meshlet::visibility_buffer_resolve::resolve_vertex_output;
@if(MATERIAL_OIT_ENABLED)
import bevy_core_pipeline::oit::draw::oit_draw;
@if(FORWARD_DECAL)
import bevy_pbr::decal::forward::get_forward_decal_info;

@fragment
fn fragment(
@if(MESHLET_MESH_MATERIAL_PASS)
    @builtin(position) frag_coord: vec4<f32>,
@if(!MESHLET_MESH_MATERIAL_PASS)
    vertex_output: VertexOutput,
@if(!MESHLET_MESH_MATERIAL_PASS)
    @builtin(front_facing) is_front: bool,
) -> FragmentOutput {
@if(MESHLET_MESH_MATERIAL_PASS)
    let vertex_output = resolve_vertex_output(frag_coord);
@if(MESHLET_MESH_MATERIAL_PASS)
    let is_front = true;
    var in = vertex_output;
@if(EDITOR_PREVIEW_FLAT)
    let face_cross = cross(dpdx(in.world_position.xyz), dpdy(in.world_position.xyz));
@if(VISIBILITY_RANGE_DITHER)
    visibility_range_dither(in.position, in.visibility_range_dither);
@if(FORWARD_DECAL)
    let forward_decal_info = get_forward_decal_info(in);
@if(FORWARD_DECAL)
    in.world_position = forward_decal_info.world_position;
@if(FORWARD_DECAL)
    in.uv = forward_decal_info.uv;
    var pbr_input = pbr_input_from_standard_material(in, is_front);
    pbr_input.material.base_color = alpha_discard(pbr_input.material.flags,
        pbr_input.material.alpha_cutoff, pbr_input.material.base_color);
    apply_decals(&pbr_input);
@if(EDITOR_PREVIEW_FLAT) {
    if dot(face_cross, face_cross) > 0.000000000001 {
        var face = normalize(face_cross);
        if dot(face, pbr_input.world_normal) < 0.0 { face = -face; }
        pbr_input.world_normal = face;
        pbr_input.N = face;
    }
}
@if(EDITOR_PREVIEW_TRIANGLES) {
    // 与场景 terrain_grid_color 的 #E6B85C 共用色值；这里是对应的线性色。
    pbr_input.material.base_color = vec4<f32>(0.791297940, 0.479320183, 0.107023103, pbr_input.material.base_color.a);
    pbr_input.material.flags = pbr_input.material.flags | STANDARD_MATERIAL_FLAGS_UNLIT_BIT;
}
@if(PREPASS_PIPELINE)
    var out = deferred_output(in, pbr_input);
@if(PREPASS_PIPELINE && NORMAL_PREPASS && EDITOR_PREVIEW_PREPASS_LINES)
    out.normal.a = 0.5;
@if(!PREPASS_PIPELINE)
    var out: FragmentOutput;
@if(!PREPASS_PIPELINE)
    if (pbr_input.material.flags & STANDARD_MATERIAL_FLAGS_UNLIT_BIT) == 0u {
        out.color = apply_pbr_lighting(pbr_input);
    } else {
        out.color = pbr_input.material.base_color;
    }
@if(!PREPASS_PIPELINE)
    out.color = main_pass_post_lighting_processing(pbr_input, out.color);
@if(MATERIAL_OIT_ENABLED) {
    let alpha_mode = pbr_input.material.flags & pbr_types::STANDARD_MATERIAL_FLAGS_ALPHA_MODE_RESERVED_BITS;
    if alpha_mode == pbr_types::STANDARD_MATERIAL_FLAGS_ALPHA_MODE_BLEND {
        oit_draw(in.position, vec4(out.color.rgb * out.color.a, out.color.a));
        discard;
    }
    if alpha_mode == pbr_types::STANDARD_MATERIAL_FLAGS_ALPHA_MODE_PREMULTIPLIED
        || alpha_mode == pbr_types::STANDARD_MATERIAL_FLAGS_ALPHA_MODE_ADD {
        oit_draw(in.position, out.color);
        discard;
    }
}
@if(FORWARD_DECAL)
    out.color.a = min(forward_decal_info.alpha, out.color.a);
    return out;
}
