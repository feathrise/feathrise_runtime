//! 使用公共节点编码结果更新作者字段，保留原节点上的未知数据。

use super::*;
use serde_json::Map;

pub(super) fn update(
    document: &mut Value, node_index: usize, old: &ScenePlacementRecord,
    new: &ScenePlacementRecord, template: &Value,
) -> Result<(), String> {
    let node = array(document, "nodes")?.get(node_index).ok_or("场景节点已变化")?;
    let mesh_changed = node.get("mesh") != template.get("mesh");
    if mesh_changed && (node.get("skin").is_some() || node.get("weights").is_some()
        || node.get("extensions").and_then(Value::as_object).is_some_and(|extensions|
            extensions.keys().any(|name| name != LIGHTS))
        || targets_weights(document, node_index)?)
    {
        return Err(format!("对象 {} 的蒙皮、形态或扩展不能随资产替换自动重绑", old.id));
    }
    let mut old_fields = serde_json::to_value(old).map_err(|error| error.to_string())?;
    for key in ["id", "translation", "yaw_degrees", "scale"] { old_fields.as_object_mut().unwrap().remove(key); }
    let new_fields = decode_fields(template)?;
    let mut fields = decode_fields(node)?;
    merge_known(fields.as_object_mut().ok_or("原摆放属性无效")?,
        old_fields.as_object().ok_or("原摆放记录无效")?,
        new_fields.as_object().ok_or("新摆放属性无效")?)?;

    // 这个标记只描述 GLB 旧占位符的歧义，旧摆放 JSON 的业务模型中没有对应字段。
    copy_optional(fields.as_object_mut().unwrap(), new_fields.as_object().unwrap(), EXPLICIT_ID_NAME);
    let encoded = edit_placement_fields(node["extras"][PLACEMENT_FIELDS].as_str().unwrap_or("{}"), &fields)?;
    let node = document["nodes"][node_index].as_object_mut().ok_or("场景节点无效")?;
    if old.editor.name != new.editor.name {
        copy_optional(node, template.as_object().ok_or("新节点无效")?, "name");
    }
    if mesh_changed { copy_optional(node, template.as_object().ok_or("新节点无效")?, "mesh"); }
    let extras = node.entry("extras").or_insert_with(|| json!({})).as_object_mut().ok_or("场景节点 extras 无效")?;
    let template_extras = template["extras"].as_object().ok_or("新节点 extras 无效")?;
    for key in [PLACEMENT_ID, COLLISION, BUILTIN_RECIPE, BUILTIN_MESH, "feathrise_builtin_source"] {
        copy_optional(extras, template_extras, key);
    }
    extras.insert(PLACEMENT_FIELDS.into(), encoded);
    // 改名、改组也会生成模板。光源与风区未动时，保留原节点上的扩展和数值原文。
    if old.asset_target == new.asset_target { return Ok(()); }
    for key in [RECT_LIGHT, WIND_ZONE] {
        merge_binding(extras, key, template_extras.get(key), old)?;
    }
    let target_light = template["extensions"].get(LIGHTS);
    if target_light.is_some() || node.get("extensions").and_then(|value| value.get(LIGHTS)).is_some() {
        let extensions = node.entry("extensions").or_insert_with(|| json!({}))
            .as_object_mut().ok_or("场景节点 extensions 无效")?;
        merge_binding(extensions, LIGHTS, target_light, old)?;
        if extensions.is_empty() { node.remove("extensions"); }
    }
    Ok(())
}

/// 同类对象只合并模板定义的字段。换成另一类对象时，不能擅自迁移或丢弃第三方数据。
fn merge_binding(
    fields: &mut Map<String, Value>, key: &str, next: Option<&Value>, old: &ScenePlacementRecord,
) -> Result<(), String> {
    if let Some(next) = next {
        let current = fields.entry(key).or_insert_with(|| json!({})).as_object_mut()
            .ok_or_else(|| format!("对象 {} 的 {key} 绑定无效", old.id))?;
        merge_known(current, &Map::new(), next.as_object().ok_or("场景节点绑定模板无效")?)?;
    } else if let Some(previous) = fields.get(key) {
        let known = match (key, &old.asset_target) {
            (RECT_LIGHT, ScenePlacementAssetTarget::Light { light }) => json!(light.rect_definition()),
            (WIND_ZONE, ScenePlacementAssetTarget::WindZone { zone }) => json!(zone),
            (LIGHTS, ScenePlacementAssetTarget::Light { .. }) => json!({"light": previous["light"]}),
            _ => Value::Null,
        };
        if previous.as_object().is_none_or(|map| map.keys().any(|name| known.get(name).is_none())) {
            return Err(format!("对象 {} 的 {key} 扩展不能随资产替换自动重绑", old.id));
        }
        fields.remove(key);
    }
    Ok(())
}

fn decode_fields(node: &Value) -> Result<Value, String> {
    match node["extras"].get(PLACEMENT_FIELDS) {
        Some(value) => parse_json_bytes(value.as_str().ok_or("场景摆放属性无效")?.as_bytes())
            .map_err(|error| format!("场景摆放属性无效：{error}")),
        None => Ok(json!({})),
    }
}

