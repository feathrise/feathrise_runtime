//! 后台冻结植被层和生成单块候选；建筑净空始终派生自原始作者源。
use bevy::prelude::{Vec2, Vec3};
use feathrise_scene_content::{
    BuildingWorldQuad, SceneVegetationInstanceTransform, generate_vegetation_instances_in_region,
};
use feathrise_scene_model::vegetation::{
    CapturedDensity, DynamicMeshChunkJob, DynamicMeshLayerBuild, DynamicVegetationBuild,
    DynamicVegetationBuildJob, DynamicVegetationGroundSource, FrozenDensities, MeshChunkInstances,
    ProjectChunk, VegetationLayerInput,
};

/// 只在后台检查完整基础级并冻结共享源。同一原型有非零层时沿用原来的整组参与规则。
pub(super) fn freeze_densities(inputs: Vec<CapturedDensity>) -> FrozenDensities {
    let required_mesh_profiles = inputs
        .iter()
        .filter_map(|layer| {
            let profile = layer.mesh_profile.as_ref()?;
            layer
                .pixels
                .iter()
                .any(|&value| value != 0)
                .then(|| profile.clone())
        })
        .collect::<std::collections::BTreeSet<_>>();
    let layers = inputs
        .into_iter()
        .map(|layer| {
            layer
                .mesh_profile
                .as_ref()
                .is_none_or(|id| required_mesh_profiles.contains(id))
                .then(|| layer.pixels.into())
        })
        .collect();
    FrozenDensities {
        required_mesh_profiles,
        layers,
    }
}

/// 空白室外层仍保留三维种植定义。所有层复用原始 R8，不为分块重复分配密度图。
pub(super) fn build_dynamic_vegetation(
    job: DynamicVegetationBuildJob,
) -> Result<DynamicVegetationBuild, String> {
    let mut volume_mesh_layers = Vec::new();
    let mut mesh_layers = Vec::new();
    let mut blade_layers = Vec::new();
    for (layer_index, layer) in job.layers.into_iter().enumerate() {
        match layer {
            VegetationLayerInput::Mesh(layer, density) => {
                if let Some(density) = density {
                    mesh_layers.push(DynamicMeshLayerBuild {
                        layer_index,
                        layer: layer.clone(),
                        density,
                    });
                }
                volume_mesh_layers.push(layer);
            }
            VegetationLayerInput::Blade(layer) => blade_layers.push(layer),
        }
    }
    Ok(DynamicVegetationBuild {
        volume_mesh_layers: volume_mesh_layers.into(),
        generation: job.generation,
        revision: job.revision,
        mesh_layers,
        blade_layers,
        ground: job.ground,
        world_min: job.world_min,
        world_max: job.world_max,
    })
}

/// 从已经确定生成的作者实例中移除建筑净空内部点，不改写原始 R8。
fn retain_outside_building_clearances(
    transforms: &mut Vec<SceneVegetationInstanceTransform>,
    clearances: &[BuildingWorldQuad],
) {
    if clearances.is_empty() {
        return; // 删除最后建筑后从原作者结果完整恢复，空净空不扫描实例。
    }
    transforms.retain(|transform| {
        let point = Vec2::new(transform.translation[0], transform.translation[2]); // 植被根的世界X/Z决定是否落入建筑。
        !clearances.iter().any(|quad| quad.contains(point)) // 四边形边界也视为净空，避免草贴墙穿入。
    });
}

