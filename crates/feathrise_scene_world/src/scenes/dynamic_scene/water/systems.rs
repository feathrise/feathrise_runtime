//! 动态场景绘制水域的R8快照、可选真实河床输入冻结、single-flight构建和原子采用系统。

use feathrise_scene_core::residency::{InstanceRes, InstanceResMut}; // 每个子场景借用独立状态，父图保留原资源。
#[cfg(test)]
use std::collections::BTreeMap; // JSON层ID与R8作者源路径保持确定顺序。

#[cfg(test)]
use std::sync::Arc; // 纯构建回归创建最小共享量化高度测试输入。

#[cfg(test)]
use feathrise_scene_water::{build_painted_water_mesh, PaintedWaterTerrainInput};
use feathrise_scene_model::water::{WaterJobs, WaterPreparation};
use bevy::asset::LoadState; // JSON与R8作者源异步加载状态。
use bevy::prelude::*; // ECS、Assets和日志。
use feathrise_scene_content::{
    ActiveDynamicScene, SCENE_SCHEMA_VERSION, SceneManifestAsset, SceneTerrainKind,
    SceneWaterAsset, SceneWaterMaskAsset, WaterPresetRegistry,
}; // 当前SceneId、目录强句柄、水域作者资产与动态地形清单。 // 安装批次复用正式GPU水材质；纯测试锁定空白新场景的合法结果。

use super::resources::{DynamicClipmapWaterDraft, DynamicWaterPhase, DynamicWaterState, DynamicWaterStatus};
use super::still_water::StillWaterSources;
use crate::scenes::dynamic_scene::terrain_derived::DynamicTerrainHeightCache; // 水域直接O(1)克隆GLB派生CPU高度Arc。

mod adoption; // GPU资产分帧登记、真实管线回执和整批原子采用保持独立职责。

use adoption::remove_installed_water; // 无水清单和同场景切换场景复用统一已安装批次回收。
pub(crate) use adoption::{
    clear_dynamic_water, commit_dynamic_water_for_terrain, install_dynamic_water,
}; // 独立热更可直接采用，GLB换代则参与四域共同提交。

/// 进入动态场景时建立新代次；若旧CPU任务仍在运行，保留句柄直到完成并按代次拒收。
pub(crate) fn begin_dynamic_water(
    active_scene: InstanceRes<ActiveDynamicScene>,
    mut state: InstanceResMut<DynamicWaterState>,
    mut status: InstanceResMut<DynamicWaterStatus>,
) {
    state.mask_handles.clear();
    state.mask_asset_ids.clear();
    state.mask_paths.clear();
    state.terrain_generation = None; // 新场景重新取得自身输入身份；独立根无地形使用明确的零代次。
    state.desired_scene_id = active_scene.scene_id.clone();
    state.installed_scene_id = None;
    state.dirty = false;
    state.mark_dirty(&mut status);
    status.phase = DynamicWaterPhase::Loading;
    status.scene_id = active_scene.scene_id.clone();
    status.applied_generation = 0; // 切换场景后上一场景的成功代次不再具有交接含义。
    status.height_binding_revision = [0; 3]; // GLB路径不发布Clipmap分页修订。
    status.input_draft_revision = None; // 新图尚未选择磁盘或F12草稿来源。
    status.layer_count = 0;
    status.triangle_count = 0;
    status.detail = "正在读取动态场景水域文件".to_owned();
}

fn fail_preparation(
    state: &mut DynamicWaterState,
    status: &mut DynamicWaterStatus,
    detail: String,
) {
    state.dirty = false;
    status.phase = DynamicWaterPhase::Failed;
    status.detail = detail;
    error!("{}", status.detail);
}

