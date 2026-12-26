//! 原始网格绘入同一选中遮罩，合成时只在实际投影外画轮廓。

use crate::DynamicSparseClipmapPrimitive;
use bevy::{
    asset::{embedded_asset, load_embedded_asset},
    camera::{MainPassResolutionOverride, Viewport},
    core_pipeline::{Core3dSystems, FullscreenShader, core_3d, schedule::Core3d},
    mesh::{MeshVertexBufferLayoutRef, VertexAttributeValues},
    pbr::{PreparedMaterial, RenderMaterialInstances},
    prelude::*,
    render::{
        Extract, ExtractSchedule, RenderApp, RenderStartup,
        camera::ExtractedCamera,
        erased_render_asset::ErasedRenderAssets,
        extract_component::{ComponentUniforms, DynamicUniformIndex, UniformComponentPlugin},
        material_bind_groups::MaterialBindGroupAllocators,
        mesh::{RenderMesh, RenderMeshBufferInfo, allocator::MeshAllocator},
        render_asset::RenderAssets,
        render_phase::TrackedRenderPass,
        render_resource::{
            binding_types::{texture_2d, uniform_buffer},
            *,
        },
        renderer::{RenderContext, RenderDevice, RenderQueue, ViewQuery},
        sync_world::{MainEntity, RenderEntity},
        texture::TextureCache,
        view::{ViewTarget, ViewUniform, ViewUniformOffset, ViewUniforms},
    },
};

/// 仅引用已有网格实体。提取时读取已经传播的世界变换，包括父级非均匀缩放和剪切。
#[derive(Component, PartialEq)]
pub struct SelectionOutline {
    entities: Vec<Entity>,
    color: LinearRgba,
}

impl SelectionOutline {
    pub const DEFAULT_COLOR: LinearRgba = LinearRgba::rgb(1.55, 0.46, 0.014);

    pub fn new(entities: Vec<Entity>) -> Self {
        debug_assert!(!entities.is_empty());
        Self { entities, color: Self::DEFAULT_COLOR }
    }

    /// 线性颜色由作者视口提供，描边宽度和遮罩继续共用。
    pub fn with_color(mut self, color: LinearRgba) -> Self {
        self.color = color;
        self
    }
}

/// 遮罩复用静态、不裁切的三角表面，其他材质和变形源继续使用原有选择表现。
pub fn supports_selection_outline(mesh: &Mesh, material: &StandardMaterial) -> bool {
    material.alpha_mode == AlphaMode::Opaque
        && mesh.primitive_topology() == PrimitiveTopology::TriangleList
        && matches!(
            mesh.try_attribute(Mesh::ATTRIBUTE_POSITION),
            Ok(VertexAttributeValues::Float32x3(_))
        )
        && !feathrise_scene_content::mesh::has_skin_or_morph_targets(mesh).unwrap_or(true)
}

#[derive(Component)]
pub(super) struct OutlineSources(Vec<(AssetId<Mesh>, Mat4, Option<MainEntity>)>);

#[derive(Component, Clone, ShaderType)]
struct OutlineColor {
    rgba: Vec4,
}

fn extract_selection(
    mut commands: Commands,
    views: Extract<
        Query<
            (
                &RenderEntity,
                Option<&SelectionOutline>,
                &Camera,
            ),
            With<Camera3d>,
        >,
    >,
    meshes: Extract<Query<(&Mesh3d, &GlobalTransform, &InheritedVisibility, Has<DynamicSparseClipmapPrimitive>)>>,
) {
    for (render_entity, selection, camera) in &views {
        let sources = selection
            .filter(|_| camera.is_active)
            .and_then(|selection| {
                let sources = selection
                    .entities
                    .iter()
                    .map(|entity| {
                        let (mesh, transform, visible, height) = meshes.get(*entity).ok()?;
                        visible.get().then(|| (mesh.0.id(), transform.to_matrix(), height.then(|| MainEntity::from(*entity))))
                    })
                    .collect::<Option<Vec<_>>>()?;
                let color = selection.color;
                Some((OutlineSources(sources), OutlineColor { rgba: Vec4::new(color.red, color.green, color.blue, 1.0) }))
            });
        if let Some(sources) = sources {
            commands.entity(render_entity.id()).insert(sources);
        } else {
            commands.entity(render_entity.id()).remove::<(OutlineSources, OutlineColor)>();
        }
    }
}

