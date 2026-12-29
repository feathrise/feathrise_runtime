//! 镜头跨块、画质或来源换代时确定 Mesh 常驻范围。世界负责队列、退役和提交。
use bevy::prelude::Vec2;
use feathrise_environment::vegetation::VegetationMeshPrototypeRegistry;
use feathrise_scene_model::vegetation::{
    DYNAMIC_MESH_CHUNK_SIZE_METERS, DynamicMeshChunkKey, DynamicVegetationBuild, chunk_bounds,
};
use std::collections::BTreeSet;

/// 相机在一个块内移动时为最远LOD额外保留对角安全带，避免稳定帧逐米重算期望集合。
const RESIDENCY_CHUNK_SAFETY_METERS: f32 = DYNAMIC_MESH_CHUNK_SIZE_METERS * 1.5;

/// 读取一个正式原型最远可见边界；空原型仍至少常驻相机所在块供诊断发现。
fn prototype_residency_radius(
    prototype: &feathrise_environment::vegetation::VegetationMeshPrototype,
    range_multiplier: f32,
) -> f32 {
    let authored_radius = prototype
        .lods
        .iter() // 原型档数和部件数固定且很小，不访问任何实例或场景像素。
        .map(|lod| lod.visibility_range.end_margin.end) // 最远档淡出终点才是安全回收边界。
        .filter(|distance| distance.is_finite() && *distance >= 0.0) // 坏原型范围不能污染块坐标。
        .fold(0.0_f32, f32::max); // 任意档可见时都必须保留其实例根。
    authored_radius * range_multiplier.max(0.0) + RESIDENCY_CHUNK_SAFETY_METERS // 画质只缩放作者可见范围，安全带不参与画面语义。
}

/// 返回场景在一个轴上的固定块数量；合法场景至少拥有一个块。
fn chunk_axis_count(world_min: f32, world_max: f32) -> i32 {
    ((world_max - world_min) / DYNAMIC_MESH_CHUNK_SIZE_METERS)
        .ceil()
        .max(1.0) as i32 // 项目场景尺寸受清单校验约束，转换不会溢出i32。
}

/// 计算一个层当前视野真正需要的全部空间块；数量由场景和LOD范围决定，不设常量封顶。
fn desired_layer_chunks(
    source: &DynamicVegetationBuild,
    layer_index: usize,
    focus: Vec2,
    radius: f32,
) -> Vec<DynamicMeshChunkKey> {
    let columns = chunk_axis_count(source.world_min[0], source.world_max[0]); // 全图固定列数。
    let rows = chunk_axis_count(source.world_min[1], source.world_max[1]); // 全图固定行数。
    let first_x = (((focus.x - radius - source.world_min[0]) / DYNAMIC_MESH_CHUNK_SIZE_METERS).floor()
        as i32)
        .clamp(0, columns - 1); // 只访问与圆形常驻域可能相交的最西列。
    let last_x = (((focus.x + radius - source.world_min[0]) / DYNAMIC_MESH_CHUNK_SIZE_METERS).floor() as i32)
        .clamp(0, columns - 1); // 只访问与圆形常驻域可能相交的最东列。
    let first_z = (((focus.y - radius - source.world_min[1]) / DYNAMIC_MESH_CHUNK_SIZE_METERS).floor()
        as i32)
        .clamp(0, rows - 1); // 只访问与圆形常驻域可能相交的最北行。
    let last_z = (((focus.y + radius - source.world_min[1]) / DYNAMIC_MESH_CHUNK_SIZE_METERS).floor() as i32)
        .clamp(0, rows - 1); // 只访问与圆形常驻域可能相交的最南行。
    let mut keys = Vec::new(); // 结果容量由真实相交块决定，不使用作者数量预算。
    for z in first_z..=last_z {
        for x in first_x..=last_x {
            let key = DynamicMeshChunkKey { layer_index, x, z }; // 同坐标不同层保持独立常驻身份。
            let (minimum, maximum) = chunk_bounds(source, key); // 取得当前块真实世界AABB。
            let nearest = focus.clamp(Vec2::from_array(minimum), Vec2::from_array(maximum)); // 圆到AABB最近点决定真实相交。
            if nearest.distance_squared(focus) <= radius * radius {
                keys.push(key); // 所有与作者可见范围相交的块完整进入期望集合。
            }
        }
    }
    keys // 调用方再按与相机距离排序生成，集合本身不抽样。
}

pub(super) fn desired_chunks(
    source: &DynamicVegetationBuild,
    registry: &VegetationMeshPrototypeRegistry,
    focus: Vec2,
    range_multiplier: f32,
) -> Result<BTreeSet<DynamicMeshChunkKey>, String> {
    let mut desired = BTreeSet::new(); // 多层相交块统一形成当前常驻真值集合。
    for layer in &source.mesh_layers {
        let prototype_id = layer
            .layer
            .prototype_id
            .ok_or_else(|| format!("Mesh植被层{}缺少正式原型ID", layer.layer.id))?; // 定义校验正常已阻止该路径。
        let prototype = registry
            .get(feathrise_environment::vegetation::VegetationPrototypeId(
                prototype_id,
            ))
            .ok_or_else(|| format!("Mesh植被层{}正式原型{}已丢失", layer.layer.id, prototype_id))?; // 热移除原型时发布明确失败。
        let radius = prototype_residency_radius(prototype, range_multiplier); // 当前玩家档位只决定此刻常驻半径。
        desired.extend(desired_layer_chunks(source, layer.layer_index, focus, radius)); // 层内全部相交块进入集合，没有数量截断。
    }
    Ok(desired)
}