/// 冻结清单、完整R8与作者值后提交唯一后台任务；独立根水无需高度。
#[allow(clippy::too_many_arguments)]
pub(crate) fn prepare_dynamic_water(
    mut commands: Commands,
    jobs: Res<WaterJobs>,
    asset_server: Res<AssetServer>,
    active_scene: InstanceRes<ActiveDynamicScene>,
    registry: Option<crate::scenes::dynamic_scene::sources::SceneRuntimeCatalog>,
    manifests: Res<Assets<SceneManifestAsset>>,
    waters: Res<Assets<SceneWaterAsset>>,
    masks: Res<Assets<SceneWaterMaskAsset>>, // 无Mip作者源在IO任务内冻结，Update只取得Arc快照。
    water_presets: Option<Res<WaterPresetRegistry>>, // 静水在主线程冻结当前完整外观与微法线句柄。
    root_draft: Res<DynamicClipmapWaterDraft>, // 独立根静水使用自己的发布槽，不能继承当前地形作者源。
    still_water_sources: StillWaterSources,
    terrain_cache: InstanceRes<DynamicTerrainHeightCache>, // 读取完整原子采用的共享Arc<u16>，不再加载磁盘R16。
    mut state: InstanceResMut<DynamicWaterState>,
    mut status: InstanceResMut<DynamicWaterStatus>,
) {
    let observed_preset_revision = water_presets.as_deref().map_or(0, |value| value.revision);
    if state.preset_revision != observed_preset_revision {
        state.preset_revision = observed_preset_revision;
        state.mark_dirty(&mut status); // 目录原子热更必须生成同修订的新材质批次。
    }
    if state.desired_scene_id.as_ref() != active_scene.scene_id.as_ref() {
        state.desired_scene_id = active_scene.scene_id.clone(); // SceneId只在真实切换场景时克隆，稳定帧不分配String。
        state.mark_dirty(&mut status);
        status.applied_generation = 0; // 未经新场景原子安装前不得沿用旧图完成证据。
    }
    if state.installed_scene_id.is_some()
        && state.installed_scene_id.as_ref() != active_scene.scene_id.as_ref()
    {
        remove_installed_water(&mut commands, &mut state);
        status.applied_generation = 0; // 同场景切换场景也立即撤销上一场景的原子采用证据。
        status.layer_count = 0;
        status.triangle_count = 0;
    }
    let (enabled, visible) = active_scene.scene_id.as_ref().zip(registry.as_ref())
        .map_or((true, true), |(scene, registry)| registry.layer_category_runtime(scene, &manifests, false));
    if state.category_hidden == visible {
        state.category_hidden = !visible;
        if let Some(root) = state.display_root {
            commands.entity(root).try_insert(state.category_visibility());
        }
    }
    let category_disabled = !enabled;
    if state.category_disabled != category_disabled {
        state.category_disabled = category_disabled;
        state.begin_rebuild_transaction(&mut status); // 两向切换都作废并排空在途旧水网。
        if category_disabled {
            state.mask_handles.clear();
            state.mask_asset_ids.clear();
            state.mask_paths.clear();
        }
    }
    if category_disabled {
        if state.installed_scene_id.is_some() {
            remove_installed_water(&mut commands, &mut state);
        }
        state.dirty = false;
        const DETAIL: &str = "场景水域分类已关闭";
        if status.phase != DynamicWaterPhase::Disabled || status.scene_id != active_scene.scene_id
            || status.detail != DETAIL
        {
            status.phase = DynamicWaterPhase::Disabled;
            status.scene_id.clone_from(&active_scene.scene_id);
            status.desired_generation = 0;
            status.applied_generation = 0;
            status.height_binding_revision = [0; 3];
            status.input_draft_revision = None;
            status.layer_count = 0;
            status.triangle_count = 0;
            status.detail = DETAIL.to_owned();
        }
        return;
    }
    let owner_manifest = active_scene.scene_id.as_ref().zip(registry.as_ref())
        .and_then(|(scene, registry)| registry.published_manifest(scene, &manifests));
    let (participation_changed, visibility_changed) = still_water_sources.update(
        &mut state.still_water, active_scene.scene_id.as_ref(), owner_manifest,
    );
    if participation_changed {
        state.begin_rebuild_transaction(&mut status);
        // 关掉的静水先退出物理与画面，其他水体仍保留到完整后续批次就绪。
        let state = &mut *state;
        state.mask_handles.retain(|id, _| state.still_water.enabled(id));
        state.mask_paths.retain(|id, _| state.still_water.enabled(id));
        state.mask_asset_ids = state.mask_handles.values().map(Handle::id).collect();
        for removed in state.installed.extract_if(.., |layer| {
            layer.still_water.as_ref().is_some_and(|layer| !state.still_water.enabled(&layer.id))
        }) {
            removed.retire(&mut commands);
        }
    }
    if visibility_changed {
        for layer in state.installed.iter().filter_map(|layer| layer.still_water.as_ref()) {
            commands.entity(layer.root).try_insert(state.still_water.visibility(&layer.id));
        }
    }
    let independent = active_scene.scene_id.as_ref()
        .and_then(|id| registry.as_deref()?.handles(id))
        .and_then(|handles| manifests.get(&handles.manifest))
        .is_some_and(|manifest| manifest.terrain.kind == SceneTerrainKind::Empty);
    let author = independent.then(|| active_scene.scene_id.as_ref()
        .filter(|_| still_water_sources.frame.instance().is_none()).and_then(|id| root_draft.root_for_scene(id))).flatten();
    let root_revision = author.and_then(|_| active_scene.scene_id.as_ref())
        .and_then(|id| root_draft.root_revision_for_scene(id));
    if independent && status.input_draft_revision != root_revision {
        status.input_draft_revision = root_revision;
        state.mark_dirty(&mut status); // 未保存根R8与水位沿用同一single-flight与迟到拒收门。
    }
    let observed_terrain_generation = if independent { Some(0) } else { active_scene
        .scene_id
        .as_ref()
        .and_then(|scene_id| terrain_cache.target_for(scene_id))
        .map(|terrain| terrain.generation) }; // 零仅表示明确无地形的输入身份，不代表地面或高度Ready。
    if state.terrain_generation != observed_terrain_generation {
        state.terrain_generation = observed_terrain_generation; // 新GLB候选完成后即准备同代隐藏水域，正式切换仍等待共同提交。
        state.mark_dirty(&mut status); // 全部水层必须基于同一新高度代次重建。
    }
    if !state.dirty || state.task.is_some() || state.pending.is_some() {
        return;
    }
    let Some(scene_id) = active_scene.scene_id.clone() else {
        fail_preparation(&mut state, &mut status, "尚未选择动态场景".to_owned());
        return;
    };
    status.scene_id = Some(scene_id.clone());
    let Some(registry) = registry.as_deref() else {
        status.phase = DynamicWaterPhase::Loading;
        status.detail = "场景目录仍在加载".to_owned();
        return;
    };
    let Some(handles) = registry.handles(&scene_id) else {
        fail_preparation(&mut state, &mut status, format!("场景目录不存在{scene_id}"));
        return;
    };
    if manifests.get(&handles.manifest).is_some_and(|manifest| {
        manifest.id == scene_id && matches!(manifest.terrain.kind,SceneTerrainKind::SparseClipmap|SceneTerrainKind::Voxel)
    }) {
        // Clipmap专用系统消费同一dirty/generation事务，但不等待GLB整图高度缓存。
        // 此处仅保证旧GLB批次已撤销，随后同一Update由专用后端准备共享环带水面。
        remove_installed_water(&mut commands, &mut state);
        state.terrain_generation = None;
        return;
    }
    if manifests.get(&handles.manifest).is_some_and(|manifest| {
        manifest.id == scene_id && manifest.terrain.kind != SceneTerrainKind::Empty && !manifest.terrain.kind.supports_spline_water()
    }) {
        remove_installed_water(&mut commands, &mut state);
        state.mask_handles.clear();
    state.mask_asset_ids.clear();
        state.mask_paths.clear();
        state.terrain_generation = None;
        state.dirty = false;
        status.phase = DynamicWaterPhase::Disabled;
        status.desired_generation = 0;
        status.applied_generation = 0;
        status.layer_count = 0;
        status.triangle_count = 0;
        status.detail = format!("场景{scene_id}当前地形路线不支持数据驱动水域");
        return;
    }
    let water_handle = handles.water.as_ref();
    if water_handle.is_none() && author.is_none() {
        remove_installed_water(&mut commands, &mut state);
        state.mask_handles.clear();
    state.mask_asset_ids.clear();
        state.mask_paths.clear();
        state.terrain_generation = if independent { Some(0) } else { None }; // 独立画布保留无地形身份，避免稳定空图反复标脏。
        state.dirty = false;
        status.phase = DynamicWaterPhase::Disabled;
        status.desired_generation = 0; // 未声明水域没有等待中的输入事务。
        status.applied_generation = 0; // Disabled不对保存交接宣称任何水域采用代次。
        status.layer_count = 0;
        status.triangle_count = 0;
        status.detail = format!("场景{scene_id}未声明数据驱动水域");
        return;
    }
    if matches!(
        asset_server.load_state(handles.manifest.id()),
        LoadState::Failed(_)
    ) {
        fail_preparation(
            &mut state,
            &mut status,
            format!("场景{scene_id}清单加载失败，无法取得水面地形参数"),
        );
        return;
    }
    if author.is_none() && water_handle.is_some_and(|handle| matches!(asset_server.load_state(handle.id()), LoadState::Failed(_))) {
        fail_preparation(
            &mut state,
            &mut status,
            format!("场景{scene_id}水域JSON加载失败"),
        );
        return;
    }
    let (Some(manifest), Some(water)) =
        (manifests.get(&handles.manifest), author.map(|author| &author.definition)
            .or_else(|| water_handle.and_then(|handle| waters.get(handle))))
    else {
        status.phase = DynamicWaterPhase::Loading;
        status.detail = format!("场景{scene_id}水域JSON或清单仍在加载");
        return;
    };
    if water.schema_version != SCENE_SCHEMA_VERSION {
        fail_preparation(
            &mut state,
            &mut status,
            format!(
                "场景{scene_id}水域版本{}与运行时版本{}不一致",
                water.schema_version, SCENE_SCHEMA_VERSION
            ),
        );
        return;
    }
    if let Err(error) = water.validate(&scene_id) {
        fail_preparation(&mut state, &mut status, error);
        return;
    }
    if manifest.id != scene_id
        || !manifest.is_data_driven()
        || manifest.world_bounds().is_none()
        || !matches!(manifest.terrain.kind, SceneTerrainKind::Empty)
    {
        fail_preparation(
            &mut state,
            &mut status,
            format!("场景{scene_id}不是有效的动态水域来源清单"),
        );
        return;
    }
    // 此处只剩 Empty 独立根。SparseClipmap 与 Voxel 走分页驱动，GLB 不支持派生水。
    let inputs = match state.prepare_layers(
        &jobs, water, &asset_server, &masks, water_presets.as_deref(), author, false,
    ) {
        Ok(inputs) => inputs,
        Err(WaterPreparation::Loading(detail)) => {
            status.phase = DynamicWaterPhase::Loading;
            status.detail = detail;
            return;
        }
        Err(WaterPreparation::Failed(error)) => {
            fail_preparation(&mut state, &mut status, error);
            return;
        }
    };
    let water_body_count = inputs.len() + water.rivers.len() + water.waterfalls.len();
    state.task = Some((jobs.start)(manifest, water, inputs, state.generation));
    state.dirty = false;
    status.phase = DynamicWaterPhase::Building;
    status.detail =
        format!("正在后台原子构建场景{scene_id}的{water_body_count}个静水、河流与瀑布水体");
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::resources::InstalledDynamicWaterLayer;
    use crate::shared::large_scene::{DynamicWaterCpuInteraction, DynamicWaterMaterial, PaintedWaterSurfaceSpawn};
    use feathrise_scene_content::SceneId;

    fn independent_root_water_fixture() -> (App, SceneId, Handle<SceneManifestAsset>) {
        let map = SceneId::parse("MAP-independent-root-runtime").unwrap();
        let manifest: SceneManifestAsset = serde_json::from_value(serde_json::json!({
            "schema_version": 2, "id": map, "display_name": "无地形静水",
            "runtime_scene": "data_driven", "world_min": [-0.5, -0.5],
            "world_max": [0.5, 0.5], "default_spawn": [0., 2., 0.], "terrains": []
        })).unwrap();
        let layer: feathrise_scene_content::SceneWaterLayer = serde_json::from_value(serde_json::json!({
            "id": "independent", "label": "独立湖泊",
            "mask_source_path": "scenes/MAP-independent-root-runtime/water/lake.r8",
            "mask_texture_path": "scenes/MAP-independent-root-runtime/water/lake.ktx2",
            "resolution": [2, 2], "canvas_bounds": [[-128., -64.], [128., 64.]], "water_level": -3.
        })).unwrap();
        let mut app = App::new();
        feathrise_scene_water::install(&mut app);
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_resource::<Assets<SceneManifestAsset>>().init_resource::<Assets<SceneWaterAsset>>()
            .init_resource::<Assets<SceneWaterMaskAsset>>().init_resource::<Assets<Mesh>>()
            .init_resource::<Assets<DynamicWaterMaterial>>().init_resource::<DynamicTerrainHeightCache>()
            .init_resource::<DynamicWaterState>().init_resource::<DynamicWaterStatus>()
            .init_resource::<DynamicClipmapWaterDraft>().init_resource::<feathrise_scene_core::residency::SceneRuntimeScope>()
            .insert_resource(ActiveDynamicScene { scene_id: Some(map.clone()) })
            .add_systems(Update, prepare_dynamic_water);
        let handle = app.world_mut().resource_mut::<Assets<SceneManifestAsset>>().add(manifest);
        app.insert_resource(feathrise_scene_content::SceneContentRegistry { revision: 1,
            scenes: BTreeMap::from([(map.clone(), feathrise_scene_content::SceneContentHandles {
                manifest: handle.clone(), portals: default(), placements: default(), characters_path: None,
                surface: None, vegetation: None, water: None, boundaries: None,
            })]), ..default() });
        app.world_mut().resource_mut::<DynamicClipmapWaterDraft>().publish_root(super::super::resources::DynamicClipmapWaterDraftSnapshot {
            source_revision: 7,
            definition: SceneWaterAsset { schema_version: feathrise_scene_content::SCENE_SCHEMA_VERSION, scene_id: map.clone(), layers: vec![layer], ..default() },
            sources: BTreeMap::from([("independent".into(), Arc::from([255; 4]))]), masks: default(),
        });
        (app, map, handle)
    }

    #[test]
    fn failed_upload_discards_the_replacement_but_keeps_the_installed_water() {
        check_replacement_ticket(false);
    }

    #[test]
    fn late_upload_success_cannot_replace_water_after_a_newer_draft() {
        check_replacement_ticket(true);
    }

    /// 首批和替换批均走真实准备、造面、隐藏预热与采用。测试只控制回执和草稿修订。
    fn check_replacement_ticket(supersede: bool) {
        use crate::shared::large_scene::WaterGpuUploadReceipts;
        use std::time::{Duration, Instant};

        let (mut app, map, _) = independent_root_water_fixture();
        WaterGpuUploadReceipts::replacement_receipts_for_test(&mut app, supersede);
        app.add_systems(Update, install_dynamic_water.after(prepare_dynamic_water));
        let wait = |app: &mut App, ready: fn(&DynamicWaterState) -> bool| {
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                app.update();
                if ready(app.world().resource::<DynamicWaterState>()) {
                    break;
                }
                let status = app.world().resource::<DynamicWaterStatus>();
                assert!(Instant::now() < deadline && status.phase != DynamicWaterPhase::Failed, "{}", status.detail);
                std::thread::yield_now();
            }
        };
        wait(&mut app, |state| !state.installed.is_empty());
        let state = app.world().resource::<DynamicWaterState>();
        let old_root = state.display_root.unwrap();
        let old_surface = state.installed[0].spawn.entity;
        let old_generation = app.world().resource::<DynamicWaterStatus>().applied_generation;
        let publish = |app: &mut App| {
            let mut draft = app.world_mut().resource_mut::<DynamicClipmapWaterDraft>();
            let mut replacement = draft.root_for_scene(&map).unwrap().clone();
            replacement.source_revision += 1;
            replacement.definition.layers[0].water_level += 1.0;
            draft.publish_root(replacement);
        };
        publish(&mut app);

        let has_ticket = |state: &DynamicWaterState| state.pending.as_ref().is_some_and(|batch| batch.ticket.is_some());
        wait(&mut app, has_ticket);
        let pending = app.world().resource::<DynamicWaterState>().pending.as_ref().unwrap();
        let ticket = pending.ticket.unwrap();
        let warmup = pending.warmup_entities[0];
        let generation = pending.generation;
        assert!(app.world().get_entity(warmup).is_ok());
        if supersede {
            // 已提交的隐藏批次在下一帧返回成功，但届时作者水位已再次变化。
            publish(&mut app);
        }
        app.update();
        let world = app.world();
        let receipts = world.resource::<WaterGpuUploadReceipts>();
        let status = world.resource::<DynamicWaterStatus>();
        if supersede {
            assert!(receipts.is_ready(ticket));
            assert_ne!(status.desired_generation, generation);
        } else {
            assert!(receipts.has_failed(ticket));
            assert_eq!(status.phase, DynamicWaterPhase::Failed);
        }
        assert_eq!(status.applied_generation, old_generation);
        assert_ne!(status.desired_generation, old_generation);
        let state = world.resource::<DynamicWaterState>();
        assert!(state.pending.is_none() && world.get_entity(warmup).is_err());
        assert_eq!(state.display_root, Some(old_root));
        assert_eq!(state.installed[0].spawn.entity, old_surface);
        assert!(world.get::<DynamicWaterCpuInteraction>(old_surface).is_some());

        if supersede {
            let latest = status.desired_generation;
            wait(&mut app, has_ticket);
            // 旧的上传请求也须撤销，新批次只能消费自己的成功回执。
            assert!(!app.world().resource::<WaterGpuUploadReceipts>().is_ready(ticket));
            app.update();
            let status = app.world().resource::<DynamicWaterStatus>();
            assert_eq!(status.phase, DynamicWaterPhase::Ready);
            assert_eq!(status.applied_generation, latest);
            assert_ne!(app.world().resource::<DynamicWaterState>().display_root, Some(old_root));
        }
    }

    #[test]
    fn clipmap_water_handoff_retires_old_root_without_marking_mesh_assets_changed() {
        use bevy::ecs::change_detection::DetectChanges;

        let (mut app, map, manifest) = independent_root_water_fixture();
        app.world_mut().resource_mut::<Assets<SceneManifestAsset>>()
            .get_mut(&manifest).unwrap().terrain.kind = SceneTerrainKind::SparseClipmap;
        let root = app.world_mut().spawn(Visibility::Inherited).id();
        let mut state = app.world_mut().resource_mut::<DynamicWaterState>();
        state.display_root = Some(root);
        state.installed_scene_id = Some(map);
        state.dirty = true;
        drop(state);
        let before = app.world().get_resource_ref::<Assets<Mesh>>().unwrap().last_changed();
        for _ in 0..3 {
            app.update();
            assert_eq!(app.world().get_resource_ref::<Assets<Mesh>>().unwrap().last_changed(), before);
            assert!(app.world().resource::<DynamicWaterState>().display_root.is_none());
            assert!(app.world().get_entity(root).is_err(), "旧水域显示根仍须通过正式路径退役");
        }
    }

    #[test]
    fn independent_root_authoring_starts_formal_builder_without_water_file_or_terrain() {
        let (mut app, map, _) = independent_root_water_fixture();
        app.update();
        assert_eq!(app.world().resource::<DynamicWaterStatus>().phase, DynamicWaterPhase::Building);
        let state = app.world().resource::<DynamicWaterState>();
        assert_eq!(state.terrain_generation, Some(0));
        assert!(state.mask_handles.is_empty(), "未保存独立R8不应请求不存在的磁盘文件");
        let task = app.world_mut().resource_mut::<DynamicWaterState>().task.take().unwrap();
        let (built_scene, _, terrain_generation, result) = bevy::tasks::block_on(task); // 只在测试中等完整纯CPU结果。
        assert_eq!(built_scene, map);
        assert_eq!(terrain_generation, 0);
        assert!(result.unwrap().iter().any(|build| !build.mesh.is_empty()));
    }

    #[test]
    fn still_water_participation_skips_formal_mask_without_blocking_author_build() {
        let (mut app, map, manifest) = independent_root_water_fixture();
        let world = app.world_mut();
        let draft = world.remove_resource::<DynamicClipmapWaterDraft>().unwrap();
        let definition = draft.root_for_scene(&map).unwrap().definition.clone();
        let source = world.resource_mut::<Assets<SceneWaterAsset>>().add(definition);
        world.resource_mut::<feathrise_scene_content::SceneContentRegistry>()
            .scenes.get_mut(&map).unwrap().water = Some(source);
        world.init_resource::<DynamicClipmapWaterDraft>();
        let author_manifest = {
            let mut manifests = world.resource_mut::<Assets<SceneManifestAsset>>();
            let mut manifest = manifests.get_mut(&manifest).unwrap();
            manifest.set_still_water_layer_state(None, "independent", false, false);
            manifest.clone()
        };

        app.update();
        let world = app.world_mut();
        let mut state = world.resource_mut::<DynamicWaterState>();
        assert!(!state.still_water.enabled("independent"));
        assert!(state.mask_handles.is_empty(), "未参与的正式静水无需加载磁盘遮罩");
        let (_, _, _, result) = bevy::tasks::block_on(state.task.take().unwrap());
        assert!(result.unwrap().is_empty(), "合法零水网仍提交，不能给水域失败或关闭代次");

        world.insert_resource(draft);
        SceneManifestAsset::set_still_water_preview_state(world, Some(&author_manifest), Arc::new(BTreeMap::new()));
        app.update();
        let mut state = app.world_mut().resource_mut::<DynamicWaterState>();
        assert_eq!(state.still_water.visibility("independent"), Visibility::Hidden);
        let (_, _, _, result) = bevy::tasks::block_on(state.task.take().unwrap());
        assert!(result.unwrap().iter().any(|build| !build.mesh.is_empty()));
    }

    #[test]
    fn scene_layer_category_disables_formal_water_and_preserves_author_build() {
        let (mut app, map, manifest) = independent_root_water_fixture();
        let world = app.world_mut();
        world.resource_mut::<Assets<SceneManifestAsset>>().get_mut(&manifest).unwrap()
            .set_layer_category_state(false, false, false);
        let root = world.spawn(Visibility::Hidden).id();
        let entity = world.spawn((Visibility::Hidden, ChildOf(root), DynamicWaterCpuInteraction)).id();
        // 模拟切换前已发布的根，执行正式准备系统退役渲染与互动所有权。
        let mut state = world.resource_mut::<DynamicWaterState>();
        state.display_root = Some(root);
        state.category_hidden = true;
        state.installed_scene_id = Some(map.clone());
        state.installed.push(InstalledDynamicWaterLayer {
            still_water: None,
            spawn: PaintedWaterSurfaceSpawn {
                entity, mesh: default(), material: default(),
                additional_meshes: Vec::new(), additional_entities: Vec::new(),
            },
        });
        // 显示分类只恢复所属批次父根，保留被其他作者预览接管的单水面显隐。
        SceneManifestAsset::set_layer_preview_state(world, Some(map.clone()), (true, true), (true, true));
        app.update();
        let world = app.world_mut();
        assert_eq!(world.get::<Visibility>(root), Some(&Visibility::Inherited));
        assert_eq!(world.get::<Visibility>(entity), Some(&Visibility::Hidden));
        SceneManifestAsset::set_layer_preview_state(world, None, (true, true), (true, true));
        app.update();
        let world = app.world_mut();
        assert_eq!(world.resource::<DynamicWaterStatus>().phase, DynamicWaterPhase::Disabled);
        let mut state = world.resource_mut::<DynamicWaterState>();
        assert!(state.installed.is_empty() && state.display_root.is_none());
        assert!(state.candidate_ready_for_terrain(&map, 7, true));
        let obsolete = bevy::tasks::block_on(state.task.take().unwrap()); // 关闭仍保留旧任务槽到完成。
        assert_ne!(obsolete.1, state.generation);
        assert!(world.get_entity(root).is_err());
        assert_eq!(world.get::<Visibility>(entity), Some(&Visibility::Hidden));
        assert!(world.get::<DynamicWaterCpuInteraction>(entity).is_none());

        // 编辑器关闭参与时只隐藏画面，保存仍可取得真实草稿水网的构建和后续采用回执。
        SceneManifestAsset::set_layer_preview_state(app.world_mut(), Some(map.clone()), (false, true), (true, true));
        app.update();
        let world = app.world_mut();
        assert_eq!(world.resource::<DynamicWaterStatus>().phase, DynamicWaterPhase::Building);
        let mut state = world.resource_mut::<DynamicWaterState>();
        assert!(state.category_hidden && !state.category_disabled);
        let (built_scene, _, _, result) = bevy::tasks::block_on(state.task.take().unwrap());
        assert_eq!(built_scene, map);
        assert!(!result.unwrap().is_empty());
    }

    #[test]
    fn shared_builder_keeps_a_blank_explicit_water_layer_as_a_valid_atomic_result() {
        let terrain = PaintedWaterTerrainInput::new(
            Arc::<[u16]>::from(vec![0; 16]), // 空水画布仍提供完整合法派生河床输入。
            [4, 4],                          // 派生网格顶点尺寸与测试世界对应。
            [-2.0, -2.0],                    // 世界XZ最小角。
            [2.0, 2.0],                      // 世界XZ最大角。
            0.0,                             // 零高度对应世界Y零米。
            1.0,                             // 使用一米有效高度量程。
        )
        .expect("空水测试派生高度输入应有效"); // 先建立与正式运行时相同的权威高度封装。
        let mesh = build_painted_water_mesh(
            &[0; 16],     // 作者显式新建但尚未绘制的R8静水层仍合法。
            [4, 4],       // 遮罩尺寸保持最小测试预算以上。
            [-2.0, -2.0], // 与派生高度使用相同世界范围。
            [2.0, 2.0],   // 与派生高度使用相同世界范围。
            &terrain,     // 即使画布为空也不得绕过派生高度接口。
            1.0,          // 有效独立静止水位。
        )
        .expect("空白显式静水画布应构建成功"); // 空结果是成功而不是失败托底。
        assert!(mesh.is_empty());
    }
}