/// 同一字段按新旧已知模型递归更新；未被模型认领的扩展字段原样留存。
pub(super) fn merge_known(current: &mut Map<String, Value>, old: &Map<String, Value>, new: &Map<String, Value>) -> Result<(), String> {
    let keys = old.keys().chain(new.keys()).cloned().collect::<HashSet<_>>();
    for key in keys {
        let mut remove_empty = false;
        match (current.get_mut(&key), old.get(&key), new.get(&key)) {
            (Some(Value::Object(current)), Some(Value::Object(old)), Some(Value::Object(new))) => {
                merge_known(current, old, new)?;
            }
            (Some(Value::Object(current)), None, Some(Value::Object(new))) => {
                // 旧模型可能省略默认对象，但原文件仍保存了该对象的未知扩展。
                merge_known(current, &Map::new(), new)?;
            }
            (Some(Value::Object(current)), Some(Value::Object(old)), None) => {
                merge_known(current, old, &Map::new())?;
                remove_empty = current.is_empty();
            }
            // 例如地形洞口没有 ID，改分组不能重建整组洞口并丢弃第三方元数据。
            (Some(value @ Value::Array(_)), Some(before), next) => {
                if next == Some(before) { continue; }
                *value = feathrise_scene_data::authoring_io::merge_json_value(
                    value, before, next.unwrap_or(&Value::Null), &key,
                )?;
                remove_empty = next.is_none();
            }
            (_, _, Some(value)) => { current.insert(key.clone(), value.clone()); }
            (_, Some(_), None) => { current.remove(&key); }
            _ => {}
        }
        if remove_empty { current.remove(&key); }
    }
    Ok(())
}

fn copy_optional(destination: &mut Map<String, Value>, source: &Map<String, Value>, key: &str) {
    if let Some(value) = source.get(key) { destination.insert(key.into(), value.clone()); }
    else { destination.remove(key); }
}

