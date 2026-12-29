//! 动态 Blade 植被的建筑净空派生与原子密度句柄替换。
//!
//! 【功能设计】每次都从当前植被修订冻结的原始 R8 基础级复制，后台按建筑四边形
//! 保守清零相交纹素格；主线程只登记完成图片并一次替换当前根的全部四级窗口。

use feathrise_scene_core::residency::InstanceQuery; // 实例实体查询只借用当前来源域。
use feathrise_scene_core::residency::{InstanceRes, InstanceResMut}; // 每个子场景借用独立状态，父图保留原资源。
use std::collections::BTreeMap; // 正式层身份确定性映射到唯一派生Image。

use bevy::asset::RenderAssetUsages; // 临时密度需同时保留主世界诊断和渲染上传。
use bevy::image::ImageSampler; // 数值密度继续使用与正式KTX2一致的最近采样。
use bevy::prelude::*; // ECS、Image资产、Vec2与Commands。
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat}; // 单Mip线性R8图片契约。
use bevy::tasks::{AsyncComputeTaskPool, futures::check_ready}; // CPU栅格化离开帧关键路径，主线程只非阻塞轮询。
use feathrise_environment::vegetation::VegetationBladeLayer; // 四个LOD窗口通过正式层ID成组替换。
use feathrise_environment::vegetation::blade::{GpuBladeDensityMap, GpuBladeSourceRevision}; // 密度与真实作者发布版本同边界交给GPU。
use feathrise_scene_model::vegetation::DynamicBladeClearanceJob;

use super::components::DynamicBladeWindow; // 只修改动态场景当前Blade窗口。
use super::resources::{
    DynamicVegetationPhase, DynamicVegetationState, DynamicVegetationStatus,
}; // single-flight身份和完整完成值都归属唯一动态植被事务。
use crate::BuildingVegetationClearanceState; // 正式placement与F12未保存草稿共用来源。

