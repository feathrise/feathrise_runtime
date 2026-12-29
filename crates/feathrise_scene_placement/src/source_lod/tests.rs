//! 用同一三角面在不同节点上的真实局部变换验证碰撞分组。

use super::*;
use bevy::prelude::{Entity, Mat4, Vec3};

fn triangle(node: u32, lod: Option<CollisionMode>, x: f32) -> CapturedMesh {
    CapturedMesh {
        vertices: vec![Vec3::ZERO, Vec3::X, Vec3::Z],
        indices: vec![0, 1, 2],
        matrix: Mat4::from_translation(Vec3::X * x),
        group: lod.map(|lod| (Entity::from_raw_u32(node).unwrap(), lod)),
    }
}

#[test]
fn instance_policy_shares_one_shape_but_explicit_lods_keep_node_identity() {
    for lod in [
        CollisionMode::Inherit,
        CollisionMode::Override(Default::default()),
    ] {
        let meshes = vec![
            triangle(1, None, 0.),
            triangle(2, Some(lod), 2.),
            triangle(3, Some(lod), 4.),
            triangle(4, None, 6.),
            triangle(2, Some(lod), 8.),
        ];
        let result = groups(meshes, 15, 5);
        assert_eq!(result.len(), 3);
        assert_eq!((result[0].0, result[0].1.len()), (None, 2));
        for (node, count) in [(2, 2), (3, 1)] {
            let group = Some((Entity::from_raw_u32(node).unwrap(), lod));
            assert!(result.iter().any(|(mode, primitives)| {
                *mode == Some(lod)
                    && primitives.len() == count
                    && primitives.iter().all(|mesh| mesh.group == group)
            }));
        }
    }
}

#[test]
fn original_shapes_merge_only_with_disjoint_transformed_bounds_and_representable_indices() {
    let originals = |x| {
        vec![
            triangle(1, Some(CollisionMode::Disabled), 0.),
            triangle(2, Some(CollisionMode::Disabled), x),
        ]
    };
    let merged = groups(originals(2.), 6, 2);
    assert_eq!(merged.len(), 1);
    assert_eq!(
        (merged[0].0, merged[0].1.len()),
        (Some(CollisionMode::Disabled), 2)
    );
    for x in [0., 1., f32::NAN] {
        assert_eq!(groups(originals(x), 6, 2).len(), 2);
    }
    let mut malformed = originals(2.);
    malformed[0].vertices.clear();
    assert_eq!(groups(malformed, 3, 2).len(), 2);
    assert_eq!(groups(originals(2.), 6, PARRY_BVH_MAX_LEAVES + 1).len(), 2);
    #[cfg(target_pointer_width = "64")]
    assert_eq!(groups(originals(2.), u32::MAX as usize + 1, 2).len(), 2);
    assert!(groups(Vec::new(), 0, 0).is_empty());
}
