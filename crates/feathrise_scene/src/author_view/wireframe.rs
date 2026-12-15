//! 在公共绘制调用处按相机选择平直、叠加三角线或原有纯线框变体。
//!
//! 不给世界Mesh挂Wireframe，不复制场景实体，不改全局材质。每次正式绘制只做常数次查询；
//! 首次遇到某条实际绘制管线才异步派生其线模式，并以有界缓存复用。
use super::components::ShadingView;
use bevy::{
    core_pipeline::{
        core_3d::{AlphaMask3d, Opaque3d, Transparent3d},
        deferred::{AlphaMask3dDeferred, Opaque3dDeferred},
        prepass::{AlphaMask3dPrepass, Opaque3dPrepass},
    },
    pbr::{Material, RenderMeshInstances, Transmissive3d},
    prelude::*,
    render::{
        RenderApp,
        mesh::RenderMesh,
        render_asset::RenderAssets,
        render_phase::{
            BinnedPhaseItem, CachedRenderPipelinePhaseItem, Draw, DrawError, DrawFunctions,
            TrackedRenderPass,
        },
        render_resource::{
            CachedRenderPipelineId, CompareFunction, FragmentState, PipelineCache, PolygonMode, PrimitiveTopology,
            WgpuFeatures,
        },
        renderer::RenderDevice,
    },
    shader::{ShaderDefVal, ShaderRef},
};
use std::{
    collections::{HashMap, VecDeque},
    sync::Mutex,
};

const MAX_PIPELINE_VARIANTS: usize = 512; // 仅持有管线ID；GPU对象本身继续由Bevy管线缓存负责。
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Variant {
    Wire { xray: bool, face: bool },
    Flat,
    Triangles,
    PrepassTriangles,
}

#[derive(Resource, Default)]
struct WirePipelines(
    Mutex<(
        HashMap<(CachedRenderPipelineId, Variant), CachedRenderPipelineId>,
        VecDeque<(CachedRenderPipelineId, Variant)>,
    )>,
);

/// 与原材质共用顶点布局和绑定；只在作者视口消费内置网格的UV1边界编码。
#[derive(Resource)]
pub(super) struct FaceWireShader(pub(super) Handle<Shader>);

/// 只改写标准材质的片元，其他材质继续执行原管线；保持原顶点变形和资源绑定。
#[derive(Resource)]
pub(super) struct MaterialPreviewShaders {
    standard: Handle<Shader>,
    prepass: Handle<Shader>,
    material: Handle<Shader>,
    material_prepass: Handle<Shader>,
}
impl MaterialPreviewShaders {
    pub(super) fn load(assets: &AssetServer) -> Self {
        fn standard(assets: &AssetServer, shader: ShaderRef) -> Handle<Shader> {
            match shader {
                ShaderRef::Path(path) => assets.load(path),
                ShaderRef::Handle(handle) => handle,
                ShaderRef::Default => unreachable!("标准材质提供了显式片元"),
            }
        }
        Self {
            standard: standard(assets, StandardMaterial::fragment_shader()),
            prepass: standard(assets, StandardMaterial::prepass_fragment_shader()),
            material: bevy::asset::load_embedded_asset!(assets, "material_preview.wesl"),
            material_prepass: bevy::asset::load_embedded_asset!(assets, "material_prepass.wesl"),
        }
    }
}

#[derive(Resource)]
struct LineSupport(bool);

pub(super) fn install(app: &mut App) {
    let Some(render) = app.get_sub_app_mut(RenderApp) else {
        return;
    };
    let lines = render
        .world()
        .resource::<RenderDevice>()
        .features()
        .contains(WgpuFeatures::POLYGON_MODE_LINE);
    render.insert_resource(LineSupport(lines)).init_resource::<WirePipelines>();
    wrap::<Opaque3d>(render.world_mut());
    wrap::<AlphaMask3d>(render.world_mut());
    // 只替换颜色通道会留下完整地形/物体的实心深度：地下边被挡住，天空也填不进面内。
    // 预通道同步采用真实线段，仍保留原位移、裁切和Deferred附件，玩法相机走原绘制。
    wrap::<Opaque3dPrepass>(render.world_mut());
    wrap::<AlphaMask3dPrepass>(render.world_mut());
    wrap::<Opaque3dDeferred>(render.world_mut());
    wrap::<AlphaMask3dDeferred>(render.world_mut());
    wrap::<Transparent3d>(render.world_mut());
    wrap::<Transmissive3d>(render.world_mut());
}