#[derive(Resource)]
struct OutlinePipelines {
    mask_layout: BindGroupLayoutDescriptor,
    composite_layout: BindGroupLayoutDescriptor,
    shader: Handle<Shader>,
    fullscreen: FullscreenShader,
}

impl SpecializedMeshPipeline for OutlinePipelines {
    type Key = Option<BindGroupLayoutDescriptor>;

    fn specialize(
        &self,
        height_layout: Self::Key,
        layout: &MeshVertexBufferLayoutRef,
    ) -> Result<RenderPipelineDescriptor, SpecializedMeshPipelineError> {
        let mut attributes = vec![Mesh::ATTRIBUTE_POSITION.at_shader_location(0)];
        let mut groups = vec![self.mask_layout.clone()];
        let mut defs = vec!["SELECTION_MASK".into()];
        if let Some(height_layout) = height_layout {
            attributes.push(Mesh::ATTRIBUTE_UV_1.at_shader_location(1));
            groups.push(height_layout);
            defs.push("SELECTION_HEIGHT".into());
            defs.push(bevy::shader::ShaderDefVal::UInt("MATERIAL_BIND_GROUP".into(), 1));
        }
        let positions = layout.0.get_layout(&attributes)?;
        Ok(RenderPipelineDescriptor {
            label: Some("editor_selection_mask".into()),
            layout: groups,
            vertex: VertexState {
                shader: self.shader.clone(),
                shader_defs: defs.clone(),
                entry_point: Some("mask_vertex".into()),
                buffers: vec![positions],
                ..default()
            },
            fragment: Some(FragmentState {
                shader: self.shader.clone(),
                shader_defs: defs,
                entry_point: Some("mask_fragment".into()),
                targets: vec![Some(TextureFormat::R8Unorm.into())],
                ..default()
            }),
            ..default()
        })
    }
}

impl SpecializedRenderPipeline for OutlinePipelines {
    type Key = (TextureFormat, u32);

    fn specialize(&self, (format, samples): Self::Key) -> RenderPipelineDescriptor {
        RenderPipelineDescriptor {
            label: Some("editor_selection_outline".into()),
            layout: vec![self.composite_layout.clone()],
            vertex: self.fullscreen.to_vertex_state(),
            fragment: Some(FragmentState {
                shader: self.shader.clone(),
                entry_point: Some("outline_fragment".into()),
                targets: vec![Some(ColorTargetState {
                    format,
                    blend: Some(BlendState::ALPHA_BLENDING),
                    write_mask: ColorWrites::ALL,
                })],
                ..default()
            }),
            depth_stencil: Some(super::render::author_color_depth()),
            multisample: MultisampleState { count: samples, ..default() },
            ..default()
        }
    }
}

fn setup(mut commands: Commands, assets: Res<AssetServer>, fullscreen: Res<FullscreenShader>) {
    commands.insert_resource(OutlinePipelines {
        mask_layout: BindGroupLayoutDescriptor::new(
            "editor_selection_mask",
            &BindGroupLayoutEntries::sequential(
                ShaderStages::VERTEX,
                (
                    uniform_buffer::<ViewUniform>(true),
                    uniform_buffer::<Mat4>(true),
                ),
            ),
        ),
        composite_layout: BindGroupLayoutDescriptor::new(
            "editor_selection_outline",
            &BindGroupLayoutEntries::sequential(
                ShaderStages::FRAGMENT,
                (texture_2d(TextureSampleType::Float { filterable: false }), uniform_buffer::<OutlineColor>(true)),
            ),
        ),
        shader: load_embedded_asset!(assets.as_ref(), "selection_outline.wesl"),
        fullscreen: fullscreen.clone(),
    });
}

