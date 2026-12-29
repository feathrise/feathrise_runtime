//! 在碰撞烘焙任务中按源 GLB 节点划分形状，保留独立 LOD 的近区和接触范围。

use avian3d::parry::{bounding_volume::Aabb, partitioning::Bvh};
use feathrise_scene_model::collision::{CapturedMesh, CollisionMode, PARRY_BVH_MAX_LEAVES};
use std::collections::BTreeMap;

type Group = (Option<CollisionMode>, Vec<CapturedMesh>);

/// 输入只包含当前摆放的一次完整捕获。缺省策略共用摆放组，显式继承全局也要按节点分组。
pub(crate) fn groups(meshes: Vec<CapturedMesh>, vertices: usize, triangles: usize) -> Vec<Group> {
    let mut groups = BTreeMap::<_, Group>::new();
    for mesh in meshes {
        let (key, policy) = mesh.group.unzip();
        let (_, primitives) = groups.entry(key).or_insert_with(|| (policy, Vec::new()));
        primitives.push(mesh);
    }
    let (originals, mut groups): (Vec<_>, Vec<_>) = groups
        .into_values()
        .partition(|(lod, _)| *lod == Some(CollisionMode::Disabled));
    // 保原没有各自的近区及接触回退。只合并彼此分离且索引可表示的网格，避免焊接改变接缝法线。
    // 自适应档位即使参数相同，也需要原有各自的空间范围和接触判断。
    if originals.len() > 1
        && u32::try_from(vertices).is_ok()
        && triangles <= PARRY_BVH_MAX_LEAVES
        && original_bounds_are_disjoint(&originals)
    {
        groups.push((
            Some(CollisionMode::Disabled),
            originals
                .into_iter()
                .flat_map(|(_, meshes)| meshes)
                .collect(),
        ));
    } else {
        groups.extend(originals);
    }
    groups
}

fn original_bounds_are_disjoint(groups: &[Group]) -> bool {
    let mut bounds = Bvh::default();
    groups.iter().enumerate().all(|(index, (_, meshes))| {
        // Parry 的 from_points 不接受空点集。坏索引交给后续网格烘焙统一拒绝。
        if meshes.iter().all(|mesh| mesh.vertices.is_empty()) {
            return false;
        }
        let aabb = Aabb::from_points(meshes.iter().flat_map(|mesh| {
            mesh.vertices
                .iter()
                .map(|&point| mesh.matrix.transform_point3(point))
        }));
        if !aabb.mins.is_finite()
            || !aabb.maxs.is_finite()
            || bounds.intersect_aabb(&aabb).next().is_some()
        {
            return false;
        }
        bounds.insert(aabb, index as u32); // 组数不超过上面已核验的三角数。
        true
    })
}

#[cfg(test)]
mod tests;
