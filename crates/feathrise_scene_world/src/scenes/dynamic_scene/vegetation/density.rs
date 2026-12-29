//! 磁盘植被仅借用正式 Image 的基础 Mip，不能抢走 RenderAsset 仍需的像素。
use bevy::{prelude::*, tasks::AsyncComputeTaskPool};
use feathrise_scene_content::SceneVegetationKind;
use feathrise_scene_model::vegetation::{CapturedDensity, FrozenDensities};

use super::{
    VegetationJobs,
    helpers::r8_base,
    resources::{DynamicVegetationLayerAssets, DynamicVegetationState, VegetationOutput},
};

// 沿用 GLB 地形捕获的单次字节预算。所有层共用，大小只改变准备帧数。
const CAPTURE_BYTES: usize = 512 * 1024;

#[cfg_attr(test, derive(Clone))]
#[derive(Default)]
pub(super) struct DensityCapture {
    loaded: bool,
    pub(super) submitted: bool,
    // 初载读取全部层。仅磁盘 Blade 的热更按当前窗组顺序捕获，Mesh 继续使用原块。
    blades: Option<Vec<usize>>,
    layer: usize,
    inputs: Vec<CapturedDensity>,
}

impl DensityCapture {
    fn step(
        &mut self,
        layers: &[DynamicVegetationLayerAssets],
        images: &Assets<Image>,
        mut budget: usize,
    ) -> Result<bool, String> {
        while let Some(layer) = match &self.blades {
            Some(indices) => indices.get(self.layer).map(|&index| &layers[index]),
            None => layers.get(self.layer),
        } {
            if budget == 0 {
                return Ok(false);
            }
            let Some(image) = images.get(&layer.density) else {
                return Ok(false);
            };
            let definition = &layer.definition;
            let label = format!("植被层{}密度", definition.id);
            let source = r8_base(image, definition.resolution, &label)?;
            if self.inputs.len() == self.layer {
                let mesh_profile =
                    if definition.kind == SceneVegetationKind::Mesh {
                        Some(definition.runtime_profile.clone().ok_or_else(|| {
                            format!("植被层{}缺少正式Mesh profile", definition.id)
                        })?)
                    } else {
                        None
                    };
                // 只预留未初始化容量，后续追加时也不会触发已捕获整段的扩容复制。
                let mut pixels = Vec::new();
                pixels
                    .try_reserve_exact(source.len())
                    .map_err(|error| format!("{label}无法预留内存：{error}"))?;
                self.inputs.push(CapturedDensity {
                    mesh_profile,
                    pixels,
                });
            }
            let pixels = &mut self.inputs[self.layer].pixels;
            let take = (source.len() - pixels.len()).min(budget);
            pixels.extend_from_slice(&source[pixels.len()..][..take]);
            budget -= take;
            if pixels.len() == source.len() {
                self.layer += 1;
            }
        }
        Ok(true)
    }
}

pub(super) fn refreshing(state: &DynamicVegetationState) -> bool {
    state.pending.as_ref().and_then(|p| p.capture.as_ref()).is_some_and(|c| c.blades.is_some())
}

/// 只有当前正式根的纯 Blade 原图变化才能复用窗口。其余变化仍走完整植被修订。
pub(super) fn refresh_blades(state: &mut DynamicVegetationState) -> bool {
    let Some(source) = state.mesh_source.as_ref() else { return false };
    if state.dirty || state.active_root.is_none() || state.draft_revision.is_some()
        || !state.current(source.generation, source.revision) {
        return false;
    }
    let Some(pending) = state.pending.as_mut() else { return false };
    let indices: Vec<_> = pending.layers.iter().enumerate()
        .filter_map(|(i, layer)| (layer.definition.kind == SceneVegetationKind::Blade).then_some(i))
        .collect();
    if source.generation != pending.generation || source.revision != pending.revision
        || indices.len() != source.blade_layers.len()
        || indices.iter().zip(&source.blade_layers).any(|(&index, active)| {
            let layer = &pending.layers[index];
            layer.in_memory_density || layer.definition.runtime_layer_id != Some(active.runtime_layer_id)
                || layer.definition.resolution != active.resolution
        })
    {
        return false;
    }
    pending.capture = Some(DensityCapture { loaded: true, blades: Some(indices), ..default() });
    pending.density_events = None;
    state.blade_clearance_task_identity = None;
    true
}

