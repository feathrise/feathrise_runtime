//! 用原始数值词元和两条真实解析入口检查扩展、重复键、路径与版本保护。
use super::*;
use crate::{SceneCatalogAsset, SCENE_SCHEMA_VERSION};
use serde_json::{Value, json};

#[test]
fn editor_and_runtime_share_duplicate_bom_and_catalog_errors() {
    let start = format!(r#"{{"schema_version":{SCENE_SCHEMA_VERSION},"scenes":[]"#);
    for (tail, key) in [
        (r#","unknown":{"a":1,"\u0061":2}}"#, "a"),
        (r#","rows":[{"x":[{"tag":1,"tag":2}]}]}"#, "tag"),
        (r#","scenes":[]}"#, "scenes"),
    ] {
        let bytes = format!("\u{feff}{start}\n{tail}");
        let slice = parse_json_bytes::<SceneCatalogAsset>(bytes.as_bytes()).unwrap_err();
        let file = parse_json_reader::<SceneCatalogAsset>(BufReader::with_capacity(1, bytes.as_bytes())).unwrap_err();
        assert_eq!(slice.to_string(), file.to_string());
        assert!(slice.to_string().contains(key) && slice.line() == 2 && slice.column() > 0, "{slice}");
    }
    let row = json!({"id":"one","folder":"scenes/#1","display_name":"A"});
    let mut catalog = json!({"schema_version":SCENE_SCHEMA_VERSION, "scenes":[row,row]});
    assert!(parse_json_bytes::<SceneCatalogAsset>(catalog.to_string().as_bytes()).is_err());
    catalog["scenes"][1]["id"] = json!("two");
    catalog["scenes"][1]["folder"] = json!("../private");
    assert!(parse_json_reader::<SceneCatalogAsset>(catalog.to_string().as_bytes()).is_err());
}

#[test]
fn checked_readers_reject_invalid_ignored_strings_and_raw_token_injection() {
    for tail in [
        b"\"future\":\"\xff\"}".as_slice(),
        br#""future":{"$serde_json::private::RawValue":"{\"x\":1,\"x\":2}"}}"#,
    ] {
        let bytes = [br#"{"schema_version":2,"scenes":[],"#.as_slice(), tail].concat();
        assert!(parse_json_bytes::<SceneCatalogAsset>(&bytes).is_err());
        assert!(parse_json_reader::<SceneCatalogAsset>(bytes.as_slice()).is_err());
    }
    let raw = format!(r#"{{"pad":"{}","海":"💧"}}"#, "a".repeat(8180));
    let mut reader = BufReader::with_capacity(1, raw.as_bytes());
    assert_eq!(parse_json_reader::<Value>(&mut reader).unwrap()["海"], "💧");
}

#[test]
fn explicit_manifest_save_upgrades_known_fields_and_keeps_nested_extensions() {
    let raw = br#"{"schema_version":2,"id":"scene","display_name":"s","runtime_scene":"data_driven",
        "world_min":[0,0],"world_max":[64,64],"default_spawn":[21,7,-13],
        "terrain":{"kind":"sparse_clipmap","glb_path":"","resolution":[513,513],"base_height":-80.0,
        "height_scale":160.0,"player_collision_preload_radius_meters":16.0,
        "future":{"value":123456789012345678901234567890}}}"#;
    let manifest: crate::SceneManifestAsset = parse_json_bytes(raw).unwrap();
    let bytes = edit_manifest_bytes(Path::new("manifest"), raw, &manifest).unwrap();
    let saved: Value = parse_json_bytes(&bytes).unwrap();
    assert!(saved.get("environment").is_some());
    assert_eq!(saved["default_spawn"], json!([0.0,0.0,0.0]));
    assert!(saved["terrain"]["collision_lods"].is_array());
    assert!(saved["terrain"].get("player_collision_preload_radius_meters").is_none());
    assert!(std::str::from_utf8(&bytes).unwrap().contains("123456789012345678901234567890"));

    let mut extended = saved;
    extended["terrain"]["collision_lods"][0]["extension"] = json!({"keep": true});
    let raw = extended.to_string();
    let mut draft: crate::SceneManifestAsset = parse_json_bytes(raw.as_bytes()).unwrap();
    draft.display_name = "new".into();
    let saved = edit_manifest_bytes(Path::new("manifest"), raw.as_bytes(), &draft).unwrap();
    assert_eq!(parse_json_bytes::<Value>(&saved).unwrap()["terrain"]["collision_lods"][0]["extension"]["keep"], true);
    extended["default_spawn"] = json!({"future": true});
    assert!(edit_manifest_bytes(Path::new("manifest"), extended.to_string().as_bytes(), &draft).is_err());
}

#[test]
fn extensions_follow_scene_ids_and_original_number_tokens() {
    let source = concat!("\u{feff}", r#"{"schema_version":2,"scenes":[
        {"id":"a","folder":"scenes/a","display_name":"A","custom":{"n":12345678901234567890123456789}},
        {"id":"b","folder":"scenes/b","display_name":"B","custom":{"n":1.234567890123456789}}
    ],"extension":["a\b","}",{"z":1e-30}]}"#);
    let mut catalog: SceneCatalogAsset = parse_json_bytes(source.as_bytes()).unwrap();
    catalog.scenes.swap(0, 1);
    catalog.scenes[0].water_path = Some("scenes/b/water.scene_water.json".into());
    let bytes = edit_json_bytes(Path::new("catalog.json"), source.as_bytes(), &catalog).unwrap();
    let saved = std::str::from_utf8(&bytes).unwrap();
    assert!(saved.starts_with('\u{feff}') && saved.contains("12345678901234567890123456789")
        && saved.contains("1.234567890123456789") && saved.contains("1e-30"));
    let doc: Value = parse_json_bytes(&bytes).unwrap();
    assert_eq!(doc["scenes"][0]["custom"]["n"], json!(1.2345678901234567));
    assert_eq!(doc["scenes"][1]["id"], "a");
    assert!(doc["scenes"][1].get("water_path").is_none());
    assert_eq!(edit_json_bytes(Path::new("catalog.json"), &bytes, &catalog).unwrap(), bytes);
}

#[test]
fn only_requested_fields_change_in_unkeyed_json_tables() {
    let raw = br#"{"nodes":[{"extras":{"scene":"a","n":12345678901234567890123456789}},{"u":0.1234567890123456789012}]}"#;
    let mut next: Value = parse_json_bytes(raw).unwrap();
    next["nodes"][0]["extras"]["scene"] = json!("b");
    let saved = String::from_utf8(edit_json_bytes(Path::new("nodes"), raw, &next).unwrap()).unwrap();
    assert!(saved.contains("12345678901234567890123456789") && saved.contains("0.1234567890123456789012"));
    let rows = next["nodes"].as_array_mut().unwrap();
    rows.push(json!({"name":"appended"}));
    let appended = edit_json_bytes(Path::new("nodes"), saved.as_bytes(), &next).unwrap();
    assert!(String::from_utf8(appended).unwrap().contains("0.1234567890123456789012"));
    next["nodes"].as_array_mut().unwrap().pop();
    next["nodes"].as_array_mut().unwrap().remove(0);
    assert!(edit_json_bytes(Path::new("nodes"), saved.as_bytes(), &next).is_err());
}

#[test]
fn integer_ids_follow_the_row_when_order_changes() {
    #[derive(Serialize, Deserialize)]
    struct Layer { id: u64, enabled: bool }
    let raw = br#"[{"id":42,"enabled":false,"vendor":7},{"id":5,"enabled":false,"vendor":9}]"#;
    let mut layers: Vec<Layer> = parse_json_bytes(raw).unwrap();
    layers.reverse();
    layers[0].enabled = true;
    let saved = edit_json_bytes(Path::new("layers"), raw, &layers).unwrap();
    let rows: Value = parse_json_bytes(&saved).unwrap();
    assert_eq!(rows[0]["vendor"], 9);
    assert_eq!(rows[1]["vendor"], 7);
    assert_eq!(rows[0]["enabled"], true);
}

#[test]
fn ambiguous_nested_edits_and_invalid_versions_cannot_overwrite() {
    #[derive(Serialize, Deserialize)]
    struct Row { count: u32 }
    let rows = vec![Row { count: 7 }];
    let err = edit_json_bytes(Path::new("untitled.json"), br#"[{"count":3,"user":1}]"#, &rows).unwrap_err();
    assert!(err.contains("untitled.json") && err.contains("$[0].user"), "{err}");
    let path = Path::new("catalog.json");
    let original = br#"{"schema_version":2,"scenes":[]}"#;
    let future = SceneCatalogAsset { schema_version: SCENE_SCHEMA_VERSION + 1, ..Default::default() };
    assert!(edit_json_bytes(path, original, &future).is_err());
    let unknown = br#"{"schema_version":999,"scenes":[]}"#;
    assert!(edit_json_bytes(path, unknown, &SceneCatalogAsset::default()).is_err());
}

#[test]
fn json_depth_matches_serde_even_inside_ignored_fields() {
    let prefix = format!(r#"{{"schema_version":{SCENE_SCHEMA_VERSION},"scenes":[],"future":"#);
    for depth in [127, 128] {
        let nested = format!("{}0{}", "[".repeat(depth - 1), "]".repeat(depth - 1));
        let raw = format!("{prefix}{nested}}}");
        let reference = serde_json::from_str::<Value>(&raw);
        assert_eq!(reference.is_ok(), depth == 127);
        for result in [
            parse_json_bytes::<SceneCatalogAsset>(raw.as_bytes()),
            parse_json_reader::<SceneCatalogAsset>(raw.as_bytes()),
        ] {
            if let Err(expected) = &reference {
                let error = result.unwrap_err();
                assert_eq!((error.line(), error.column()), (expected.line(), expected.column()));
            } else {
                result.unwrap();
            }
        }
    }
}

#[test]
fn invalid_utf8_locations_match_at_every_chunk_boundary() {
    for (bytes, column) in [
        (b"[\n  \"\xe6\xb5\xb7!\xff\"]".as_slice(), 8), // 海跨块后另有坏字节。
        (b"[\n  \"\xe6\xb5!\"]".as_slice(), 4), // 续字节无效。
        (b"[\n  \"\xe6\xb5".as_slice(), 4), // 文件在字符中间截断。
    ] {
        let whole = parse_json_bytes::<Value>(bytes).unwrap_err();
        assert_eq!((whole.line(), whole.column()), (2, column));
        for split in 1..bytes.len() {
            let (first, rest) = bytes.split_at(split);
            let error = parse_json_reader::<Value>(first.chain(rest)).unwrap_err();
            assert_eq!(error.to_string(), whole.to_string(), "split={split}");
        }
    }
}

#[test]
fn excessive_depth_before_truncated_utf8_keeps_the_first_error() {
    let mut input = vec![b'['; 127];
    input.extend_from_slice(b"\n[\xf0\x9f\x92");
    let error = parse_json_reader::<Value>(input.as_slice()).unwrap_err();
    assert_eq!((error.line(), error.column()), (2, 1));
    // 解析器收尾再读 EOF 时，三字节残片长于结构检查停下时的列号。
    let mut checked = keys::Keys::default();
    checked.check(&input).unwrap_err();
    assert_eq!(checked.check(&[]).unwrap_err().column(), 1);
}
