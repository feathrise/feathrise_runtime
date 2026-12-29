//! 从同代作者基础级密度和建筑净空快照生成整组临时纹理；不修改任何可见句柄。
use bevy::prelude::Vec2;
use feathrise_scene_content::{BuildingFootprintRect, BuildingWorldQuad};
use feathrise_scene_model::vegetation::{
    DynamicBladeClearanceBuild, DynamicBladeClearanceJob, DynamicBladeClearanceLayerBuild,
};
use std::collections::BTreeMap;

/// 判断两个闭凸四边形是否具有面积或边界交集。
fn quads_intersect(left: BuildingWorldQuad, right: BuildingWorldQuad) -> bool {
    left.overlaps(right)
        || left.corners.iter().any(|point| right.contains(*point))
        || right.corners.iter().any(|point| left.contains(*point)) // SAT接触边界也按净空处理。
}

/// 从原始R8复制并保守清零与任一建筑净空相交的最近采样纹素格。
fn mask_blade_density(
    source: &[u8],
    resolution: [u32; 2],
    world_min: [f32; 2],
    world_max: [f32; 2],
    clearances: &[BuildingWorldQuad],
) -> Result<Vec<u8>, String> {
    let expected = resolution[0] as usize * resolution[1] as usize;
    if resolution[0] == 0 || resolution[1] == 0 || source.len() != expected {
        return Err("Blade建筑净空输入的R8尺寸无效".to_owned()); // 坏源不能生成错位临时图片。
    }
    let minimum = Vec2::from_array(world_min);
    let maximum = Vec2::from_array(world_max);
    if !minimum.is_finite() || !maximum.is_finite() || !minimum.cmplt(maximum).all() {
        return Err("Blade建筑净空输入的世界范围无效".to_owned()); // 除零或NaN不得进入像素换算。
    }
    let mut masked = source.to_vec(); // 每次从不可变原始基础级重建，删除建筑可以完整恢复。
    if clearances.is_empty() {
        return Ok(masked); // 空净空逐字节保留作者值。
    }
    let resolution_vec = Vec2::new(resolution[0] as f32, resolution[1] as f32);
    let maximum_pixel = (resolution_vec - Vec2::ONE).max(Vec2::ZERO);
    let texel_step = Vec2::new(
        if resolution[0] > 1 {
            (maximum.x - minimum.x) / maximum_pixel.x
        } else {
            maximum.x - minimum.x
        },
        if resolution[1] > 1 {
            (maximum.y - minimum.y) / maximum_pixel.y
        } else {
            maximum.y - minimum.y
        },
    ); // shader使用round映射，因此内部纹素各覆盖相邻中心之间的半格。
    for clearance in clearances {
        let bounds = clearance.aabb(); // 先把候选像素限制到建筑世界AABB。
        if bounds.max.x < minimum.x
            || bounds.max.y < minimum.y
            || bounds.min.x > maximum.x
            || bounds.min.y > maximum.y
        {
            continue; // 完全位于密度世界外的净空不应误清边缘纹素。
        }
        let pixel_min = ((((bounds.min - minimum) / (maximum - minimum)) * maximum_pixel - Vec2::splat(0.5))
            .floor())
        .clamp(Vec2::ZERO, maximum_pixel);
        let pixel_max = ((((bounds.max - minimum) / (maximum - minimum)) * maximum_pixel + Vec2::splat(0.5))
            .ceil())
        .clamp(Vec2::ZERO, maximum_pixel);
        let start_x = pixel_min.x as u32;
        let start_z = pixel_min.y as u32;
        let end_x = pixel_max.x as u32;
        let end_z = pixel_max.y as u32;
        for z in start_z..=end_z {
            for x in start_x..=end_x {
                let center = Vec2::new(
                    if resolution[0] > 1 {
                        minimum.x + x as f32 * texel_step.x
                    } else {
                        (minimum.x + maximum.x) * 0.5
                    },
                    if resolution[1] > 1 {
                        minimum.y + z as f32 * texel_step.y
                    } else {
                        (minimum.y + maximum.y) * 0.5
                    },
                );
                let half_extents = texel_step * 0.5 + Vec2::splat(0.001); // 轻微外扩让边界草也稳定落入净空。
                let texel = BuildingWorldQuad::from_local_rect(
                    BuildingFootprintRect {
                        center: [0.0, 0.0],                    // 世界中心通过translation单独传入。
                        half_extents: half_extents.to_array(), // 最近采样单元的保守半尺寸。
                    },
                    [center.x, 0.0, center.y], // 二维Z存入世界translation第三轴。
                    0.0,                       // 纹素格始终轴对齐。
                    [1.0; 3],                  // 世界尺寸已经完整计算，不再缩放。
                );
                if quads_intersect(*clearance, texel) {
                    masked[(z * resolution[0] + x) as usize] = 0; // 黑纹素乘任何增益仍严格不生草。
                }
            }
        }
    }
    Ok(masked)
}