/// 连续 Modified 可以在同一根修订内重置游标。旧任务仍占唯一槽，只有当前游标已经
/// 完整提交过数据才能接收结果。未提交的新游标不能误收上一次的完成值。
pub(super) fn adopt(
    state: &mut DynamicVegetationState,
    generation: u32,
    revision: u32,
    frozen: FrozenDensities,
) -> Result<(), String> {
    let Some(pending) = state.pending.as_mut() else { return Ok(()) };
    let Some(capture) = &pending.capture else { return Ok(()) };
    if pending.generation != generation || pending.revision != revision
        || capture.layer != capture.blades.as_ref().map_or(pending.layers.len(), Vec::len) {
        return Ok(());
    }
    if capture.layer != frozen.layers.len() {
        return Err("植被密度冻结层数与本次清单不匹配".into());
    }
    if let Some(indices) = &capture.blades {
        let source = state.mesh_source.as_mut().ok_or("磁盘 Blade 刷新缺少活动根")?;
        if source.blade_layers.len() != indices.len() || frozen.layers.iter().any(Option::is_none) {
            return Err("磁盘 Blade 刷新缺少完整密度".into());
        }
        let active = std::sync::Arc::make_mut(source);
        for ((&index, layer), pixels) in indices.iter().zip(&mut active.blade_layers).zip(frozen.layers) {
            let pixels = pixels.expect("整批密度已核实");
            pending.layers[index].source_density = Some(pixels.clone());
            layer.density = pixels;
        }
        pending.density_events = None;
        // 从未使用净空的窗口仍直接绑定正式 Image，保持 RenderAsset 原位更新。
        if state.blade_maps_derived {
            state.blade_clearance_applied_revision = None;
        }
    } else {
        for (layer, density) in pending.layers.iter_mut().zip(frozen.layers) {
            layer.source_density = density;
        }
        pending.required_mesh_profiles = frozen.required_mesh_profiles;
    }
    pending.capture = None;
    Ok(())
}

pub(super) fn advance(
    state: &mut DynamicVegetationState,
    images: &Assets<Image>,
    jobs: &VegetationJobs,
    events: &Messages<AssetEvent<Image>>,
) -> Result<(), String> {
    let pending = state.pending.as_mut().expect("已核对待采用修订");
    let capture = pending.capture.as_mut().expect("只有磁盘层进入捕获");
    if !capture.loaded {
        // 让正式首载的 Added / LoadedWithDependencies 先在 PostUpdate 刷出，再建立本批水位。
        capture.loaded = true;
        return Ok(());
    }
    pending
        .density_events
        .get_or_insert_with(|| events.get_cursor_current());
    if capture.step(&pending.layers, images, CAPTURE_BYTES)? {
        capture.submitted = true;
        let inputs = std::mem::take(&mut capture.inputs);
        let (generation, revision) = (pending.generation, pending.revision);
        let density = jobs.density;
        state.task = Some(AsyncComputeTaskPool::get().spawn(async move {
            Ok(VegetationOutput::Density {
                generation,
                revision,
                frozen: density(inputs),
            })
        }));
    }
    Ok(())
}