pub(super) fn install(app: &mut App) {
    embedded_asset!(app, "selection_outline.wesl");
    app.add_plugins(UniformComponentPlugin::<OutlineColor>::default());
    if let Some(render) = app.get_sub_app_mut(RenderApp) {
        render
            .init_resource::<SpecializedMeshPipelines<OutlinePipelines>>()
            .init_resource::<SpecializedRenderPipelines<OutlinePipelines>>()
            .init_resource::<PreparedOutline>()
            .add_systems(ExtractSchedule, extract_selection)
            .add_systems(RenderStartup, setup)
            .add_systems(
                Core3d,
                prepare_outline
                    .in_set(Core3dSystems::MainPass)
                    .before(core_3d::main_transparent_pass_3d),
            );
    }
}

#[derive(Resource, Default)]
pub(super) struct PreparedOutline(Option<(Entity, CachedRenderPipelineId, BindGroup, u32)>);

impl PreparedOutline {
    pub(super) fn draw<'w>(&'w self, entity: Entity, cache: &'w PipelineCache, pass: &mut TrackedRenderPass<'w>) {
        let Some((view, pipeline, binding, color_offset)) = &self.0 else { return; };
        if *view != entity {
            return;
        }
        let Some(pipeline) = cache.get_render_pipeline(*pipeline) else { return; };
        pass.set_render_pipeline(pipeline);
        pass.set_bind_group(0, binding, &[*color_offset]);
        pass.draw(0..3, 0..1);
    }
}

#[derive(bevy::ecs::system::SystemParam)]
struct HeightMaterials<'w> {
    materials: Option<Res<'w, ErasedRenderAssets<PreparedMaterial>>>,
    instances: Option<Res<'w, RenderMaterialInstances>>,
    bindings: Option<Res<'w, MaterialBindGroupAllocators>>,
}

impl HeightMaterials<'_> {
    fn get(&self, entity: MainEntity) -> Option<(&BindGroupLayoutDescriptor, &BindGroup)> {
        // 直接借用当前地形实际使用的高度页、实例矩阵和洞口参数，无需同步生成代理网格。
        let instance = self.instances.as_ref()?.instances.get(&entity)?;
        let material = self.materials.as_ref()?.get(instance.asset_id)?;
        let allocator = self.bindings.as_ref()?.get(&instance.asset_id.type_id())?;
        let binding = allocator.get(material.binding.group)?.bind_group()?;
        Some((material.properties.material_layout.as_ref()?, binding))
    }
}

