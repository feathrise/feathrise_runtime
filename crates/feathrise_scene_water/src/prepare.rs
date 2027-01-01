//! 原始遮罩和预设只在请求变化时准备。像素与图片均传递原只读快照或强句柄。
use bevy::{asset::LoadState, prelude::*};
use feathrise_scene_content::{SceneWaterLayer, WaterPresetRegistry};
use feathrise_scene_model::water::{
    FrozenWaterLayer,
    WaterPreparation::{self, Failed, Loading},
    WaterSources, WaterSurfaceDescriptor,
};

/// 复用同一套就绪检查，返回加载中或失败交给各场景自己的代次门处理。
pub(super) fn prepare_dynamic_water(
    input: WaterSources<'_>,
) -> Result<Vec<FrozenWaterLayer>, WaterPreparation> {
    let WaterSources {
        layers,
        enabled,
        asset_server,
        masks,
        presets,
        draft,
        clipmap,
        mask_handles,
        mask_paths,
        mask_asset_ids,
    } = input;
    // Clipmap 试绘只暂借草稿纹理，保留正式遮罩的热更新监听。独立草稿没有磁盘依赖。
    if draft.is_none() || !clipmap {
        let paths = layers
            .iter()
            .filter(|layer| draft.is_none() && enabled(&layer.id))
            .map(|layer| (layer.id.clone(), layer.mask_source_path.clone()))
            .collect::<std::collections::BTreeMap<_, _>>();
        if *mask_paths != paths {
            *mask_handles = paths
                .iter()
                .map(|(id, path)| (id.clone(), asset_server.load(std::path::PathBuf::from(path))))
                .collect();
            *mask_asset_ids = mask_handles.values().map(Handle::id).collect();
            *mask_paths = paths;
        }
    }
    let mut frozen = Vec::with_capacity(layers.len());
    for layer in layers.iter().filter(|layer| enabled(&layer.id)) {
        let descriptor = appearance(layer, presets, asset_server, clipmap)?;
        let id = &layer.id;
        let (pixels, draft_image) = if let Some(draft) = draft {
            let pixels = draft.sources.get(id).ok_or_else(|| {
                Failed(if clipmap {
                    format!("Clipmap静水草稿层{id}缺少R8快照")
                } else {
                    format!("独立静水层{id}缺少完整R8作者源")
                })
            })?;
            let image = if clipmap {
                Some(
                    draft
                        .masks
                        .get(id)
                        .ok_or_else(|| Failed(format!("Clipmap静水草稿层{id}缺少GPU图片")))?
                        .clone(),
                )
            } else {
                None
            };
            (pixels.clone(), image)
        } else {
            let label = if clipmap {
                "Clipmap静水层"
            } else {
                "水域层"
            };
            let handle = mask_handles
                .get(id)
                .ok_or_else(|| Failed(format!("{label}{id}没有R8作者源强句柄")))?;
            if matches!(asset_server.load_state(handle.id()), LoadState::Failed(_)) {
                return Err(Failed(format!("{label}{id}的R8作者源加载失败")));
            }
            let mask = masks
                .get(handle)
                .ok_or_else(|| Loading(format!("正在加载{label}{}的R8作者源", layer.label)))?;
            (mask.shared_pixels(), None)
        };
        let [width, height] = layer.resolution;
        if (width as usize).checked_mul(height as usize) != Some(pixels.len()) {
            return Err(Failed(if clipmap {
                format!("Clipmap静水层{id}的R8尺寸与JSON不一致")
            } else {
                format!(
                    "水域层{id}的R8作者源像素数{}与JSON分辨率{width}×{height}不一致",
                    pixels.len()
                )
            }));
        }
        frozen.push(FrozenWaterLayer {
            layer: layer.clone(),
            descriptor,
            pixels,
            draft_image,
        });
    }
    Ok(frozen)
}

fn appearance(
    layer: &SceneWaterLayer,
    presets: Option<&WaterPresetRegistry>,
    asset_server: &AssetServer,
    clipmap: bool,
) -> Result<WaterSurfaceDescriptor, WaterPreparation> {
    if layer.preset_id.is_empty() {
        return Ok(WaterSurfaceDescriptor::from_layer(layer));
    }
    let presets = presets
        .filter(|presets| presets.revision > 0)
        .ok_or_else(|| {
            let scope = if clipmap { "" } else { "全局" };
            Loading(format!(
                "正在等待静水体{}引用的{scope}水体预设目录",
                layer.label
            ))
        })?;
    let preset = presets.resolve(&layer.preset_id).ok_or_else(|| {
        Failed(format!(
            "静水体{}引用不存在的水体预设{}",
            layer.id, layer.preset_id
        ))
    })?;
    let handles = presets
        .image_handles(&preset.id)
        .ok_or_else(|| Failed(format!("水体预设{}缺少微法线句柄快照", preset.id)))?;
    for (index, handle) in handles.iter().enumerate() {
        let Some(handle) = handle else { continue };
        let slot = || {
            if clipmap {
                String::new()
            } else {
                (index + 1).to_string()
            }
        };
        if matches!(asset_server.load_state(handle.id()), LoadState::Failed(_)) {
            return Err(Failed(format!(
                "水体预设{}的微法线{}加载失败",
                preset.id,
                slot()
            )));
        }
        if !asset_server.is_loaded_with_dependencies(handle.id()) {
            return Err(Loading(format!(
                "正在加载水体预设{}的微法线{}",
                preset.label,
                slot()
            )));
        }
    }
    Ok(WaterSurfaceDescriptor::from_layer_with_preset(
        layer,
        preset,
        handles.clone(),
    ))
}
