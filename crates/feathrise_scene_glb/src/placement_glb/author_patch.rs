//! 对原场景 GLB 做受检的局部作者网格修改及动画追加校验，保持其他结构原样。

mod identity; // 节点配方不参与几何摘要，单独核对仍存在的对象绑定。
mod placements; // 一份主场景候选内合并网格与摆放，不重排节点索引。
mod node_graph; // 在保留原始层级与引用的前提下同步摆放增删和排序。
mod node_templates; // 复用场景写入器生成节点并受检追加资产。
mod node_update; // 合并已知摆放字段，保留未知扩展数据。
mod removal; // 显式删除只回收通过全图引用检查的节点，普通移除仍保留可恢复内容。
pub use removal::{check_glb_cleanup_extension, known_glb_extension};
pub(super) use node_templates::encode_nodes;
pub(super) use placements::{nodes_in_order, resave_placements};
pub use placements::{replace_scene_author_placements, replace_scene_author_placements_with_deletions};

use super::*;

mod native;
pub use native::{rebind_scene_native_geometry_hash, scene_node_has_valid_author_recipe};
mod author_reader;
pub use author_reader::{read_scene_author_mesh_node, scene_has_verified_author_geometry};

/// 只编辑一个有可信作者配方的节点。旧共享 mesh 和其他节点索引保持不变。
pub fn replace_scene_author_mesh(
    bytes: &[u8], node_index: usize, expected_id: &str,
    before: &ScenePlacementAssetTarget, after: &ScenePlacementAssetTarget,
) -> Result<Option<Vec<u8>>, String> {
    replace_scene_author_mesh_batch(bytes, &[AuthorMeshEdit { node_index, expected_id, before, after }])
}

struct AuthorMeshEdit<'a> {
    node_index: usize,
    expected_id: &'a str,
    before: &'a ScenePlacementAssetTarget,
    after: &'a ScenePlacementAssetTarget,
}

