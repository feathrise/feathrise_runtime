//! 动态场景绘制水域的R8快照、可选真实河床输入冻结、single-flight构建和原子采用系统。

use feathrise_scene_core::residency::{InstanceRes, InstanceResMut}; // 每个子场景借用独立状态，父图保留原资源。
use std::collections::BTreeMap; // JSON层ID与R8作者源路径保持确定顺序。

#[cfg(test)]
use std::sync::Arc; // 纯构建回归创建最小共享量化高度测试输入。

#[cfg(test)]
use crate::shared::large_scene::build_painted_water_mesh;
use crate::shared::large_scene::PaintedWaterTerrainInput;
use bevy::asset::LoadState; // JSON与R8作者源异步加载状态。
use bevy::prelude::*; // ECS、Assets和日志。
use bevy::tasks::AsyncComputeTaskPool; // 遮罩降采样、岸距和索引生成离开帧关键路径。
use feathrise_scene_content::{
    ActiveDynamicScene, SCENE_SCHEMA_VERSION, SceneManifestAsset, SceneTerrainKind,
    SceneWaterAsset, SceneWaterMaskAsset, WaterPresetRegistry,
}; // 当前SceneId、目录强句柄、水域作者资产与动态地形清单。 // 安装批次复用正式GPU水材质；纯测试锁定空白新场景的合法结果。

use super::build::{DynamicWaterBuildInput, build_dynamic_water_network};
use super::resources::{DynamicClipmapWaterDraft, DynamicWaterPhase, DynamicWaterState, DynamicWaterStatus};
use super::runtime_batch::freeze_spline_water_network; // 三类作者值冻结和分帧GPU采用不继续膨胀系统编排文件。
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

