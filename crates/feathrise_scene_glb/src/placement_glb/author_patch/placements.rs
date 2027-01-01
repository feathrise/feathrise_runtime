//! 在原场景节点图中合并摆放草稿，保留 GLB 动画、蒙皮和未知扩展。

use super::*;
use std::{collections::{HashMap, HashSet}, sync::Arc};

/// 在同一候选文件内更新作者网格与摆放；原节点索引与未修改资产保持不变。
pub fn replace_scene_author_placements(
    bytes: &[u8], asset_path: &str, desired: &ScenePlacementsAsset,
) -> Result<Option<Vec<u8>>, String> {
    replace_scene_author_placements_with_deletions(bytes, asset_path, desired, &HashSet::new())
}

/// 草稿少一项只表示移出当前场景。只有调用者明确列出的原场景对象才允许回收节点。
pub fn replace_scene_author_placements_with_deletions(
    bytes: &[u8], asset_path: &str, desired: &ScenePlacementsAsset, deleted_ids: &HashSet<String>,
) -> Result<Option<Vec<u8>>, String> {
    merge(bytes, asset_path, desired, deleted_ids, false)
}

/// 保留全量保存既有的旧配方升级和失效来源归档，不改变局部编辑范围。
pub(in crate::placement_glb) fn resave_placements(
    bytes: &[u8], asset_path: &str, desired: &ScenePlacementsAsset,
) -> Result<Option<Vec<u8>>, String> {
    merge(bytes, asset_path, desired, &HashSet::new(), true)
}

