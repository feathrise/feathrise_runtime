use super::*;

const WATER: &str = include_str!("water.map_water.json");
const PORTALS: &str = include_str!("portals.map_portals.json");

fn workspace(case: &str) -> std::path::PathBuf {
    let root = env::temp_dir().join(format!("feathrise-migrate-{}-{case}", std::process::id()));
    fs::create_dir(&root).unwrap();
    root
}

#[test]
fn old_files_migrate_to_isolated_checked_copies_only() {
    let root = workspace("known");
    for (old, text, name) in [
        ("water.map_water.json", WATER, SCENE_WATER_FILE_NAME),
        ("portals.map_portals.json", PORTALS, SCENE_PORTALS_FILE_NAME),
    ] {
        let source = root.join(old);
        let bytes = format!("\u{feff}{text}");
        fs::write(&source, &bytes).unwrap();
        let directory = root.join("candidate");
        assert!(parse_json_bytes::<SceneWaterAsset>(bytes.as_bytes()).is_err());
        assert!(parse_json_bytes::<ScenePortalsAsset>(bytes.as_bytes()).is_err());
        run(&source, Some(&directory)).unwrap();
        let path = directory.join(name);
        let actual = fs::read_to_string(&path).unwrap();
        assert!(!actual.contains("\"map_id\""));
        if name == SCENE_WATER_FILE_NAME {
            let water: SceneWaterAsset = parse_json_bytes(actual.as_bytes()).unwrap();
            assert_eq!(water.layers[0].mask_source_path, "maps/MAP-bridge/water/lake.r8");
            assert!(actual.contains("-2.75000") && actual.contains("18446744073709551617"));
        } else {
            let portals: ScenePortalsAsset = parse_json_bytes(actual.as_bytes()).unwrap();
            assert_eq!(portals.portals[0].target.scene_id.as_str(), "MAP-bridge");
            assert_eq!(portals.portals[0].target.portal_id.as_deref(), Some("west"));
            assert!(actual.contains("1.25000"));
        }
        fs::write(&path, "已有副本").unwrap();
        assert!(run(&source, Some(&directory)).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "已有副本");
        assert_eq!(fs::read_to_string(&source).unwrap(), bytes);
        fs::remove_file(path).unwrap();
        fs::remove_dir(directory).unwrap();
        fs::remove_file(source).unwrap();
    }
    fs::remove_dir(root).unwrap();
}

#[test]
fn inspect_future_metadata_but_reject_unknown_versions_and_ambiguous_targets() {
    let root = workspace("rejected");
    let directory = root.join("rejected");
    let water = root.join("water.map_water.json");
    fs::write(&water, r#"{"schema_version":999,"scene_id":"new","extra":1e999}"#).unwrap();
    run(&water, None).unwrap();
    assert!(run(&water, Some(&directory)).is_err());
    for invalid in [
        WATER.replace("\"schema_version\": 1,", ""),
        WATER.replace("\"schema_version\": 1", "\"schema_version\": 9"),
        WATER.replace("\"schema_version\": 1", "\"schema_version\": 1,\"schema_version\": 1"),
        WATER.replace("\"map_id\"", "\"scene_id\": null, \"map_id\""),
        WATER.replace("512, 512", "0, 0"),
    ] {
        fs::write(&water, &invalid).unwrap();
        assert!(run(&water, Some(&directory)).is_err());
        assert_eq!(fs::read_to_string(&water).unwrap(), invalid);
    }
    let portals = root.join("portals.map_portals.json");
    for invalid in [
        r#"{"schema_version":1,"map_id":"A","portals":[["x",{"map_id":"A","portal_id":"x"}]]}"#.to_owned(),
        PORTALS.replace("\"portal_id\": \"west\"", r#""portal_id":"east","portal_\u0069d":"west""#),
        PORTALS.replace("\"portal_id\": \"west\",", ""),
        PORTALS.replace("\"portal_id\": \"west\"", "\"portal_id\": \"unknown\""),
        PORTALS.replace("\"target\": {", "\"target\": {\"scene_id\":null,"),
        PORTALS.replace("\"target\": {\"map_id\": \"MAP-bridge\"", "\"target\": {\"map_id\": \"other\""),
    ] {
        fs::write(&portals, &invalid).unwrap();
        assert!(run(&portals, Some(&directory)).is_err());
        assert_eq!(fs::read_to_string(&portals).unwrap(), invalid);
    }
    assert!(!directory.exists());
    fs::remove_file(water).unwrap();
    fs::remove_file(portals).unwrap();
    fs::remove_dir(root).unwrap();
}
