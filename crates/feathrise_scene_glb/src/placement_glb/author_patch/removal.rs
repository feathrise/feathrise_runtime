//! 显式删除的引用检查。只回收调用方指明且未被其它数据持有的默认场景根，不动资源表。

use super::*;
use crate::references::{animation_targets, material_targets};

pub(super) fn empty_slot() -> Value {
    json!({"extras":{"feathrise_empty_placement_slot":true}})
}

/// SDK 与编辑器共用已识别扩展清单。是否能安全重写其引用另由具体操作判定。
pub fn known_glb_extension(name: &str) -> bool {
    matches!(name,
        "FEATHRISE_skin_partitions" | "KHR_interactivity" | "MSFT_lod"
        | LIGHTS | "KHR_animation_pointer" | "KHR_materials_variants" | "KHR_materials_unlit"
        | "KHR_materials_ior" | "KHR_materials_pbrSpecularGlossiness" | "KHR_materials_specular"
        | "KHR_materials_clearcoat" | "KHR_materials_transmission" | "KHR_materials_volume"
        | "KHR_materials_emissive_strength" | "KHR_materials_anisotropy" | "KHR_materials_iridescence"
        | "KHR_materials_sheen" | "KHR_materials_dispersion" | "KHR_materials_diffuse_transmission"
        | "KHR_texture_transform" | "KHR_texture_basisu" | "EXT_texture_webp" | "EXT_texture_avif"
        | "MSFT_texture_dds" | "KHR_mesh_quantization" | "KHR_draco_mesh_compression"
        | "EXT_meshopt_compression" | "KHR_meshopt_compression" | "EXT_mesh_gpu_instancing")
}

/// 分片摘要、交互图与 LOD 可能保存其他节点序号。未有重映射证据时一律保留原节点。
pub fn check_glb_cleanup_extension(name: &str) -> Result<(), String> {
    if !known_glb_extension(name) || matches!(name, "FEATHRISE_skin_partitions" | "KHR_interactivity" | "MSFT_lod") {
        return Err(format!("无法核对扩展 {name} 的资源引用，已取消清理"));
    }
    Ok(())
}

/// 节点与资源保持原编号。即使扩展漏报了 extensionsUsed，也不能假定未知扩展没有反向引用。
fn check_extensions(document: &Value) -> Result<(), String> {
    for key in ["extensionsUsed", "extensionsRequired"] {
        if document.get(key).is_none() { continue; }
        for name in array(document, key)? { check_glb_cleanup_extension(name.as_str().ok_or("GLB 扩展名称无效")?)?; }
    }
    let mut stack = vec![document];
    while let Some(value) = stack.pop() {
        if let Some(entries) = value.as_array() { stack.extend(entries); }
        if let Some(fields) = value.as_object() {
            if let Some(extensions) = fields.get("extensions") {
                for name in extensions.as_object().ok_or("GLB 扩展表无效")?.keys() { check_glb_cleanup_extension(name)?; }
            }
            stack.extend(fields.iter().filter_map(|(name, child)|
                (name != "extras" && (child.is_object() || child.is_array())).then_some(child)));
        }
    }
    Ok(())
}

/// serde 会忽略未知字段。回收节点前将旧摆放字段与解码后的已知结构逐层比对。
fn known_fields(saved: &Value, model: &Value) -> bool {
    match saved {
        Value::Object(fields) => fields.iter().all(|(key, value)|
            model.get(key).is_some_and(|item| known_fields(value, item))),
        Value::Array(items) => items.iter().enumerate().all(|(i, value)|
            model.get(i).is_some_and(|item| known_fields(value, item))),
        _ => true,
    }
}

pub(super) fn check(
    document: &Value, indices: &HashMap<String, usize>, deleted: &HashSet<String>,
    records: &HashMap<&str, &ScenePlacementRecord>,
) -> Result<(), String> {
    let nodes = array(document, "nodes")?;
    let scene = document.get("scene").map(index).transpose()?.unwrap_or(0);
    let others = node_graph::other_scene_nodes(document, scene)?;
    let joints = node_graph::skin_nodes(document)?;
    let animated = animation_targets(document)?;
    let materials = material_targets(document)?;
    let mut children = HashSet::new();
    let mut lights = HashMap::<usize, usize>::new();
    for (i, node) in nodes.iter().enumerate() {
        for child in node["children"].as_array().into_iter().flatten() { children.insert(index(child)?); }
        if let Some(light) = node["extensions"][LIGHTS].get("light") {
            *lights.entry(index(light)?).or_default() += 1;
        }
        if let Some(id) = placements::placement_id(node)
            && deleted.contains(&id) && indices.get(&id) != Some(&i)
        { return Err(format!("对象 {id} 在其他节点也有同一身份，禁止删除")); }
    }
    for id in deleted {
        let i = indices[id];
        let node = &nodes[i];
        let blocked = |what: &str| format!("对象 {id}（nodes[{i}]）仍有{what}，不能安全删除");
        if animated.contains(&i) { return Err(blocked("动画通道或动画指针引用")); }
        if materials.contains(id) || materials.contains(&format!("node:{i}")) {
            return Err(blocked("材质动画轨道"));
        }
        if others.contains(&i) { return Err(blocked("其他场景引用")); }
        if children.contains(&i) || node["children"].as_array().is_some_and(|v| !v.is_empty()) {
            return Err(blocked("父子层级关联"));
        }
        if joints.contains(&i) || node.get("skin").is_some() || node.get("weights").is_some() {
            return Err(blocked("蒙皮、骨架或形态权重关联"));
        }
        if let Some(light) = node["extensions"].get(LIGHTS) {
            if light.as_object().is_none_or(|v| v.len() != 1) || lights.get(&index(&light["light"])?) != Some(&1)
                || node.get("mesh").is_some() { return Err(blocked("共享或附加灯光")); }
        }
        if node.as_object().is_none_or(|fields| fields.keys().any(|key| !matches!(key.as_str(),
            "name" | "translation" | "rotation" | "scale" | "matrix" | "mesh" | "extensions" | "extras" | "children")))
            || node.get("extensions").is_some_and(|v| v.as_object().is_none_or(|fields| fields.keys().any(|k| k != LIGHTS)))
        { return Err(blocked("相机、扩展或未知节点属性")); }
        if node["extras"].as_object().is_some_and(|extras| extras.keys().any(|k| !matches!(k.as_str(),
            PLACEMENT_ID | COLLISION | BUILTIN_RECIPE | BUILTIN_MESH | PLACEMENT_FIELDS | RECT_LIGHT | WIND_ZONE | "feathrise_builtin_source")))
        { return Err(blocked("未知或独立的附加数据")); }
        if let Some(encoded) = node["extras"].get(PLACEMENT_FIELDS) {
            let mut saved = serde_json::from_str::<feathrise_scene_data::unique_json::UniqueValue>(
                encoded.as_str().ok_or_else(|| blocked("无效摆放属性"))?).map_err(|e| e.to_string())?.0;
            let saved_fields = saved.as_object_mut().ok_or_else(|| blocked("无效摆放属性"))?;
            saved_fields.remove(EXPLICIT_ID_NAME);
            let model = serde_json::to_value(records[id.as_str()]).map_err(|e| e.to_string())?;
            if !known_fields(&saved, &model) { return Err(blocked("未知摆放属性")); }
        }
    }
    check_extensions(document)
}