/// 原有驻留观察负责跨帧及子场景回放。这里补观察之后、实际消费之前到达的同句柄消息。
pub(super) fn invalidated(
    state: &mut DynamicVegetationState,
    events: &Messages<AssetEvent<Image>>,
) -> bool {
    let Some(pending) = state.pending.as_mut() else {
        return false;
    };
    let Some(cursor) = pending.density_events.as_mut() else {
        return false;
    };
    // 暂停或姿态切换可能跨过消息保留区间。仅半成品需要从头捕获，完整源等待原型期间
    // 仍由驻留失效日志和当前消息负责，不能因无关的全局图集流量反复废弃整个修订。
    if pending.capture.is_some() && cursor.missed_messages(events) != 0 {
        return true;
    }
    cursor.read(events).any(|event| {
        !matches!(event, AssetEvent::Unused { .. })
            && pending
                .layers
                .iter()
                .any(|layer| layer.density.id() == super::helpers::event_asset_id(event))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::render::render_resource::TextureFormat;

    fn blade() -> (Assets<Image>, DynamicVegetationLayerAssets) {
        let mut images = Assets::<Image>::default();
        let mut image = Image::default();
        image.texture_descriptor.format = TextureFormat::R8Unorm;
        image.texture_descriptor.size.width = 2;
        image.texture_descriptor.size.height = 2;
        image.texture_descriptor.mip_level_count = 2;
        image.data = Some(vec![1, 2, 3, 4, 255]);
        let layer = DynamicVegetationLayerAssets {
            source_density: None,
            in_memory_density: false,
            definition: serde_json::from_value(serde_json::json!({
                "id":"grass","label":"草","kind":"blade","runtime_profile":"hn01_ordinary_grass",
                "runtime_layer_id":1,"asset_path":"grass.glb","density_source_path":"grass.r8",
                "density_texture_path":"grass.ktx2","resolution":[2,2],"spacing_meters":1,
                "scale_range":[1,1],"max_instances":4,"seed":1
            }))
            .unwrap(),
            density: images.add(image),
            blade_profile: None,
            blade_meshes: None,
            blade_profile_bank: None,
        };
        (images, layer)
    }

    #[test]
    fn one_budget_spans_layers_and_stops_before_lower_mips() {
        let (mut images, layer) = blade();
        let layers = [layer.clone(), layer];
        let mut capture = DensityCapture::default();
        assert!(!capture.step(&layers, &images, 0).unwrap());
        assert!(capture.inputs.is_empty());
        assert!(!capture.step(&layers, &images, 5).unwrap());
        assert_eq!(capture.inputs[0].pixels, [1, 2, 3, 4]);
        assert_eq!(capture.inputs[1].pixels, [1]);
        assert!(capture.step(&layers, &images, 3).unwrap());
        assert_eq!(capture.inputs[1].pixels, [1, 2, 3, 4]);
        let handle = &layers[1].density;
        let mut failed = DensityCapture::default();
        assert!(!failed.step(&layers, &images, 5).unwrap());
        images.get_mut(handle).unwrap().data = Some(vec![1]);
        assert!(failed.step(&layers, &images, 3).is_err());
        assert_eq!(failed.inputs[1].pixels, [1], "损坏源不能补齐或采用部分结果");
    }

    #[test]
    fn density_capture_reports_real_batch_bytes_and_elapsed() {
        let (mut images, mut layer) = blade();
        let [width, height] = [2048, 4097];
        layer.definition.resolution = [width, height];
        let total = (width * height) as usize;
        {
            let mut image = images.get_mut(&layer.density).unwrap();
            image.texture_descriptor.size.width = width;
            image.texture_descriptor.size.height = height;
            image.texture_descriptor.mip_level_count = 1;
            image.data = Some(vec![143; total]);
        }
        let layers = [layer];
        let mut capture = DensityCapture::default();
        let mut steps = Vec::new();
        let mut copied = 0;
        loop {
            let start = std::time::Instant::now();
            let done = capture.step(&layers, &images, CAPTURE_BYTES).unwrap();
            let elapsed = start.elapsed();
            let current = capture.inputs[0].pixels.len();
            let delta = current - copied;
            assert!((1..=CAPTURE_BYTES).contains(&delta));
            steps.push((delta, elapsed.as_micros()));
            copied = current;
            if done {
                break;
            }
        }
        assert_eq!(copied, total);
        assert_eq!(steps.len(), total.div_ceil(CAPTURE_BYTES));
        assert_eq!(capture.inputs[0].pixels.last(), Some(&143));
        println!("植被基础级捕获，每次字节与微秒 {steps:?}");
    }
}
