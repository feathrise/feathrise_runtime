//! 核对独立格式按自己的版本读入，防止直接反序列化绕过注册表校验。

use crate::*;
use crate::authoring_io::parse_json_bytes;
use serde_json::{Value, json};

fn check<T: serde::de::DeserializeOwned>(mut fields: Value, current: u32) {
    fields.as_object_mut().unwrap().remove("schema_version");
    assert!(serde_json::from_value::<T>(fields.clone()).is_err());
    for invalid in [Value::Null, json!("1"), json!(-1), json!(current - 1), json!(current + 1)] {
        fields["schema_version"] = invalid;
        assert!(serde_json::from_value::<T>(fields.clone()).is_err());
        let encoded = serde_json::to_vec(&fields).unwrap();
        assert!(parse_json_bytes::<T>(&encoded).is_err());
    }
    fields["schema_version"] = json!(current);
    let encoded = serde_json::to_vec(&fields).unwrap();
    parse_json_bytes::<T>(&encoded).unwrap();
}

#[test]
fn catalog_and_environment_versions_are_independent_of_the_scene_version() {
    let empty = json!({"presets":[]});
    check::<BuildingPresetCatalogAsset>(empty.clone(), BUILDING_PRESET_SCHEMA_VERSION);
    check::<CourtyardPresetCatalogAsset>(empty.clone(), COURTYARD_PRESET_SCHEMA_VERSION);
    check::<WaterPresetCatalogAsset>(empty.clone(), WATER_PRESET_SCHEMA_VERSION);
    check::<VegetationPresetCatalogAsset>(empty, VEGETATION_PRESET_SCHEMA_VERSION);
    check::<SurfacePresetCatalogAsset>(json!({
        "texture_resolution":[256, 256], "presets":[], "base_color_array_path":"base.ktx2",
        "normal_array_path":"normal.ktx2", "arm_height_array_path":"arm.ktx2"
    }), SURFACE_PRESET_SCHEMA_VERSION);
    check::<WorldEnvironmentAsset>(json!(WorldEnvironmentAsset::default()), WORLD_ENVIRONMENT_SCHEMA_VERSION);
}

#[test]
fn voxel_and_water_sources_reject_unknown_versions_before_adoption() {
    check::<SceneVoxelTerrainSource>(json!({
        "scene_id":"SCENE-01", "terrain_id":"hill", "cell_size_meters":0.25,
        "min":[0, 0, 0], "max":[1, 1, 1]
    }), SCENE_SCHEMA_VERSION);
    let mut water = SceneWaterAsset { scene_id: SceneId::parse("SCENE-01").unwrap(), ..Default::default() };
    check::<SceneWaterAsset>(json!(water), SCENE_SCHEMA_VERSION);
    water.schema_version += 1;
    assert!(water.validate(&water.scene_id).is_err());
}

#[test]
fn legacy_motion_checks_its_own_version_scene_and_duplicate_keys() {
    let id = SceneId::parse("MAP-bridge").unwrap();
    let load = |json: &str| SceneMotionAsset::from_sidecar(
        Ok(Some(format!("\u{feff}{json}").into_bytes())), &id,
    ).tracks;
    let valid = r#"{"schema_version":1,"scene_id":"MAP-bridge","tracks":[]}"#;
    assert!(load(valid).unwrap().is_empty());
    assert!(load(&valid.replace(":1,", ":2,")).is_err());
    assert!(load(&valid.replace("MAP-bridge", "MAP-other")).is_err());
    let duplicate = valid.replace("[]", r#"[],"extra":{"id":1,"\u0069d":2}"#);
    assert!(load(&duplicate).unwrap_err().contains("重复字段"));
}