fn merge(
    bytes: &[u8], asset_path: &str, desired: &ScenePlacementsAsset, deleted_ids: &HashSet<String>, resave: bool,
) -> Result<Option<Vec<u8>>, String> {
    let (mut document, original_bin) = read_chunks(bytes)?;
    let mut original = placements_from_document(&document, original_bin, asset_path)?;
    if original.schema_version != desired.schema_version || original.scene_id != desired.scene_id {
        return Err("场景摆放来源已变化".into());
    }
    let repaired = crate::references::repair_document(&mut document)?;
    if original.placements == desired.placements && deleted_ids.is_empty() && !resave {
        return repaired.then(|| write_chunks_preserving(&document, original_bin, bytes)).transpose();
    }
    let mut wanted = HashMap::new();
    for record in &desired.placements {
        record.asset_target.validate()?;
        record.editor.validate()?;
        if wanted.insert(record.id.as_str(), record).is_some() { return Err("场景对象身份重复".into()); }
    }
    let mounted = original.placements.iter().map(|record| record.id.as_str()).collect::<HashSet<_>>();
    for id in deleted_ids {
        if !mounted.contains(id.as_str()) || wanted.contains_key(id.as_str()) {
            return Err(format!("对象 {id} 不是本次从默认场景移除的摆放，禁止删除"));
        }
    }
    let restored = node_graph::restore(&mut document, &mounted, &wanted)?;
    if restored {
        let joined = placements_from_document(&document, original_bin, asset_path)?;
        let scene = document.get("scene").map(index).transpose()?.unwrap_or(0);
        let shared = node_graph::other_scene_nodes(&document, scene)?;
        let shared_ids = shared.into_iter().filter_map(|i| placement_id(&document["nodes"][i])).collect::<HashSet<_>>();
        for record in joined.placements.iter().filter(|r| !mounted.contains(r.id.as_str())) {
            let requested = wanted.get(record.id.as_str()).ok_or("恢复对象会意外挂载其他摆放")?;
            if record.asset_path != requested.asset_path || record.asset_target != requested.asset_target
                || shared_ids.contains(&record.id) && !equivalent(record, requested)
            { return Err(format!("对象 {} 的未挂载来源不同，不能覆盖原节点或其他场景", record.id)); }
        }
        original = joined;
    }
    let old = original.placements.iter().map(|record| (record.id.as_str(), record)).collect::<HashMap<_, _>>();
    let old_ids = old.keys().copied().collect::<HashSet<_>>();
    let marker = scene_marker(&document)?.ok_or("场景 GLB 缺少作者根")?;
    let original_geometry = geometry_hash(&document, original_bin);
    let verified = document["nodes"][marker]["extras"][GEOMETRY_HASH].as_str() == Some(original_geometry.as_str());
    let stale_recipes = !verified && array(&document, "nodes")?.iter().any(|node| node["extras"].get(BUILTIN_RECIPE).is_some())
        && author_reader::inspect(&document, original_bin)?.is_none();
    let traversal = nodes_in_order(&document)?;
    let mut indices = HashMap::new();
    for &(index, _) in &traversal {
        let extras = &document["nodes"][index]["extras"];
        if extras.get(BUILTIN_RECIPE).is_some() && extras[PLACEMENT_ID].as_str().is_none_or(str::is_empty) {
            return Err(format!("节点 {index} 的内置配方缺少摆放身份，不能按名称猜测来源"));
        }
        if let Some(id) = placement_id(&document["nodes"][index]) && old.contains_key(id.as_str()) {
            if indices.insert(id, index).is_some() { return Err("场景对象身份重复".into()); }
        }
    }
    if indices.len() != old.len() { return Err("场景对象节点身份已变化".into()); }
    if !deleted_ids.is_empty() { removal::check(&document, &indices, deleted_ids, &old)?; }

    let edits = original.placements.iter().filter_map(|before| {
        let after = wanted.get(before.id.as_str())?;
        (before.asset_target != after.asset_target
            && before.asset_target.is_builtin_mesh() && after.asset_target.is_builtin_mesh())
            .then_some(AuthorMeshEdit {
                node_index: indices[before.id.as_str()], expected_id: &before.id,
                before: &before.asset_target, after: &after.asset_target,
            })
    }).collect::<Vec<_>>();
    // 只有作者网格事务需要额外的受检字节候选；普通移除、重排和恢复复用同一张节点图。
    let mut bin = if edits.is_empty() {
        original_bin.to_vec()
    } else {
        let prepared = (repaired || restored).then(|| write_chunks_preserving(&document, original_bin, bytes)).transpose()?;
        let patched = replace_scene_author_mesh_batch(prepared.as_deref().unwrap_or(bytes), &edits)?
            .ok_or("作者网格修改未产生候选")?;
        let (patched, bin) = read_chunks(&patched)?;
        document = patched;
        bin.to_vec()
    };
    let templates = desired.placements.iter().filter(|record| {
        let Some(previous) = old.get(record.id.as_str()) else { return true; };
        if resave {
            let node = &document["nodes"][indices[&record.id]];
            if node["extras"].get(BUILTIN_RECIPE).is_some()
                && (!previous.asset_target.is_builtin_mesh()
                    || node["mesh"].as_u64().is_some_and(|i|
                        document["meshes"][i as usize]["primitives"][0]["attributes"].get("TEXCOORD_0").is_none()))
            { return true; }
        }
        let mut comparable = (*previous).clone();
        comparable.translation = record.translation;
        comparable.yaw_degrees = record.yaw_degrees;
        comparable.scale = record.scale;
        Arc::make_mut(&mut comparable.editor).rotation_offset = record.editor.rotation_offset;
        comparable != **record
    }).cloned().collect::<Vec<_>>();
    let (encoded, light_sources) = encode_nodes(&mut document, &mut bin, asset_path, &templates, &indices, marker)?;
    let mut templates = templates.into_iter().zip(encoded).map(|(record, node)| (record.id, node)).collect::<HashMap<_, _>>();
    let scene = document.get("scene").map(index).transpose()?.unwrap_or(0);
    for record in &desired.placements {
        if let Some(before) = old.get(record.id.as_str()) {
            if let Some(template) = templates.remove(&record.id) {
                super::node_update::update(&mut document, indices[record.id.as_str()], before, record, &template)?;
            }
        } else {
            let node = templates.remove(&record.id).ok_or("新增场景对象缺少节点候选")?;
            let nodes = document["nodes"].as_array_mut().ok_or("场景节点列表无效")?;
            let node_index = nodes.len();
            nodes.push(node);
            document["scenes"][scene]["nodes"].as_array_mut().ok_or("场景根节点列表无效")?.push(json!(node_index));
        }
    }
    let desired_ids = desired.placements.iter().map(|record| record.id.as_str()).collect::<Vec<_>>();
    super::node_graph::reconcile(&mut document, &old_ids, &desired_ids, deleted_ids)?;
    removal::clear(&mut document, &indices, deleted_ids)?;

    // 摆放草稿保存世界坐标，沿保留的层级换算局部坐标；父级改变时补偿未动子节点。
    let traversal = nodes_in_order(&document)?;
    let mut worlds = vec![Mat4::IDENTITY; array(&document, "nodes")?.len()];
    let mut moved = vec![false; worlds.len()];
    for (index, parent) in traversal {
        let parent_world = parent.map_or(Mat4::IDENTITY, |parent| worlds[parent]);
        let parent_moved = parent.is_some_and(|parent| moved[parent]);
        let node = &document["nodes"][index];
        let old_local = node_transform(node)?;
        let id = placement_id(node);
        let Some(new) = id.as_deref().and_then(|id| wanted.get(id)) else {
            worlds[index] = parent_world * old_local;
            moved[index] = parent_moved;
            continue;
        };
        let changed = old.get(new.id.as_str()).is_some_and(|old|
            old.translation != new.translation || old.yaw_degrees != new.yaw_degrees
                || old.scale != new.scale || old.editor.rotation_offset != new.editor.rotation_offset);
        if changed || parent_moved {
            let desired_world = Mat4::from_scale_rotation_translation(
                Vec3::from_array(new.scale), new.rotation(), Vec3::from_array(new.translation));
            let inverse = parent_world.inverse();
            if !inverse.is_finite() { return Err(format!("对象 {} 的父节点变换不可逆", new.id)); }
            let (translation, rotation, scale) = placement_transform(inverse * desired_world)?;
            let object = document["nodes"][index].as_object_mut().ok_or("场景节点无效")?;
            object.remove("matrix");
            object.insert("translation".into(), json!(translation));
            object.insert("rotation".into(), json!(rotation.to_array()));
            object.insert("scale".into(), json!(scale));
            worlds[index] = parent_world * Mat4::from_scale_rotation_translation(
                Vec3::from_array(scale), rotation, Vec3::from_array(translation));
        } else { worlds[index] = parent_world * old_local; }
        moved[index] = changed;
    }
    // 名称也是 Bevy 动画绑定路径的一部分。迁移旧名称后再校验最终候选。
    names::normalize_placement_names(&mut document)?;
    crate::references::repair_document(&mut document)?;
    let geometry = geometry_hash(&document, &bin);
    if geometry != original_geometry {
        if stale_recipes { return Err("场景旧网格配方已失效，不能重新认领并保存新增几何".into()); }
        document["nodes"][marker]["extras"][GEOMETRY_HASH] = json!(geometry);
    }
    let result = write_chunks_with_lights(&document, &bin, bytes, &light_sources)?;
    let reopened = read_scene_placements(&result, asset_path)?;
    if reopened.placements.len() != desired.placements.len()
        || reopened.placements.iter().zip(&desired.placements).any(|(actual, expected)| !equivalent(actual, expected))
    { return Err("场景摆放候选读回与预期不一致".into()); }
    Ok(Some(result))
}

