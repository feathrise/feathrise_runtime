//! 新建场景与修改已有节点共用一个编码器，图中的关联只由摆放事务合并。

use super::*;

/// 新文件与草稿合并都只生成所需节点。已有资源保留索引，新增资源追加到原表末尾。
pub(in crate::placement_glb) fn encode_nodes(
    document: &mut Value, bin: &mut Vec<u8>, asset_path: &str, records: &[ScenePlacementRecord],
    sources: &HashMap<String, usize>, marker: usize,
) -> Result<(Vec<Value>, HashMap<usize, usize>), String> {
    if records.is_empty() { return Ok(Default::default()); }
    let mut light_sources = HashMap::new();
    let mut recipes = HashMap::new();
    let mut resources = BuiltinResources::default();
    let mut retained = HashMap::<String, serde_json::Map<String, Value>>::new();
    let mut previous_meshes = HashMap::new();
    let mut reader = builtin::Reader::new(document, bin, &document["nodes"][marker]["extras"]);
    for record in records {
        let Some(&node_index) = sources.get(&record.id) else { continue; };
        let node = &document["nodes"][node_index];
        let extras = &node["extras"];
        if let Some(source) = extras.get("feathrise_builtin_source") {
            retained.entry(record.id.clone()).or_default().insert("feathrise_builtin_source".into(), source.clone());
        }
        if extras.get(BUILTIN_RECIPE).is_none() { continue; }
        let id = extras[PLACEMENT_ID].as_str().ok_or("旧内置配方缺少摆放身份，不能按名称猜测来源")?;
        let mesh = index(node.get("mesh").ok_or("旧内置配方缺少网格绑定")?)?;
        let target = reader.read(document, node, mesh).map_err(|e| format!("节点 {id}：{e}"))?
            .filter(|target| builtin_material(target).2 == collision(extras));
        previous_meshes.insert(id.to_owned(), (target, node_index));
    }
    let mut nodes = Vec::with_capacity(records.len());
    let mut ids = HashSet::new();
    let old_size = bin.len();
    for record in records {
        if !ids.insert(&record.id) { return Err(format!("场景对象身份 {} 重复", record.id)); }
        let name = if record.editor.name.is_empty() { &record.id } else { &record.editor.name };
        let rotation = record.rotation().to_array();
        let mut node = json!({"name": name, "translation": record.translation, "scale": record.scale, "rotation": rotation});
        // 内置编辑源可能有数十万面。几何配方在BUILTIN_RECIPE只序列化一次，节点字段不再复制同一整片数据。
        let builtin_fields;
        let fields_source = if record.asset_target.is_builtin() {
            builtin_fields = ScenePlacementRecord {
                asset_target: ScenePlacementAssetTarget::Scene0,
                ..record.clone()
            };
            &builtin_fields
        } else {
            record
        };
        let mut fields = serde_json::to_value(fields_source).map_err(|error| error.to_string())?;
        let field_map = fields.as_object_mut().expect("摆放记录总是对象");
        for key in ["id", "translation", "yaw_degrees", "scale"] {
            field_map.remove(key);
        }
        // GLB 的名称和旋转只由标准节点持有。旧 JSON 摆放仍保留完整 editor 记录。
        if let Some(editor) = field_map.get_mut("editor").and_then(Value::as_object_mut) {
            editor.remove("rotation_offset");
            editor.remove("name");
            if editor.is_empty() {
                field_map.remove("editor");
            }
        }
        if record.editor.name == record.id {
            field_map.insert(EXPLICIT_ID_NAME.into(), json!(true));
        }
        let mut extras = json!({PLACEMENT_ID: record.id});
        let previous_mesh = previous_meshes.remove(&record.id);
        if let Some((None, node_index)) = &previous_mesh {
            if record.asset_target.is_builtin_mesh() {
                return Err(format!("节点 {} 的旧配方无法核验，不能覆盖标准网格", record.id));
            }
            let source = &document["nodes"][*node_index]["extras"][BUILTIN_RECIPE];
            let fields = retained.entry(record.id.clone()).or_default();
            if fields.insert("feathrise_builtin_source".into(), source.clone()).is_some() {
                return Err(format!("节点 {} 已有历史网格来源，不能覆盖", record.id));
            }
        }
        let mesh = match &record.asset_target {
            ScenePlacementAssetTarget::WindZone { zone } => {
                // 位置、朝向和全边长由标准 TRS 持有。空节点 extras 保存风级和过渡距离。
                let zone = feathrise_scene_data::LocalWindZone::from(*zone);
                // GLB 的 JSON 数字使用 f64，保存作者分位值以免展开 f32 的舍入误差。
                let wind_grade = (f64::from(zone.wind_grade) * 100.0).round() / 100.0;
                extras[WIND_ZONE] = json!({"wind_grade": wind_grade, "edge_fade": zone.edge_fade});
                None
            }
            ScenePlacementAssetTarget::Light { light } => {
                if let Some(rect) = light.rect_definition() {
                    // glTF 的 KHR 扩展只承载点、聚光和方向光。矩形面光只用当前节点 extras 保存。
                    extras[RECT_LIGHT] = json!(rect);
                } else {
                    let old = sources.get(&record.id).and_then(|&i| document["nodes"][i]["extensions"][LIGHTS].get("light"))
                        .map(index).transpose()?;
                    // 仅改组名不生成新灯。改参数时保留原定义及 spot 内的扩展，追加新定义以免影响共享灯。
                    let light = if let Some(i) = old {
                        let source = &document["extensions"][LIGHTS]["lights"][i];
                        let before = read_local_light(Some(source), None)?.ok_or("GLB 灯光定义无效")?;
                        if before == *light { i } else {
                            let mut definition = source.clone();
                            let fields = definition.as_object_mut().ok_or("GLB 灯光定义无效")?;
                            let next = json!(light);
                            node_update::merge_known(fields, json!(before).as_object().unwrap(), next.as_object().unwrap())?;
                            if next.get("spot").is_none() && fields.get("spot").is_some_and(|v| !v.is_null()) {
                                return Err(format!("对象 {} 的 spot 扩展不能随灯光类型自动重绑", record.id));
                            }
                            let added = append_light(document, definition)?;
                            light_sources.insert(added, i); // 只认当前节点的真实来源，不能凭相似属性推断。
                            added
                        }
                    } else {
                        append_light(document, json!(light))?
                    };
                    node["extensions"][LIGHTS] = json!({ "light": light });
                }
                None
            }
            target if target.is_builtin_mesh() => {
                target.validate()?;
                let recipe = builtin::encode(target)?;
                let mesh = if let Some((Some(old), node_index)) = previous_mesh {
                    let mesh = index(&document["nodes"][node_index]["mesh"])?;
                    if &old != target || document["meshes"][mesh]["primitives"][0]["attributes"].get("TEXCOORD_0").is_none() {
                        author_patch::append_author_mesh(document, bin, node_index, &record.id, &old, target)?
                    } else { mesh }
                } else {
                    let key = (recipe.clone(), builtin_material(target));
                    match recipes.entry(key) {
                        std::collections::hash_map::Entry::Occupied(entry) => *entry.get(),
                        std::collections::hash_map::Entry::Vacant(entry) =>
                            *entry.insert(resources.append(document, bin, target)?),
                    }
                };
                builtin::bind(&mut extras, mesh, recipe, target);
                Some(mesh)
            }
            ScenePlacementAssetTarget::Primitive { mesh, primitive: 0, material, collision }
                if record.asset_path == asset_path => {
                if mesh_materials(document, *mesh as usize)?.as_slice() != [*material] {
                    return Err(format!("场景 GLB 网格 {} 的材质已换代，请重新打开场景", record.id));
                }
                extras[COLLISION] = json!(collision);
                Some(*mesh as usize)
            }
            ScenePlacementAssetTarget::Mesh { mesh, materials, collision }
                if record.asset_path == asset_path => {
                if mesh_materials(document, *mesh as usize)?.as_slice() != materials.as_slice() {
                    return Err(format!("场景 GLB 网格 {} 的图元或材质已换代，请重新打开场景", record.id));
                }
                extras[COLLISION] = json!(collision);
                Some(*mesh as usize)
            }
            _ if record.asset_path == asset_path => return Err(format!("场景 GLB 内部引用 {} 无效", record.id)),
            _ => None, // 共享资产在 GLB 内保存为带引用的空节点，由原摆放加载器实例化。
        };
        if let Some(mesh) = mesh {
            node["mesh"] = json!(mesh);
            if let Some(&i) = sources.get(&record.id)
                && document["nodes"][i].get("mesh").is_some()
                && let Some(light) = document["nodes"][i]["extensions"].get(LIGHTS)
            {
                node["extensions"][LIGHTS] = light.clone();
            }
            let field_map = fields.as_object_mut().expect("摆放记录总是对象");
            field_map.remove("asset_path");
            field_map.remove("asset_target");
        }
        extras[PLACEMENT_FIELDS] = json!(serde_json::to_string(&fields).map_err(|error| error.to_string())?);
        if let Some(fields) = retained.remove(record.id.as_str()) {
            extras.as_object_mut().unwrap().extend(fields);
        }
        node["extras"] = extras;
        nodes.push(node);
    }
    if bin.len() != old_size {
        if document["buffers"].is_null() {
            document["buffers"] = json!([{"byteLength": bin.len()}]);
        } else if document["buffers"][0]["uri"].is_null() {
            document["buffers"][0]["byteLength"] = json!(bin.len());
        } else {
            return Err("场景 GLB 的第一个缓冲必须内嵌".into());
        }
    }
    Ok((nodes, light_sources))
}

fn append_light(document: &mut Value, definition: Value) -> Result<usize, String> {
    if document["extensionsUsed"].is_null() { document["extensionsUsed"] = json!([]); }
    let used = document["extensionsUsed"].as_array_mut().ok_or("GLB extensionsUsed 无效")?;
    if !used.iter().any(|entry| entry.as_str() == Some(LIGHTS)) { used.push(json!(LIGHTS)); }
    if document["extensions"].is_null() { document["extensions"] = json!({}); }
    if document["extensions"][LIGHTS].is_null() { document["extensions"][LIGHTS] = json!({}); }
    push(&mut document["extensions"][LIGHTS], "lights", definition)
}
