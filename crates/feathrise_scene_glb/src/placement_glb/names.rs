//! 主场景名称以默认场景为准。工程索引仅为旧文件补名，显式改名和复制可以写入新名称。
use super::*;

fn scene_index(document: &Value, id: &str) -> Result<usize, String> {
    let marker = author_patch::scene_marker(document)?.ok_or("场景 GLB 缺少作者根")?;
    let extras = &document["nodes"][marker]["extras"];
    if extras[SCENE_ID].as_str() != Some(id)
        || extras[SCENE_VERSION].as_u64() != Some(u64::from(SCENE_SCHEMA_VERSION))
    {
        return Err("主场景归属或格式版本无效".into());
    }
    document.get("scene").map(index).transpose().map(|scene| scene.unwrap_or(0))
}

/// 读取主场景的标准名称。旧生成器写的 Scene 占位与缺名都回退到工程索引。
pub fn read_scene_glb_name(bytes: &[u8], id: &str) -> Result<Option<String>, String> {
    let (document, _) = read_chunks(bytes)?;
    scene_glb_name(&document, id)
}

/// 打开主文件时复用已经校验的 JSON，避免为读取一个名称重新解析整份文档。
pub fn scene_glb_name(document: &Value, id: &str) -> Result<Option<String>, String> {
    let scene = scene_index(document, id)?;
    let Some(value) = document["scenes"][scene].get("name") else { return Ok(None); };
    let name = value.as_str().ok_or("主场景名称必须为字符串")?;
    Ok((!name.trim().is_empty() && name != "Scene").then(|| name.to_owned()))
}

/// 复制场景时复用已经解析的 JSON，避免重新读入整份二进制。
pub fn set_scene_glb_name(document: &mut Value, id: &str, name: &str) -> Result<bool, String> {
    if name.trim().is_empty() { return Err("主场景名称不能为空".into()); }
    let scene = scene_index(document, id)?;
    // 旧摆放名称迁移可能改变动画目标路径，须在校验保留场景之前完成。
    let normalized = normalize_placement_names(document)?;
    let repaired = crate::references::repair_document(document)?;
    let title = &mut document["scenes"][scene];
    let changed = title["name"].as_str() != Some(name);
    if changed { title["name"] = json!(name); }
    Ok(changed || normalized || repaired)
}

#[cfg(test)]
#[test]
fn standard_scene_name_uses_default_scene_and_validates_legacy_headers() {
    let mut doc = json!({
        "scene": 1,
        "scenes": [{"name":"另一场景"}, {"nodes":[0]}],
        "nodes": [{"extras":{(SCENE_ID):"SCENE-glb", (SCENE_VERSION):SCENE_SCHEMA_VERSION}}]
    });
    let read = |doc: &Value| read_scene_glb_name(&write_chunks(doc, &[]).unwrap(), "SCENE-glb");
    assert_eq!(read(&doc).unwrap(), None);
    for name in ["", "  ", "Scene"] {
        doc["scenes"][1]["name"] = json!(name);
        assert_eq!(read(&doc).unwrap(), None);
    }
    doc["scenes"][1]["name"] = json!(42);
    assert!(read(&doc).is_err());
    doc["scenes"][1]["name"] = json!("新码头");
    assert_eq!(read(&doc).unwrap().as_deref(), Some("新码头"));
    assert!(scene_glb_name(&doc, "SCENE-other").is_err());
    set_scene_glb_name(&mut doc, "SCENE-glb", "改名").unwrap();
    assert_eq!(doc["scenes"][0]["name"], "另一场景");
    assert_eq!(read(&doc).unwrap().as_deref(), Some("改名"));
}

pub fn sync_scene_glb_names(bytes: &[u8], id: &str, name: &str) -> Result<Option<Vec<u8>>, String> {
    let (mut document, bin) = read_chunks(bytes)?;
    if !set_scene_glb_name(&mut document, id, name)? { return Ok(None); }
    write_chunks_preserving(&document, bin, bytes).map(Some)
}

pub(super) fn normalize_placement_names(document: &mut Value) -> Result<bool, String> {
    let mut changed = false;
    // 名称迁移只触及当前场景，其他场景与尚未恢复的节点按原值保留。
    for (index, _) in author_patch::nodes_in_order(document)? {
        let node = &mut document["nodes"][index];
        let extras = &node["extras"];
        let Some(id) = extras[PLACEMENT_ID].as_str() else { continue; };
        let Some(encoded) = extras[PLACEMENT_FIELDS].as_str() else { continue; };
        let mut fields: Value = parse_json_bytes(encoded.as_bytes())
            .map_err(|error| format!("摆放 {id} 的属性无效：{error}"))?;
        let Some(editor) = fields.get_mut("editor").and_then(Value::as_object_mut) else { continue; };
        let Some(legacy) = editor.remove("name") else { continue; };
        let legacy = legacy.as_str().ok_or("旧摆放名称不是字符串")?;
        // 与 read_node 的旧文件回退一致。标准名优先，缺名或仅有 ID 占位才采用旧名。
        let fallback = !legacy.is_empty() && node["name"].as_str().is_none_or(|n| n.is_empty() || n == id);
        let explicit_id = fallback && legacy == id;
        if editor.is_empty() { fields.as_object_mut().unwrap().remove("editor"); }
        if explicit_id { fields[EXPLICIT_ID_NAME] = json!(true); }
        let next = edit_placement_fields(encoded, &fields)?;
        if fallback {
            node["name"] = json!(legacy);
        }
        node["extras"][PLACEMENT_FIELDS] = next;
        changed = true;
    }
    Ok(changed)
}