/// 在CPU池中为全部Blade层生成同一净空修订的完成值。
pub(super) fn build_blade_clearance(
    job: DynamicBladeClearanceJob,
) -> Result<DynamicBladeClearanceBuild, String> {
    let latest = job
        .draft
        .as_ref()
        .map(|draft| {
            draft
                .definition
                .layers
                .iter()
                .filter(|layer| layer.kind == feathrise_scene_content::SceneVegetationKind::Blade)
                .map(|layer| {
                    let id = layer.runtime_layer_id.ok_or("Blade作者层缺少运行时身份")?;
                    let density = draft.sources.get(&layer.id).ok_or("Blade作者层缺少完整密度")?;
                    Ok((id, (layer.resolution, density)))
                })
                .collect::<Result<BTreeMap<_, _>, String>>()
        })
        .transpose()?; // 描述索引与密度选择都在worker完成，不在输入帧扫描或复制像素。
    let mut layers = Vec::with_capacity(job.source.blade_layers.len());
    for layer in &job.source.blade_layers {
        let density = if let Some(latest) = &latest {
            let &(resolution, density) = latest
                .get(&layer.runtime_layer_id)
                .ok_or("Blade草窗布局与作者输出不一致")?;
            if resolution != layer.resolution {
                return Err("Blade密度尺寸与当前草窗不一致".into());
            }
            density
        } else {
            &layer.density
        };
        layers.push(DynamicBladeClearanceLayerBuild {
            runtime_layer_id: layer.runtime_layer_id, // 完成值保留正式层身份。
            resolution: layer.resolution,             // 主线程据此建立单MipImage。
            density: mask_blade_density(
                density,
                layer.resolution,
                job.source.world_min,
                job.source.world_max,
                &job.clearances,
            )?, // 任一层坏输入拒绝整份结果，不混用不同净空修订。
        });
    }
    Ok(DynamicBladeClearanceBuild {
        generation: job.source.generation,          // 迟到场景结果门。
        revision: job.source.revision,              // 迟到植被结果门。
        clearance_revision: job.clearance_revision, // 迟到建筑结果门。
        draft_revision: job.draft_revision,
        layers, // 全部层共同完成。
    })
}

#[cfg(test)]
mod tests {
    use super::*; // 纯栅格测试不建立Bevy App或GPU资源。

    fn clearance() -> BuildingWorldQuad {
        BuildingWorldQuad::from_local_rect(
            BuildingFootprintRect {
                center: [0.0, 0.0],       // 建筑净空以世界根为中心。
                half_extents: [1.0, 1.0], // 只覆盖四乘四纹理中心附近。
            },
            [2.0, 0.0, 2.0], // 四米见方世界中的中心位置。
            45.0,            // 旋转证明不是只按轴对齐范围清零。
            [1.0; 3],        // 单位缩放。
        )
    }

    #[test]
    fn blade_mask_clears_intersecting_texels_without_mutating_original_r8() {
        let source = vec![255_u8; 25]; // 五乘五作者基础级完整非零。
        let original = source.clone(); // 冻结调用前内容证明不被原地改写。
        let masked = mask_blade_density(&source, [5, 5], [0.0, 0.0], [4.0, 4.0], &[clearance()])
            .expect("合法R8与净空应生成派生图");
        assert_eq!(source, original); // 原始作者R8保持逐字节不变。
        assert_eq!(masked[2 * 5 + 2], 0); // 建筑中心纹素严格清零。
        assert_eq!(masked[0], 255); // 远离建筑的外部纹素保持作者概率。
    }

    #[test]
    fn empty_blade_clearance_restores_exact_original_density() {
        let source = (0_u8..25).collect::<Vec<_>>(); // 非均匀值可证明逐字节恢复。
        let masked = mask_blade_density(&source, [5, 5], [0.0, 0.0], [4.0, 4.0], &[])
            .expect("空净空仍应产生完整完成值");
        assert_eq!(masked, source); // 删除最后建筑后从原始R8完整重建。
    }
}
