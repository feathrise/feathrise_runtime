//! 作者与运行时共用的体积显示派生：有界IO冻结，计算池派生LOD和材质属性。
use bevy::tasks::AsyncComputeTaskPool;
use feathrise_terrain::volume::sparse::paged::*;
use std::sync::atomic::AtomicU64;
use std::{path::Path, sync::Arc};
use feathrise_scene_model::volume::{VolumeDisplayBuild, VolumePayload};

/// 调用方必须持有唯一IO槽；内部计算串行等待，不生成隐藏后台队列。
pub async fn build_volume_display<F: From<VolumePayload<VolumeFieldSnapshot>>>(
    objects: &Path,
    source: &PagedVolume,
    foci: &[[f32; 3]],
    lods: Arc<[VolumeDisplayLod]>,
) -> Result<VolumeDisplayBuild<F>, String> {
    build_volume_display_with_progress(objects, source, foci, lods, None).await
}
pub(super) async fn build_volume_display_with_progress<F: From<VolumePayload<VolumeFieldSnapshot>>>(
    objects: &Path,
    source: &PagedVolume,
    foci: &[[f32; 3]],
    lods: Arc<[VolumeDisplayLod]>,
    progress: Option<Arc<AtomicU64>>,
) -> Result<VolumeDisplayBuild<F>, String> {
    let mut error = String::new();
    for radius in (1..=4).rev() {
        let resident = match load_display_volume_at_foci_with_progress(
            objects,
            source,
            foci,
            radius,
            progress.clone(),
        )
        .await
        {
            Ok(v) => v,
            Err(e) if is_residency_budget_error(&e) => {
                error = e;
                continue;
            }
            Err(e) => return Err(e),
        };
        let Some(input) = resident.mesh else {
            return Ok(VolumeDisplayBuild {
                meshes: Vec::new(),
                footprint: resident.footprint,
                fields: VolumePayload::<VolumeFieldSnapshot>::default().into(),
            });
        };
        // 先冻结细网格所覆盖作者块，LOD简化后仍保留洞内种植点与原始高度。
        let field_source = source.clone();
        let field_foci = foci.to_vec();
        let (input, plan) = AsyncComputeTaskPool::get()
            .spawn(async move {
                let plan = plan_surface_fields(
                    &field_source,
                    &input.positions,
                    &field_foci,
                    radius as u32,
                );
                (input, plan)
            })
            .await;
        let bytes = match read_surface_fields(objects, source, plan) {
            Ok(bytes) => bytes,
            Err(e) if is_residency_budget_error(&e) => {
                error = e;
                continue;
            }
            Err(e) => return Err(e),
        };
        let field_source = source.clone();
        let fields = match AsyncComputeTaskPool::get()
            .spawn(async move { decode_surface_fields(&field_source, bytes) })
            .await
        {
            Ok(fields) => Arc::new(fields),
            Err(e) if is_residency_budget_error(&e) => {
                error = e;
                continue;
            }
            Err(e) => return Err(e),
        };
        let field_view = fields.clone();
        let foci = foci.to_vec();
        let lods = lods.clone();
        let protected = (radius as f32 + 1.0) * source.extent();
        let result = AsyncComputeTaskPool::get()
            .spawn(async move {
                let input = apply_display_lods(input, &lods, &foci, protected)?;
                super::chunks::build_meshes(input, &field_view)
                .and_then(|meshes| {
                    let buffer =
                        feathrise_environment::terrain_surface::build_volume_fields_with_puddles(
                            field_view.cell_size,
                            field_view
                                .iter_samples() // 洞壁和顶面可共用一个格键，两面的作者字段都要进入显示表。
                                .map(|s| (s.position, s.normal, s.surface.as_slice(), s.puddles)),
                        )?;
                    Ok((meshes, buffer))
                })
            })
            .await;
        match result {
            Ok((meshes, buffer)) => {
                return Ok(VolumeDisplayBuild {
                    meshes,
                    footprint: resident.footprint,
                    fields: (fields, Arc::new(std::sync::Mutex::new(Some(buffer)))).into(),
                });
            }
            Err(e) if is_residency_budget_error(&e) => error = e,
            Err(e) => return Err(e),
        }
    }
    Err(format!("体积显示局部驻留失败：{error}"))
}
