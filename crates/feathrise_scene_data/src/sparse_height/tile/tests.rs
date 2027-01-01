//! 运行时分批读取和后台整表校验使用同一规则，尤其不能漏掉跨批的严格顺序。
use super::*;

fn manifest() -> SparseHeightManifest {
    // X 轴有四个基础块、两个一级页和一个二级页。级别递增时允许键回到零。
    let spec = SparseHeightSpec::new([0.0; 2], [1024.0, 256.0], 1.0, -1.0, 2.0).unwrap();
    let mut manifest =
        SparseHeightManifest::empty(SceneId::parse("MAP-batch").unwrap(), spec).unwrap();
    manifest.tiles = (0..3)
        .map(|x| SparseHeightTileRef {
            key: SparseHeightTileKey { x, z: 0 },
            sha256: "ab12".repeat(16),
        })
        .collect();
    manifest.mip_tiles = [(1, 0), (1, 1), (2, 0)]
        .map(|(level, x)| SparseHeightMipTileRef {
            level,
            key: SparseHeightTileKey { x, z: 0 },
            sha256: "cd34".repeat(16),
        })
        .into();
    manifest
}

#[test]
fn sparse_manifest_preserves_only_the_known_readable_versions() {
    let mut source = manifest();
    for version in [LEGACY_TILE_VERSION, SPARSE_HEIGHT_SCHEMA_VERSION] {
        source.schema_version = version;
        let bytes = serde_json::to_vec(&source).unwrap();
        let read: SparseHeightManifest = crate::authoring_io::parse_json_bytes(&bytes).unwrap();
        assert_eq!(read, source);
    }
    for version in [0, LEGACY_TILE_VERSION - 1, SPARSE_HEIGHT_SCHEMA_VERSION + 1] {
        source.schema_version = version;
        let bytes = serde_json::to_vec(&source).unwrap();
        assert!(crate::authoring_io::parse_json_bytes::<SparseHeightManifest>(&bytes).is_err());
        assert!(source.validate().is_err());
    }
}

#[test]
fn one_budget_covers_both_indexes_and_legacy_manifests() {
    let mut m = manifest();
    for version in [LEGACY_TILE_VERSION, SPARSE_HEIGHT_SCHEMA_VERSION] {
        m.schema_version = version;
        m.validate().unwrap();
        let mut cursor = 0;
        for (budget, expected) in [(2, 2), (2, 4), (1, 5), (usize::MAX, 6), (1, 6)] {
            assert_eq!(m.validate_batch(&mut cursor, budget), Ok(expected == 6));
            assert_eq!(cursor, expected);
        }
    }
}

#[test]
fn empty_manifest_still_checks_header_and_invalid_cursors_do_not_advance() {
    let mut m = manifest();
    m.tiles.clear();
    m.mip_tiles.clear();
    let mut cursor = 0;
    assert!(m.validate_batch(&mut cursor, 0).is_err());
    assert_eq!(m.validate_batch(&mut cursor, 1), Ok(true));
    assert_eq!(cursor, 0);
    cursor = 1;
    assert!(m.validate_batch(&mut cursor, 1).is_err());
    assert_eq!(cursor, 1);
    m.height_bounds = Some([1.0, 2.0]);
    cursor = 0;
    assert_eq!(
        m.validate_batch(&mut cursor, 1),
        Err(m.validate().unwrap_err())
    );
}

/// 先恰好验到坏行之前，再验证包含坏行的整批绝不前进，且与后台报告同一个错误。
fn rejects_at(index: usize, change: impl FnOnce(&mut SparseHeightManifest)) {
    let mut m = manifest();
    change(&mut m);
    let error = m.validate().unwrap_err();
    let mut cursor = 0;
    assert_eq!(m.validate_batch(&mut cursor, index), Ok(false));
    assert_eq!(cursor, index);
    assert_eq!(m.validate_batch(&mut cursor, 1), Err(error));
    assert_eq!(cursor, index);
}

#[test]
fn duplicate_and_reversed_neighbors_across_batches_are_invalid() {
    rejects_at(1, |m| m.tiles[1].key.x = 0);
    rejects_at(2, |m| m.tiles[2].key.x = 0);
    rejects_at(4, |m| m.mip_tiles[1].key.x = 0);
    rejects_at(4, |m| m.mip_tiles.swap(0, 1));
    rejects_at(5, |m| m.mip_tiles.swap(1, 2));
}

#[test]
fn both_indexes_check_shapes_levels_and_hash_syntax() {
    rejects_at(2, |m| m.tiles[2].key.x = 4);
    rejects_at(3, |m| m.mip_tiles[0].level = 0);
    rejects_at(4, |m| m.mip_tiles[1].key.x = 2);
    rejects_at(5, |m| m.mip_tiles[2].level = 3);
    rejects_at(1, |m| m.tiles[1].sha256.truncate(63));
    rejects_at(5, |m| m.mip_tiles[2].sha256.make_ascii_uppercase());
}