/// 冻结清单、完整R8与作者值后提交唯一后台任务；旧地形水另需同代真实河床，独立根水无需高度。
#[allow(clippy::too_many_arguments)]
pub(crate) fn prepare_dynamic_water(
    mut commands: Commands,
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
    let (terrain, terrain_generation) = if independent { (None, 0) } else {
    let Some(terrain_ready) = terrain_cache.target_for(&scene_id) else {
        status.phase = DynamicWaterPhase::Loading; // 保留上一完整水面并等待GLB派生任务完成。
        status.detail = format!("正在等待场景{scene_id}从GLB生成内存河床高度");
        return;
    };
    if terrain_ready.spec.resolution != manifest.terrain.resolution
        || terrain_ready.spec.world_min != manifest.world_min
        || terrain_ready.spec.world_max != manifest.world_max
        || terrain_ready.spec.base_height != manifest.terrain.base_height
        || terrain_ready.spec.height_scale != manifest.terrain.height_scale
    {
        fail_preparation(
            &mut state,
            &mut status,
            format!("场景{scene_id}当前GLB派生高度与清单采样规格不一致"),
        );
        return;
    }
    let expected_height_count = (manifest.terrain.resolution[0] as usize)
        .checked_mul(manifest.terrain.resolution[1] as usize); // 防止损坏尺寸乘法溢出后误接半张派生高度网格。
    if expected_height_count != Some(terrain_ready.heights.len()) {
        fail_preparation(
            &mut state,
            &mut status,
            format!(
                "场景{scene_id}的内存高度样本数{}与清单分辨率{}×{}不一致",
                terrain_ready.heights.len(),
                manifest.terrain.resolution[0],
                manifest.terrain.resolution[1]
            ),
        );
        return;
    }
    let terrain = match PaintedWaterTerrainInput::new(
        terrain_ready.heights.clone(), // O(1)冻结一份Arc供本批全部层共享。
        manifest.terrain.resolution,   // 权威内存高度顶点尺寸来自同一清单修订。
        manifest.world_min,            // 采样端点与水域世界范围完全一致。
        manifest.world_max,            // 采样端点与水域世界范围完全一致。
        manifest.terrain.base_height,  // u16零值映射到正式世界Y。
        manifest.terrain.height_scale, // u16最大值映射到正式米制量程。
    ) {
        Ok(terrain) => terrain, // 只有完整受检输入才能进入后台水面批次。
        Err(error) => {
            fail_preparation(
                &mut state,
                &mut status,
                format!("场景{scene_id}的GLB派生水面输入无效：{error}"),
            );
            return;
        }
    };
    (Some(terrain), terrain_ready.generation) // 完成值携带真实GLB派生代次，安装前再次核对。
    };
    let paths = if author.is_some() { BTreeMap::new() } else { water
        .layers
        .iter()
        .filter(|layer| state.still_water.enabled(&layer.id))
        .map(|layer| (layer.id.clone(), layer.mask_source_path.clone()))
        .collect::<BTreeMap<_, _>>() };
    if paths != state.mask_paths {
        state.mask_handles = paths
            .iter()
            .map(|(layer_id, path)| {
                (
                    layer_id.clone(),
                    asset_server.load::<SceneWaterMaskAsset>(path.clone()),
                )
            })
            .collect();
        state.mask_asset_ids = state.mask_handles.values().map(Handle::id).collect();
        state.mask_paths = paths;
    }
    let mut inputs = Vec::with_capacity(water.layers.len());
    for layer in &water.layers {
        if !state.still_water.enabled(&layer.id) { continue; }
        let descriptor = if layer.preset_id.is_empty() {
            crate::shared::large_scene::WaterSurfaceDescriptor::from_layer(layer)
        } else {
            let Some(presets) = water_presets.as_deref().filter(|value| value.revision > 0) else {
                status.phase = DynamicWaterPhase::Loading;
                status.detail = format!("正在等待静水体{}引用的全局水体预设目录", layer.label);
                return;
            };
            let Some(preset) = presets.resolve(&layer.preset_id) else {
                fail_preparation(
                    &mut state,
                    &mut status,
                    format!("静水体{}引用不存在的水体预设{}", layer.id, layer.preset_id),
                );
                return;
            };
            let Some(handles) = presets.image_handles(&preset.id) else {
                fail_preparation(
                    &mut state,
                    &mut status,
                    format!("水体预设{}缺少微法线句柄快照", preset.id),
                );
                return;
            };
            for (index, handle) in handles
                .iter()
                .enumerate()
                .filter_map(|(index, value)| value.as_ref().map(|handle| (index, handle)))
            {
                if matches!(asset_server.load_state(handle.id()), LoadState::Failed(_)) {
                    fail_preparation(
                        &mut state,
                        &mut status,
                        format!("水体预设{}的微法线{}加载失败", preset.id, index + 1),
                    );
                    return;
                }
                if !asset_server.is_loaded_with_dependencies(handle.id()) {
                    status.phase = DynamicWaterPhase::Loading;
                    status.detail =
                        format!("正在加载水体预设{}的微法线{}", preset.label, index + 1);
                    return;
                }
            }
            crate::shared::large_scene::WaterSurfaceDescriptor::from_layer_with_preset(
                layer,
                preset,
                handles.clone(),
            )
        };
        let source = if let Some(author) = author {
            let Some(source) = author.sources.get(&layer.id) else {
                fail_preparation(&mut state, &mut status, format!("独立静水层{}缺少完整R8作者源", layer.id));
                return;
            };
            source.clone() // 只克隆Arc；在途根草稿不请求尚未保存的正式raw文件。
        } else {
        let Some(handle) = state.mask_handles.get(&layer.id) else {
            fail_preparation(
                &mut state,
                &mut status,
                format!("水域层{}没有R8作者源强句柄", layer.id),
            );
            return;
        };
        if matches!(asset_server.load_state(handle.id()), LoadState::Failed(_)) {
            fail_preparation(
                &mut state,
                &mut status,
                format!("水域层{}的R8作者源加载失败", layer.id),
            );
            return;
        }
        let Some(mask) = masks.get(handle) else {
            status.phase = DynamicWaterPhase::Loading;
            status.detail = format!("正在加载水域层{}的R8作者源", layer.label);
            return;
        };
        mask.shared_pixels()
        };
        let expected = (layer.resolution[0] as usize).checked_mul(layer.resolution[1] as usize); // 即使正式校验已限尺寸，这里仍拒绝乘法截断。
        if expected != Some(source.len()) {
            fail_preparation(
                &mut state,
                &mut status,
                format!(
                    "水域层{}的R8作者源像素数{}与JSON分辨率{}×{}不一致",
                    layer.id,
                    source.len(),
                    layer.resolution[0],
                    layer.resolution[1]
                ),
            );
            return;
        }
        inputs.push(DynamicWaterBuildInput {
            layer: layer.clone(),
            mask: source, // Update只克隆Arc；整张R8不再从Image CPU基础Mip深拷贝。
            descriptor,
        });
    }
    let generation = state.generation;
    let task_scene_id = scene_id.clone();
    let world_min = manifest.world_min; // 后台闭包不借用主世界清单资产。
    let world_max = manifest.world_max; // 全部水层在同一场景范围内原子构建。
    let (rivers, waterfalls) = freeze_spline_water_network(water); // 河流与瀑布控制点在同一受检水JSON代次冻结。
    let water_body_count = inputs.len() + rivers.len() + waterfalls.len(); // 状态同时报告参与的静水、河流和瀑布总数。
    state.task = Some(AsyncComputeTaskPool::get().spawn(async move {
        let result = build_dynamic_water_network(
            inputs,     // 全部R8静水层共享同一份GLB派生高度快照。
            rivers,     // 三维河流在相同single-flight任务内构建。
            waterfalls, // 瀑布幕布在相同single-flight任务内构建。
            world_min,  // 静水层使用同一场景世界最小角。
            world_max,  // 静水层使用同一场景世界最大角。
            terrain,    // CPU高度Arc只冻结一次并由全部静水层共享。
        );
        (task_scene_id, generation, terrain_generation, result) // 完整身份随纯数据完成值返回主线程。
    }));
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
