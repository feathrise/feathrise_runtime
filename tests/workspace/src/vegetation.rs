//! 三维作者格必须与正式前向、阴影、运动矢量、风和公告板顶点入口共同编译。
use bevy::{
    asset::{AssetId, uuid::Uuid},
    prelude::Shader,
    shader::{ShaderCache, ShaderCacheSource, ShaderDefVal},
};

#[test]
fn volume_mesh_vertex_variants_use_valid_production_wgsl() {
    // 仅替代外部 Bevy 接口。预通道由顶点入口自己声明 globals 的绑定。
    const VIEW_BINDINGS: &str = r#"
import bevy_render::globals::Globals;
struct View { lod_view_world_position: vec3<f32> }
@group(0) @binding(0) var<uniform> view: View;
@if(!VEGETATION_BATCH_PREPASS) @group(0) @binding(1) var<uniform> globals: Globals;
"#;
    let mut cache = ShaderCache::new((), |_, source, _| match source {
        ShaderCacheSource::Wgsl(source) => Ok(source),
        _ => unreachable!("生产 WESL 应生成 WGSL"),
    });
    // 沿用 Bevy 的 WESL 模块解析、条件编译和常量绑定，缺失的真实导入必须让测试失败。
    let mut register = |index, path: &str, source: &'static str| {
        let id = AssetId::Uuid {
            uuid: Uuid::from_u128(index),
        };
        cache.set_shader(id, Shader::from_wesl(source, format!("embedded://{path}.wesl")));
        id
    };
    register(
        1,
        "bevy_render/globals",
        "struct Globals { time: f32, delta_time: f32, padding: vec2<f32> }",
    );
    register(2, "bevy_pbr/render/mesh_view_bindings", VIEW_BINDINGS);
    register(
        3,
        "bevy_pbr/render/view_transformations",
        "fn position_world_to_clip(p: vec3<f32>) -> vec4<f32> { return vec4<f32>(p, 1.0); }",
    );
    register(
        4,
        "bevy_pbr/render/mesh_functions",
        "fn get_world_from_local(index: u32) -> mat4x4<f32> { return mat4x4<f32>(); }",
    );
    register(
        5,
        "feathrise_vegetation/wind/field",
        include_str!("../../../crates/feathrise_vegetation/src/wind/field.wesl"),
    );
    register(
        6,
        "feathrise_environment/mesh_wind/shaders/wind",
        include_str!("../../../crates/feathrise_environment/src/mesh_wind/shaders/wind.wesl"),
    );
    register(
        7,
        "feathrise_vegetation/mesh_backend/billboard/shaders/billboard",
        include_str!(
            "../../../crates/feathrise_vegetation/src/mesh_backend/billboard/shaders/billboard.wesl"
        ),
    );
    let mesh = register(
        8,
        "feathrise_vegetation/mesh_backend/batch/shaders/mesh_batch",
        include_str!("../../../crates/feathrise_vegetation/src/mesh_backend/batch/shaders/mesh_batch.wesl"),
    );

    let extensions: &[&[&str]] = &[
        &[],
        &["VEGETATION_BATCH_WIND"],
        &["VEGETATION_BATCH_WIND", "TREE_WIND_DETAILED"],
        &["VEGETATION_BATCH_BILLBOARD"],
    ];
    for prepass in [false, true] {
        for extension in extensions {
            let mut defs = vec![
                ShaderDefVal::UInt("MATERIAL_BIND_GROUP".into(), 3),
                "VEGETATION_MESH_BATCH".into(),
                "VERTEX_UVS_A".into(),
                "VERTEX_UVS_B".into(),
                "VERTEX_NORMALS".into(),
                "VERTEX_TANGENTS".into(),
                "VERTEX_COLORS".into(),
                "VERTEX_OUTPUT_INSTANCE_INDEX".into(),
                "VISIBILITY_RANGE_DITHER".into(),
            ];
            if prepass {
                defs.extend(
                    [
                        "VEGETATION_BATCH_PREPASS",
                        "NORMAL_PREPASS_OR_DEFERRED_PREPASS",
                        "MOTION_VECTOR_PREPASS",
                    ]
                    .map(ShaderDefVal::from),
                );
            }
            defs.extend(extension.iter().copied().map(ShaderDefVal::from));
            let label = format!("三维 Mesh prepass={prepass} {extension:?}");
            let source = cache
                .get(0, mesh, &defs)
                .unwrap_or_else(|error| panic!("{label} WESL 失败 {error:?}"));
            assert!(source.contains("@vertex"), "{label} 缺少顶点入口");
            super::terrain_support::validate(&source, &label);
        }
    }
}
