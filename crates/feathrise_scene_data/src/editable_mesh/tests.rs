//! 场景配方的旧格式兼容、材质和网格身份回归。

use super::ScenePlacementAssetTarget;

#[test]
fn mesh_roundtrip_preserves_legacy_padding_and_rejects_truncation_or_hidden_data() {
    let geometry = ScenePlacementAssetTarget::DEFAULT_CUBOID
        .editable_geometry()
        .unwrap();
    let target = ScenePlacementAssetTarget::EditableMesh {
        geometry: geometry.clone(),
        color_srgb: [8, 45, 129],
        roughness_milli: 321,
        collision: false,
    };
    target.validate().unwrap();
    let mut json = serde_json::to_value(&target).unwrap();
    assert_eq!(json["geometry"]["vertices_half_mm"].as_array().unwrap().len(), 64);
    assert_eq!(json["geometry"]["faces"].as_array().unwrap().len(), 64);
    assert_eq!(
        serde_json::from_value::<ScenePlacementAssetTarget>(json.clone()).unwrap(),
        target
    );
    json["geometry"]["vertices_half_mm"]
        .as_array_mut()
        .unwrap()
        .pop();
    assert!(serde_json::from_value::<ScenePlacementAssetTarget>(json).is_err());
    let mut dirty = serde_json::to_value(&target).unwrap();
    dirty["geometry"]["faces"][6]["vertices"][5] = serde_json::json!(1);
    assert!(serde_json::from_value::<ScenePlacementAssetTarget>(dirty).unwrap_err().to_string().contains("清零"));
}

#[test]
fn mesh_coordinate_edits_keep_legacy_storage_and_existing_mesh_identity() {
    let source = ScenePlacementAssetTarget::DEFAULT_CUBOID;
    let geometry = source.editable_geometry().unwrap();
    let mut points = geometry.vertices().to_vec();
    points[7][1] += 100;
    let geometry = geometry.with_vertices(points).unwrap();
    let editable = source.with_editable_geometry(geometry.clone()).unwrap();
    assert!(matches!(
        editable,
        ScenePlacementAssetTarget::EditableCuboid { .. }
    ));
    // 顶点仍是八个，但面序已变，退回旧配方会丢失作者面索引。
    let mut faces = geometry.faces().to_vec();
    faces.swap(0, 1);
    let reordered = geometry.with_parts(geometry.vertices().to_vec(), faces).unwrap();
    assert!(matches!(
        source.with_editable_geometry(reordered).unwrap(),
        ScenePlacementAssetTarget::EditableMesh { .. }
    ));
    let target = ScenePlacementAssetTarget::EditableMesh {
        geometry: geometry.clone(),
        color_srgb: [1, 2, 3],
        roughness_milli: 221,
        collision: false,
    };
    assert_eq!(target.with_editable_geometry(geometry).unwrap(), target);
}
