//! 调用原场景写入器编码新摆放节点，只采用经前缀校验的追加资产。

use super::*;
use std::collections::HashMap;

/// 生成的节点和新增网格来自唯一的场景节点编码实现；原节点、动画和扩展不由临时文件替换。
pub(super) fn generate(
    document: &mut Value, bin: &mut Vec<u8>, asset_path: &str,
    scene_id: &SceneId, records: &[ScenePlacementRecord],
) -> Result<HashMap<String, Value>, String> {
    if records.is_empty() { return Ok(HashMap::new()); }
    let bytes = write_chunks(document, bin)?;
    let subset = ScenePlacementsAsset {
        schema_version: SCENE_SCHEMA_VERSION,
        scene_id: scene_id.clone(),
        placements: records.to_vec(),
    };
    let generated = write_scene_placements_glb(&subset, asset_path, Some(&bytes))?;
    let (candidate, candidate_bin) = read_chunks(&generated)?;
    if !candidate_bin.starts_with(bin.as_slice()) {
        return Err("场景节点编码修改了原始二进制数据".into());
    }
    for field in ["bufferViews", "accessors", "meshes", "materials"] {
        if !same_prefix(&document[field], &candidate[field]) {
            return Err(format!("场景节点编码修改了已有 {field}"));
        }
    }
    match (document.get("buffers"), candidate.get("buffers")) {
        (None, None) => {}
        (None, Some(buffers)) if bin.is_empty()
            && buffers.as_array().is_some_and(|buffers| buffers.len() == 1
                && buffers[0].get("uri").is_none()
                && buffers[0]["byteLength"].as_u64() == Some(candidate_bin.len() as u64)) => {}
        (Some(before), Some(after)) if same_buffers(before, after, candidate_bin.len()) => {}
        _ => return Err("场景节点编码改变了原始缓冲引用".into()),
    }
    // 光源编码器重建了临时扩展表；下面只追加目标节点引用的定义，不改变其他节点的索引。
    let mut templates = HashMap::new();
    let desired = records.iter().map(|record| record.id.as_str()).collect::<HashSet<_>>();
    for node in array(&candidate, "nodes")? {
        let Some(id) = node["extras"][PLACEMENT_ID].as_str().filter(|id| desired.contains(id)) else { continue; };
        let mut node = node.clone();
        if let Some(light) = node["extensions"][LIGHTS].get("light") {
            let light = index(light)?;
            let definition = candidate["extensions"][LIGHTS]["lights"].get(light)
                .ok_or("场景新光源索引无效")?.clone();
            let lights = ensure_lights(document)?;
            let index = lights.len();
            lights.push(definition);
            node["extensions"][LIGHTS]["light"] = json!(index);
        }
        if templates.insert(id.to_owned(), node).is_some() { return Err("场景新节点身份重复".into()); }
    }
    if templates.len() != records.len() { return Err("场景节点编码缺少目标身份".into()); }
    for field in ["buffers", "bufferViews", "accessors", "meshes", "materials"] {
        if let Some(value) = candidate.get(field) { document[field] = value.clone(); }
    }
    *bin = candidate_bin.to_vec();
    Ok(templates)
}

fn ensure_lights(document: &mut Value) -> Result<&mut Vec<Value>, String> {
    if document["extensionsUsed"].is_null() { document["extensionsUsed"] = json!([]); }
    let used = document["extensionsUsed"].as_array_mut().ok_or("GLB extensionsUsed 无效")?;
    if !used.iter().any(|entry| entry.as_str() == Some(LIGHTS)) { used.push(json!(LIGHTS)); }
    if document["extensions"].is_null() { document["extensions"] = json!({}); }
    if document["extensions"][LIGHTS].is_null() { document["extensions"][LIGHTS] = json!({}); }
    if document["extensions"][LIGHTS]["lights"].is_null() {
        document["extensions"][LIGHTS]["lights"] = json!([]);
    }
    document["extensions"][LIGHTS]["lights"].as_array_mut().ok_or("GLB 光源表无效".into())
}
