//! 按真实节点读取场景作者配方，供文件标签与场景使用同一作者网格。

use super::*;
use std::collections::{HashMap, HashSet};

/// 场景只校验作者网格的真实身份和配方；普通 GLB 节点不必能展开成摆放记录。
pub(super) struct AuthorScene {
    pub scene_id: SceneId,
    pub records: HashMap<usize, ScenePlacementRecord>,
    parents: Vec<Option<usize>>,
}

/// 场景对象身份与正式读取器相同，但不读取其他网格的材质或强行分解其姿态。
fn node_identity(document: &Value, node: &Value) -> Result<Option<String>, String> {
    let extras = &node["extras"];
    let mesh = node.get("mesh").map(index).transpose()?.is_some();
    let rect = extras.get(RECT_LIGHT).is_some();
    let wind = extras.get(WIND_ZONE).is_some();
    let light = node["extensions"][LIGHTS].get("light").map(index).transpose()?
        .map(|i| document["extensions"][LIGHTS]["lights"].get(i).ok_or("GLB 灯光索引越界"))
        .transpose()?.is_some_and(|light| matches!(light["type"].as_str(), Some("point" | "spot")));
    super::super::placement_identity(node, mesh, rect || light, wind)
}

/// 在后台一次检查场景 hash、可达性、全局对象身份和每份有效作者配方。
pub(super) fn inspect(document: &Value, bin: &[u8]) -> Result<Option<AuthorScene>, String> {
    let Some(marker) = scene_marker(document)? else { return Ok(None); };
    let extras = &document["nodes"][marker]["extras"];
    let scene_id = SceneId::parse(extras[SCENE_ID].as_str().ok_or("GLB 场景 ID 无效")?)?;
    if extras[SCENE_VERSION].as_u64() != Some(u64::from(SCENE_SCHEMA_VERSION)) {
        return Err(format!("场景 {scene_id} 的 GLB 格式版本无效"));
    }
    let mut recipes = builtin::Reader::new(document, bin, extras);
    if !recipes.enabled { return Ok(None); }
    let nodes = array(document, "nodes")?;
    let mut parents = vec![None; nodes.len()];
    let mut ids = HashSet::new();
    let mut records = HashMap::new();
    for (node_index, parent) in placements::nodes_in_order(document)? {
        parents[node_index] = parent;
        let node = &nodes[node_index];
        let id = node_identity(document, node)?;
        if let Some(id) = &id && !ids.insert(id.clone()) {
            return Err(format!("场景 {scene_id} 的摆放 ID {id} 重复"));
        }
        if !node["extras"][BUILTIN_RECIPE].is_string()
            || node["extras"][BUILTIN_MESH].as_u64().is_none()
            || node["extras"][BUILTIN_MESH] != node["mesh"]
        { continue; }
        // 配方属于节点的局部网格；临时使用单位姿态读取可保留任意合法世界仿射。
        let record = read_node(document, node, Mat4::IDENTITY, "scene.glb", &mut recipes)?
            .ok_or("作者网格的场景对象已变化")?;
        if !recipes.verified && !record.asset_target.is_builtin_mesh() { return Ok(None); }
        if node["extras"][PLACEMENT_ID].as_str() != Some(record.id.as_str()) || !record.asset_target.is_builtin_mesh() {
            return Err("作者网格配方与当前节点或碰撞属性不一致".into());
        }
        records.insert(node_index, record);
    }
    // 旧摘要只能由全部配方的逐项证据恢复。脱离默认场景、改绑或格式未知的配方不能一并认领。
    if !recipes.verified && (records.is_empty()
        || records.len() != nodes.iter().filter(|node| node["extras"].get(BUILTIN_RECIPE).is_some()).count())
    { return Ok(None); }
    Ok(Some(AuthorScene { scene_id, records, parents }))
}

/// 供已拆分 GLB 的编辑事务复核场景作者源。标准 PBR 可精确回读且全部作者面角一致时可恢复过期摘要。
pub fn scene_has_verified_author_geometry(document: &Value, bin: &[u8]) -> Result<bool, String> {
    Ok(inspect(document, bin)?.is_some())
}