fn prepare_outline(
    view: ViewQuery<(
        Option<&OutlineSources>,
        Option<&DynamicUniformIndex<OutlineColor>>,
        &ViewTarget,
        &ExtractedCamera,
        &ViewUniformOffset,
        Option<&MainPassResolutionOverride>,
    )>,
    programs: Res<OutlinePipelines>,
    cache: Res<PipelineCache>,
    mut mask_pipelines: ResMut<SpecializedMeshPipelines<OutlinePipelines>>,
    mut composite_pipelines: ResMut<SpecializedRenderPipelines<OutlinePipelines>>,
    meshes: Res<RenderAssets<RenderMesh>>,
    allocator: Res<MeshAllocator>,
    views: Res<ViewUniforms>,
    colors: Res<ComponentUniforms<OutlineColor>>,
    material_sources: HeightMaterials,
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
    mut textures: ResMut<TextureCache>,
    mut transforms: Local<DynamicUniformBuffer<Mat4>>,
    mut context: RenderContext,
    mut prepared: ResMut<PreparedOutline>,
) {
    let entity = view.entity();
    prepared.0 = None;
    let (selection, color_index, target, camera, view_offset, resolution) = view.into_inner();
    let (Some(selection), Some(color_index)) = (selection, color_index) else { return; };
    let Some(color_uniform) = colors.uniforms().binding() else { return; };
    let size = target.main_texture().size();
    if size.width == 0 || size.height == 0 {
        return;
    }
    let samples = target.sampled_main_texture().map_or(1, |texture| texture.sample_count());
    let composite = composite_pipelines.specialize(&cache, &programs, (target.main_texture_format(), samples));
    transforms.clear();
    let mut draws = Vec::with_capacity(selection.0.len());
    for (id, world_from_model, height) in &selection.0 {
        let (Some(mesh), Some(vertex)) = (meshes.get(*id), allocator.mesh_vertex_slice(id)) else {
            return;
        };
        let height = if let Some(entity) = height {
            let Some(source) = material_sources.get(*entity) else { return; };
            Some(source)
        } else { None };
        let key = height.as_ref().map(|(layout, _)| (*layout).clone());
        let Ok(pipeline) = mask_pipelines.specialize(&cache, &programs, key, &mesh.layout) else {
            return;
        };
        let Some(pipeline) = cache.get_render_pipeline(pipeline) else {
            return;
        };
        let index = match mesh.buffer_info {
            RenderMeshBufferInfo::Indexed {
                count,
                index_format,
            } => {
                let Some(slice) = allocator.mesh_index_slice(id) else {
                    return;
                };
                Some((slice, count, index_format))
            }
            RenderMeshBufferInfo::NonIndexed => None,
        };
        draws.push((
            pipeline,
            vertex,
            mesh.vertex_count,
            index,
            transforms.push(world_from_model),
            height.map(|(_, binding)| binding),
        ));
    }
    if cache.get_render_pipeline(composite).is_none() {
        return;
    }
    let Some(view_uniform) = views.uniforms.binding() else { return; };
    transforms.write_buffer(&device, &queue);
    let Some(affine_uniform) = transforms.binding() else {
        return;
    };
    let mask_uniforms = device.create_bind_group(
        "editor_selection_mask",
        &cache.get_bind_group_layout(&programs.mask_layout),
        &BindGroupEntries::sequential((view_uniform, affine_uniform)),
    );
    let mask = textures.get(
        &device,
        TextureDescriptor {
            label: Some("editor_selection_mask"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::R8Unorm,
            usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        },
    );
    let viewport = Viewport::from_viewport_and_override(camera.viewport.as_ref(), resolution);
    {
        // 直接引用 Bevy 已上传的顶点/索引分配，且一批齐备后才描边，避免多材质模型出现半个轮廓。
        let mut pass = context.begin_tracked_render_pass(RenderPassDescriptor {
            label: Some("editor_selection_mask"),
            color_attachments: &[Some(RenderPassColorAttachment {
                view: &mask.default_view,
                depth_slice: None,
                resolve_target: None,
                ops: Operations {
                    load: LoadOp::Clear(default()),
                    store: StoreOp::Store,
                },
            })],
            ..default()
        });
        if let Some(viewport) = &viewport {
            pass.set_camera_viewport(viewport);
        }
        for (pipeline, vertex, vertex_count, index, offset, height) in draws {
            pass.set_render_pipeline(pipeline);
            pass.set_bind_group(0, &mask_uniforms, &[view_offset.offset, offset]);
            if let Some(height) = height { pass.set_bind_group(1, height, &[]); }
            pass.set_vertex_buffer(0, vertex.buffer.slice(..));
            if let Some((index, count, format)) = index {
                pass.set_index_buffer(index.buffer.slice(..), format);
                pass.draw_indexed(
                    index.range.start..index.range.start + count,
                    vertex.range.start as i32,
                    0..1,
                );
            } else {
                pass.draw(vertex.range.start..vertex.range.start + vertex_count, 0..1);
            }
        }
    }
    let outline = device.create_bind_group(
        "editor_selection_outline",
        &cache.get_bind_group_layout(&programs.composite_layout),
        &BindGroupEntries::sequential((&mask.default_view, color_uniform)),
    );
    prepared.0 = Some((entity, composite, outline, color_index.index()));
}

#[test]
fn static_outline_falls_back_for_partial_skin_morph_or_extracted_vertices() {
    let material = StandardMaterial::default();
    let mut mesh = Mesh::from(Cuboid::default());
    assert!(supports_selection_outline(&mesh, &material));
    mesh.insert_attribute(Mesh::ATTRIBUTE_JOINT_WEIGHT, vec![[1., 0., 0., 0.]; mesh.count_vertices()]);
    assert!(!supports_selection_outline(&mesh, &material));
    mesh.remove_attribute(Mesh::ATTRIBUTE_JOINT_WEIGHT);
    mesh.set_morph_targets(Vec::new());
    assert!(!supports_selection_outline(&mesh, &material));
    mesh.take_gpu_data().unwrap();
    assert!(!supports_selection_outline(&mesh, &material));
}