/// 先生成同一组作者候选，分页地形再整块投影到本次任务持有的真实 Mip 0。
pub(super) fn build_dynamic_mesh_chunk(
    job: &DynamicMeshChunkJob,
    project: ProjectChunk<'_>,
) -> Result<Option<MeshChunkInstances>, String> {
    let source = &job.source;
    let layer = source
        .mesh_layers
        .iter()
        .find(|layer| layer.layer_index == job.key.layer_index)
        .ok_or("动态Mesh植被队列引用了不存在的正式层")?;
    let (heights, resolution, base_height, height_scale) = match &source.ground {
        DynamicVegetationGroundSource::Heightfield {
            heights,
            resolution,
            base_height,
            height_scale,
        } => (heights.as_ref(), *resolution, *base_height, *height_scale),
        // 零高度只承载稳定 XZ、ID 和姿态，投影未完成时永不发布该中间结果。
        DynamicVegetationGroundSource::Clipmap => (&[0_u16; 4][..], [2, 2], 0.0, 1.0),
    };
    let mut transforms = generate_vegetation_instances_in_region(
        &layer.layer,
        &layer.density,
        heights,
        resolution,
        source.world_min,
        source.world_max,
        base_height,
        height_scale,
        job.region_min,
        job.region_max,
    )?;
    if matches!(source.ground, DynamicVegetationGroundSource::Clipmap) && !project(&mut transforms)?
    {
        return Ok(None);
    }
    retain_outside_building_clearances(&mut transforms, &job.clearances); // 派生过滤不修改共享作者密度。
    // 【功能设计】作者高度在网格倾斜后会投影到世界XZ；必须在已有单块后台任务内冻结
    // 过滤后真实根点的三维范围，不能在主帧按全图或逐株重新求界。
    let source_root_bounds = transforms
        .iter()
        .fold(None::<[Vec3; 2]>, |bounds, instance| {
            let root = Vec3::from_array(instance.translation);
            Some(match bounds {
                Some([minimum, maximum]) => [root.min(minimum), root.max(maximum)],
                None => [root, root],
            })
        });
    Ok(Some(MeshChunkInstances {
        transforms,
        source_root_bounds,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use feathrise_scene_content::{
        BuildingFootprintRect, SceneVegetationKind, SceneVegetationLayer,
    };
    use feathrise_scene_model::vegetation::{DynamicBladeLayerBuild, DynamicMeshChunkKey};
    use std::sync::Arc;

    fn instance(id: u64, x: f32, z: f32) -> SceneVegetationInstanceTransform {
        SceneVegetationInstanceTransform {
            instance_id: id,          // 稳定身份应随保留项原样留下。
            translation: [x, 0.0, z], // 净空只读取世界X/Z。
            yaw_radians: 0.0,         // 姿态不影响根点净空。
            scale: 1.0,               // 缩放不影响根点净空。
        }
    }

    #[test]
    fn disk_density_uses_all_pixels_and_keeps_layer_indices_without_empty_profiles() {
        let mesh = |name: &str, pixels| CapturedDensity {
            mesh_profile: Some(name.into()),
            pixels,
        };
        let frozen = freeze_densities(vec![
            mesh("tree", vec![0; 4]),
            mesh("empty", vec![0; 4]),
            CapturedDensity {
                mesh_profile: None,
                pixels: vec![0; 4],
            },
            mesh("tree", vec![0, 0, 0, 1]),
        ]);
        assert_eq!(frozen.required_mesh_profiles, ["tree".to_owned()].into());
        assert_eq!(frozen.layers[0].as_deref(), Some([0u8; 4].as_slice()));
        assert!(frozen.layers[1].is_none());
        assert_eq!(frozen.layers[2].as_deref(), Some([0u8; 4].as_slice()));
        assert_eq!(frozen.layers[3].as_deref(), Some([0, 0, 0, 1].as_slice()));
    }

    fn mesh_layer() -> SceneVegetationLayer {
        SceneVegetationLayer {
            id: "tree".to_owned(),
            label: "树木".to_owned(),
            kind: SceneVegetationKind::Mesh,
            runtime_profile: Some("hn01_tree".to_owned()),
            runtime_layer_id: Some(7),
            prototype_id: Some(9),
            asset_path: "tree.glb".to_owned(),
            density_source_path: "tree.r8".to_owned(),
            density_texture_path: "tree.ktx2".to_owned(),
            resolution: [2, 2],
            spacing_meters: 1.0,
            scale_range: [0.8, 1.2],
            max_instances: 1,
            seed: 42,
        }
    }

    fn frozen(layers: Vec<VegetationLayerInput>) -> DynamicVegetationBuild {
        build_dynamic_vegetation(DynamicVegetationBuildJob {
            generation: 3,
            revision: 5,
            layers,
            ground: DynamicVegetationGroundSource::Clipmap,
            world_min: [0.; 2],
            world_max: [16.; 2],
        })
        .unwrap()
    }

    #[test]
    fn empty_outdoor_density_keeps_mesh_definition_for_underground_only_planting() {
        let build = frozen(vec![VegetationLayerInput::Mesh(mesh_layer(), None)]);
        assert!(build.mesh_layers.is_empty());
        assert_eq!(
            build.volume_mesh_layers[0].runtime_profile.as_deref(),
            Some("hn01_tree")
        );
    }

    #[test]
    fn sparse_mesh_layers_preserve_author_indices_and_share_density() {
        let density: Arc<[u8]> = Arc::from([255; 4]);
        let build = frozen(vec![
            VegetationLayerInput::Mesh(mesh_layer(), None),
            VegetationLayerInput::Blade(DynamicBladeLayerBuild {
                runtime_layer_id: 4,
                resolution: [2; 2],
                density: density.clone(),
            }),
            VegetationLayerInput::Mesh(mesh_layer(), Some(density.clone())),
        ]);
        assert_eq!((build.generation, build.revision), (3, 5));
        assert_eq!(build.volume_mesh_layers.len(), 2);
        assert_eq!(build.mesh_layers.len(), 1);
        assert_eq!(build.mesh_layers[0].layer_index, 2);
        assert!(Arc::ptr_eq(&build.mesh_layers[0].density, &density));
        assert!(Arc::ptr_eq(&build.blade_layers[0].density, &density));
    }

    #[test]
    fn clipmap_requests_one_projection_and_discards_partial_results() {
        let source = frozen(vec![VegetationLayerInput::Mesh(
            mesh_layer(),
            Some(Arc::from([255; 4])),
        )]);
        let job = DynamicMeshChunkJob {
            source: Arc::new(source),
            key: DynamicMeshChunkKey {
                layer_index: 0,
                x: 0,
                z: 0,
            },
            clearances: Arc::default(),
            region_min: [0.; 2],
            region_max: [16.; 2],
        };
        let calls = std::cell::Cell::new(0);
        let outcome = build_dynamic_mesh_chunk(&job, &|points| {
            calls.set(calls.get() + 1);
            assert!(points.len() > 1);
            points[0].translation[1] = 10.;
            Ok(false)
        })
        .unwrap();
        assert_eq!(calls.get(), 1);
        assert!(
            outcome.is_none(),
            "未完成整块投影时不得提交已经贴地的部分候选"
        );
        assert_eq!(
            build_dynamic_mesh_chunk(&job, &|_| Err("高度损坏".into()))
                .err()
                .as_deref(),
            Some("高度损坏")
        );
    }

    #[test]
    fn mesh_clearance_removes_inside_instances_and_keeps_outside_instances() {
        let clearance = BuildingWorldQuad::from_local_rect(
            BuildingFootprintRect::default(), // 默认四米见方净空。
            [0.0, 0.0, 0.0],                  // 净空位于世界原点。
            45.0,                             // 旋转证明过滤使用四边形而非AABB。
            [1.0; 3],                         // 单位缩放保持边界明确。
        );
        let mut transforms = vec![instance(1, 0.0, 0.0), instance(2, 4.0, 0.0)]; // 一项内部、一项外部。
        retain_outside_building_clearances(&mut transforms, &[clearance]);
        assert_eq!(transforms.len(), 1); // 建筑内部实例被移除。
        assert_eq!(transforms[0].instance_id, 2); // 建筑外部作者实例保持原身份。
    }

    #[test]
    fn empty_mesh_clearance_restores_the_original_author_result() {
        let original = vec![instance(1, 0.0, 0.0), instance(2, 4.0, 0.0)]; // 模拟删除建筑后的原作者散布。
        let mut transforms = original.clone();
        retain_outside_building_clearances(&mut transforms, &[]);
        assert_eq!(transforms.len(), original.len()); // 空净空不能遗留上次过滤结果。
        assert_eq!(transforms[0].translation, original[0].translation); // 原始位置逐值恢复。
        assert_eq!(transforms[1].translation, original[1].translation); // 外部位置同样不被改写。
    }
}