/// 在后台核验场景和节点绑定。
/// 记录无法表达镜像或剪切时使用单位姿态；调用方必须从节点层级读取真实仿射。
pub fn read_scene_author_mesh_node(bytes: &[u8], node_index: usize) -> Result<Option<ScenePlacementRecord>, String> {
    if !has_scene_marker(bytes)? { return Ok(None); }
    let (document, bin) = read_chunks(bytes)?;
    let Some(scene) = inspect(&document, bin)? else { return Ok(None); };
    let node = array(&document, "nodes")?.get(node_index).ok_or("场景节点不存在")?;
    if !node["extras"][BUILTIN_RECIPE].is_string()
        || node["extras"][BUILTIN_MESH].as_u64().is_none()
        || node["extras"][BUILTIN_MESH] != node["mesh"]
    {
        return Ok(None);
    }
    // 写入事务按显式 ID 和可达节点确认身份；不能用名字派生身份代替真实作者对象。
    let id = node["extras"][PLACEMENT_ID].as_str().ok_or("作者网格缺少场景对象身份")?;
    let record = scene.records.get(&node_index).ok_or("作者网格节点已从场景断开")?;
    if record.id != id { return Err("作者网格的场景对象已变化".into()); }
    let mut chain = Vec::new();
    let mut current = Some(node_index);
    while let Some(index) = current { chain.push(index); current = scene.parents[index]; }
    let mut world = Mat4::IDENTITY;
    for index in chain.into_iter().rev() { world *= node_transform(&document["nodes"][index])?; }
    if !world.is_finite() || !world.inverse().is_finite() { return Err("作者网格的节点变换不可逆".into()); }
    let mut record = record.clone();
    if let Ok((translation, rotation, scale)) = placement_transform(world) {
        record.translation = translation;
        record.scale = scale;
        record.set_rotation(rotation)?;
    }
    Ok(Some(record))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Vec<u8> {
        let scene: ScenePlacementsAsset = serde_json::from_value(json!({
            "schema_version": SCENE_SCHEMA_VERSION, "scene_id": "SCENE-author-reader",
            "placements": [
                {"id":"a", "asset_target":{"kind":"cuboid", "size_mm":[1000,1200,1400],
                    "color_srgb":[80,120,160], "roughness_milli":600, "collision":true},
                    "translation":[1,2,3], "yaw_degrees":0, "scale":[1,1,1]},
                {"id":"b", "asset_target":{"kind":"cuboid", "size_mm":[1000,1200,1400],
                    "color_srgb":[80,120,160], "roughness_milli":600, "collision":true},
                    "translation":[0,0,0], "yaw_degrees":0, "scale":[1,1,1]}
            ]
        })).unwrap();
        write_scene_placements_glb(&scene, "scene.glb", None).unwrap()
    }

    #[test]
    fn author_reader_returns_the_exact_reachable_record_and_preserves_polygon_recipe() {
        let bytes = fixture();
        let expected = read_scene_placements(&bytes, "scene.glb").unwrap();
        assert_eq!(read_scene_author_mesh_node(&bytes, 1).unwrap().unwrap(), expected.placements[0]);
        assert_eq!(read_scene_author_mesh_node(&bytes, 2).unwrap().unwrap(), expected.placements[1]);
        assert!(read_scene_author_mesh_node(&bytes, 0).unwrap().is_none());
        assert!(read_scene_author_mesh_node(&bytes, 3).is_err());

        let before = &expected.placements[0].asset_target;
        let mut after = before.clone();
        let ScenePlacementAssetTarget::Cuboid { roughness_milli, .. } = &mut after else { panic!("夹具不是立方体"); };
        *roughness_milli = 300;
        let changed = replace_scene_author_mesh(&bytes, 1, "a", before, &after).unwrap().unwrap();
        assert_eq!(read_scene_author_mesh_node(&changed, 1).unwrap().unwrap().asset_target, after);
        assert_eq!(read_scene_author_mesh_node(&changed, 2).unwrap().unwrap(), expected.placements[1]);
    }

    #[test]
    fn author_reader_rejects_missing_identity_disconnected_and_conflicting_recipe() {
        let bytes = fixture();
        let (mut document, bin) = read_chunks(&bytes).unwrap();
        document["nodes"][1]["extras"].as_object_mut().unwrap().remove(PLACEMENT_ID);
        let missing = write_chunks(&document, bin).unwrap();
        assert!(read_scene_author_mesh_node(&missing, 1).is_err());
        assert!(scene_has_verified_author_geometry(&document, bin).is_err());
        let draft = read_scene_placements(&bytes, "scene.glb").unwrap();
        assert!(write_scene_placements_glb(&draft, "scene.glb", Some(&missing)).is_err());

        let (mut document, bin) = read_chunks(&bytes).unwrap();
        document["scenes"][0]["nodes"].as_array_mut().unwrap().retain(|node| node.as_u64() != Some(1));
        assert!(read_scene_author_mesh_node(&write_chunks(&document, bin).unwrap(), 1).is_err());

        let (mut document, bin) = read_chunks(&bytes).unwrap();
        document["nodes"][1]["extras"][COLLISION] = json!(false);
        assert!(read_scene_author_mesh_node(&write_chunks(&document, bin).unwrap(), 1).is_err());

        let (mut document, bin) = read_chunks(&bytes).unwrap();
        document["nodes"][1]["extras"][BUILTIN_MESH] = json!(99);
        assert!(read_scene_author_mesh_node(&write_chunks(&document, bin).unwrap(), 1).unwrap().is_none());
        document["nodes"][0]["extras"][GEOMETRY_HASH] = json!("obsolete");
        assert!(read_scene_author_mesh_node(&write_chunks(&document, bin).unwrap(), 2).unwrap().is_none());
    }

    #[test]
    fn author_patch_keeps_affine_hierarchy_and_unrelated_multimaterial_node() {
        let bytes = fixture();
        let before = read_scene_author_mesh_node(&bytes, 1).unwrap().unwrap().asset_target;
        let (mut document, bin) = read_chunks(&bytes).unwrap();
        let parent = document["nodes"].as_array().unwrap().len();
        // 镜像与剪切不是摆放 TRS，但源场景本身仍然是合法的 GLB 层级。
        document["nodes"].as_array_mut().unwrap().push(json!({
            "name":"affine-parent", "children":[1],
            "matrix":[-1.0,0.0,0.0,0.0, 0.5,1.0,0.0,0.0, 0.0,0.0,1.0,0.0, 2.0,0.0,0.0,1.0]
        }));
        let roots = document["scenes"][0]["nodes"].as_array_mut().unwrap();
        *roots.iter_mut().find(|node| node.as_u64() == Some(1)).unwrap() = json!(parent);
        let mut external = document["meshes"][0].clone();
        let second = external["primitives"][0].clone();
        external["primitives"].as_array_mut().unwrap().push(second);
        let mesh = push(&mut document, "meshes", external).unwrap();
        let node = document["nodes"].as_array().unwrap().len();
        document["nodes"].as_array_mut().unwrap().push(json!({"name":"external", "mesh":mesh}));
        document["scenes"][0]["nodes"].as_array_mut().unwrap().push(json!(node));
        document["nodes"][0]["extras"][GEOMETRY_HASH] = json!(geometry_hash(&document, bin));
        let source = write_chunks(&document, bin).unwrap();
        assert!(read_scene_placements(&source, "scene.glb").is_err());
        let record = read_scene_author_mesh_node(&source, 1).unwrap().unwrap();
        assert_eq!(record.asset_target, before);
        let geometry = before.editable_geometry().unwrap();
        let vertices = geometry.vertices().iter().map(|point| [point[0] + 10, point[1], point[2]]).collect();
        let changed = before.with_editable_geometry(geometry.with_vertices(vertices).unwrap()).unwrap();
        let result = replace_scene_author_mesh(&source, 1, &record.id, &before, &changed).unwrap().unwrap();
        let (after, _) = read_chunks(&result).unwrap();
        assert_eq!(after["nodes"][parent], document["nodes"][parent]);
        assert_eq!(after["nodes"][node], document["nodes"][node]);
        assert_eq!(after["meshes"][mesh], document["meshes"][mesh]);
        assert_eq!(read_scene_author_mesh_node(&result, 1).unwrap().unwrap().asset_target, changed);
        assert_eq!(read_scene_author_mesh_node(&source, 2).unwrap(), read_scene_author_mesh_node(&result, 2).unwrap());
        verify_scene_author_geometry_preserved(&source, &result).unwrap_err(); // 作者几何必须走专用回执。
    }

    #[test]
    fn author_reader_rejects_duplicate_identity_even_when_geometry_hash_is_valid() {
        let bytes = fixture();
        let (mut document, bin) = read_chunks(&bytes).unwrap();
        document["nodes"][2]["extras"][PLACEMENT_ID] = document["nodes"][1]["extras"][PLACEMENT_ID].clone();
        assert!(read_scene_author_mesh_node(&write_chunks(&document, bin).unwrap(), 1).is_err());
    }
}
