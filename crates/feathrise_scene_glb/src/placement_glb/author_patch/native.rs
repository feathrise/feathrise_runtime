//! 普通原生网格与场景作者配方共存时的追加式几何事务。

use super::*;

/// 只有文件级几何与节点绑定均有效时才把该节点认作场景作者网格。
pub fn scene_node_has_valid_author_recipe(bytes: &[u8], node: usize) -> Result<bool, String> {
    if !has_scene_marker(bytes)? { return Ok(false); }
    let (document, bin) = read_chunks(bytes)?;
    let target = array(&document, "nodes")?.get(node).ok_or("网格目标节点不存在")?;
    let matches = target["extras"][BUILTIN_RECIPE].is_string()
        && target["extras"][BUILTIN_MESH].as_u64().is_some()
        && target["extras"][BUILTIN_MESH] == target["mesh"];
    if !matches { return Ok(false); }
    Ok(author_reader::inspect(&document, bin)?.is_some_and(|scene| scene.records.contains_key(&node)))
}

/// 为一个非作者配方节点的几何结果刷新场景校验。
///
/// 【功能设计】文件级 hash 覆盖整个 BIN；修改普通节点也会让其他节点的
/// 多边面作者配方失效。共享 mesh 必须写时复制；独占 mesh 允许原位换代。
/// 其他原数据及作者节点须完整保留，避免把外部修改误认成可信的作者数据。
pub fn rebind_scene_native_geometry_hash(
    original: &[u8],
    updated: &[u8],
    target: usize,
) -> Result<Option<Vec<u8>>, String> {
    if !has_scene_marker(original)? {
        return Ok(None);
    }
    let (before, old_bin) = read_chunks(original)?;
    let Some(marker) = scene_marker(&before)? else {
        return Ok(None);
    };
    let Some(original_scene) = author_reader::inspect(&before, old_bin)? else {
        return Ok(None); // 不重新认领无法核验的配方。
    };
    let (mut after, new_bin) = read_chunks(updated)?;
    let before_nodes = array(&before, "nodes")?;
    let after_nodes = array(&after, "nodes")?;
    let old_node = before_nodes.get(target).ok_or("原生网格目标节点不存在")?;
    let new_node = after_nodes.get(target).ok_or("原生网格目标节点已消失")?;
    let old_mesh = index(&old_node["mesh"])?;
    let new_mesh = index(&new_node["mesh"])?;
    if old_node["extras"][BUILTIN_RECIPE].is_string()
        && old_node["extras"][BUILTIN_MESH].as_u64() == Some(old_mesh as u64)
    {
        return Err("此节点使用场景作者网格，请保留作者配方进行编辑".into());
    }
    let old_fields = before.as_object().ok_or("GLB JSON 根无效")?;
    let new_fields = after.as_object().ok_or("GLB JSON 根无效")?;
    let allowed = ["nodes", "buffers", "bufferViews", "accessors", "meshes"];
    let mut old_target = old_node.clone();
    let mut new_target = new_node.clone();
    old_target
        .as_object_mut()
        .ok_or("原生节点无效")?
        .remove("mesh");
    new_target
        .as_object_mut()
        .ok_or("原生节点无效")?
        .remove("mesh");
    let old_meshes = array(&before, "meshes")?;
    let new_meshes = array(&after, "meshes")?;
    let copied = new_mesh == old_meshes.len()
        && new_meshes.len() == old_meshes.len() + 1
        && new_meshes.starts_with(old_meshes);
    let unique = new_mesh == old_mesh && new_meshes.len() == old_meshes.len()
        && before_nodes.iter().enumerate().all(|(index, node)|
            index == target || node["mesh"].as_u64() != Some(old_mesh as u64))
        && old_meshes.iter().zip(new_meshes).enumerate().all(|(index, (old, new))|
            index == old_mesh || old == new);
    if old_fields
        .keys()
        .chain(new_fields.keys())
        .any(|key| !allowed.contains(&key.as_str()) && old_fields.get(key) != new_fields.get(key))
        || before_nodes.len() != after_nodes.len()
        || before_nodes
            .iter()
            .zip(after_nodes)
            .enumerate()
            .any(|(index, (old, new))| index != target && old != new)
        || old_target != new_target
        || !(copied || unique)
        || !same_prefix(&before["bufferViews"], &after["bufferViews"])
        || !same_prefix(&before["accessors"], &after["accessors"])
        || !new_bin.starts_with(old_bin)
        || !same_buffers(&before["buffers"], &after["buffers"], new_bin.len())
        || unknown_chunks(original)? != unknown_chunks(updated)?
    {
        return Err("原生网格事务修改了已有场景数据，不能刷新作者配方校验".into());
    }
    crate::references::repair_document(&mut after)?;
    after["nodes"][marker]["extras"][GEOMETRY_HASH] = json!(geometry_hash(&after, new_bin));
    let rebound = write_chunks_preserving(&after, new_bin, updated)?;
    let (restored_document, restored_bin) = read_chunks(&rebound)?;
    let restored = author_reader::inspect(&restored_document, restored_bin)?
        .ok_or("原生网格修改后场景作者配方失效")?;
    if original_scene.scene_id != restored.scene_id || original_scene.records != restored.records
    {
        return Err("原生网格修改后场景作者配方不一致".into());
    }
    Ok(Some(rebound))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Vec<u8> {
        let placements = ["author", "native"].into_iter().map(|id| json!({
                "id": id, "asset_target": {"kind":"cuboid", "size_mm":[1000,1000,1000],
                    "color_srgb":[128,128,128], "roughness_milli":500, "collision":true},
                "translation":[0,0,0], "yaw_degrees":0, "scale":[1,1,1]
            })).collect::<Vec<_>>();
        let scene: ScenePlacementsAsset = serde_json::from_value(json!({
            "schema_version": SCENE_SCHEMA_VERSION, "scene_id": "SCENE-mixed",
            "placements": placements
        }))
        .unwrap();
        let bytes = write_scene_placements_glb(&scene, "scene.glb", None).unwrap();
        let (mut document, bin) = read_chunks(&bytes).unwrap();
        let extras = document["nodes"][2]["extras"].as_object_mut().unwrap();
        extras.remove(BUILTIN_RECIPE);
        extras.remove(BUILTIN_MESH);
        document["nodes"][0]["extras"][GEOMETRY_HASH] = json!(geometry_hash(&document, bin));
        write_chunks(&document, bin).unwrap()
    }

    fn native_copy(original: &[u8]) -> Vec<u8> {
        let (mut document, bin) = read_chunks(original).unwrap();
        let mut bin = bin.to_vec();
        let old_mesh = index(&document["nodes"][2]["mesh"]).unwrap();
        let mut mesh = document["meshes"][old_mesh].clone();
        let old_position = index(&mesh["primitives"][0]["attributes"]["POSITION"]).unwrap();
        let old_accessor = &document["accessors"][old_position];
        let count = index(&old_accessor["count"]).unwrap();
        let view = index(&old_accessor["bufferView"]).unwrap();
        let offset = index(&document["bufferViews"][view]["byteOffset"]).unwrap();
        let mut positions = bin[offset..offset + count * 12].to_vec();
        for position in positions.chunks_exact_mut(12) {
            let x = f32::from_le_bytes(position[..4].try_into().unwrap());
            position[..4].copy_from_slice(&(x + 1.0).to_le_bytes());
        }
        let mut min = old_accessor["min"].clone();
        let mut max = old_accessor["max"].clone();
        min[0] = json!(min[0].as_f64().unwrap() + 1.0);
        max[0] = json!(max[0].as_f64().unwrap() + 1.0);
        let position = append_accessor(
            &mut document,
            &mut bin,
            count,
            "VEC3",
            5126,
            34962,
            positions.into_iter(),
        )
        .unwrap();
        document["accessors"][position]["min"] = min;
        document["accessors"][position]["max"] = max;
        mesh["primitives"][0]["attributes"]["POSITION"] = json!(position);
        let new_mesh = push(&mut document, "meshes", mesh).unwrap();
        document["nodes"][2]["mesh"] = json!(new_mesh);
        document["buffers"][0]["byteLength"] = json!(bin.len());
        write_chunks_preserving(&document, &bin, original).unwrap()
    }

    #[test]
    fn native_copy_after_standard_pbr_edit_rebinds_the_verified_author_surface() {
        let bytes = fixture();
        let (mut document, bin) = read_chunks(&bytes).unwrap();
        document["materials"][0]["pbrMetallicRoughness"]["roughnessFactor"] = json!(0.123);
        let original = write_chunks(&document, bin).unwrap();
        let rebound = rebind_scene_native_geometry_hash(&original, &native_copy(&original), 2).unwrap().unwrap();
        let record = read_scene_author_mesh_node(&rebound, 1).unwrap().unwrap();
        assert_eq!(builtin_material(&record.asset_target).1, 123);
        verify_scene_author_geometry_preserved(&original, &rebound).unwrap();
    }

    #[test]
    fn native_copy_keeps_shared_author_recipe_and_original_bytes() {
        let original = fixture();
        assert!(scene_node_has_valid_author_recipe(&original, 1).unwrap());
        assert!(!scene_node_has_valid_author_recipe(&original, 2).unwrap());
        let before = read_scene_placements(&original, "scene.glb").unwrap();
        let candidate = native_copy(&original);
        let rebound = rebind_scene_native_geometry_hash(&original, &candidate, 2)
            .unwrap()
            .unwrap();
        let after = read_scene_placements(&rebound, "scene.glb").unwrap();
        assert_eq!(before.placements[0], after.placements[0]);
        assert!(before.placements[0].asset_target.is_builtin_mesh());
        assert_ne!(
            before.placements[1].asset_target,
            after.placements[1].asset_target
        );
        let (_, old_bin) = read_chunks(&original).unwrap();
        let (_, new_bin) = read_chunks(&rebound).unwrap();
        assert!(new_bin.starts_with(old_bin));
        verify_scene_author_geometry_preserved(&original, &rebound).unwrap();
    }

    #[test]
    fn native_copy_keeps_affine_author_and_multimaterial_source() {
        let original = fixture();
        let (mut document, bin) = read_chunks(&original).unwrap();
        document["nodes"][1]["matrix"] = json!([
            -1.0,0.0,0.0,0.0, 0.4,1.0,0.0,0.0, 0.0,0.0,1.0,0.0, 0.0,0.0,0.0,1.0
        ]);
        for field in ["translation", "rotation", "scale"] {
            document["nodes"][1].as_object_mut().unwrap().remove(field);
        }
        let original_mesh = index(&document["nodes"][2]["mesh"]).unwrap();
        let mut native_mesh = document["meshes"][original_mesh].clone();
        let second = native_mesh["primitives"][0].clone();
        native_mesh["primitives"].as_array_mut().unwrap().push(second);
        let mesh = push(&mut document, "meshes", native_mesh).unwrap();
        document["nodes"][2]["mesh"] = json!(mesh);
        document["nodes"][0]["extras"][GEOMETRY_HASH] = json!(geometry_hash(&document, bin));
        let source = write_chunks(&document, bin).unwrap();
        assert!(read_scene_placements(&source, "scene.glb").is_err());
        let before = read_scene_author_mesh_node(&source, 1).unwrap().unwrap();
        let candidate = native_copy(&source);
        let result = rebind_scene_native_geometry_hash(&source, &candidate, 2).unwrap().unwrap();
        let (after, _) = read_chunks(&result).unwrap();
        assert_eq!(after["nodes"][1], document["nodes"][1]);
        assert_eq!(after["meshes"][mesh], document["meshes"][mesh]);
        assert_eq!(read_scene_author_mesh_node(&result, 1).unwrap().unwrap(), before);
        verify_scene_author_geometry_preserved(&source, &result).unwrap();
    }

    #[test]
    fn native_copy_rejects_author_target_and_changes_to_old_data() {
        let original = fixture();
        let candidate = native_copy(&original);
        assert!(rebind_scene_native_geometry_hash(&original, &candidate, 1).is_err());
        let (mut document, bin) = read_chunks(&candidate).unwrap();
        document["meshes"][0]["name"] = json!("mutated shared mesh");
        let damaged = write_chunks(&document, bin).unwrap();
        assert!(rebind_scene_native_geometry_hash(&original, &damaged, 2).is_err());
        let (document, bin) = read_chunks(&candidate).unwrap();
        let mut bin = bin.to_vec();
        bin[0] ^= 1;
        let damaged = write_chunks(&document, &bin).unwrap();
        assert!(rebind_scene_native_geometry_hash(&original, &damaged, 2).is_err());
        assert!(!scene_node_has_valid_author_recipe(&damaged, 1).unwrap());
    }

    #[test]
    fn unique_native_mesh_can_change_in_place_but_shared_mesh_cannot() {
        let shared = fixture();
        let (mut document, bin) = read_chunks(&shared).unwrap();
        let old_mesh = index(&document["nodes"][2]["mesh"]).unwrap();
        let duplicate = document["meshes"][old_mesh].clone();
        let unique_mesh = push(&mut document, "meshes", duplicate).unwrap();
        document["nodes"][2]["mesh"] = json!(unique_mesh);
        document["nodes"][0]["extras"][GEOMETRY_HASH] = json!(geometry_hash(&document, bin));
        let original = write_chunks(&document, bin).unwrap();
        let candidate = native_copy(&original);
        let (mut document, bin) = read_chunks(&candidate).unwrap();
        let copied_mesh = index(&document["nodes"][2]["mesh"]).unwrap();
        document["meshes"][unique_mesh] = document["meshes"][copied_mesh].clone();
        document["meshes"].as_array_mut().unwrap().pop();
        document["nodes"][2]["mesh"] = json!(unique_mesh);
        let candidate = write_chunks(&document, bin).unwrap();
        let rebound = rebind_scene_native_geometry_hash(&original, &candidate, 2).unwrap().unwrap();
        verify_scene_author_geometry_preserved(&original, &rebound).unwrap();

        let candidate = native_copy(&shared);
        let (mut document, bin) = read_chunks(&candidate).unwrap();
        let copied_mesh = index(&document["nodes"][2]["mesh"]).unwrap();
        document["meshes"][old_mesh] = document["meshes"][copied_mesh].clone();
        document["meshes"].as_array_mut().unwrap().pop();
        document["nodes"][2]["mesh"] = json!(old_mesh);
        let candidate = write_chunks(&document, bin).unwrap();
        assert!(rebind_scene_native_geometry_hash(&shared, &candidate, 2).is_err());
    }

    #[test]
    fn author_and_native_transactions_preserve_unknown_chunks() {
        let mut original = fixture();
        original.extend_from_slice(&4_u32.to_le_bytes());
        original.extend_from_slice(b"EXT1");
        original.extend_from_slice(b"abcd");
        original.extend_from_slice(&4_u32.to_le_bytes());
        original.extend_from_slice(b"EXT2");
        original.extend_from_slice(b"wxyz");
        let length = original.len() as u32;
        original[8..12].copy_from_slice(&length.to_le_bytes());
        let chunks = unknown_chunks(&original).unwrap();
        assert_eq!(chunks.len(), 2);

        let candidate = native_copy(&original);
        let rebound = rebind_scene_native_geometry_hash(&original, &candidate, 2).unwrap().unwrap();
        assert_eq!(unknown_chunks(&rebound).unwrap(), chunks);
        verify_scene_author_geometry_preserved(&original, &rebound).unwrap();
        let mut damaged = candidate;
        *damaged.last_mut().unwrap() ^= 1;
        assert!(rebind_scene_native_geometry_hash(&original, &damaged, 2).is_err());

        let mut scene = read_scene_placements(&original, "scene.glb").unwrap();
        scene.placements[0].translation[0] += 1.0;
        let patched = replace_scene_author_placements(&original, "scene.glb", &scene).unwrap().unwrap();
        assert_eq!(unknown_chunks(&patched).unwrap(), chunks);
        assert_eq!(read_scene_placements(&patched, "scene.glb").unwrap().placements, scene.placements);

        let before = &scene.placements[0].asset_target;
        let mut material = before.clone();
        let ScenePlacementAssetTarget::Cuboid { roughness_milli, .. } = &mut material else { panic!("夹具需要立方体"); };
        *roughness_milli = 700;
        let authored = replace_scene_author_mesh(&original, 1, "author", before, &material).unwrap().unwrap();
        assert_eq!(unknown_chunks(&authored).unwrap(), chunks);

        let (mut document, bin) = read_chunks(&original).unwrap();
        let mut bin = bin.to_vec();
        let times = append_accessor(&mut document, &mut bin, 2, "SCALAR", 5126, 34962,
            [0.0_f32, 1.0].into_iter().flat_map(f32::to_le_bytes)).unwrap();
        let values = append_accessor(&mut document, &mut bin, 2, "VEC3", 5126, 34962,
            [0.0_f32, 0.0, 0.0, 1.0, 0.0, 0.0].into_iter().flat_map(f32::to_le_bytes)).unwrap();
        document["animations"] = json!([{"samplers":[{"input":times,"output":values}],
            "channels":[{"sampler":0,"target":{"node":1,"path":"translation"}}]}]);
        document["buffers"][0]["byteLength"] = json!(bin.len());
        let animated = write_chunks_preserving(&document, &bin, &original).unwrap();
        let animated = rebind_scene_animation_geometry_hash(&original, &animated).unwrap().unwrap();
        assert_eq!(unknown_chunks(&animated).unwrap(), chunks);
    }
}
