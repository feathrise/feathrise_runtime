//! 只在已有碰撞 worker 中执行。每次接收完整原始三角面并返回全部合格档位。
use avian3d::parry::shape::TriMesh;
use bevy::{
    asset::RenderAssetUsages,
    mesh::{Indices, PrimitiveTopology, VertexAttributeValues},
    prelude::*,
};

pub(crate) fn build_collision_levels(
    source: &TriMesh,
    scale: Vec3,
    source_bytes: usize,
    cache_bytes: usize,
) -> Result<(Vec<(TriMesh, f32)>, usize), String> {
    if source
        .vertices()
        .len()
        .saturating_mul(12)
        .saturating_add(source.indices().len().saturating_mul(12))
        > source_bytes
    {
        return Err("静态碰撞源超过32MiB后台工作信用，保留原始碰撞".into());
    }
    let mut mesh = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::MAIN_WORLD,
    );
    mesh.insert_attribute(
        Mesh::ATTRIBUTE_POSITION,
        source
            .vertices()
            .iter()
            .map(|point| point.to_array())
            .collect::<Vec<_>>(),
    );
    mesh.insert_indices(Indices::U32(
        source
            .indices()
            .iter()
            .flat_map(|triangle| triangle.iter().copied())
            .collect(),
    ));
    let mut bytes = 0usize;
    let mut levels = Vec::new();
    for lod in feathrise_terrain::build_static_mesh_lods(mesh)? {
        let Some(VertexAttributeValues::Float32x3(positions)) =
            lod.mesh.attribute(Mesh::ATTRIBUTE_POSITION)
        else {
            return Err("碰撞LOD缺少真实位置属性".into());
        };
        let indices = lod
            .mesh
            .indices()
            .ok_or("碰撞LOD缺少真实三角索引")?
            .iter()
            .map(|index| index as u32)
            .collect::<Vec<_>>();
        // BVH和法线约束也占用CPU信用；真实非单位Collider还保存独立scaled_shape，必须为两套几何预留信用。
        // 该预算只拒绝派生，不删除原始承托。
        let copies = if scale == Vec3::ONE { 1 } else { 2 };
        bytes = bytes
            .saturating_add(positions.len().saturating_mul(32).saturating_mul(copies))
            .saturating_add(
                (indices.len() / 3)
                    .saturating_mul(128)
                    .saturating_mul(copies),
            );
        if bytes > cache_bytes {
            return Err("碰撞LOD派生超过64MiB工作信用，保留原始碰撞".into());
        }
        let mesh = TriMesh::with_flags(
            positions.iter().copied().map(Vec3::from_array).collect(),
            indices
                .chunks_exact(3)
                .map(|triangle| [triangle[0], triangle[1], triangle[2]])
                .collect(),
            source.flags(),
        )
        .map_err(|error| format!("碰撞LOD三角结构无效：{error}"))?;
        levels.push((mesh, lod.max_error * scale.abs().max_element()));
    }
    Ok((levels, bytes))
}