fn replace_scene_author_mesh_batch(bytes: &[u8], edits: &[AuthorMeshEdit<'_>]) -> Result<Option<Vec<u8>>, String> {
    let (mut document, original_bin) = read_chunks(bytes)?;
    let repaired = crate::references::repair_document(&mut document)?;
    let marker = scene_marker(&document)?.ok_or("场景 GLB 缺少作者根")?;
    // 只读取可核验的作者配方；其他原生节点可以包含多图元或不可分解仿射。
    let mut expected = author_reader::inspect(&document, original_bin)?
        .ok_or("场景网格已变化，作者配方不能直接采用")?;
    let mut bin = original_bin.to_vec();
    let mut changed = false;
    let mut edited_nodes = HashSet::new();
    for edit in edits {
        if !edited_nodes.insert(edit.node_index) { return Err("作者网格节点重复".into()); }
        let record = expected.records.get_mut(&edit.node_index).ok_or("作者对象已变化")?;
        if record.id != edit.expected_id { return Err("作者对象身份已变化".into()); }
        if &record.asset_target != edit.before { return Err("作者网格来源已变化".into()); }
        if edit.before != edit.after {
            let mesh = append_author_mesh(&mut document, &mut bin, edit.node_index, edit.expected_id, edit.before, edit.after)?;
            let node = &mut document["nodes"][edit.node_index];
            node["mesh"] = json!(mesh);
            builtin::bind(&mut node["extras"], mesh, builtin::encode(edit.after)?, edit.after);
            record.asset_target = edit.after.clone();
            changed = true;
        }
    }
    if !changed { return repaired.then(|| write_chunks_preserving(&document, &bin, bytes)).transpose(); }
    if bin.len() != original_bin.len() { document["buffers"][0]["byteLength"] = json!(bin.len()); }
    crate::references::validate_document(&document)?;
    document["nodes"][marker]["extras"][GEOMETRY_HASH] = json!(geometry_hash(&document, &bin));
    let result = write_chunks_preserving(&document, &bin, bytes)?;

    // 读回逐项检查旧资产、未知字段与所有配方；不要求无关原生节点能变成摆放记录。
    let (mut original, old_bin) = read_chunks(bytes)?;
    crate::references::repair_document(&mut original)?;
    let (reopened, new_bin) = read_chunks(&result)?;
    let restored = author_reader::inspect(&reopened, new_bin)?.ok_or("作者网格补丁的配方校验失效")?;
    if restored.scene_id != expected.scene_id || restored.records != expected.records
        || !author_patch_preserves_others(&original, &reopened, old_bin, new_bin, marker, &edited_nodes)?
        || unknown_chunks(bytes)? != unknown_chunks(&result)?
    { return Err("作者网格补丁读回与预期不一致".into()); }
    Ok(Some(result))
}

/// 作者补丁只追加网格资产并更换目标配方，其他节点及旧字节保持原样。
fn author_patch_preserves_others(
    before: &Value, after: &Value, old_bin: &[u8], new_bin: &[u8], marker: usize, edited: &HashSet<usize>,
) -> Result<bool, String> {
    let old = before.as_object().ok_or("原场景 GLB 根无效")?;
    let new = after.as_object().ok_or("新场景 GLB 根无效")?;
    let appended = ["meshes", "materials", "accessors", "bufferViews"];
    if old.keys().chain(new.keys()).any(|key| key != "nodes" && key != "buffers"
        && !appended.contains(&key.as_str()) && old.get(key) != new.get(key))
        || appended.iter().any(|key| !same_prefix(&before[*key], &after[*key]))
        || !new_bin.starts_with(old_bin)
        || if new_bin == old_bin { before["buffers"] != after["buffers"] }
            else { !same_buffers(&before["buffers"], &after["buffers"], new_bin.len()) }
    { return Ok(false); }
    let old_nodes = array(before, "nodes")?;
    let new_nodes = array(after, "nodes")?;
    if old_nodes.len() != new_nodes.len() { return Ok(false); }
    for (index, (old, new)) in old_nodes.iter().zip(new_nodes).enumerate() {
        let (mut old, mut new) = (old.clone(), new.clone());
        if edited.contains(&index) {
            old.as_object_mut().ok_or("原作者节点无效")?.remove("mesh");
            new.as_object_mut().ok_or("新作者节点无效")?.remove("mesh");
            for key in [BUILTIN_RECIPE, BUILTIN_MESH, COLLISION] {
                old["extras"].as_object_mut().ok_or("原作者节点缺少附加数据")?.remove(key);
                new["extras"].as_object_mut().ok_or("新作者节点缺少附加数据")?.remove(key);
            }
        }
        if index == marker {
            old["extras"].as_object_mut().ok_or("原场景根缺少附加数据")?.remove(GEOMETRY_HASH);
            new["extras"].as_object_mut().ok_or("新场景根缺少附加数据")?.remove(GEOMETRY_HASH);
        }
        if old != new { return Ok(false); }
    }
    Ok(true)
}

/// 全量写入和局部补丁都先验证旧源，再从旧图元和旧材质合并，仅更换作者实际修改的部分。
pub(super) fn append_author_mesh(
    document: &mut Value, bin: &mut Vec<u8>, node_index: usize, expected_id: &str,
    before: &ScenePlacementAssetTarget, after: &ScenePlacementAssetTarget,
) -> Result<usize, String> {
    let node = array(&document, "nodes")?.get(node_index).ok_or("场景节点已变化")?;
    if node["extras"][PLACEMENT_ID].as_str() != Some(expected_id) {
        return Err("场景节点身份已变化".into());
    }
    if !before.is_builtin_mesh() || !after.is_builtin_mesh() {
        return Err("作者网格来源已变化".into());
    }
    after.validate()?;
    let geometry_changed = before.editable_geometry() != after.editable_geometry()
        || builtin::is_cuboid(before) != builtin::is_cuboid(after);
    let (old_color, old_roughness, _) = builtin_material(before);
    let (color, roughness, _) = builtin_material(after);
    let material_changed = old_color != color || old_roughness != roughness;
    let mesh = index(node.get("mesh").ok_or("作者节点缺少网格")?)?;
    if node["extras"][BUILTIN_MESH].as_u64() != Some(mesh as u64) {
        return Err("作者网格绑定不受支持".into());
    }
    let old_mesh = array(&document, "meshes")?.get(mesh).ok_or("作者网格索引无效")?.clone();
    let [primitive] = array(&old_mesh, "primitives")?.as_slice() else { return Err("作者网格的图元数量已变化".into()); };
    let attributes = primitive["attributes"].as_object().ok_or("作者网格缺少顶点属性")?;
    // inspect 已确认 UV0 与公共生成规则相同。无 UV 的旧版网格首次改写时同时升级。
    let rebuild = geometry_changed || !attributes.contains_key("TEXCOORD_0");
    if rebuild && (node.get("skin").is_some()
        || attributes.keys().any(|key| !matches!(key.as_str(), "POSITION" | "NORMAL" | "TEXCOORD_0"))
        || primitive.get("targets").is_some() || primitive.get("extensions").is_some()
        || old_mesh.get("weights").is_some() || old_mesh.get("extensions").is_some()
        || primitive.get("mode").and_then(Value::as_u64).unwrap_or(4) != 4)
    { return Err("作者网格包含尚不能安全映射的顶点属性或扩展".into()); }
    let replacement = if rebuild || material_changed {
        let old_material = index(primitive.get("material").ok_or("作者网格缺少材质")?)?;
        let material = array(&document, "materials")?.get(old_material).ok_or("作者材质已变化")?.clone();
        let (replacement, generated) = if rebuild {
            let buffers = array(&document, "buffers")?;
            if buffers.len() != 1 || buffers[0].get("uri").is_some() {
                return Err("作者网格补丁需要单个内嵌缓冲".into());
            }
            let replacement = BuiltinResources::default().append(document, bin, after)?;
            (replacement, document["meshes"][replacement]["primitives"][0].clone())
        } else {
            let material = append_builtin_material(document, after)?;
            let mut copy = old_mesh.clone();
            copy["primitives"][0]["material"] = json!(material);
            let generated = copy["primitives"][0].clone();
            (push(document, "meshes", copy)?, generated)
        };
        let new_material = index(&generated["material"])?;
        document["materials"][new_material] = merge_author_material(material,
            &document["materials"][new_material], old_color != color, old_roughness != roughness,
            builtin::open_surface(before) != builtin::open_surface(after))?;
        let mut mesh_copy = old_mesh;
        for key in ["attributes", "indices", "material"] {
            if let Some(value) = generated.get(key) { mesh_copy["primitives"][0][key] = value.clone(); }
            else { mesh_copy["primitives"][0].as_object_mut().ok_or("作者图元无效")?.remove(key); }
        }
        document["meshes"][replacement] = mesh_copy;
        replacement
    } else { mesh }; // 仅碰撞变化不复制网格和材质。
    Ok(replacement)
}

/// 只替换作者实际修改的材质字段，保留透明度、纹理和未被作者配方认领的扩展。
fn merge_author_material(mut original: Value, generated: &Value, color: bool, roughness: bool, sidedness: bool) -> Result<Value, String> {
    let object = original.as_object_mut().ok_or("作者材质无效")?;
    if sidedness { object.insert("doubleSided".into(), generated["doubleSided"].clone()); }
    if color || roughness {
        let pbr = object.entry("pbrMetallicRoughness").or_insert_with(|| json!({}))
            .as_object_mut().ok_or("作者材质 PBR 属性无效")?;
        let source = &generated["pbrMetallicRoughness"];
        if color {
            let mut factor = source["baseColorFactor"].as_array().ok_or("生成颜色无效")?.clone();
            if let Some(previous) = pbr.get("baseColorFactor") {
                let previous = previous.as_array().filter(|values| values.len() == 4).ok_or("作者颜色无效")?;
                factor[3] = previous[3].clone();
            }
            pbr.insert("baseColorFactor".into(), Value::Array(factor));
        }
        if roughness { pbr.insert("roughnessFactor".into(), source["roughnessFactor"].clone()); }
    }
    Ok(original)
}

/// 仅允许动画追加访问器和 BIN；其他 GLB 结构及已有字节须逐项一致，才刷新已验证的作者 hash。
pub fn rebind_scene_animation_geometry_hash(original: &[u8], updated: &[u8]) -> Result<Option<Vec<u8>>, String> {
    // 普通 GLB 可以包含未知扩展数据块；先识别作者根，避免把场景保存约束应用到其他文件。
    if !has_scene_marker(original)? { return Ok(None); }
    let (before, old_bin) = read_chunks(original)?;
    let Some(marker) = scene_marker(&before)? else { return Ok(None); };
    let Some(old_scene) = author_reader::inspect(&before, old_bin)? else { return Ok(None); };
    let (mut after, new_bin) = read_chunks(updated)?;
    let old_fields = before.as_object().ok_or("GLB JSON 根无效")?;
    let new_fields = after.as_object().ok_or("GLB JSON 根无效")?;
    let allowed = ["animations", "buffers", "bufferViews", "accessors"];
    // 只有外部摆放引用的场景没有 BIN，首段动画可以为它建立唯一的内嵌缓冲。
    let first_buffer = before.get("buffers").is_none() && old_bin.is_empty() && !new_bin.is_empty()
        && after["buffers"] == json!([{"byteLength": new_bin.len()}]);
    if old_fields.keys().chain(new_fields.keys()).any(|key|
        !allowed.contains(&key.as_str()) && old_fields.get(key) != new_fields.get(key))
        || !same_prefix(&before["bufferViews"], &after["bufferViews"])
        || !same_prefix(&before["accessors"], &after["accessors"])
        || !new_bin.starts_with(old_bin)
        || !(first_buffer || same_buffers(&before["buffers"], &after["buffers"], new_bin.len()))
        || unknown_chunks(original)? != unknown_chunks(updated)?
    { return Err("动画事务同时修改了场景几何，不能刷新作者配方校验".into()); }
    crate::references::repair_document(&mut after)?;
    after["nodes"][marker]["extras"][GEOMETRY_HASH] = json!(geometry_hash(&after, new_bin));
    let result = write_chunks_preserving(&after, new_bin, updated)?;
    // 重新读取能证明更新前有效的作者配方仍可恢复，而不是只改了一段 hash 字符串。
    let (written, written_bin) = read_chunks(&result)?;
    let new_scene = author_reader::inspect(&written, written_bin)?.ok_or("动画保存后场景作者配方失效")?;
    if old_scene.scene_id != new_scene.scene_id || old_scene.records != new_scene.records {
        return Err("动画保存后场景作者配方不一致".into());
    }
    Ok(Some(result))
}

/// 结构事务保留有效作者配方；仅当原场景确有可信配方时约束结果。
/// 名称和节点变换不参与几何 hash，可以在不刷新 hash 的情况下正常修改。
pub fn verify_scene_author_geometry_preserved(original: &[u8], updated: &[u8]) -> Result<(), String> {
    if !has_scene_marker(original)? { return Ok(()); }
    let (before, old_bin) = read_chunks(original)?;
    let Some(old_marker) = scene_marker(&before)? else { return Ok(()); };
    let Some(original_scene) = author_reader::inspect(&before, old_bin)? else { return Ok(()); };
    if original_scene.records.is_empty() {
        return Ok(());
    }
    let (after, new_bin) = read_chunks(updated)?;
    if unknown_chunks(original)? != unknown_chunks(updated)? {
        return Err("结构修改改变了场景的未知数据块".into());
    }
    let marker = scene_marker(&after)?.ok_or("结构修改移除了场景作者根")?;
    let old_extras = &before["nodes"][old_marker]["extras"];
    let new_extras = &after["nodes"][marker]["extras"];
    // 标准材质单改后允许结构操作原样保留旧摘要，但不能让它掩盖这次事务产生的新几何变更。
    let current = geometry_hash(&after, new_bin);
    let verified = new_extras[GEOMETRY_HASH].as_str() == Some(current.as_str())
        || new_extras[GEOMETRY_HASH] == old_extras[GEOMETRY_HASH] && current == geometry_hash(&before, old_bin);
    if old_extras[SCENE_ID] != new_extras[SCENE_ID] || old_extras[SCENE_VERSION] != new_extras[SCENE_VERSION]
        || !verified
    {
        return Err("结构修改使场景作者网格配方失效".into());
    }
    // 节点身份和作者配方逐项校验，不依赖其他原生节点能展开成摆放数据。
    let updated_scene = author_reader::inspect(&after, new_bin)?.ok_or("结构修改使场景作者配方失效")?;
    identity::verify(&before, &after, &original_scene, &updated_scene)?;
    Ok(())
}

fn has_scene_marker(bytes: &[u8]) -> Result<bool, String> {
    if bytes.get(..4) != Some(b"glTF") || bytes.get(4..8) != Some(&2_u32.to_le_bytes())
        || bytes.get(16..20) != Some(&JSON_CHUNK) {
        return Err("GLB 文件头、版本或结构数据块无效".into());
    }
    let length = u32::from_le_bytes(bytes.get(12..16).ok_or("GLB 结构数据块不完整")?
        .try_into().expect("固定四字节")) as usize;
    let end = 20_usize.checked_add(length).ok_or("GLB 结构数据块长度溢出")?;
    let document = serde_json::from_slice::<feathrise_scene_data::unique_json::UniqueValue>(
        bytes.get(20..end).ok_or("GLB 结构数据块越界")?).map_err(|error| error.to_string())?.0;
    Ok(scene_marker(&document)?.is_some())
}

pub(super) fn scene_marker(document: &Value) -> Result<Option<usize>, String> {
    let Some(scenes) = document.get("scenes").and_then(Value::as_array) else { return Ok(None); };
    let scene = document.get("scene").map(index).transpose()?.unwrap_or(0);
    let Some(scene) = scenes.get(scene) else { return Ok(None); };
    let Some(roots) = scene.get("nodes") else { return Ok(None); };
    let roots = roots.as_array().ok_or("场景根节点必须为数组")?;
    if roots.is_empty() { return Ok(None); }
    let nodes = array(document, "nodes")?;
    let mut marker = None;
    for root in roots {
        let root = index(root)?;
        let node = nodes.get(root).ok_or("场景根节点索引无效")?;
        if node["extras"].get(SCENE_ID).is_some() {
            if marker.replace(root).is_some() { return Err("场景 GLB 包含多个作者根".into()); }
        }
    }
    Ok(marker)
}

fn same_prefix(before: &Value, after: &Value) -> bool {
    match (before, after) {
        (Value::Null, Value::Null | Value::Array(_)) => true,
        (Value::Array(before), Value::Array(after)) => after.starts_with(before),
        _ => false,
    }
}

fn same_buffers(before: &Value, after: &Value, bin_len: usize) -> bool {
    let (Some(before), Some(after)) = (before.as_array(), after.as_array()) else { return false; };
    if before.len() != 1 || after.len() != 1 { return false; }
    let (Some(mut before), Some(mut after)) = (before[0].as_object().cloned(), after[0].as_object().cloned()) else { return false; };
    let valid = before.get("uri").is_none() && after.get("uri").is_none()
        && after.get("byteLength").and_then(Value::as_u64) == Some(bin_len as u64);
    before.remove("byteLength");
    after.remove("byteLength");
    valid && before == after
}

#[cfg(test)]
mod tests {
    use super::*;

    const PATH: &str = "scenes/SCENE-author-patch/scene.glb";

    fn append_animation(document: &mut Value, bin: &mut Vec<u8>, target: usize) {
        let time = append_accessor(document, bin, 2, "SCALAR", 5126, 34962,
            [0.0_f32, 1.0].into_iter().flat_map(f32::to_le_bytes)).unwrap();
        let values = append_accessor(document, bin, 2, "VEC3", 5126, 34962,
            [0.0_f32, 0.0, 0.0, 0.0, 1.0, 0.0].into_iter().flat_map(f32::to_le_bytes)).unwrap();
        document["animations"] = json!([{
            "name":"关节动作", "extras":{"vendor_animation":"保留"},
            "samplers":[{"input":time,"output":values}],
            "channels":[{"sampler":0,"target":{"node":target,"path":"translation"}}]
        }]);
        document["buffers"][0]["byteLength"] = json!(bin.len());
    }

    fn fixture() -> (Vec<u8>, ScenePlacementAssetTarget) {
        let draft: ScenePlacementsAsset = serde_json::from_value(json!({
            "schema_version": SCENE_SCHEMA_VERSION, "scene_id":"SCENE-author-patch",
            "placements":[
                {"id":"a","asset_target":{"kind":"cuboid","size_mm":[1000,1000,1000],
                    "color_srgb":[100,120,140],"roughness_milli":500,"collision":true},
                    "translation":[0,0,0],"yaw_degrees":0,"scale":[1,1,1]},
                {"id":"b","asset_target":{"kind":"cuboid","size_mm":[1000,1000,1000],
                    "color_srgb":[100,120,140],"roughness_milli":500,"collision":true},
                    "translation":[2,0,0],"yaw_degrees":0,"scale":[1,1,1]}
            ]
        })).unwrap();
        let before = draft.placements[0].asset_target.clone();
        let bytes = write_scene_placements_glb(&draft, PATH, None).unwrap();
        let (mut document, bin) = read_chunks(&bytes).unwrap();
        assert_eq!(document["nodes"][1]["mesh"], document["nodes"][2]["mesh"]);
        let mut bin = bin.to_vec();
        document["extras"] = json!({"vendor_root":{"keep":true}});
        document["nodes"][1]["extras"]["vendor_node"] = json!({"keep":42});
        document["meshes"][0]["extras"] = json!({"vendor_mesh":"保留"});
        document["meshes"][0]["primitives"][0]["extras"] = json!({"vendor_primitive":"保留"});
        document["materials"][0]["extras"] = json!({"vendor_material":"保留"});

        // 增加真实骨骼属性、蒙皮节点与动画，验证节点补丁不重排或覆盖无关数据。
        let position = index(&document["meshes"][0]["primitives"][0]["attributes"]["POSITION"]).unwrap();
        let count = document["accessors"][position]["count"].as_u64().unwrap() as usize;
        let joints = append_accessor(&mut document, &mut bin, count, "VEC4", 5123, 34962,
            std::iter::repeat_n(0_u16, count * 4).flat_map(u16::to_le_bytes)).unwrap();
        let weights = append_accessor(&mut document, &mut bin, count, "VEC4", 5126, 34962,
            std::iter::repeat_n([1.0_f32, 0.0, 0.0, 0.0], count).flatten().flat_map(f32::to_le_bytes)).unwrap();
        let mut skinned = document["meshes"][0].clone();
        skinned["primitives"][0]["attributes"]["JOINTS_0"] = json!(joints);
        skinned["primitives"][0]["attributes"]["WEIGHTS_0"] = json!(weights);
        document["meshes"].as_array_mut().unwrap().push(skinned);
        document["nodes"].as_array_mut().unwrap().push(json!({"name":"joint","extras":{"vendor_joint":true}}));
        document["nodes"].as_array_mut().unwrap().push(json!({"name":"skinned","mesh":1,"skin":0}));
        document["scenes"][0]["nodes"].as_array_mut().unwrap().extend([json!(3), json!(4)]);
        document["skins"] = json!([{"name":"骨架","joints":[3],"skeleton":3,"extras":{"vendor_skin":true}}]);
        append_animation(&mut document, &mut bin, 3);
        document["nodes"][0]["extras"][GEOMETRY_HASH] = json!(geometry_hash(&document, &bin));
        (write_chunks(&document, &bin).unwrap(), before)
    }

    fn moved(before: &ScenePlacementAssetTarget) -> ScenePlacementAssetTarget {
        let geometry = before.editable_geometry().unwrap();
        let mut vertices = geometry.vertices().to_vec();
        for vertex in &mut vertices { vertex[0] += 200; }
        let geometry = geometry.with_parts(vertices, geometry.faces().to_vec()).unwrap();
        before.with_editable_geometry(geometry).unwrap()
    }

    #[test]
    fn author_patch_preserves_shared_mesh_skin_animation_and_unknown_extras() {
        let (original, before) = fixture();
        let after = moved(&before);
        let output = replace_scene_author_mesh(&original, 1, "a", &before, &after).unwrap().unwrap();
        let (old, old_bin) = read_chunks(&original).unwrap();
        let (new, new_bin) = read_chunks(&output).unwrap();
        let new_mesh = index(&new["nodes"][1]["mesh"]).unwrap();
        assert_ne!(new_mesh, index(&old["nodes"][1]["mesh"]).unwrap());
        assert_eq!(new["nodes"][2], old["nodes"][2]); // b 仍引用原共享网格。
        assert_eq!(new["nodes"][3], old["nodes"][3]);
        assert_eq!(new["nodes"][4], old["nodes"][4]);
        assert_eq!(new["skins"], old["skins"]);
        assert_eq!(new["animations"], old["animations"]);
        assert_eq!(new["extras"], old["extras"]);
        assert_eq!(new["nodes"][1]["extras"]["vendor_node"], old["nodes"][1]["extras"]["vendor_node"]);
        assert_eq!(new["meshes"][new_mesh]["extras"], old["meshes"][0]["extras"]);
        assert_eq!(new["meshes"][new_mesh]["primitives"][0]["extras"], old["meshes"][0]["primitives"][0]["extras"]);
        let material = index(&new["meshes"][new_mesh]["primitives"][0]["material"]).unwrap();
        assert_eq!(new["materials"][material]["extras"], old["materials"][0]["extras"]);
        assert!(new_bin.starts_with(old_bin));
        let reopened = read_scene_placements(&output, PATH).unwrap();
        assert_eq!(reopened.placements.iter().find(|record| record.id == "a").unwrap().asset_target, after);
        assert_eq!(reopened.placements.iter().find(|record| record.id == "b").unwrap().asset_target, before);
        assert_eq!(read_scene_placements(&original, PATH).unwrap().placements[0].asset_target, before);
    }

    #[test]
    fn author_material_edit_preserves_an_unrelated_external_buffer() {
        let (original, before) = fixture();
        let (mut document, bin) = read_chunks(&original).unwrap();
        document["buffers"].as_array_mut().unwrap().push(json!({"uri":"other.bin", "byteLength":64}));
        document["nodes"][0]["extras"][GEOMETRY_HASH] = json!(geometry_hash(&document, bin));
        let source = write_chunks(&document, bin).unwrap();
        let mut after = before.clone();
        let ScenePlacementAssetTarget::Cuboid { roughness_milli, .. } = &mut after else { panic!("夹具应为立方体"); };
        *roughness_milli = 300;
        let result = replace_scene_author_mesh(&source, 1, "a", &before, &after).unwrap().unwrap();
        let (written, written_bin) = read_chunks(&result).unwrap();
        assert_eq!(written["buffers"], document["buffers"]);
        assert_eq!(written_bin, bin);
        assert_eq!(read_scene_author_mesh_node(&result, 1).unwrap().unwrap().asset_target, after);
    }

    #[test]
    fn author_material_and_collision_changes_keep_unowned_properties_and_shared_geometry() {
        let (original, before) = fixture();
        let (mut document, bin) = read_chunks(&original).unwrap();
        document["materials"][0]["pbrMetallicRoughness"]["baseColorFactor"][3] = json!(0.25);
        document["materials"][0]["pbrMetallicRoughness"]["vendor_pbr"] = json!({"keep":true});
        document["nodes"][0]["extras"][GEOMETRY_HASH] = json!(geometry_hash(&document, bin));
        let original = write_chunks(&document, bin).unwrap();
        let mut after = serde_json::to_value(&before).unwrap();
        after["color_srgb"] = json!([30, 60, 90]);
        after["roughness_milli"] = json!(250);
        after["collision"] = json!(false);
        let after: ScenePlacementAssetTarget = serde_json::from_value(after).unwrap();
        let output = replace_scene_author_mesh(&original, 1, "a", &before, &after).unwrap().unwrap();
        let (old, old_bin) = read_chunks(&original).unwrap();
        let (new, new_bin) = read_chunks(&output).unwrap();
        let mesh = index(&new["nodes"][1]["mesh"]).unwrap();
        let material = index(&new["meshes"][mesh]["primitives"][0]["material"]).unwrap();
        assert_eq!(new["meshes"][mesh]["primitives"][0]["attributes"], old["meshes"][0]["primitives"][0]["attributes"]);
        assert_eq!(new["meshes"][mesh]["primitives"][0]["indices"], old["meshes"][0]["primitives"][0]["indices"]);
        assert_eq!(new["materials"][material]["pbrMetallicRoughness"]["baseColorFactor"][3], json!(0.25));
        assert_eq!(new["materials"][material]["pbrMetallicRoughness"]["vendor_pbr"], json!({"keep":true}));
        assert_eq!(new["materials"][material]["extras"], old["materials"][0]["extras"]);
        assert_ne!(new["materials"][material]["pbrMetallicRoughness"]["baseColorFactor"],
            old["materials"][0]["pbrMetallicRoughness"]["baseColorFactor"]);
        assert_eq!(new["materials"][material]["pbrMetallicRoughness"]["roughnessFactor"], json!(0.25));
        assert_eq!(new["nodes"][1]["extras"][COLLISION], false);
        assert_eq!(new["nodes"][2], old["nodes"][2]);
        assert_eq!(new["skins"], old["skins"]);
        assert_eq!(new["animations"], old["animations"]);
        assert_eq!(new_bin, old_bin);
        assert_eq!(read_scene_placements(&output, PATH).unwrap().placements[0].asset_target, after);

        let mut collision = serde_json::to_value(&before).unwrap();
        collision["collision"] = json!(false);
        let collision: ScenePlacementAssetTarget = serde_json::from_value(collision).unwrap();
        let output = replace_scene_author_mesh(&original, 1, "a", &before, &collision).unwrap().unwrap();
        let (changed, bin) = read_chunks(&output).unwrap();
        assert_eq!(changed["meshes"], old["meshes"]);
        assert_eq!(changed["materials"], old["materials"]);
        assert_eq!(bin, old_bin);
        assert_eq!(read_scene_placements(&output, PATH).unwrap().placements[0].asset_target, collision);
    }

    #[test]
    fn author_mesh_and_material_can_change_in_one_checked_transaction() {
        let (original, before) = fixture();
        let mut after = serde_json::to_value(moved(&before)).unwrap();
        after["color_srgb"] = json!([10, 100, 180]);
        after["roughness_milli"] = json!(300);
        let after: ScenePlacementAssetTarget = serde_json::from_value(after).unwrap();
        let output = replace_scene_author_mesh(&original, 1, "a", &before, &after).unwrap().unwrap();
        let (updated, _) = read_chunks(&output).unwrap();
        let mesh = index(&updated["nodes"][1]["mesh"]).unwrap();
        let material = index(&updated["meshes"][mesh]["primitives"][0]["material"]).unwrap();
        assert_eq!(updated["materials"][material]["extras"]["vendor_material"], "保留");
        assert_eq!(read_scene_placements(&output, PATH).unwrap().placements[0].asset_target, after);
    }

    #[test]
    fn author_patch_rejects_stale_or_unsupported_source_without_mutation() {
        let (original, before) = fixture();
        let after = moved(&before);
        assert!(replace_scene_author_mesh(&original, 1, "changed", &before, &after).is_err());
        assert!(replace_scene_author_mesh(&original, 1, "a", &after, &before).is_err());
        assert!(replace_scene_author_mesh(&original, 1, "a", &before, &before).unwrap().is_none());
        let (mut document, bin) = read_chunks(&original).unwrap();
        document["nodes"][1]["skin"] = json!(0);
        let skinned = write_chunks(&document, bin).unwrap();
        assert!(replace_scene_author_mesh(&skinned, 1, "a", &before, &after).is_err());
        document["nodes"][1].as_object_mut().unwrap().remove("skin");
        document["meshes"][0]["primitives"][0]["attributes"]["TEXCOORD_0"] = json!(0);
        document["nodes"][0]["extras"][GEOMETRY_HASH] = json!(geometry_hash(&document, bin));
        let extra_attribute = write_chunks(&document, bin).unwrap();
        assert!(replace_scene_author_mesh(&extra_attribute, 1, "a", &before, &after).is_err());
        assert_eq!(read_scene_placements(&original, PATH).unwrap().placements[0].asset_target, before);
    }

    #[test]
    fn standard_pbr_change_keeps_structural_and_animation_guards_active() {
        let (bytes, _) = fixture();
        let (mut document, bin) = read_chunks(&bytes).unwrap();
        document["materials"][0]["pbrMetallicRoughness"]["roughnessFactor"] = json!(0.125);
        assert!(scene_has_verified_author_geometry(&document, bin).unwrap());
        let edited = write_chunks(&document, bin).unwrap();
        document["nodes"][1]["name"] = json!("改名");
        verify_scene_author_geometry_preserved(&edited, &write_chunks(&document, bin).unwrap()).unwrap();
        let mut missing = document.clone();
        missing["nodes"][1]["extras"].as_object_mut().unwrap().remove(BUILTIN_RECIPE);
        assert!(verify_scene_author_geometry_preserved(&edited, &write_chunks(&missing, bin).unwrap()).is_err());
        let mut detached = document.clone();
        detached["scenes"][0]["nodes"].as_array_mut().unwrap().retain(|node| node != 1);
        assert!(!scene_has_verified_author_geometry(&detached, bin).unwrap());

        let (mut document, bin) = read_chunks(&edited).unwrap();
        let mut bin = bin.to_vec();
        append_animation(&mut document, &mut bin, 1);
        let candidate = write_chunks(&document, &bin).unwrap();
        let saved = rebind_scene_animation_geometry_hash(&edited, &candidate).unwrap().unwrap();
        assert_eq!(builtin_material(&read_scene_author_mesh_node(&saved, 1).unwrap().unwrap().asset_target).1, 125);
    }

    #[test]
    fn animation_append_rebinds_only_verified_unmodified_author_geometry() {
        let (original, _) = fixture();
        let (mut document, bin) = read_chunks(&original).unwrap();
        let mut bin = bin.to_vec();
        append_animation(&mut document, &mut bin, 3);
        let updated = write_chunks(&document, &bin).unwrap();
        let rebound = rebind_scene_animation_geometry_hash(&original, &updated).unwrap().unwrap();
        let (rebound_document, rebound_bin) = read_chunks(&rebound).unwrap();
        assert_eq!(rebound_document["animations"], document["animations"]);
        assert_eq!(rebound_bin, bin);
        assert_eq!(read_scene_placements(&original, PATH).unwrap().placements,
            read_scene_placements(&rebound, PATH).unwrap().placements);
        for field in ["meshes", "accessors", "nodes"] {
            let mut altered = document.clone();
            altered[field][0]["vendor_changed"] = json!(true);
            let altered = write_chunks(&altered, &bin).unwrap();
            assert!(rebind_scene_animation_geometry_hash(&original, &altered).is_err(), "{field}");
        }
        let mut altered_bin = bin.clone();
        altered_bin[0] ^= 1;
        let altered = write_chunks(&document, &altered_bin).unwrap();
        assert!(rebind_scene_animation_geometry_hash(&original, &altered).is_err());
        let (mut stale, old_bin) = read_chunks(&original).unwrap();
        stale["nodes"][0]["extras"][GEOMETRY_HASH] = json!("stale");
        let stale = write_chunks(&stale, old_bin).unwrap();
        assert!(rebind_scene_animation_geometry_hash(&stale, &updated).unwrap().is_none());
    }

    #[test]
    fn first_animation_creates_an_embedded_buffer_in_a_reference_only_scene() {
        let scene: ScenePlacementsAsset = serde_json::from_value(json!({
            "schema_version": SCENE_SCHEMA_VERSION, "scene_id": "SCENE-author-patch",
            "placements": [{"id":"reference", "asset_path":"models/scene-object.glb",
                "translation":[1,2,3], "yaw_degrees":0, "scale":[1,1,1]}]
        })).unwrap();
        let original = write_scene_placements_glb(&scene, PATH, None).unwrap();
        let (mut document, old_bin) = read_chunks(&original).unwrap();
        assert!(document.get("buffers").is_none() && old_bin.is_empty());
        document["buffers"] = json!([{}]);
        let mut bin = Vec::new();
        append_animation(&mut document, &mut bin, 1);
        let updated = write_chunks(&document, &bin).unwrap();
        let rebound = rebind_scene_animation_geometry_hash(&original, &updated).unwrap().unwrap();
        let (rebound_document, rebound_bin) = read_chunks(&rebound).unwrap();
        assert_eq!(rebound_document["animations"], document["animations"]);
        assert_eq!(rebound_bin, bin);
        assert_eq!(read_scene_placements(&original, PATH).unwrap().placements,
            read_scene_placements(&rebound, PATH).unwrap().placements);
        for buffers in [json!([{"byteLength": bin.len(), "uri": "external.bin"}]),
            json!([{"byteLength": bin.len() + 4}])] {
            document["buffers"] = buffers;
            let invalid = write_chunks(&document, &bin).unwrap();
            assert!(rebind_scene_animation_geometry_hash(&original, &invalid).is_err());
        }
    }

    #[test]
    fn animation_guard_ignores_unrelated_glb_with_unknown_chunk() {
        let mut generic = write_chunks(&json!({"asset":{"version":"2.0"},"scenes":[{}],"scene":0}), &[]).unwrap();
        generic.extend_from_slice(&4_u32.to_le_bytes());
        generic.extend_from_slice(b"VEND");
        generic.extend_from_slice(&[1, 2, 3, 4]);
        let total = generic.len() as u32;
        generic[8..12].copy_from_slice(&total.to_le_bytes());
        assert!(rebind_scene_animation_geometry_hash(&generic, &generic).unwrap().is_none());
    }

    #[test]
    fn structural_edit_keeps_verified_author_hash_and_validates_the_scene() {
        let (original, before) = fixture();
        let (mut document, bin) = read_chunks(&original).unwrap();
        document["nodes"][1]["name"] = json!("重新命名");
        document["nodes"][1]["translation"] = json!([3.0, 0.0, 0.0]);
        document["nodes"][1]["extensions"] = json!({"VENDOR_example":{"object":"kept"}});
        let safe = write_chunks(&document, bin).unwrap();
        verify_scene_author_geometry_preserved(&original, &safe).unwrap();
        let loaded = read_scene_placements(&safe, PATH).unwrap();
        assert!(loaded.placements[0].asset_target.is_builtin_mesh());
        assert_eq!(loaded.placements[0].translation, [3.0, 0.0, 0.0]);

        for field in [SCENE_ID, GEOMETRY_HASH] {
            let mut changed = document.clone();
            changed["nodes"][0]["extras"].as_object_mut().unwrap().remove(field);
            let result = write_chunks(&changed, bin).unwrap();
            assert!(verify_scene_author_geometry_preserved(&original, &result).is_err(), "{field}");
        }
        let mut changed = document.clone();
        changed["meshes"][0]["extras"]["geometry_changed"] = json!(true);
        let result = write_chunks(&changed, bin).unwrap();
        assert!(verify_scene_author_geometry_preserved(&original, &result).is_err());

        // 节点字段未包含在 geometry hash 中；仍存在的对象不能伪造配方或改绑网格。
        let mut forged = document.clone();
        forged["nodes"][1]["extras"][BUILTIN_RECIPE] = json!(serde_json::to_string(&moved(&before)).unwrap());
        assert!(verify_scene_author_geometry_preserved(&original, &write_chunks(&forged, bin).unwrap()).is_err());
        let mut rebound = document.clone();
        rebound["nodes"][1]["mesh"] = json!(1);
        rebound["nodes"][1]["extras"][BUILTIN_MESH] = json!(1);
        assert!(verify_scene_author_geometry_preserved(&original, &write_chunks(&rebound, bin).unwrap()).is_err());
        let mut missing_recipe = document.clone();
        missing_recipe["nodes"][1]["extras"].as_object_mut().unwrap().remove(BUILTIN_RECIPE);
        assert!(verify_scene_author_geometry_preserved(&original, &write_chunks(&missing_recipe, bin).unwrap()).is_err());
        let mut renamed_id = document.clone();
        renamed_id["nodes"][1]["extras"][PLACEMENT_ID] = json!("other-id");
        assert!(verify_scene_author_geometry_preserved(&original, &write_chunks(&renamed_id, bin).unwrap()).is_err());
        renamed_id["nodes"][1]["extras"].as_object_mut().unwrap().remove(PLACEMENT_ID);
        assert!(verify_scene_author_geometry_preserved(&original, &write_chunks(&renamed_id, bin).unwrap()).is_err());
        let mut deleted = document.clone();
        deleted["scenes"][0]["nodes"].as_array_mut().unwrap().retain(|node| node != &json!(1));
        verify_scene_author_geometry_preserved(&original, &write_chunks(&deleted, bin).unwrap()).unwrap();

        // 已经过期的旧 hash 不是可信配方，不能因为它阻断普通结构修改。
        let (mut stale, old_bin) = read_chunks(&original).unwrap();
        stale["nodes"][0]["extras"][GEOMETRY_HASH] = json!("stale");
        let stale = write_chunks(&stale, old_bin).unwrap();
        verify_scene_author_geometry_preserved(&stale, &result).unwrap();
    }

    #[test]
    fn author_placements_batch_preserves_hierarchy_skin_animation_and_metadata() {
        let (original, before) = fixture();
        let (mut document, bin) = read_chunks(&original).unwrap();
        document["nodes"][1]["children"] = json!([2]);
        document["scenes"][0]["nodes"].as_array_mut().unwrap().retain(|node| node != &json!(2));
        let mut fields: Value = serde_json::from_str(document["nodes"][1]["extras"][PLACEMENT_FIELDS].as_str().unwrap()).unwrap();
        fields["vendor_placement"] = json!({"keep":"unknown"});
        fields["editor"]["vendor_editor"] = json!(42);
        document["nodes"][1]["extras"][PLACEMENT_FIELDS] = json!(serde_json::to_string(&fields).unwrap());
        let original = write_chunks(&document, bin).unwrap();
        let mut desired = read_scene_placements(&original, PATH).unwrap();
        desired.placements[0].asset_target = moved(&before);
        desired.placements[0].translation = [3.0, 0.0, 0.0];
        let editor = std::sync::Arc::make_mut(&mut desired.placements[0].editor);
        editor.name = "变更名称".into();
        editor.group = "父目录".into();
        desired.placements[1].asset_target = moved(&moved(&before));
        std::sync::Arc::make_mut(&mut desired.placements[1].editor).name = "子对象".into();
        let output = replace_scene_author_placements(&original, PATH, &desired).unwrap().unwrap();
        let (old, old_bin) = read_chunks(&original).unwrap();
        let (new, new_bin) = read_chunks(&output).unwrap();
        assert_eq!(new["nodes"][1]["children"], old["nodes"][1]["children"]);
        assert_eq!(new["nodes"][2]["translation"], json!([-1.0, 0.0, 0.0]));
        assert_ne!(new["nodes"][1]["mesh"], old["nodes"][1]["mesh"]);
        assert_ne!(new["nodes"][2]["mesh"], old["nodes"][2]["mesh"]);
        assert_eq!(new["nodes"][3], old["nodes"][3]);
        assert_eq!(new["nodes"][4], old["nodes"][4]);
        assert_eq!(new["skins"], old["skins"]);
        assert_eq!(new["animations"], old["animations"]);
        assert_eq!(new["extras"], old["extras"]);
        assert!(new_bin.starts_with(old_bin));
        let fields: Value = serde_json::from_str(new["nodes"][1]["extras"][PLACEMENT_FIELDS].as_str().unwrap()).unwrap();
        assert_eq!(fields["vendor_placement"], json!({"keep":"unknown"}));
        assert_eq!(fields["editor"]["vendor_editor"], 42);
        let reopened = read_scene_placements(&output, PATH).unwrap();
        assert_eq!(reopened.placements, desired.placements);
    }

    #[test]
    fn author_placements_rejects_inconsistent_asset_and_accepts_added_node() {
        let (original, before) = fixture();
        let mut desired = read_scene_placements(&original, PATH).unwrap();
        desired.placements[0].asset_target = moved(&before);
        desired.placements[1].asset_path = "assets/other.glb".into();
        assert!(replace_scene_author_placements(&original, PATH, &desired).is_err());
        desired.placements[1].asset_path.clear();
        let mut added = desired.placements[0].clone();
        added.id = "new".into();
        desired.placements.push(added);
        let output = replace_scene_author_placements(&original, PATH, &desired).unwrap().unwrap();
        assert_eq!(read_scene_placements(&output, PATH).unwrap().placements, desired.placements);
        assert_eq!(read_scene_placements(&original, PATH).unwrap().placements[0].asset_target, before);
    }
}
