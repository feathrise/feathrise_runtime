//! 兼容既有场景路径，按原顺序装配世界、角色控制器和内置网格生成器。

use bevy::prelude::*;
use feathrise_scene_world::{BuiltinMeshBuilder, registration};

mod animation_controller;

/// 保留原四参作者入口及世界的唯一字段组件，实际派生与运行时同源。
pub async fn build_volume_display(
    objects: &std::path::Path,
    source: &feathrise_terrain::volume::sparse::paged::PagedVolume,
    foci: &[[f32; 3]],
    lods: std::sync::Arc<[feathrise_terrain::volume::sparse::paged::VolumeDisplayLod]>,
) -> Result<VolumeDisplayBuild, String> {
    feathrise_scene_terrain::volume::build_volume_display(objects, source, foci, lods).await
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod volume_storage_tests;

// 旧场景入口与独立角色宿主共用类型身份，插件去重、资产句柄和系统集均跨入口生效。
pub use feathrise_character::{animation_retarget, character_animation, wearables};
pub use feathrise_scene_queries::{TerrainObjectQueries, TerrainObjectRaySnapshot, paint_surface};
pub use feathrise_mesh::{editable_cuboid_mesh, editable_mesh_mesh};
// 只转出原有接口，世界内部装配和显式生成器入口不随兼容层扩散。
#[cfg(feature = "runtime_test_support")]
pub use feathrise_scene_world::runtime_test_support;
#[cfg(any(feature = "test_panel", feature = "author_view"))]
pub use feathrise_scene_world::{
    TerrainBackfacesPreview, TerrainGridPreview, TerrainGridTarget, TerrainShadingPreview,
};
pub use feathrise_scene_water::{
    BuiltWaterSurface, PaintedWaterMeshData, PaintedWaterTerrainInput, WaterSurfaceMeshData,
    MAX_RIVER_RIBBON_SECTIONS, MAX_SCENE_SPLINE_WATER_TRIANGLES, MAX_WATERFALL_RIBBON_SECTIONS,
    build_painted_water_mesh, build_painted_water_mesh_with_depth, build_river_water_surface,
    build_waterfall_water_surface, chunk_water_surfaces, validate_spline_water_build_budget,
};
pub use feathrise_scene_world::{
    ATTRIBUTE_AUTHORING_WIRE, AuthoringVersion, BuildingVegetationClearanceAuthoringIdentity,
    BuildingVegetationClearanceSnapshot, BuildingVegetationClearanceState,
    BuiltinVisualPrepared, CLIPMAP_VEGETATION_OVERLAY_LAYER, CinematicMotionMaterialOwner,
    ClipmapBrushOverlayEvidence, ClipmapGroundHit, ClipmapGroundPublishSet, ClipmapGroundSnapshot,
    ClipmapOverlaySet, ClipmapRaytracingAnchor, ClipmapRaytracingInstanceRoute,
    ClipmapRaytracingPhase, ClipmapRaytracingPublishSet, ClipmapRaytracingRequest,
    ClipmapRaytracingStatus, ClipmapSplineWaterSurface, ClipmapSurfaceCoverage,
    ClipmapSurfaceOverlayIdentity, ClipmapVegetationBrush, ClipmapVegetationDensity,
    ClipmapWaterMaterial, ClipmapWaterSurface, CollisionSensorOwner, DYNAMIC_TERRAIN_MESH_NAME,
    DYNAMIC_TERRAIN_WHITE_MATERIAL_NAME, DeferredTerrainPreviewCollider, DynamicBladeDraft,
    DynamicBladeDraftSnapshot, DynamicClipmapAuthoringView, DynamicClipmapGroundSurface,
    DynamicClipmapSurfaceOverlay, DynamicClipmapVegetationOverlay, DynamicClipmapWaterDraft,
    DynamicClipmapWaterDraftSnapshot, DynamicMeshProfilePhase, DynamicMeshProfileReadiness,
    DynamicMeshProfileRequests, DynamicMeshProfileStatus, DynamicSceneBoundaryOverride,
    DynamicSceneBoundaryPhase, DynamicSceneBoundaryStatus, DynamicSceneRuntimePhase,
    DynamicSceneRuntimeStatus, DynamicSceneTerrainPrimitive, DynamicSparseClipmapPrimitive,
    DynamicSurfaceAuthorPreview, DynamicTerrainHeightCache, DynamicTerrainHeightData,
    DynamicTerrainHeightPhase, DynamicTerrainHeightStatus, DynamicVegetationPhase,
    DynamicVegetationStatus, DynamicWaterMaterial, DynamicWaterPhase, DynamicWaterRebuildRequest,
    DynamicWaterStatus, HotReloadableScene, LayeredCollisionDiagnosticsSystemSet,
    MAX_TERRAIN_GPU_UPLOAD_BYTES_PER_FRAME,
    MAX_WATER_GPU_UPLOAD_BYTES_PER_FRAME, MeshChunkLodPreview, MeshLodAuthoringState,
    MeshLodAuxiliary, MeshLodInspection, MeshLodInspectionRequest, MeshLodInspectionSample,
    MeshLodRuntimeStatus, PaintedWaterPurpose, PaintedWaterSurface,
    PaintedWaterSurfaceSpawn, PlacementPendingInstance,
    ResidentEntityIndex, ResidentScenePreparation, ResidentScenes, SceneApplicationHooks,
    SceneApplicationSet, SceneApplicationStartupStatus, SceneCollisionParticipant,
    SceneDirectMeshAdvance, SceneDirectMeshBuilder, SceneMotionAction, SceneMotionCommand,
    SceneMotionDirection, SceneMotionFinished, SceneMotionMaterialOverrides, SceneMotionTriggerHit,
    SceneMotionTriggerTrace, ScenePhysicsPolicy, ScenePlacementGateEpoch, ScenePlacementGateTicket,
    ScenePlacementInstance, ScenePlacementMotionSample, ScenePlacementPrimitiveVisual,
    ScenePlacementRebuildRequest, ScenePlacementRuntimePhase, ScenePlacementRuntimeStatus,
    ScenePortalRuntimePhase, ScenePortalRuntimeStatus, SceneRuntimeCatalog, SceneRuntimeObserver,
    SceneViewLayers, SparseClipmapSurfaceMaterial, StagedWaterSurface, StaticMeshChunkLodStatus,
    StaticMeshLodOriginal, StaticTerrainRaytracingSources, StreamedVolumeResident, SubsceneActive,
    SubsceneInstance, SubsceneRuntimeStatus, TerrainAuthoringApply, TerrainGroundEpoch,
    TerrainMeshUpload, TerrainObjectAuthoringTarget, TerrainObjectClipmapGround,
    TerrainObjectEditorVisibility, TerrainObjectInstance,
    TerrainObjectResource, TerrainObjectStitchStatus,
    TerrainObjectTransformPreview, TerrainPatchColliderFailure, TerrainPatchCollisionRequest,
    TerrainSurfaceVersion, TerrainTopologySystems, TerrainVegetationDrafts,
    TerrainVolumeAuthorPreviewRoot, TerrainVolumePreviewRequest, TerrainVolumePreviewTarget,
    TerrainVolumeStreamControl, TerrainVolumeStreamStatus, TerrainVolumeStreamSystems,
    TerrainWaterDrafts, TerrainWaterRebuildRequest, VegetationInteractionSource,
    VolumeDisplayBuild, VolumeSurfaceFields, WaterGpuUploadQueue, WaterGpuUploadReceipts,
    WaterGpuUploadTicket, WaterInteractionSource, WaterSurfaceDescriptor, WaterSurfaceKind,
    active_scene_motion_clips, advance_water_surface_material,
    arm_resident_scene_transition, author_view,
    building_placement_collision, builtin_placement_visual_ready,
    clipmap_brush_overlay_evidence, close_resident_scene, components,
    create_water_surface_material, direct_primitive_requires_skinning, gpu_grass_content,
    mark_resident_document_open, prepare_resident_scene,
    register_resident_scene_root, retire_water_cpu, sample_placement_clip,
    sample_scene_placement_clip, set_builtin_collision_layer, set_builtin_placement_batch_enabled,
    set_builtin_placement_batch_enabled_world, set_builtin_placement_collision_enabled,
    set_builtin_placement_collision_enabled_world, spawn_painted_water_surface,
    spawn_staged_water_surface, spawn_staged_water_warmup, spawn_water_surface,
    stage_water_surface_assets, stage_water_surface_chunk, terrain_placement_collision,
    volume_lod_signature,
    watch_scene_application_asset,
};
// 作者保存直接执行与运行时相同的纯规划，无需安装插件或创建 World。
pub use feathrise_scene_terrain::layered::validate_layered_collision_settings;

/// 旧三参接口也支持未安装场景插件的独立 World。每次请求复用同一显示网格实现。
pub fn spawn_builtin_placement_visual(
    commands: &mut Commands,
    root: Entity,
    target: feathrise_scene_content::ScenePlacementAssetTarget,
) -> bool {
    feathrise_scene_world::spawn_builtin_placement_visual_with_builder(
        commands, root, target, BuiltinMeshBuilder(editable_mesh_mesh),
    )
}

/// 通用场景总插件，注册场景、热更新和可选应用完成门。
#[derive(Default)] // 无运行时字段，允许应用按默认值直接构造插件。
pub struct GameScenePlugin; // 根应用只需添加该插件即可启用完整场景域。

impl Plugin for GameScenePlugin {
    fn finish(&self, app: &mut App) {
        let limit = app
            .get_sub_app(bevy::render::RenderApp)
            .and_then(|render| {
                render
                    .world()
                    .get_resource::<bevy::render::renderer::RenderDevice>()
            })
            .map(|device| {
                u64::from(device.limits().max_storage_buffer_binding_size)
                    .min(device.limits().max_buffer_size)
            });
        // 冷场景会重新建立默认作者根。设备上限属于宿主，不随驻留快照和作者目标切换。
        let Some(limit) = limit.or_else(|| {
            app.world().get_resource::<TerrainVolumeStreamControl>()?.gpu_storage_limit
        }) else {
            return;
        };
        if let Some(mut stream) = app.world_mut().get_resource_mut::<TerrainVolumeStreamControl>() {
            stream.gpu_storage_limit = Some(limit);
        }
        app.add_observer(
            move |_: On<Insert<TerrainVolumeStreamControl>>, mut stream: ResMut<TerrainVolumeStreamControl>| {
                stream.gpu_storage_limit = Some(limit);
            },
        );
    }

    fn build(&self, app: &mut App) {
        app.insert_resource(BuiltinMeshBuilder(editable_mesh_mesh));
        // 所有父图、子图与独立地形域复用同一组准备函数，各自保存原有事务游标。
        app.insert_resource(feathrise_scene_world::PlacementPlanningDriver::new::<
            feathrise_scene_placement::planning::BatchPlanner,
        >());
        feathrise_scene_placement::collision::install(app);
        feathrise_scene_queries::install_ground_solver(app);
        feathrise_scene_terrain::install(app);
        feathrise_scene_vegetation::install(app);
        feathrise_scene_water::install(app);
        registration::install_context(app);
        character_animation::AnimationControllerPlugin::install(app);
        // 传送图、摆放和热重载共用本 App 的资产目录。宿主已安装目录时保留原句柄与修订。
        if !app.is_plugin_added::<feathrise_scene_content_facade::SceneContentPlugin>() {
            app.add_plugins(feathrise_scene_content_facade::SceneContentPlugin);
        }
        // 载入钩子归世界，节点策略由摆放库解码。所有实例和驻留子场景共用同一份注册。
        registration::install_source_mesh_properties(app, feathrise_scene_placement::source_mesh_properties::from_extras);
        registration::install_domains(app);
        // 先登记实例、热更新和碰撞的正式观察器，再接入同一个 World 的模型绑定。
        app.add_observer(animation_controller::bind_ready_model);
        registration::install_systems(app);
    }
}