trait ShadingItem: CachedRenderPipelinePhaseItem + Sized {
    const PREPASS: bool;
    fn with_pipeline(&self, pipeline: CachedRenderPipelineId) -> Self;
}
macro_rules! binned_item {
    ($prepass:expr; $($ty:ty),*)=>{$(impl ShadingItem for $ty {
        const PREPASS: bool = $prepass;
        fn with_pipeline(&self,pipeline:CachedRenderPipelineId)->Self {
            let mut key=self.batch_set_key.clone();key.pipeline=pipeline;
            Self::new(key,self.bin_key.clone(),self.representative_entity,self.batch_range.clone(),self.extra_index.clone())
        }
    })*};
}
binned_item!(false;
    Opaque3d,
    AlphaMask3d,
    Opaque3dDeferred,
    AlphaMask3dDeferred
);
binned_item!(true; Opaque3dPrepass, AlphaMask3dPrepass);
macro_rules! sorted_item {
    ($($ty:ty),*)=>{$(impl ShadingItem for $ty {
        const PREPASS: bool = false;
        fn with_pipeline(&self,pipeline:CachedRenderPipelineId)->Self {
            Self {sorting_info:self.sorting_info,distance:self.distance,pipeline,entity:self.entity,draw_function:self.draw_function,
                batch_range:self.batch_range.clone(),extra_index:self.extra_index.clone(),indexed:self.indexed}
        }
    })*};
}
sorted_item!(Transparent3d, Transmissive3d);

struct ShadingDraw<P: ShadingItem> {
    inner: Box<dyn Draw<P>>,
}
impl<P: ShadingItem> Draw<P> for ShadingDraw<P> {
    fn prepare(&mut self, world: &World) {
        self.inner.prepare(world);
    }
    fn draw<'w>(
        &mut self,
        world: &'w World,
        pass: &mut TrackedRenderPass<'w>,
        view: Entity,
        item: &P,
    ) -> Result<(), DrawError> {
        let Some(settings) = world.get::<ShadingView>(view) else {
            return self.inner.draw(world, pass, view, item);
        };
        let flags = settings.wire.w.max(0.0) as u8;
        let pure_wire = settings.options.x == 0.0;
        let flat = flags & 1 != 0;
        let triangles = flags & 2 != 0;
        if !pure_wire && !flat && !triangles {
            return self.inner.draw(world, pass, view, item);
        }
        // 同一阶段可能含Gizmo、粒子等自定义draw；只有正式Mesh队列有几何线框变体。
        let Some(mesh) = world
            .resource::<RenderMeshInstances>()
            .render_mesh_queue_data(item.main_entity())
        else {
            return self.inner.draw(world, pass, view, item);
        };
        let cache = world.resource::<PipelineCache>();
        let original = item.cached_pipeline();
        if cache.get_render_pipeline(original).is_none() {
            return self.inner.draw(world, pass, view, item);
        } // 新入队源管线尚无可读descriptor，等待Bevy完成异步准备。
        if pure_wire {
            // 从主世界 Mesh 队列恢复几何身份；原作者面线框保持现有 UV1 合同。
            let face = settings.wire.z < 0.5 && world.resource::<RenderAssets<RenderMesh>>()
                .get(mesh.mesh_asset_id())
                .is_some_and(|mesh| mesh.layout.0.contains(crate::ATTRIBUTE_AUTHORING_WIRE));
            let id = variant(world, cache, original, Variant::Wire { xray: settings.wire.x > 0.5, face });
            return self.inner.draw(world, pass, view, &item.with_pipeline(id.unwrap_or(original)));
        }
        // 平直和叠加独立组合；变体异步编译时先保留原材质，不等待 Render 线程。
        let base = if flat { variant(world, cache, original, Variant::Flat).unwrap_or(original) } else { original };
        self.inner.draw(world, pass, view, &item.with_pipeline(base))?;
        if triangles {
            // 实体全屏替色读取预通道标记，材质/渲染模式则在原色上再绘制真正的三角边。
            let kind = if settings.options.x < 1.5 { Variant::PrepassTriangles } else { Variant::Triangles };
            if (!P::PREPASS || kind == Variant::PrepassTriangles)
                && let Some(id) = variant(world, cache, original, kind)
            {
                self.inner.draw(world, pass, view, &item.with_pipeline(id))?;
            }
        }
        Ok(())
    }
}