/// 非阻塞推进唯一Blade净空任务，并在完成后替换当前根的全部密度句柄。
#[allow(clippy::too_many_arguments)]
pub(in crate::scenes::dynamic_scene) fn drive_dynamic_blade_clearance(
    jobs: Res<super::VegetationJobs>,
    mut commands: Commands,
    mut images: ResMut<Assets<Image>>,
    windows: InstanceQuery<(Entity, &ChildOf, &VegetationBladeLayer), With<DynamicBladeWindow>>,
    clearances: InstanceRes<BuildingVegetationClearanceState>,
    draft: crate::scenes::dynamic_scene::author_sources::TerrainAuthorRes<super::DynamicBladeDraft>,
    mut state: InstanceResMut<DynamicVegetationState>,
    mut status: InstanceResMut<DynamicVegetationStatus>,
) {
    let snapshot = state
        .scene_id
        .as_ref()
        .and_then(|scene_id| clearances.snapshot_for(scene_id)); // 同图作者快照优先，跨场景来源被公共资源拒绝。
    let clearance_revision = snapshot.as_ref().map_or(0, |snapshot| snapshot.revision);
    let density_revision = state.scene_id.as_ref().and_then(|map| draft.revision_for_scene(map));
    let completed = state.blade_clearance_task.as_mut().and_then(check_ready); // 稳定帧只有一次Option和非阻塞轮询。
    if let Some(result) = completed {
        state.blade_clearance_task = None;
        let completed_identity = state.blade_clearance_task_identity.take();
        match result {
            Ok(build)
                if completed_identity.is_some() // 同根磁盘刷新会撤销旧计算的采用资格，任务仍自然结束。
                    && state.current(build.generation, build.revision)
                    && build.clearance_revision == clearance_revision
                    && match (build.draft_revision, density_revision) {
                        (Some(before), Some(current)) => before <= current,
                        (None, None) => true, _ => false,
                    } =>
            {
                let Some(active_root) = state.active_root else {
                    return; // 根已退役的迟到完成值没有应用目标。
                };
                let mut layer_images = BTreeMap::new(); // 每个正式层只登记一张共享四窗图片。
                for layer in build.layers {
                    let mut image = Image::new(
                        Extent3d {
                            width: layer.resolution[0],  // 严格保持作者基础级宽度。
                            height: layer.resolution[1], // 严格保持作者基础级高度。
                            depth_or_array_layers: 1,    // 普通二维单层纹理。
                        },
                        TextureDimension::D2,   // Blade shader读取texture_2d。
                        layer.density,          // 后台完成Vec直接移入Image。
                        TextureFormat::R8Unorm, // 线性红通道概率，不使用sRGB。
                        RenderAssetUsages::MAIN_WORLD | RenderAssetUsages::RENDER_WORLD, // CPU诊断与GPU上传均可用。
                    );
                    image.sampler = ImageSampler::nearest(); // 与shader最近textureLoad语义保持一致。
                    layer_images.insert(layer.runtime_layer_id, images.add(image)); // 完整图片登记后再改任何窗口。
                }
                // 每层窗口数等于该层 Blade 规格档数；建筑净空只替换当前活动层的全部窗口。
                let current_windows = windows
                    .iter()
                    .filter(|(_, parent, layer)| {
                        parent.parent() == active_root && layer_images.contains_key(&layer.0.0)
                    })
                    .count();
                let expected_windows = status.blade_window_count;
                if expected_windows == 0 || current_windows != expected_windows {
                    status.phase = DynamicVegetationPhase::Failed;
                    status.detail = format!("Blade建筑净空只能定位{current_windows}/{expected_windows}个当前LOD窗口");
                    return; // 使用建根回执核对完整数量；零个匹配窗口不能以0==0取得采用信用。
                }
                let mut replaced = 0usize;
                for (entity, parent, layer) in &windows {
                    if parent.parent() != active_root {
                        continue; // 隐藏候选或旧退役根不接收当前活动结果。
                    }
                    let Some(image) = layer_images.get(&layer.0.0) else {
                        continue; // 非当前完成值正式层保持原绑定。
                    };
                    commands
                        .entity(entity)
                        .insert((GpuBladeDensityMap::new(image.clone()), GpuBladeSourceRevision(build.draft_revision.unwrap_or(0)))); // 同一边界提交真实绑定及来源，后台回读只能证明实际参与Compute的版本。
                    replaced += 1;
                }
                if replaced != expected_windows {
                    status.phase = DynamicVegetationPhase::Failed;
                    status.detail =
                        format!("Blade建筑净空只能定位{replaced}/{expected_windows}个当前LOD窗口");
                    return; // 根结构异常时不把部分替换标记为已采用。
                }
                state.blade_maps_derived = true;
                state.blade_clearance_applied_revision = Some((build.clearance_revision, build.draft_revision)); // 草窗组原子换密度，不重建根。
                status.applied_density_revision = build.draft_revision; // 只在当前根的全部窗口同次绑定后发布，单纯草稿publish不能取得此回执。
            }
            Ok(obsolete) => {
                AsyncComputeTaskPool::get().spawn(async move { drop(obsolete) }).detach();
            }
            Err(error) if completed_identity.is_some_and(|(generation, revision, clearance, density)| {
                state.current(generation, revision) && clearance == clearance_revision && density == density_revision
            }) => {
                status.phase = DynamicVegetationPhase::Failed;
                status.detail = format!("Blade建筑植被净空生成失败：{error}");
                return; // 保留上一完整密度句柄并停止同修订忙重试。
            }
            Err(_) => {}
        }
    }

    if status.phase == DynamicVegetationPhase::Failed
        || state.dirty
        || state.blade_clearance_task.is_some()
        || state.pending.as_ref().is_some_and(|pending| pending.capture.is_some())
        || state.blade_clearance_applied_revision == Some((clearance_revision, density_revision))
    {
        return; // 等待真实来源换代，稳定帧不复制像素或重复提交任务。
    }
    let Some(source) = state.mesh_source.clone() else {
        return; // 当前植被修订尚未与可见根共同采用。
    };
    if !state.current(source.generation, source.revision) || state.active_root.is_none() {
        return; // 候选或退役源不能启动活动窗口派生任务。
    }
    if source.blade_layers.is_empty() {
        state.blade_clearance_applied_revision = Some((clearance_revision, density_revision)); // 无Blade层是常数完成值。
        status.applied_density_revision = density_revision; // 合法空结果也须属于当前源；调用方另核对期望层/窗口，不能凭它证明非空草地。
        return;
    }
    state.blade_clearance_task_identity =
        Some((source.generation, source.revision, clearance_revision, density_revision));
    let job = DynamicBladeClearanceJob {
        source,
        clearance_revision,
        clearances: snapshot.as_ref().map_or_else(
            BuildingVegetationClearanceState::empty_regions,
            |snapshot| snapshot.regions.clone(),
        ), // 每次从完整不可变建筑数组派生。
        draft: state.scene_id.as_ref().and_then(|map| draft.frozen_for_scene(map)),
        draft_revision: density_revision,
    };
    let build_blade_clearance = jobs.mask;
    state.blade_clearance_task =
        Some(AsyncComputeTaskPool::get().spawn(async move { build_blade_clearance(job) })); // 完整像素复制和四边形栅格化均离开主线程。
}

#[cfg(test)]
#[path = "clearance/live_tests.rs"]
mod live_tests;
