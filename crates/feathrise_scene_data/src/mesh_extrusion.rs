//! 单面挤出纯运算：冻结完整记录，世界法线定距，局部半毫米量化后原子返回完整候选。

use crate::{
    EditableMeshGeometry, MAX_EDITABLE_MESH_BYTES, MeshFace, ScenePlacementRecord,
    editable_mesh_required_bytes,
};
use bevy::{
    math::{DMat4, DVec3},
    prelude::*,
};

/// 单面挤出的公共拓扑。角点身份由调用方保留，原生图元可据此复制各接缝属性。
pub struct FaceExtrusion {
    pub normal: DVec3,
    pub delta: DVec3,
    pub cap: Vec<usize>,
    pub sides: Vec<[usize; 4]>,
}

/// 使用面内相对世界坐标求面积加权法线，避免大世界原点降低精度。
pub fn extrusion_face_normal(points: &[DVec3]) -> Result<DVec3, String> {
    let origin = *points.first().ok_or("所选面没有顶点")?;
    if points.len() < 3 || points.iter().any(|point| !point.is_finite()) {
        return Err("所选面顶点无效，无法挤出".into());
    }
    (0..points.len()).fold(DVec3::ZERO, |normal, i| {
        normal + (points[i] - origin).cross(points[(i + 1) % points.len()] - origin)
    }).try_normalize().ok_or_else(|| "所选面法线退化，无法挤出".into())
}

/// 场景配方和原生 GLB 共用顶帽、侧面及世界距离算法，坐标与属性写回由来源适配。
pub fn extrude_face(
    points: &[DVec3], corners: &[usize], vertex_count: usize, distance: f64,
) -> Result<FaceExtrusion, String> {
    if !distance.is_finite() || points.len() != corners.len()
        || corners.iter().any(|&corner| corner >= vertex_count)
    {
        return Err("挤出面或距离无效".into());
    }
    let normal = extrusion_face_normal(points)?;
    let end = vertex_count.checked_add(corners.len()).ok_or("挤出顶点数量超出范围")?;
    let cap = (vertex_count..end).collect::<Vec<_>>();
    let sides = (0..corners.len()).map(|side| {
        let next = (side + 1) % corners.len();
        [corners[side], corners[next], cap[next], cap[side]]
    }).collect();
    Ok(FaceExtrusion { normal, delta: normal * distance, cap, sides })
}

fn relative_face_points(
    geometry: &EditableMeshGeometry, face: usize, world: DMat4,
) -> Result<Vec<DVec3>, String> {
    let face = geometry.faces().get(face).ok_or("所选面已失效")?;
    Ok(face.indices().iter().map(|&index| {
        world.transform_vector3(DVec3::from_array(geometry.vertices()[index as usize].map(f64::from)) * 0.0005)
    }).collect())
}

/// 与场景相同的局部配方可以由文件节点的完整仿射承载，包括镜像和父级剪切。
fn world_affine(before: &ScenePlacementRecord, world: Option<Mat4>) -> Result<DMat4, String> {
    if let Some(world) = world {
        if !world.is_finite() || world.x_axis.w != 0.0 || world.y_axis.w != 0.0
            || world.z_axis.w != 0.0 || world.w_axis.w != 1.0 {
            return Err("作者网格世界变换必须是有限仿射矩阵".into());
        }
        let world = DMat4::from_cols_array(&world.to_cols_array().map(f64::from));
        if !world.inverse().is_finite() { return Err("作者网格世界变换不可逆".into()); }
        return Ok(world);
    }
    let scale = Vec3::from_array(before.scale);
    let origin = Vec3::from_array(before.translation);
    if !scale.is_finite() || scale.min_element() <= 0.0 || !origin.is_finite()
        || !before.yaw_degrees.is_finite() || !before.rotation().is_finite()
    {
        return Err("实例变换无效，无法挤出".into());
    }
    Ok(DMat4::from_scale_rotation_translation(scale.as_dvec3(), before.rotation().as_dquat().normalize(), origin.as_dvec3()))
}

