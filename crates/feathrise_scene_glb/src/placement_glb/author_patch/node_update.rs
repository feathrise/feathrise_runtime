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
        new_fields.as_object().ok_or("新摆放属性无效")?);

    // 这个标记只描述 GLB 旧占位符的歧义，旧摆放 JSON 的业务模型中没有对应字段。
    copy_optional(fields.as_object_mut().unwrap(), new_fields.as_object().unwrap(), EXPLICIT_ID_NAME);
    let node = document["nodes"][node_index].as_object_mut().ok_or("场景节点无效")?;
    if old.editor.name != new.editor.name {
        copy_optional(node, template.as_object().ok_or("新节点无效")?, "name");
    }
    if mesh_changed { copy_optional(node, template.as_object().ok_or("新节点无效")?, "mesh"); }
    let extras = node.entry("extras").or_insert_with(|| json!({})).as_object_mut().ok_or("场景节点 extras 无效")?;
    let template_extras = template["extras"].as_object().ok_or("新节点 extras 无效")?;
    for key in [PLACEMENT_ID, COLLISION, BUILTIN_RECIPE, BUILTIN_MESH, "feathrise_builtin_source", RECT_LIGHT, WIND_ZONE] {
        copy_optional(extras, template_extras, key);
    }
    extras.insert(PLACEMENT_FIELDS.into(), json!(serde_json::to_string(&fields).map_err(|error| error.to_string())?));
    let target_light = template["extensions"].get(LIGHTS).cloned();
    if target_light.is_some() || node.get("extensions").and_then(|value| value.get(LIGHTS)).is_some() {
        let extensions = node.entry("extensions").or_insert_with(|| json!({}))
            .as_object_mut().ok_or("场景节点 extensions 无效")?;
        if let Some(light) = target_light { extensions.insert(LIGHTS.into(), light); }
        else { extensions.remove(LIGHTS); }
        if extensions.is_empty() { node.remove("extensions"); }
    }
    Ok(())
}

fn decode_fields(node: &Value) -> Result<Value, String> {
    match node["extras"].get(PLACEMENT_FIELDS) {
        Some(value) => serde_json::from_str(value.as_str().ok_or("场景摆放属性无效")?)
            .map_err(|error| format!("场景摆放属性无效：{error}")),
        None => Ok(json!({})),
    }
}

/// 同一字段按新旧已知模型递归更新；未被模型认领的扩展字段原样留存。
fn merge_known(current: &mut Map<String, Value>, old: &Map<String, Value>, new: &Map<String, Value>) {
    let keys = old.keys().chain(new.keys()).cloned().collect::<HashSet<_>>();
    for key in keys {
        let mut remove_empty = false;
        match (current.get_mut(&key), old.get(&key), new.get(&key)) {
            (Some(Value::Object(current)), Some(Value::Object(old)), Some(Value::Object(new))) => {
                merge_known(current, old, new);
            }
            (Some(Value::Object(current)), None, Some(Value::Object(new))) => {
                // 旧模型可能省略默认对象，但原文件仍保存了该对象的未知扩展。
                merge_known(current, &Map::new(), new);
            }
            (Some(Value::Object(current)), Some(Value::Object(old)), None) => {
                merge_known(current, old, &Map::new());
                remove_empty = current.is_empty();
            }
            (_, _, Some(value)) => { current.insert(key.clone(), value.clone()); }
            (_, Some(_), None) => { current.remove(&key); }
            _ => {}
        }
        if remove_empty { current.remove(&key); }
    }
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
    fn known_fields_can_change_without_dropping_unknown_nested_metadata() {
        let mut actual = json!({"editor":{"name":"原名", "group":"旧目录", "vendor":42},
            "terrain_binding":{"terrain_id":"old", "vendor_binding":true}, "vendor_root":"保留"});
        let old = json!({"editor":{"name":"原名", "group":"旧目录"},
            "terrain_binding":{"terrain_id":"old"}});
        let new = json!({"editor":{"name":"新名"}});
        merge_known(actual.as_object_mut().unwrap(), old.as_object().unwrap(), new.as_object().unwrap());
        assert_eq!(actual, json!({"editor":{"name":"新名", "vendor":42},
            "terrain_binding":{"vendor_binding":true}, "vendor_root":"保留"}));
    }

    #[test]
    fn adding_known_fields_keeps_unknown_fields_in_previously_omitted_object() {
        let mut actual = json!({"editor":{"vendor_editor":42}});
        let old = json!({});
        let new = json!({"editor":{"name":"新名称"}});
        merge_known(actual.as_object_mut().unwrap(), old.as_object().unwrap(), new.as_object().unwrap());
        assert_eq!(actual, json!({"editor":{"vendor_editor":42, "name":"新名称"}}));
    }
}