fn targets_weights(document: &Value, node_index: usize) -> Result<bool, String> {
    for animation in document.get("animations").and_then(Value::as_array).into_iter().flatten() {
        for channel in animation.get("channels").and_then(Value::as_array).into_iter().flatten() {
            let target = &channel["target"];
            if target["path"].as_str() == Some("weights")
                && target.get("node").map(index).transpose()? == Some(node_index) { return Ok(true); }
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editing_one_shared_light_keeps_original_numeric_tokens_at_both_indices() {
        use crate::placement_glb::tests::{dock, PATH};
        const NUMBER: &str = "123456789012345678901234567890";
        let spot = |n| ScenePlacementAssetTarget::from_local_light([1.; 3], n, None, Some([0.2, 0.7])).unwrap();
        let mut scene = dock();
        scene.placements[0].asset_target = spot(10.);
        let mut second = scene.placements[0].clone();
        second.id = "second".into();
        scene.placements.push(second);
        let bytes = write_scene_placements_glb(&scene, PATH, None).unwrap();
        let (mut doc, bin) = read_chunks(&bytes).unwrap();
        // 两节点共享同一聚光灯。直接在原始 JSON 中写入 30 位整数，避免夹具先经 Value 舍入。
        doc["nodes"][2]["extensions"][LIGHTS]["light"] = json!(0);
        let lights = doc["extensions"][LIGHTS]["lights"].as_array_mut().unwrap();
        lights.truncate(1);
        lights[0]["spot"]["extras"]["vendor"] = json!("precise");
        let raw = doc.to_string().replace("\"precise\"", NUMBER);
        let source = write_encoded_chunks(raw.into_bytes(), bin).unwrap();
        let mut draft = read_scene_placements(&source, PATH).unwrap();
        draft.placements[1].asset_target = spot(20.);
        let mut fresh = draft.placements[0].clone();
        fresh.id = "fresh".into();
        draft.placements.push(fresh);
        let saved = write_scene_placements_glb(&draft, PATH, Some(&source)).unwrap();
        let (doc, _) = read_chunks(&saved).unwrap();
        let (raw, _) = split_chunks(&saved, |_| {}).unwrap();
        let rows = raw_lights(raw).unwrap();
        assert_eq!(rows.len(), 3);
        for (i, intensity) in [10., 20., 10.].into_iter().enumerate() {
            assert_eq!(doc["nodes"][i + 1]["extensions"][LIGHTS]["light"], json!(i));
            assert_eq!(doc["extensions"][LIGHTS]["lights"][i]["intensity"], intensity);
            assert_eq!(rows[i].get().contains(NUMBER), i != 2);
        }
        let reopened = read_scene_placements(&saved, PATH).unwrap();
        assert_eq!(reopened.placements[0].asset_target, spot(10.));
        assert_eq!(reopened.placements[1].asset_target, spot(20.));
    }

    #[test]
    fn light_and_wind_bindings_keep_vendor_fields_on_group_and_parameter_edits() {
        use crate::placement_glb::tests::{dock, PATH};
        use ScenePlacementAssetTarget as Target;
        let point = |n| Target::from_local_light([1.; 3], n, None, None).unwrap();
        let spot = |n| Target::from_local_light([1.; 3], n, None, Some([0.2, 0.7])).unwrap();
        let rect = |n| Target::from_rect_light([1.; 3], n, 12., 2., 1.5).unwrap();
        let wind = |n| Target::from_wind_zone(n, 1.5).unwrap();
        for (key, target, changed, cone) in [
            (LIGHTS, point(10.), point(20.), false),
            (LIGHTS, spot(10.), spot(20.), true),
            (RECT_LIGHT, rect(10.), rect(20.), false),
            (WIND_ZONE, wind(5.), wind(7.), false),
        ] {
            let mut draft = dock();
            draft.placements[0].asset_target = target;
            let bytes = write_scene_placements_glb(&draft, PATH, None).unwrap();
            let (mut doc, bin) = read_chunks(&bytes).unwrap();
            let section = if key == LIGHTS { "extensions" } else { "extras" };
            let vendor = json!({"flags":[1,2],"name":"保留"});
            doc["nodes"][1][section][key]["extras"]["vendor"] = vendor.clone();
            if cone {
                doc["extensions"][LIGHTS]["lights"][0]["spot"]["extras"]["vendor"] = vendor.clone();
            }
            let mut source = write_chunks(&doc, bin).unwrap();
            let mut draft = read_scene_placements(&source, PATH).unwrap();
            std::sync::Arc::make_mut(&mut draft.placements[0].editor).group = "新分组".into();
            for parameters in [false, true] {
                if parameters { draft.placements[0].asset_target = changed.clone(); }
                source = write_scene_placements_glb(&draft, PATH, Some(&source)).unwrap();
                let (saved, _) = read_chunks(&source).unwrap();
                let binding = &saved["nodes"][1][section][key];
                assert_eq!(binding["extras"]["vendor"], vendor);
                if key == LIGHTS {
                    let index = usize::from(parameters);
                    assert_eq!(binding["light"], json!(index));
                    let lights = &saved["extensions"][LIGHTS]["lights"];
                    assert_eq!(lights[0], doc["extensions"][LIGHTS]["lights"][0]);
                    if cone { assert_eq!(lights[index]["spot"]["extras"]["vendor"], vendor); }
                }
                let reopened = read_scene_placements(&source, PATH).unwrap();
                assert_eq!(reopened.placements[0].editor.group, "新分组");
                assert_eq!(reopened.placements[0].asset_target, draft.placements[0].asset_target);
            }
            if cone {
                draft.placements[0].asset_target = point(10.);
                assert!(write_scene_placements_glb(&draft, PATH, Some(&source)).unwrap_err().contains("spot"));
            }
            draft.placements[0].asset_target = Target::Scene0;
            draft.placements[0].asset_path = "models/door.glb".into();
            let error = write_scene_placements_glb(&draft, PATH, Some(&source)).unwrap_err();
            assert!(error.contains(key) && error.contains("重绑"), "{error}");
        }
    }

    #[test]
    fn group_edit_does_not_erase_cutout_extensions_or_guess_an_unknown_rebinding() {
        let before = json!({"terrain_patch":{"cutouts":[{"min":[0,1],"max":[2,3]}]},"editor":{"group":"a"}});
        let mut current = before.clone();
        current["terrain_patch"]["cutouts"][0]["vendor"] = json!(7);
        let mut next = before.clone();
        next["editor"]["group"] = json!("b");
        let apply = |current: &mut Value, next: &Value| {
            merge_known(current.as_object_mut().unwrap(), before.as_object().unwrap(), next.as_object().unwrap())
        };
        apply(&mut current, &next).unwrap();
        assert_eq!(current["editor"]["group"], "b");
        assert_eq!(current["terrain_patch"]["cutouts"][0]["vendor"], 7);
        next["terrain_patch"]["cutouts"][0]["min"][0] = json!(1);
        assert!(apply(&mut current, &next).unwrap_err().contains("vendor"));
    }

    #[test]
    fn known_fields_can_change_without_dropping_unknown_nested_metadata() {
        let mut actual = json!({"editor":{"name":"原名", "group":"旧目录", "vendor":42},
            "terrain_binding":{"terrain_id":"old", "vendor_binding":true}, "vendor_root":"保留"});
        let old = json!({"editor":{"name":"原名", "group":"旧目录"},
            "terrain_binding":{"terrain_id":"old"}});
        let new = json!({"editor":{"name":"新名"}});
        merge_known(actual.as_object_mut().unwrap(), old.as_object().unwrap(), new.as_object().unwrap()).unwrap();
        assert_eq!(actual, json!({"editor":{"name":"新名", "vendor":42},
            "terrain_binding":{"vendor_binding":true}, "vendor_root":"保留"}));
    }

    #[test]
    fn adding_known_fields_keeps_unknown_fields_in_previously_omitted_object() {
        let mut actual = json!({"editor":{"vendor_editor":42}});
        let old = json!({});
        let new = json!({"editor":{"name":"新名称"}});
        merge_known(actual.as_object_mut().unwrap(), old.as_object().unwrap(), new.as_object().unwrap()).unwrap();
        assert_eq!(actual, json!({"editor":{"vendor_editor":42, "name":"新名称"}}));
    }
}
