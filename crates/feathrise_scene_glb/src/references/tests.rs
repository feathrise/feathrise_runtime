use super::*;

fn fixture() -> Value {
    json!({
        "asset":{"version":"2.0"},"scenes":[{"nodes":[0]},{"name":"Feathrise · Detached","nodes":[1]}],"scene":0,
        "nodes":[{"name":"main"},{"name":"author"},{"name":"parent","children":[3]},{"name":"保留"},{"name":"loose"}],
        "accessors":[{},{}],
        "animations":[{"samplers":[{"input":0,"output":1}],
            "channels":[{"sampler":0,"target":{"node":3,"path":"translation"}},{"sampler":0,"target":{"node":3,"path":"rotation"}}]}]
    })
}

#[test]
fn keeps_ancestors_author_scenes_unrelated_nodes_and_unknown_data() {
    let mut doc = fixture();
    doc["extras"] = json!({"opaque":{"index":99,"nodes":[100]}});
    let old = doc.clone();
    let report = inspect_document(&doc).unwrap();
    assert_eq!(report.missing_bindings.len(), 2);
    assert!(validate_document(&doc).unwrap_err().contains("nodes[3]"));
    assert!(repair_document(&mut doc).unwrap());
    assert_eq!(doc["scenes"][2]["nodes"], json!([2]));
    assert_ne!(doc["scenes"][2]["name"], doc["scenes"][1]["name"]);
    assert!(is_archive_scene(&doc["scenes"][2]));
    assert_eq!(inspect_document(&doc).unwrap().orphan_nodes, vec![4]);
    assert!(!repair_document(&mut doc).unwrap());
    doc["scenes"].as_array_mut().unwrap().pop();
    assert_eq!(doc, old);
}