#[cfg(test)]
mod tests {
    use feathrise_scene_model::vegetation::{DynamicMeshLayerBuild, DynamicVegetationGroundSource};
    use std::sync::Arc; // 构造最小不可变源快照。

    use feathrise_scene_content::{SceneVegetationKind, SceneVegetationLayer}; // 测试只需要正式层纯值结构。

    use super::*; // 直接锁定空间块集合不受实例预算影响。

    fn source(world_max: [f32; 2]) -> DynamicVegetationBuild {
        DynamicVegetationBuild {
            volume_mesh_layers: Arc::default(),
            generation: 1, // 固定测试代次。
            revision: 1,   // 固定测试修订。
            mesh_layers: vec![DynamicMeshLayerBuild {
                layer_index: 3, // 非零层索引证明身份不是数组游标。
                layer: SceneVegetationLayer {
                    id: "tree".to_owned(),                         // 测试层稳定身份。
                    label: "树木".to_owned(),                      // 显示名不参与块计算。
                    kind: SceneVegetationKind::Mesh,               // 使用Mesh空间常驻路径。
                    runtime_profile: Some("hn01_tree".to_owned()), // 保持完整正式描述。
                    runtime_layer_id: Some(1),                     // 保持完整正式层身份。
                    prototype_id: Some(2),                         // 保持完整正式原型身份。
                    asset_path: "tree.glb".to_owned(),             // 块计算不读取资产路径。
                    density_source_path: "tree.r8".to_owned(),     // 块计算不读取作者源路径。
                    density_texture_path: "tree.ktx2".to_owned(),  // 块计算不读取派生纹理路径。
                    resolution: [2, 2],                            // 最小密度快照尺寸。
                    spacing_meters: 4.0,                           // 作者四米树木间距保持在源中。
                    scale_range: [1.0, 1.0],                       // 姿态不参与块计算。
                    max_instances: 1, // 故意极小，空间常驻绝不能读取该旧兼容字段。
                    seed: 7,          // 稳定种子不参与块集合。
                },
                density: Arc::from(vec![u8::MAX; 4]), // 最小满密度源。
            }],
            blade_layers: Vec::new(), // 块集合测试不需要GPU叶片源。
            ground: DynamicVegetationGroundSource::Heightfield {
                heights: Arc::from(vec![0_u16; 4]), // 最小二乘二高度场。
                resolution: [2, 2],                 // 高度场尺寸与快照一致。
                base_height: 0.0,                   // 高度不参与块集合。
                height_scale: 1.0,                  // 高度不参与块集合。
            },
            world_min: [0.0, 0.0], // 场景从世界原点开始。
            world_max,             // 调用方控制场景块数。
        }
    }

    #[test] // 大场景的期望块数必须随真实LOD范围增长，不存在8192之类全图容量门。
    fn desired_chunks_are_bounded_only_by_scene_and_view_range() {
        let source = source([1_024.0, 1_024.0]); // 八乘八个一百二十八米块。
        let all = desired_layer_chunks(&source, 3, Vec2::splat(512.0), 2_000.0); // 半径覆盖整图。
        assert_eq!(all.len(), 64); // 全部六十四块必须进入常驻集合。
        assert!(all.iter().all(|key| key.layer_index == 3)); // 每个块保留正式层身份。
    }

    #[test]
    fn prototype_lod_changes_the_resident_set_and_removal_rejects_it() {
        use bevy::camera::visibility::VisibilityRange;
        use feathrise_environment::vegetation::{
            VegetationMeshLod, VegetationMeshLodLevel, VegetationMeshPrototype, VegetationPrototypeId,
        };
        let source = source([1024.0; 2]);
        let id = VegetationPrototypeId(2);
        let mut registry = VegetationMeshPrototypeRegistry::default();
        let desired = crate::VEGETATION_JOBS.desired;
        registry.register(VegetationMeshPrototype {
            id,
            lods: vec![VegetationMeshLod {
                level: VegetationMeshLodLevel(0),
                visibility_range: VisibilityRange {
                    start_margin: 0.0..1.0,
                    end_margin: 300.0..320.0,
                    use_aabb: false,
                },
                parts: vec![],
            }],
        });
        let first = desired(&source, &registry, Vec2::ZERO, 0.5).unwrap();
        let full = desired(&source, &registry, Vec2::ZERO, 1.0).unwrap();
        assert!(first.is_subset(&full) && first.len() < full.len());
        let far = desired(&source, &registry, Vec2::splat(1024.0), 1.0).unwrap();
        assert!(!far.contains(&DynamicMeshChunkKey {
            layer_index: 3,
            x: 0,
            z: 0
        }));
        assert!(far.contains(&DynamicMeshChunkKey {
            layer_index: 3,
            x: 7,
            z: 7
        }));
        registry.remove(id);
        assert!(
            desired(&source, &registry, Vec2::ZERO, 1.0)
                .unwrap_err()
                .contains("正式原型2已丢失")
        );
    }

    #[test] // 分块边界必须完整覆盖非整倍数场景终点。
    fn final_chunk_is_clamped_to_the_scene_boundary() {
        let source = source([300.0, 260.0]); // 每轴都不是一百二十八米整倍数。
        let key = DynamicMeshChunkKey {
            layer_index: 3, // 使用测试正式层身份。
            x: 2,           // 第三列是窄尾块。
            z: 2,           // 第三行是窄尾块。
        };
        assert_eq!(chunk_bounds(&source, key), ([256.0, 256.0], [300.0, 260.0])); // 最终边界不得越出场景。
    }
}