fn variant(world: &World, cache: &PipelineCache, original: CachedRenderPipelineId, kind: Variant) -> Option<CachedRenderPipelineId> {
    let line = !matches!(kind, Variant::Flat);
    if line && !world.resource::<LineSupport>().0 { return None; }
    let key = (original, kind);
    let mut variants = world.resource::<WirePipelines>().0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let id = if let Some(&id) = variants.0.get(&key) { id } else {
        let mut descriptor = cache.get_render_pipeline_descriptor(original).clone();
        if !matches!(descriptor.primitive.topology, PrimitiveTopology::TriangleList | PrimitiveTopology::TriangleStrip) {
            return None;
        }
        descriptor.label = Some(match kind {
            Variant::Wire { .. } => super::WIRE_PIPELINE_LABEL,
            _ => "editor_view_material_variant",
        }.into());
        if line { descriptor.primitive.polygon_mode = PolygonMode::Line; }
        match kind {
            Variant::Wire { xray, face } => {
                descriptor.primitive.cull_mode = None;
                if face {
                    let shader = world.get_resource::<FaceWireShader>()?;
                    if let Some(fragment) = descriptor.fragment.as_mut() {
                        fragment.shader = shader.0.clone();
                        fragment.entry_point = Some("fragment".into());
                    } else {
                        let mut defs = descriptor.vertex.shader_defs.clone();
                        defs.push(ShaderDefVal::Bool("EDITOR_WIRE_DEPTH_ONLY".into(), true));
                        descriptor.fragment = Some(FragmentState { shader: shader.0.clone(), shader_defs: defs,
                            entry_point: Some("fragment".into()), targets: Vec::new(), constants: Vec::new() });
                    }
                }
                if xray && let Some(depth) = descriptor.depth_stencil.as_mut() {
                    depth.depth_compare = Some(CompareFunction::Always);
                }
            }
            _ => {
                let shaders = world.get_resource::<MaterialPreviewShaders>()?;
                let fragment = descriptor.fragment.as_mut()?;
                let normal_prepass = fragment.shader_defs.iter().any(|def| matches!(def, ShaderDefVal::Bool(name, true) if name == "NORMAL_PREPASS"));
                if fragment.shader == shaders.standard {
                    if kind == Variant::PrepassTriangles && !normal_prepass { return None; }
                    fragment.shader = shaders.material.clone();
                } else if fragment.shader == shaders.prepass && kind != Variant::Triangles && normal_prepass {
                    fragment.shader = shaders.material_prepass.clone();
                } else { return None; }
                let definition = match kind {
                    Variant::Flat => "EDITOR_PREVIEW_FLAT",
                    Variant::Triangles => "EDITOR_PREVIEW_TRIANGLES",
                    Variant::PrepassTriangles => "EDITOR_PREVIEW_PREPASS_LINES",
                    _ => unreachable!(),
                };
                fragment.shader_defs.push(ShaderDefVal::Bool(definition.into(), true));
                fragment.entry_point = Some("fragment".into());
                if line && let Some(depth) = descriptor.depth_stencil.as_mut() {
                    depth.depth_write_enabled = Some(false);
                    // 与 Bevy 三角线框采用同一斜率偏移，避免叠在线面上的边因深度插值误差断续。
                    depth.bias.slope_scale = depth.bias.slope_scale.max(1.0);
                }
            }
        }
        let id = cache.queue_render_pipeline(descriptor);
        if variants.0.len() == MAX_PIPELINE_VARIANTS {
            if let Some(old) = variants.1.pop_front() { variants.0.remove(&old); }
        }
        variants.0.insert(key, id);
        variants.1.push_back(key);
        id
    };
    // 变体尚未完成 GPU 编译时使用原图，下一帧自然重试。
    cache.get_render_pipeline(id).map(|_| id)
}

struct SkipDraw;
impl<P: bevy::render::render_phase::PhaseItem> Draw<P> for SkipDraw {
    fn draw<'w>(
        &mut self,
        _: &'w World,
        _: &mut TrackedRenderPass<'w>,
        _: Entity,
        _: &P,
    ) -> Result<(), DrawError> {
        Ok(())
    }
}
fn wrap<P: ShadingItem>(world: &mut World) {
    let Some(functions) = world.get_resource::<DrawFunctions<P>>() else {
        return;
    };
    let mut functions = functions.write();
    for function in &mut functions.draw_functions {
        let inner = std::mem::replace(function, Box::new(SkipDraw));
        *function = Box::new(ShadingDraw { inner });
    }
}