fn face_normal(
    geometry: &EditableMeshGeometry,
    face: usize, world: DMat4,
) -> Result<Vec3, String> {
    extrusion_face_normal(&relative_face_points(geometry, face, world)?).map(|normal| normal.as_vec3())
}

pub fn extrusion_normal(before: &ScenePlacementRecord, face: usize) -> Result<Vec3, String> {
    extrusion_normal_in(before, face, None)
}

pub fn extrusion_normal_in_world(before: &ScenePlacementRecord, face: usize, world: Mat4) -> Result<Vec3, String> {
    extrusion_normal_in(before, face, Some(world))
}

fn extrusion_normal_in(before: &ScenePlacementRecord, face: usize, world: Option<Mat4>) -> Result<Vec3, String> {
    let geometry = before
        .asset_target
        .editable_geometry()
        .ok_or("当前对象不支持面挤出")?;
    before.asset_target.validate()?;
    face_normal(&geometry, face, world_affine(before, world)?)
}

pub fn extruded_placement_record(
    before: &ScenePlacementRecord,
    face: usize,
    world_distance: f32,
) -> Result<ScenePlacementRecord, String> {
    extruded_placement_record_in(before, face, world_distance, None)
}

pub fn extruded_placement_record_in_world(
    before: &ScenePlacementRecord, face: usize, world_distance: f32, world: Mat4,
) -> Result<ScenePlacementRecord, String> {
    extruded_placement_record_in(before, face, world_distance, Some(world))
}