pub(in crate::placement_glb) fn nodes_in_order(document: &Value) -> Result<Vec<(usize, Option<usize>)>, String> {
    let nodes = array(document, "nodes")?;
    let scenes = array(document, "scenes")?;
    let scene = document.get("scene").map(index).transpose()?.unwrap_or(0);
    let roots = array(scenes.get(scene).ok_or("场景 GLB 缺少默认场景")?, "nodes")?;
    let mut stack = roots.iter().rev().map(|root| Ok((index(root)?, None))).collect::<Result<Vec<_>, String>>()?;
    let mut visited = HashSet::new();
    let mut result = Vec::new();
    while let Some((current, parent)) = stack.pop() {
        if !visited.insert(current) { return Err("场景 GLB 的节点重复或形成环".into()); }
        let node = nodes.get(current).ok_or("场景 GLB 的节点索引越界")?;
        if let Some(children) = node.get("children") {
            for child in children.as_array().ok_or("GLB 节点 children 无效")?.iter().rev() {
                stack.push((index(child)?, Some(current)));
            }
        }
        result.push((current, parent));
    }
    Ok(result)
}

pub(super) fn placement_id(node: &Value) -> Option<String> {
    let extras = &node["extras"];
    let custom = extras[PLACEMENT_ID].as_str();
    let visible = node.get("mesh").is_some() || extras.get(RECT_LIGHT).is_some()
        || extras.get(WIND_ZONE).is_some() || node["extensions"][LIGHTS].get("light").is_some();
    if custom.is_none() && !visible { return None; }
    placement_node_id(custom, node["name"].as_str(), visible)
}

fn equivalent(actual: &ScenePlacementRecord, expected: &ScenePlacementRecord) -> bool {
    let position = Vec3::from_array(actual.translation);
    let expected_position = Vec3::from_array(expected.translation);
    let scale = Vec3::from_array(actual.scale);
    let expected_scale = Vec3::from_array(expected.scale);
    let epsilon = 32.0 * f32::EPSILON;
    if !position.abs_diff_eq(expected_position, epsilon * expected_position.abs().max_element().max(f32::MIN_POSITIVE))
        || !scale.abs_diff_eq(expected_scale, epsilon * expected_scale.abs().max_element().max(f32::MIN_POSITIVE))
        || actual.rotation().dot(expected.rotation()).abs() < 1.0 - epsilon
    { return false; }
    let mut other = actual.clone();
    other.translation = expected.translation;
    other.yaw_degrees = expected.yaw_degrees;
    other.scale = expected.scale;
    Arc::make_mut(&mut other.editor).rotation_offset = expected.editor.rotation_offset;
    other == *expected
}

#[cfg(test)]
mod tests {
    use super::*;

    mod references;

    const PATH: &str = "scenes/SCENE-node-graph/scene.glb";