#[test]
fn no_partial_repair_of_invalid_references() {
    for (where_, bad) in [
        ("/nodes/2/children/0", json!(2)),
        ("/nodes/2/children/0", json!(0)),
        ("/scene", json!(2)),
        ("/animations/0/channels/1/target/node", json!(90)),
        ("/animations/0/channels/0/sampler", json!(3)),
        ("/animations/0/samplers/0/output", json!(5)),
        ("/scenes/1/nodes", json!([1, 1])),
        ("/nodes/3", json!({"extras":{"feathrise_empty_placement_slot":true}})),
    ] {
        let mut doc = fixture();
        *doc.pointer_mut(where_).unwrap() = bad;
        let source = doc.clone();
        assert!(repair_document(&mut doc).is_err(), "{where_}");
        assert_eq!(doc, source);
    }
    assert!(validate_glb_json_references(br#"{"nodes":[],"n\u006fdes":[]}"#).is_err());
}

#[test]
fn skin_joints_have_to_exist_in_the_same_scene_including_after_repair() {
    let mut doc = fixture();
    doc["nodes"][3]["skin"] = json!(0);
    doc["skins"] = json!([{"joints":[0]}]);
    let before = doc.clone();
    assert!(repair_document(&mut doc).unwrap_err().contains("skins[0]"));
    assert_eq!(doc, before);
    doc["skins"][0]["joints"] = json!([2]);
    assert!(repair_document(&mut doc).unwrap());
}

#[test]
fn pointer_channels_and_existing_archive_share_the_validation() {
    let mut doc = fixture();
    doc["animations"][0]["channels"][0]["target"] =
        json!({"path":"pointer","extensions":{"KHR_animation_pointer":{"pointer":"/nodes/4/translation"}}});
    doc["scenes"]
        .as_array_mut()
        .unwrap()
        .push(json!({"extras":{(ARCHIVE_KEY):true}}));
    assert!(repair_document(&mut doc).unwrap());
    assert_eq!(doc["scenes"][2]["nodes"], json!([2, 4]));
    for bad in ["/nodes/7/translation", "/nodes/4", "/nodes/04/rotation", "/nodes/4/"] {
        doc["animations"][0]["channels"][0]["target"]["extensions"]["KHR_animation_pointer"]["pointer"] = json!(bad);
        assert!(validate_document(&doc).is_err());
    }
}

#[test]
fn disabled_constraints_collections_and_morphs_still_hold_references() {
    let mut doc = fixture();
    for extras in [
        json!({"feathriseBoneCollections":{"groups":[{"nodes":[9]}]}}),
        json!({"feathriseBoneCollections":{"groups":[],"solo":0}}),
        json!({"feathriseRig":{"controllers":[9],"constraints":[]}}),
        json!({"feathriseRig":{"controllers":[],"constraints":[{"node":0,"target":1,"weight":1.0,"enabled":false,"kind":{"type":"twoBoneIk","pole":9}}]}}),
        json!({"feathriseRig":{"controllers":[],"constraints":[],"colliders":[{"start":0,"end":9,"radius":1.0}]}}),
    ] {
        doc["extras"] = extras;
        assert!(inspect_document(&doc).is_err());
    }
    doc["extras"] = json!({});
    for target in [
        json!({"node":3,"path":"weights"}),
        json!({"path":"pointer","extensions":{"KHR_animation_pointer":{"pointer":"/nodes/3/weights"}}}),
    ] {
        doc["animations"][0]["channels"][0]["target"] = target;
        assert!(inspect_document(&doc).unwrap_err().contains("权重"));
    }
}

#[test]
fn material_tracks_distinguish_model_meshes_from_scene_placements() {
    let mut doc = fixture();
    doc["scenes"][0]["nodes"] = json!([0,2]);
    doc["nodes"][0] = json!({"mesh":0,"skin":0,"extras":{"feathrise_id":"body"}});
    doc["meshes"] = json!([{"primitives":[{"attributes":{"POSITION":0}}]}]);
    doc["skins"] = json!([{"joints":[3]}]);
    doc["animations"][0]["extras"]["feathrise_material_tracks"] = json!({"node:0":{}});
    validate_document(&doc).unwrap();
    doc["animations"][0]["extras"]["feathrise_material_tracks"] = json!({"body":{}});
    assert!(validate_document(&doc).unwrap_err().contains("body"));

    // 反向边界：外链摆放能直接定位图元，但它在当前 GLB 内没有可绑定的 mesh。
    doc["nodes"][0] = json!({"extras":{"feathrise_id":"body",
        "feathrise_placement":r#"{"asset_target":{"kind":"primitive","mesh":0,"primitive":0}}"#}});
    validate_document(&doc).unwrap();
    doc["animations"][0]["extras"]["feathrise_material_tracks"] = json!({"node:0":{}});
    assert!(validate_document(&doc).unwrap_err().contains("node:0"));
}

#[test]
fn invalid_linked_resources_and_material_drafts_block_changes() {
    for (table, data) in [
        ("meshes", json!([{"primitives":[{"attributes":{"POSITION":5}}]}])),
        ("accessors", json!([{"sparse":{"indices":{"bufferView":2}}},{}])),
        (
            "materials",
            json!([{"extensions":{"KHR_materials_clearcoat":{"clearcoatTexture":{"index":1}}}}]),
        ),
        ("bufferViews", json!([{"buffer":1}])),
        ("textures", json!([{"source":3}])),
        ("images", json!([{"bufferView":2}])),
        ("skins", json!([{"joints":[100]}])),
    ] {
        let mut doc = fixture();
        doc[table] = data;
        assert!(inspect_document(&doc).unwrap_err().contains(table), "{table}");
    }
    let mut doc = fixture();
    doc["nodes"][0]["extras"] = json!({"feathrise_scene_animation_drafts":[{"feathrise_material_tracks":{"bad":{}}}]});
    assert!(repair_document(&mut doc).unwrap_err().contains("bad"));
}

#[test]
fn patches_only_the_archive_even_with_unknown_large_numbers() {
    for retained in [
        None,
        Some(json!({"extras":{(ARCHIVE_KEY):true}})),
        Some(json!({"extras":{(ARCHIVE_KEY):true},"nodes":[4]})),
    ] {
        let mut doc = fixture();
        if let Some(scene) = retained {
            doc["scenes"].as_array_mut().unwrap().push(scene);
        }
        doc["extras"] = json!({"vendor":"decimal-string"});
        let literal = "18446744073709551615999";
        let mut body = serde_json::to_string_pretty(&doc)
            .unwrap()
            .replace("\"decimal-string\"", literal)
            .into_bytes();
        body.resize(body.len().next_multiple_of(4), b' ');
        let mut bytes = b"glTF\x02\0\0\0".to_vec();
        bytes.extend_from_slice(&((body.len() + 20) as u32).to_le_bytes());
        bytes.extend_from_slice(&(body.len() as u32).to_le_bytes());
        bytes.extend_from_slice(b"JSON");
        bytes.extend(body);
        let repaired = repair_glb_references(&bytes).unwrap();
        assert!(std::str::from_utf8(&repaired[20..]).unwrap().contains(literal));
        validate_glb_references(&repaired).unwrap();
        assert_eq!(repaired, repair_glb_references(&repaired).unwrap());
    }
}

#[test]
fn preserves_binary_custom_chunks_and_padded_data_on_disk_roundtrip() {
    let mut bytes = crate::placement_glb::write_chunks_preserving(
        &fixture(),
        &[9, 8, 7, 6],
        b"glTF\x02\0\0\0\x18\0\0\0\x04\0\0\0JSON{}  ",
    )
    .unwrap();
    bytes.extend_from_slice(b"\x04\0\0\0TEST\x01\x02\x03\x04");
    let len = bytes.len() as u32;
    bytes[8..12].copy_from_slice(&len.to_le_bytes());
    let repaired = repair_glb_references(&bytes).unwrap();
    assert!(repaired.ends_with(&bytes[bytes.len() - 16..]));
    assert_eq!(repaired, repair_glb_references(&repaired).unwrap());
}