fn extruded_placement_record_in(
    before: &ScenePlacementRecord, face: usize, world_distance: f32, world: Option<Mat4>,
) -> Result<ScenePlacementRecord, String> {
    if !world_distance.is_finite() {
        return Err("挤出距离不是有限数值".into());
    }
    let geometry = before
        .asset_target
        .editable_geometry()
        .ok_or("当前对象不支持面挤出")?;
    let old_face = *geometry.faces().get(face).ok_or("所选面已失效")?;
    before.asset_target.validate()?;
    if world_distance == 0.0 {
        return Ok(before.clone());
    }
    let vertices = geometry.vertex_count();
    let faces = geometry.face_count();
    let corners = old_face.indices().len();
    if editable_mesh_required_bytes(vertices + corners, faces + corners)
        .is_none_or(|bytes| bytes > MAX_EDITABLE_MESH_BYTES) {
        return Err("挤出会超过网格安全内存预算，请减少操作范围或拆分对象".into());
    }
    let source_corners = old_face.indices().iter().map(|&index| index as usize).collect::<Vec<_>>();
    let world = world_affine(before, world)?;
    let extrusion = extrude_face(&relative_face_points(&geometry, face, world)?,
        &source_corners, vertices, f64::from(world_distance))?;
    let local_delta = world.inverse().transform_vector3(extrusion.delta) * 2_000.0;
    let mut cap = Vec::with_capacity(corners);
    let mut points = Vec::with_capacity(vertices + corners);
    points.extend_from_slice(geometry.vertices());
    for (corner, vertex) in old_face.indices().iter().copied().enumerate() {
        let source =
            DVec3::from_array(points[vertex as usize].map(f64::from));
        let result = (source + local_delta).round();
        if !result.is_finite() || result.abs().max_element() > 20_000_000.0 {
            return Err("挤出后的顶点超过本地±10000米范围".into());
        }
        points.push(result.to_array().map(|value| value as i32));
        cap.push(u32::try_from(extrusion.cap[corner]).map_err(|_| "挤出顶点索引超出范围")?);
    }
    if (0..corners).all(|corner| {
        points[vertices + corner] == points[old_face.indices()[corner] as usize]
    }) {
        return Ok(before.clone()); // 小于量化精度的鼠标位移不能生成零厚度侧面或空历史。
    }
    let mut boundaries = Vec::with_capacity(faces + corners);
    boundaries.extend_from_slice(geometry.faces());
    boundaries[face] = MeshFace::new(&cap)?; // 顶帽保持原face索引，确认后仍可直接继续挤出该面。
    for side in &extrusion.sides {
        boundaries.push(MeshFace::new(&side.map(|index| index as u32))?);
    }
    // 向内挤出可以穿过原表面或形成重叠侧壁，仍由公共构造检查拓扑和三角退化。
    let target = before.asset_target.with_editable_geometry(
        geometry.with_parts(points, boundaries)?,
    )?;
    let mut after = before.clone();
    after.asset_target = target;
    Ok(after)
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::math::DQuat;
    use crate::ScenePlacementAssetTarget;

    fn record() -> ScenePlacementRecord {
        serde_json::from_value(serde_json::json!({
            "id":"mesh-extrusion", "asset_path":"", "asset_target":ScenePlacementAssetTarget::DEFAULT_CUBOID,
            "translation":[3,4,5], "yaw_degrees":37, "scale":[2,3,0.5],
            "height_mode":"follow_terrain", "surface_offset":0.271
        })).unwrap()
    }

    fn world_points(record: &ScenePlacementRecord) -> Vec<DVec3> {
        let geometry = record.asset_target.editable_geometry().unwrap();
        let origin = DVec3::from_array(record.translation.map(f64::from));
        let scale = DVec3::from_array(record.scale.map(f64::from)) * 0.0005;
        let rotation = DQuat::from_rotation_y(f64::from(record.yaw_degrees).to_radians());
        geometry.vertices().iter().map(|point| {
            origin + rotation * (DVec3::from_array(point.map(f64::from)) * scale)
        }).collect()
    }

    #[test]
    fn shared_extrusion_retains_original_corner_identity_and_world_distance() {
        let points = [DVec3::ZERO, DVec3::new(2.0, 0.0, 0.0), DVec3::new(0.0, 3.0, 0.0)];
        let result = extrude_face(&points, &[7, 4, 9], 12, -0.25).unwrap();
        assert_eq!(result.cap, [12, 13, 14]);
        assert_eq!(result.sides, [[7, 4, 13, 12], [4, 9, 14, 13], [9, 7, 12, 14]]);
        assert_eq!(result.normal, DVec3::Z);
        assert_eq!(result.delta, DVec3::Z * -0.25);
        assert!(extrude_face(&points[..2], &[7, 4], 12, 0.25).is_err());
        assert!(extrude_face(&points, &[7, 4, 12], 12, 0.25).is_err());
        assert!(extrude_face(&points, &[7, 4, 9], 12, f64::NAN).is_err());
    }

    #[test]
    fn extrusion_uses_full_mirrored_parent_affine_and_preserves_local_record() {
        let before = record();
        let world = Mat4::from_scale_rotation_translation(
            Vec3::new(-2.0, 3.0, 0.8), Quat::from_rotation_y(0.43), Vec3::new(8.0, -5.0, 2.0),
        ) * Mat4::from_scale_rotation_translation(
            Vec3::new(1.0, 0.6, 1.7), Quat::from_rotation_z(0.71), Vec3::new(0.5, 1.0, -0.8),
        );
        let face = 1;
        let normal = extrusion_normal_in_world(&before, face, world).unwrap();
        let after = extruded_placement_record_in_world(&before, face, -0.2, world).unwrap();
        let old = before.asset_target.editable_geometry().unwrap();
        let new = after.asset_target.editable_geometry().unwrap();
        let first_new = old.vertex_count();
        for (corner, &index) in old.faces()[face].indices().iter().enumerate() {
            let local_delta = DVec3::from_array(new.vertices()[first_new + corner].map(f64::from))
                - DVec3::from_array(old.vertices()[index as usize].map(f64::from));
            let world_delta = world_affine(&before, Some(world)).unwrap().transform_vector3(local_delta * 0.0005);
            assert!(world_delta.distance(normal.as_dvec3() * -0.2) < 0.002);
        }
        let mut restored = after.clone();
        restored.asset_target = before.asset_target.clone();
        assert_eq!(restored, before);
        assert!(extrusion_normal_in_world(&before, face, Mat4::ZERO).is_err());
    }

    #[test]
    fn extrusion_preserves_full_record_and_measures_along_world_normal_under_object_transform() {
        let before = record();
        let face = 1;
        let normal = extrusion_normal(&before, face).unwrap();
        let old_points = world_points(&before);
        let old_geometry = before.asset_target.editable_geometry().unwrap();
        let after = extruded_placement_record(&before, face, 0.7).unwrap();
        let geometry = after.asset_target.editable_geometry().unwrap();
        assert_eq!((geometry.vertex_count(), geometry.face_count()), (12, 10));
        assert_eq!(geometry.faces()[face].indices(), [8, 9, 10, 11]);
        let new_points = world_points(&after);
        for (corner, index) in old_geometry.faces()[face].indices().iter().enumerate() {
            let delta = new_points[8 + corner] - old_points[*index as usize];
            assert!((delta - normal.as_dvec3() * 0.7).length() < 0.0015);
        }
        let mut expected = before.clone();
        expected.asset_target = after.asset_target.clone();
        assert_eq!(after, expected);
        let target = serde_json::to_value(&after.asset_target).unwrap();
        assert_eq!(target["color_srgb"], serde_json::json!([160, 160, 160]));
        assert_eq!(target["roughness_milli"], 700);
        assert_eq!(target["collision"], true);
        let decoded: ScenePlacementRecord =
            serde_json::from_str(&serde_json::to_string(&after).unwrap()).unwrap();
        assert_eq!(decoded, after);
        let again = extruded_placement_record(&after, face, 0.2).unwrap();
        assert_eq!(
            again.asset_target.editable_geometry().unwrap().vertex_count(),
            16
        );
    }

    #[test]
    fn extrusion_ignores_zero_rejects_invalid_distances_and_allows_overlapping_walls() {
        let before = record();
        assert_eq!(extruded_placement_record(&before, 3, 0.0).unwrap(), before);
        assert_eq!(
            extruded_placement_record(&before, 3, 0.000001).unwrap(),
            before
        );
        assert!(extruded_placement_record(&before, 3, f32::NAN).is_err());
        assert!(extruded_placement_record(&before, 60, 0.2).is_err());
        let after = extruded_placement_record(&before, 3, -0.3).unwrap();
        let mesh = after.asset_target.editable_geometry().unwrap();
        assert_eq!((mesh.vertex_count(), mesh.face_count()), (12, 10));
        // Y 轴缩放为 3，向内折返 0.3 米后，四条侧壁与原侧壁共面重叠。
        assert!(mesh.vertices()[8..].iter().all(|point| point[1] == 1800));
    }

    #[test]
    fn extrusion_normal_does_not_collapse_when_object_origin_is_far_from_world_zero() {
        let before = record();
        let expected = extrusion_normal(&before, 1).unwrap();
        let mut far = before.clone();
        far.translation = [20_000_000.0; 3];
        assert!(extrusion_normal(&far, 1).unwrap().distance(expected) < 1e-6);
        assert!(extruded_placement_record(&far, 1, 0.25).is_ok());
    }

    #[test]
    fn extrusion_valid_inward_cap_forms_concavity_and_can_grow_past_legacy_limit() {
        let mut before = record();
        before.scale = [1.0; 3];
        let mut vertices = before.asset_target.editable_vertices_half_mm().unwrap();
        for index in [2, 3, 6, 7] {
            vertices[index][0] /= 2;
            vertices[index][2] /= 2;
        }
        before.asset_target = ScenePlacementAssetTarget::EditableCuboid {
            vertices_half_mm: vertices,
            color_srgb: [3, 4, 5],
            roughness_milli: 500,
            collision: false,
        };
        before.asset_target.validate().unwrap();
        let after = extruded_placement_record(&before, 3, -0.25).unwrap();
        let geometry = after.asset_target.editable_geometry().unwrap();
        assert_eq!(geometry.vertex_count(), 12);
        assert!(
            geometry.vertices()[8..12]
                .iter()
                .all(|point| point[1] == 1_500)
        );
        assert!(matches!(
            after.asset_target,
            ScenePlacementAssetTarget::EditableMesh {
                collision: false,
                ..
            }
        ));
        let mut current = record();
        for _ in 0..15 {
            current = extruded_placement_record(&current, 3, 0.1).unwrap();
        }
        assert_eq!(
            current
                .asset_target
                .editable_geometry()
                .unwrap()
                .vertex_count(),
            68
        );
    }
}