/// 资源指针直接指向共享定义。仅当本次删除切断了最后一条有效挂载路径时才阻止回收。
fn check_resource_pointers(
    document: &Value, indices: &HashMap<String, usize>, deleted: &HashSet<String>,
) -> Result<(), String> {
    let mut targets = HashSet::new();
    for clip in document["animations"].as_array().into_iter().flatten() {
        for channel in clip["channels"].as_array().into_iter().flatten() {
            let Some(path) = channel["target"]["extensions"]["KHR_animation_pointer"]["pointer"].as_str() else { continue; };
            for (prefix, kind) in [("/meshes/", "meshes"), ("/materials/", "materials"),
                ("/extensions/KHR_lights_punctual/lights/", "lights")]
            {
                if let Some(rest) = path.strip_prefix(prefix) {
                    let i = rest.split('/').next().unwrap_or("").parse::<usize>().map_err(|_| "动画资源指针无效")?;
                    targets.insert((kind, i));
                }
            }
        }
    }
    if targets.is_empty() { return Ok(()); }
    let mut seen = HashSet::new();
    let mut visit = |i: usize, emit: &mut dyn FnMut((&'static str, usize))| -> Result<(), String> {
        let node = &document["nodes"][i];
        if let Some(light) = node["extensions"][LIGHTS].get("light") { emit(("lights", index(light)?)); }
        let Some(mesh) = node.get("mesh").map(index).transpose()? else { return Ok(()); };
        if !seen.insert(mesh) { return Ok(()); } // 同一网格的多次实例化只读一遍图元与材质变体。
        emit(("meshes", mesh));
        for part in array(&document["meshes"][mesh], "primitives")? {
            if let Some(material) = part.get("material") { emit(("materials", index(material)?)); }
            for item in part["extensions"]["KHR_materials_variants"]["mappings"].as_array().into_iter().flatten() {
                emit(("materials", index(&item["material"])?));
            }
        }
        Ok(())
    };
    let scene = document.get("scene").map(index).transpose()?.unwrap_or(0);
    for i in placements::nodes_in_order(document)?.into_iter().map(|(i, _)| i)
        .chain(node_graph::other_scene_nodes(document, scene)?) {
        visit(i, &mut |link| { targets.remove(&link); })?;
        if targets.is_empty() { return Ok(()); }
    }
    for id in deleted {
        let mut blocked = None;
        visit(indices[id], &mut |link| { if targets.contains(&link) { blocked = Some(link); } })?;
        if let Some((kind, slot)) = blocked {
            return Err(format!("删除对象 {id} 将使动画指针的 {kind}[{slot}] 失去最后一个挂载实例"));
        }
    }
    Ok(())
}

pub(super) fn clear(document: &mut Value, indices: &HashMap<String, usize>, deleted: &HashSet<String>) -> Result<(), String> {
    if deleted.is_empty() { return Ok(()); }
    check_resource_pointers(document, indices, deleted)?;
    let nodes = document["nodes"].as_array_mut().ok_or("场景节点表无效")?;
    let mut trailing_links = HashSet::new();
    for id in deleted {
        let i = indices[id];
        let node = &mut nodes[i];
        // 仅本次删除、无原生内容的外链尾节点沿用旧的回收约定，不能顺带清理历史空位。
        if node.get("mesh").is_none() && node.get("extensions").is_none()
            && node["extras"].get(RECT_LIGHT).is_none() && node["extras"].get(WIND_ZONE).is_none()
        { trailing_links.insert(i); }
        *node = empty_slot();
    }
    while nodes.len() > 1 && trailing_links.contains(&(nodes.len() - 1)) { nodes.pop(); }
    Ok(())
}
