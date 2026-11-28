// 作者视图实体着色从正式深度/法线得到几何，保留Clipmap位移、裁切和所有原始材质资产。
import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;
import bevy_render::view::View;

@group(0) @binding(0) var normals: texture_2d<f32>;
@group(0) @binding(1) var depth: texture_depth_2d;
struct Settings { options:vec4<f32>, wire:vec4<f32> }
@group(0) @binding(2) var<uniform> settings:Settings;
@group(0) @binding(3) var<uniform> view: View;
@fragment
fn fragment(in:FullscreenVertexOutput)->@location(0) vec4<f32> {
    let size=vec2<i32>(textureDimensions(normals));
    let p=clamp(vec2<i32>(in.position.xy),vec2<i32>(0),size-1);
    let d=textureLoad(depth,p,0);
    let normal_sample=textureLoad(normals,p,0);
    // 只处理作者线框的主色与背景，后续Gizmo仍保留橙色选中、悬停和变换手柄。
    // 不依赖原材质亮度或天空颜色，因此白色地形线不会盖过物体结构。
    if settings.options.x<0.5 {
        let gray=select(0.047,0.055,settings.wire.z>0.5);
        if d<=0.0000001 {return vec4<f32>(vec3<f32>(gray),1.0);}
        return vec4<f32>(0.0025,0.0025,0.0025,1.0);
    }
    if d<=0.0000001 {
        if settings.options.w<0.5 {return vec4<f32>(0.047,0.047,0.047,1.0);}
        discard;
    }
    // 三角线叠加借用法线预通道 alpha 标记；实体全屏替色时保留几何线，不遮盖面。
    if settings.options.x<1.5 && (u32(settings.wire.w) & 2u)!=0u && normal_sample.a>0.25 && normal_sample.a<0.75 {
        return vec4<f32>(0.791297940,0.479320183,0.107023103,1.0); // 与场景三角网格 #E6B85C 的线性色一致。
    }
    // 保色像素直接跳过，无需读取或交换同一相机的主颜色附件。
    if settings.options.x>1.5 || dot(normal_sample.xyz,normal_sample.xyz)<0.00001 {discard;}
    let n=normalize(normal_sample.xyz*2.0-1.0);
    var gray=0.18+0.55*max(dot(n,normalize(vec3<f32>(-0.35,0.8,0.6))),0.0);
    if settings.options.w<0.5 {
        // 工作背景使用随视角的左上方灯光，环绕模型时依然看得出受光面和背光面。
        let view_normal=(view.view_from_world * vec4<f32>(n,0.0)).xyz;
        let light=normalize(vec3<f32>(-0.78,0.46,0.43));
        gray=0.055+0.44*max(dot(view_normal,light),0.0);
    }
    var surface=vec3<f32>(gray);
    if settings.options.z>0.5 {surface=n*0.5+0.5;}
    if settings.options.y>0.5 {
        let right=clamp(p+vec2<i32>(1,0),vec2<i32>(0),size-1);
        let down=clamp(p+vec2<i32>(0,1),vec2<i32>(0),size-1);
        let nr=textureLoad(normals,right,0).xyz;
        let nd=textureLoad(normals,down,0).xyz;
        let edge=min(length(normal_sample.xyz-nr)+length(normal_sample.xyz-nd),1.0);
        surface*=1.0-0.65*edge;
    }
    return vec4<f32>(surface,1.0);
}