    fn fixture() -> Vec<u8> {
        let placements = ["a", "b", "c"].into_iter().map(|id| json!({"id":id,
            "asset_target":{"kind":"cuboid","size_mm":[1000,1000,1000],
                "color_srgb":[100,120,140],"roughness_milli":500,"collision":true},
            "translation":[0,0,0],"yaw_degrees":0,"scale":[1,1,1]})).collect::<Vec<_>>();
        let scene: ScenePlacementsAsset = serde_json::from_value(json!({
            "schema_version":SCENE_SCHEMA_VERSION,"scene_id":"SCENE-node-graph",
            "placements":placements
        })).unwrap();
        let bytes = write_scene_placements_glb(&scene, PATH, None).unwrap();
        let (mut document, original_bin) = read_chunks(&bytes).unwrap();
        let mut bin = original_bin.to_vec();
        document["nodes"][1]["children"] = json!([2]);
        document["scenes"][0]["nodes"].as_array_mut().unwrap().retain(|node| node != &json!(2));
        document["nodes"][1]["extras"]["vendor_node"] = json!({"keep":true});
        document["nodes"].as_array_mut().unwrap().push(json!({"name":"joint", "extras":{"vendor_joint":7}}));
        document["scenes"][0]["nodes"].as_array_mut().unwrap().push(json!(4));
        document["skins"] = json!([{"joints":[4],"skeleton":4,"extras":{"vendor_skin":true}}]);
        let time = append_accessor(&mut document, &mut bin, 2, "SCALAR", 5126, 34962,
            [0.0_f32, 1.0].into_iter().flat_map(f32::to_le_bytes)).unwrap();
        let position = append_accessor(&mut document, &mut bin, 2, "VEC3", 5126, 34962,
            [0.0_f32, 0.0, 0.0, 0.0, 1.0, 0.0].into_iter().flat_map(f32::to_le_bytes)).unwrap();
        document["animations"] = json!([{"name":"动画", "samplers":[{"input":time,"output":position}],
            "channels":[{"sampler":0,"target":{"node":1,"path":"translation"}}],
            "extras":{"vendor_animation":true}}]);
        document["buffers"][0]["byteLength"] = json!(bin.len());
        document["nodes"][0]["extras"][GEOMETRY_HASH] = json!(geometry_hash(&document, &bin));
        write_chunks(&document, &bin).unwrap()
    }

    #[test]
    fn mixed_add_delete_reorder_and_external_asset_preserves_original_graph_and_animation() {
        let source = fixture();
        let (original, original_bin) = read_chunks(&source).unwrap();
        let mut desired = read_scene_placements(&source, PATH).unwrap();
        let before = desired.placements.iter().find(|record| record.id == "c").unwrap().asset_target.clone();
        let geometry = before.editable_geometry().unwrap();
        let mut vertices = geometry.vertices().to_vec();
        for vertex in &mut vertices { vertex[0] += 200; }
        let changed = before.with_editable_geometry(geometry.with_parts(vertices, geometry.faces().to_vec()).unwrap()).unwrap();
        let mut b = desired.placements.iter().find(|record| record.id == "b").unwrap().clone();
        let mut c = desired.placements.iter().find(|record| record.id == "c").unwrap().clone();
        c.asset_target = changed;
        c.translation = [3.0, 0.0, 0.0];
        Arc::make_mut(&mut b.editor).group = "保留目录".into();
        let new: ScenePlacementRecord = serde_json::from_value(json!({"id":"new",
            "asset_path":"assets/other.glb", "translation":[5,0,0],"yaw_degrees":0,"scale":[1,1,1]})).unwrap();
        desired.placements = vec![c, b, new];
        let output = replace_scene_author_placements(&source, PATH, &desired).unwrap().unwrap();
        let (updated, updated_bin) = read_chunks(&output).unwrap();
        assert!(updated_bin.starts_with(original_bin));
        assert_eq!(updated["nodes"][1]["children"], json!([2]));
        assert!(updated["nodes"][1].get("mesh").is_none());
        assert_eq!(updated["nodes"][1]["extras"]["vendor_node"], json!({"keep":true}));
        assert_eq!(updated["nodes"][2]["mesh"], original["nodes"][2]["mesh"]);
        assert_eq!(updated["nodes"][4], original["nodes"][4]);
        assert_eq!(updated["skins"], original["skins"]);
        assert_eq!(updated["animations"], original["animations"]);
        assert_eq!(read_scene_placements(&output, PATH).unwrap().placements, desired.placements);
    }

    #[test]
    fn edited_scene_rejects_reordering_across_parent_before_child() {
        let source = fixture();
        let mut desired = read_scene_placements(&source, PATH).unwrap();
        desired.placements.swap(0, 1);
        let error = replace_scene_author_placements(&source, PATH, &desired).unwrap_err();
        assert!(error.contains("层级"));
        assert_eq!(read_scene_placements(&source, PATH).unwrap().placements[0].id, "a");
    }
}
