//! 走正式保存与回读，区分可恢复的移出场景、按原身份恢复及不可逆的明确删除。

use super::*;
use crate::references::{is_archive_scene, validate_glb_references};

fn without(source: &[u8], id: &str) -> ScenePlacementsAsset {
    let mut scene = read_scene_placements(source, PATH).unwrap();
    scene.placements.retain(|item| item.id != id);
    scene
}

fn erase(source: &[u8], id: &str) -> Result<Vec<u8>, String> {
    replace_scene_author_placements_with_deletions(source, PATH, &without(source, id), &HashSet::from([id.to_owned()]))?
        .ok_or_else(|| "未执行删除".into())
}

#[test]
fn full_save_keeps_other_scenes_and_animated_leaf_rejoins_at_its_own_index() {
    let input = fixture();
    let (mut original, bin) = read_chunks(&input).unwrap();
    original["scene"] = json!(1);
    original["scenes"].as_array_mut().unwrap().insert(0, json!({"name":"作者场景", "nodes":[4]}));
    original["animations"][0]["channels"][0]["target"]["node"] = json!(3);
    original["nodes"][3]["extras"]["vendor"] = json!({"raw":45});
    let mut orphan = original["nodes"][3].clone();
    orphan["extras"][PLACEMENT_ID] = json!("old");
    orphan["extras"][PLACEMENT_FIELDS] = json!(r#"{"editor":{"name":"旧名称"},"future":1}"#);
    original["nodes"].as_array_mut().unwrap().push(orphan);
    let source = write_chunks(&original, bin).unwrap();
    let desired = read_scene_placements(&source, PATH).unwrap();
    let removed = without(&source, "c");
    let detached = write_scene_placements_glb(&removed, PATH, Some(&source)).unwrap();
    validate_glb_references(&detached).unwrap();
    let (off, off_bin) = read_chunks(&detached).unwrap();
    assert_eq!(off_bin, bin);
    assert_eq!(off["scene"], 1);
    assert_eq!(off["scenes"][0], original["scenes"][0]);
    assert!(is_archive_scene(&off["scenes"][2]));
    assert_eq!(off["scenes"][2]["nodes"], json!([3]));
    assert_eq!(off["nodes"], original["nodes"]);
    assert_eq!(off["animations"], original["animations"]);
    assert_eq!(read_scene_placements(&detached, PATH).unwrap().placements, removed.placements);
    assert!(replace_scene_author_placements(&detached, PATH, &removed).unwrap().is_none());
    assert!(erase(&detached, "old").is_err());
    let back = replace_scene_author_placements(&detached, PATH, &desired).unwrap().unwrap();
    validate_glb_references(&back).unwrap();
    let (joined, new_bin) = read_chunks(&back).unwrap();
    assert_eq!(new_bin, bin);
    assert_eq!(joined["scenes"][0], original["scenes"][0]);
    assert_eq!(joined["scenes"][1], original["scenes"][1]);
    assert!(joined["scenes"][2].get("nodes").is_none());
    assert_eq!(joined["nodes"], original["nodes"]);
    assert_eq!(joined["animations"], original["animations"]);
    assert_eq!(read_scene_placements(&back, PATH).unwrap().placements, desired.placements);
}

#[test]
fn legacy_name_migration_must_not_alias_an_archived_animation_path() {
    let source = fixture();
    let (mut doc, bin) = read_chunks(&source).unwrap();
    doc["nodes"][1]["name"] = json!("a");
    doc["nodes"][1]["extras"][PLACEMENT_FIELDS] = json!(r#"{"editor":{"name":"保留对象"}}"#);
    doc["nodes"].as_array_mut().unwrap().push(json!({"name":"保留对象"}));
    doc["scenes"].as_array_mut().unwrap().push(json!({"nodes":[5],"extras":{"feathrise_detached_nodes":true}}));
    doc["animations"][0]["channels"].as_array_mut().unwrap().push(
        json!({"sampler":0,"target":{"node":5,"path":"translation"}}));
    let file = write_chunks(&doc, bin).unwrap();
    validate_glb_references(&file).unwrap();
    let scene = read_scene_placements(&file, PATH).unwrap();
    for error in [sync_scene_glb_names(&file, scene.scene_id.as_str(), "改名").unwrap_err(),
        write_scene_placements_glb(&scene, PATH, Some(&file)).unwrap_err()] {
        assert!(error.contains("动画名称路径"), "{error}");
    }
}

#[test]
fn detached_parent_and_child_keep_local_hierarchy_and_recover_author_payloads() {
    let source = fixture();
    let (original, bin) = read_chunks(&source).unwrap();
    let desired = read_scene_placements(&source, PATH).unwrap();
    for (id, position) in [("a", 1), ("b", 2)] {
        let detached = replace_scene_author_placements(&source, PATH, &without(&source, id)).unwrap().unwrap();
        let (off, _) = read_chunks(&detached).unwrap();
        assert_eq!(off["nodes"][5]["extras"][node_graph::ANCHOR], position);
        assert_eq!(off["nodes"][5]["mesh"], original["nodes"][position]["mesh"]);
        assert_eq!(off["nodes"][1]["children"], json!([2]));
        assert!(off["nodes"][position].get("mesh").is_none());
        assert_eq!(off["animations"], original["animations"]);
        validate_glb_references(&detached).unwrap();
        let back = write_scene_placements_glb(&desired, PATH, Some(&detached)).unwrap();
        let (joined, new_bin) = read_chunks(&back).unwrap();
        assert_eq!(new_bin, bin);
        assert!(joined["nodes"].as_array().unwrap().starts_with(original["nodes"].as_array().unwrap()));
        assert_eq!(joined["nodes"][5], removal::empty_slot());
        assert_eq!(joined["scenes"], original["scenes"]);
        assert_eq!(read_scene_placements(&back, PATH).unwrap().placements, desired.placements);
        let mut conflict = off;
        conflict["nodes"][5]["extras"]["foreign"] = json!("不能覆盖");
        let bad = write_chunks(&conflict, bin).unwrap();
        assert!(replace_scene_author_placements(&bad, PATH, &desired).is_err());
    }
}

#[test]
fn explicit_deletion_checks_all_links_before_reclaiming_a_single_node() {
    let source = fixture();
    let (original, bin) = read_chunks(&source).unwrap();
    assert!(erase(&source, "a").unwrap_err().contains("动画"));
    assert!(erase(&source, "b").unwrap_err().contains("层级"));
    for (case, expected) in [
        ("trs", "动画"), ("pointer", "动画"), ("skin", "蒙皮"), ("other", "其他场景"),
        ("material", "材质"), ("model", "材质"), ("draft", "材质"), ("extension", "扩展"),
        ("extras", "附加"), ("nested", "未知摆放"), ("lod", "MSFT_lod"),
    ] {
        let mut doc = original.clone();
        match case {
            "trs" => doc["animations"][0]["channels"][0]["target"]["node"] = json!(3),
            "pointer" => doc["animations"][0]["channels"][0]["target"] = json!({
                "path":"pointer", "extensions":{"KHR_animation_pointer":{"pointer":"/nodes/3/translation"}}
            }),
            "skin" => doc["skins"] = json!([{"joints":[3],"skeleton":3}]),
            "other" => doc["scenes"].as_array_mut().unwrap().push(json!({"nodes":[3]})),
            "material" => doc["animations"][0]["extras"]["feathrise_material_tracks"] = json!({"c":{}}),
            "model" => doc["animations"][0]["extras"]["feathrise_material_tracks"] = json!({"node:3":{}}),
            "draft" => doc["nodes"][0]["extras"]["feathrise_scene_animation_drafts"] =
                json!([{"feathrise_material_tracks":{"c":{}}}]),
            "extension" => doc["extensions"]["VENDOR_link"] = json!({"node":3}),
            "extras" => doc["nodes"][3]["extras"]["custom"] = json!(42),
            "nested" => doc["nodes"][3]["extras"][PLACEMENT_FIELDS] = json!(r#"{"editor":{"custom":true}}"#),
            "lod" => doc["nodes"][2]["extensions"]["MSFT_lod"] = json!({"ids":[3]}),
            _ => unreachable!(),
        }
        let file = write_chunks(&doc, bin).unwrap();
        let error = erase(&file, "c").unwrap_err();
        assert!(error.contains(expected), "{case}: {error}");
        assert_eq!(read_chunks(&file).unwrap().0, doc);
    }
    let removed = erase(&source, "c").unwrap();
    let (result, new_bin) = read_chunks(&removed).unwrap();
    assert_eq!(new_bin, bin);
    assert_eq!(result["nodes"][3], removal::empty_slot());
    assert_eq!(result["nodes"][4], original["nodes"][4]);
    for key in ["animations", "skins", "materials", "meshes"] { assert_eq!(result[key], original[key]); }
    assert_eq!(read_scene_placements(&removed, PATH).unwrap().placements, without(&source, "c").placements);
    assert!(erase(&removed, "c").is_err());
    validate_glb_references(&removed).unwrap();
}

#[test]
fn unchanged_save_repairs_only_an_orphan_animation_and_duplicate_restore_fails() {
    let source = fixture();
    let (mut doc, bin) = read_chunks(&source).unwrap();
    doc["animations"][0]["channels"][0]["target"]["node"] = json!(3);
    doc["scenes"][0]["nodes"] = json!([0,1,4]);
    let off = write_chunks(&doc, bin).unwrap();
    let removed = read_scene_placements(&off, PATH).unwrap();
    let fixed = replace_scene_author_placements(&off, PATH, &removed).unwrap().unwrap();
    validate_glb_references(&fixed).unwrap();
    assert!(replace_scene_author_placements(&fixed, PATH, &removed).unwrap().is_none());
    let (fixed_doc, _) = read_chunks(&fixed).unwrap();
    assert_eq!(fixed_doc["animations"], doc["animations"]);
    assert_eq!(fixed_doc["nodes"], doc["nodes"]);
    let duplicate = doc["nodes"][3].clone();
    doc["nodes"].as_array_mut().unwrap().push(duplicate);
    let bad = write_chunks(&doc, bin).unwrap();
    let desired = read_scene_placements(&source, PATH).unwrap();
    assert!(replace_scene_author_placements(&bad, PATH, &desired).is_err());
}

#[test]
fn partial_restores_keep_each_unmanaged_root_and_conflicting_extras_are_never_overwritten() {
    let input = fixture();
    let (mut doc, bin) = read_chunks(&input).unwrap();
    doc["nodes"][1].as_object_mut().unwrap().remove("children");
    doc["nodes"].as_array_mut().unwrap().push(json!({"name":"空组"}));
    doc["scenes"][0] = json!({"nodes":[0,1,5,2,3,4],"extras":{"author":"原值"}});
    let source = write_chunks(&doc, bin).unwrap();
    let all = read_scene_placements(&source, PATH).unwrap();
    let mut bytes = source.clone();
    for keep in ["ac", "a", "", "c", "bc", "abc"] {
        let mut desired = all.clone();
        desired.placements.retain(|p| keep.contains(p.id.as_str()));
        bytes = write_scene_placements_glb(&desired, PATH, Some(&bytes)).unwrap();
        let (saved, _) = read_chunks(&bytes).unwrap();
        let expected = doc["scenes"][0]["nodes"].as_array().unwrap().iter().filter(|entry| {
            doc["nodes"][index(entry).unwrap()]["extras"][PLACEMENT_ID].as_str().is_none_or(|id| keep.contains(id))
        }).cloned().collect::<Vec<_>>();
        assert_eq!(saved["scenes"][0]["nodes"], json!(expected), "{keep}");
        assert_eq!(saved["scenes"][0]["extras"]["author"], "原值");
        assert_eq!(saved["nodes"], doc["nodes"]);
        assert_eq!(saved["animations"], doc["animations"]);
    }
    assert_eq!(read_chunks(&bytes).unwrap().0["scenes"][0], doc["scenes"][0]);
    for extras in [json!(["原作者数组"]), json!({"feathrise_detached_order":{"vendor":1}})] {
        doc["scenes"][0]["extras"] = extras;
        let bad = write_chunks(&doc, bin).unwrap();
        assert!(write_scene_placements_glb(&without(&source, "b"), PATH, Some(&bad)).is_err());
        assert_eq!(read_chunks(&bad).unwrap().0, doc);
    }
}

#[test]
fn only_an_explicitly_deleted_external_tail_is_reclaimed() {
    let source = fixture();
    let mut desired = read_scene_placements(&source, PATH).unwrap();
    let add = |id: &str| serde_json::from_value::<ScenePlacementRecord>(json!({"id":id,"asset_path":"assets/external.glb",
        "translation":[0,0,0],"yaw_degrees":0,"scale":[1,1,1]})).unwrap();
    desired.placements.extend([add("before"), add("after")]);
    let file = write_scene_placements_glb(&desired, PATH, Some(&source)).unwrap();
    let off = replace_scene_author_placements(&file, PATH, &without(&file, "before")).unwrap().unwrap();
    let deleted = erase(&off, "after").unwrap();
    let (doc, _) = read_chunks(&deleted).unwrap();
    assert_eq!(doc["nodes"].as_array().unwrap().len(), 6);
    assert_eq!(doc["nodes"][5]["extras"][PLACEMENT_ID], "before");
    assert_eq!(doc["nodes"][5], read_chunks(&file).unwrap().0["nodes"][5]);
    assert!(erase(&deleted, "before").is_err());
    validate_glb_references(&deleted).unwrap();
}

#[test]
fn deleting_the_last_user_of_an_animated_resource_is_blocked_but_shared_users_are_safe() {
    let source = fixture();
    let (mut doc, bin) = read_chunks(&source).unwrap();
    let pointer = |path: &str| json!({"path":"pointer",
        "extensions":{"KHR_animation_pointer":{"pointer":path}}});
    doc["animations"][0]["channels"][0]["target"] = pointer("/materials/0/pbrMetallicRoughness/roughnessFactor");
    let shared = write_chunks(&doc, bin).unwrap();
    let (kept, _) = read_chunks(&erase(&shared, "c").unwrap()).unwrap();
    assert_eq!(kept["animations"], doc["animations"]);
    assert_eq!(kept["materials"], doc["materials"]);

    let material = doc["materials"][0].clone();
    let mut mesh = doc["meshes"][0].clone();
    mesh["primitives"][0]["material"] = json!(1);
    mesh["weights"] = json!([0.0]);
    doc["meshes"].as_array_mut().unwrap().push(mesh);
    doc["materials"].as_array_mut().unwrap().push(material);
    doc["nodes"][3]["mesh"] = json!(1);
    doc["nodes"][3]["extras"][BUILTIN_MESH] = json!(1);
    doc["nodes"][0]["extras"][GEOMETRY_HASH] = json!(geometry_hash(&doc, bin));
    for path in ["/materials/1/pbrMetallicRoughness/roughnessFactor", "/meshes/1/weights/0"] {
        doc["animations"][0]["channels"][0]["target"] = pointer(path);
        let file = write_chunks(&doc, bin).unwrap();
        assert!(erase(&file, "c").unwrap_err().contains("最后一个挂载实例"));
    }
    let mut draft = read_scene_placements(&source, PATH).unwrap();
    let mut lamp = draft.placements[0].clone();
    lamp.id = "lamp".into();
    lamp.asset_target = ScenePlacementAssetTarget::from_local_light([1.;3], 450., None, None).unwrap();
    draft.placements.push(lamp);
    let file = write_scene_placements_glb(&draft, PATH, Some(&source)).unwrap();
    let (mut doc, bin) = read_chunks(&file).unwrap();
    let (clean, _) = read_chunks(&erase(&file, "lamp").unwrap()).unwrap();
    assert_eq!(clean["extensions"], doc["extensions"]);
    doc["animations"][0]["channels"][0]["target"] = pointer("/extensions/KHR_lights_punctual/lights/0/intensity");
    let file = write_chunks(&doc, bin).unwrap();
    assert!(erase(&file, "lamp").unwrap_err().contains("最后一个挂载实例"));
    let (clean, _) = read_chunks(&erase(&file, "c").unwrap()).unwrap();
    assert_eq!(clean["extensions"], doc["extensions"]);
}
