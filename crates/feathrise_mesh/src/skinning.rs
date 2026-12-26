//! 直接图元、蒙皮装配和静态网格处理共用的顶点属性检查。

use bevy_mesh::{Mesh, MeshAccessError};

// 只访问两项布局声明，不读取顶点数组。CPU 数据已移交渲染世界时不能推断属性缺失。
fn skinning_attributes(mesh: &Mesh) -> Result<(bool, bool), MeshAccessError> {
    Ok((
        mesh.try_contains_attribute(Mesh::ATTRIBUTE_JOINT_INDEX)?,
        mesh.try_contains_attribute(Mesh::ATTRIBUTE_JOINT_WEIGHT)?,
    ))
}

/// Bevy 的蒙皮输入要求关节索引和权重同时存在；穿戴还须另行核对实际骨架绑定。
pub fn has_complete_skinning_attributes(mesh: &Mesh) -> Result<bool, MeshAccessError> {
    let (joints, weights) = skinning_attributes(mesh)?;
    Ok(joints && weights)
}

/// 静态网格处理连残留的单项属性也要排除，不能用完整蒙皮判定替代。
pub fn has_any_skinning_attribute(mesh: &Mesh) -> Result<bool, MeshAccessError> {
    let (joints, weights) = skinning_attributes(mesh)?;
    Ok(joints || weights)
}

/// 静态碰撞、光追、描边和 LOD 都不会跟随骨骼或形态目标变形。
pub fn has_skin_or_morph_targets(mesh: &Mesh) -> Result<bool, MeshAccessError> {
    Ok(has_any_skinning_attribute(mesh)? || mesh.try_has_morph_targets()?)
}

/// 兼容原直接图元入口。无法核对布局时也阻止脱离完整场景绘制。
pub fn direct_primitive_requires_skinning(mesh: &Mesh) -> bool {
    has_complete_skinning_attributes(mesh).unwrap_or(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_mesh::{PrimitiveTopology, VertexAttributeValues};

    #[test]
    fn skinning_checks_distinguish_partial_pairs_and_extracted_data() {
        for joints in [false, true] {
            for weights in [false, true] {
                let mut mesh = Mesh::new(PrimitiveTopology::TriangleList, Default::default());
                if joints {
                    mesh.insert_attribute(
                        Mesh::ATTRIBUTE_JOINT_INDEX,
                        VertexAttributeValues::Uint16x4(vec![[0; 4]]),
                    );
                }
                if weights {
                    mesh.insert_attribute(Mesh::ATTRIBUTE_JOINT_WEIGHT, vec![[1.0, 0.0, 0.0, 0.0]]);
                }
                assert_eq!(
                    has_complete_skinning_attributes(&mesh).unwrap(),
                    joints && weights
                );
                assert_eq!(has_any_skinning_attribute(&mesh).unwrap(), joints || weights);
                assert_eq!(has_skin_or_morph_targets(&mesh).unwrap(), joints || weights);
                assert_eq!(direct_primitive_requires_skinning(&mesh), joints && weights);

                mesh.take_gpu_data().unwrap();
                assert!(has_complete_skinning_attributes(&mesh).is_err());
                assert!(has_any_skinning_attribute(&mesh).is_err());
                assert!(has_skin_or_morph_targets(&mesh).is_err());
                assert!(direct_primitive_requires_skinning(&mesh));
            }
        }
    }

    #[test]
    fn morph_targets_are_dynamic_without_requiring_a_skeleton() {
        let mesh = Mesh::new(PrimitiveTopology::TriangleList, Default::default())
            .with_morph_targets(Vec::new());
        assert!(has_skin_or_morph_targets(&mesh).unwrap());
        assert!(!direct_primitive_requires_skinning(&mesh));
    }
}
