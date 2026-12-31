//! 场景摆放 GLB 的读写。节点变换和真实网格是 Blender 与 Feathrise 共用的作者源。

mod author_patch; // 在完整版本校验后只追加作者网格，并保护动画保存时的配方身份。
mod builtin; // 标准图元与作者点面、PBR 离散值的双向核验。
mod names;
pub use names::{read_scene_glb_name, scene_glb_name, set_scene_glb_name, sync_scene_glb_names};
pub use author_patch::{rebind_scene_animation_geometry_hash, replace_scene_author_mesh,
    read_scene_author_mesh_node, rebind_scene_native_geometry_hash, replace_scene_author_placements, scene_node_has_valid_author_recipe,
    scene_has_verified_author_geometry, verify_scene_author_geometry_preserved};

use std::collections::{HashMap, HashSet};

use bevy::prelude::{Mat4, Quat, Vec3};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use feathrise_scene_data::{
    placement_node_id, SCENE_SCHEMA_VERSION, SceneId, SceneLocalLight, SceneLocalWindZone, ScenePlacementAssetTarget,
    ScenePlacementRecord, ScenePlacementsAsset,
};

const JSON_CHUNK: [u8; 4] = *b"JSON";
const BIN_CHUNK: [u8; 4] = *b"BIN\0";
const SCENE_ID: &str = "feathrise_scene_id";
const SCENE_VERSION: &str = "feathrise_scene_version";
const GEOMETRY_HASH: &str = "feathrise_geometry_hash";
const PLACEMENT_ID: &str = "feathrise_id";
const COLLISION: &str = "feathrise_collision";
const PLACEMENT_FIELDS: &str = "feathrise_placement";
// 兼容旧文件把 ID 写入空名称的约定。仅作者主动取名为 ID 时保存意图，不复制名称。
const EXPLICIT_ID_NAME: &str = "explicit_id_name";
const BUILTIN_RECIPE: &str = "feathrise_builtin";
const BUILTIN_MESH: &str = "feathrise_builtin_mesh";
const LIGHTS: &str = "KHR_lights_punctual";
const RECT_LIGHT: &str = "feathrise_rect_light";
const WIND_ZONE: &str = "feathrise_wind_zone";

/// 运行时、作者保存与打包检查共享同一读法，旧工程仍可读取原摆放文档。
pub fn read_scene_placements(bytes: &[u8], asset_path: &str) -> Result<ScenePlacementsAsset, String> {
    if !asset_path.ends_with(".glb") {
        return feathrise_scene_data::authoring_io::parse_json_bytes(bytes).map_err(|error| error.to_string());
    }
    let (document, bin) = read_chunks(bytes)?;
    let nodes = array(&document, "nodes")?;
    let scenes = array(&document, "scenes")?;
    let scene_index = document.get("scene").map(index).transpose()?.unwrap_or(0);
    let scene = scenes.get(scene_index).ok_or("场景 GLB 缺少默认场景")?;
    let roots = array(scene, "nodes")?;
    let marker = roots
        .iter()
        .map(index)
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .filter_map(|node| nodes.get(node)?.get("extras"))
        .filter(|extras| extras.get(SCENE_ID).is_some())
        .collect::<Vec<_>>();
    let [marker] = marker.as_slice() else {
        return Err("场景 GLB 必须有一个带场景 ID 的根空节点".into());
    };
    let scene_id = SceneId::parse(marker[SCENE_ID].as_str().ok_or("GLB 场景 ID 无效")?)?;
    if marker[SCENE_VERSION].as_u64() != Some(u64::from(SCENE_SCHEMA_VERSION)) {
        return Err(format!("场景 {scene_id} 的 GLB 格式版本无效"));
    }
    let mut recipes = builtin::Reader::new(&document, bin, marker);
    let mut ids = HashSet::new();
    let mut placements = Vec::new();
    visit_nodes(nodes, roots, |node, world| {
        if let Some(record) = read_node(&document, node, world, asset_path, &mut recipes)? {
            if !ids.insert(record.id.clone()) {
                return Err(format!("场景 {scene_id} 的摆放 ID {} 重复", record.id));
            }
            placements.push(record);
        }
        Ok(())
    })?;
    let result = ScenePlacementsAsset { schema_version: SCENE_SCHEMA_VERSION, scene_id, placements };
    result.validate_courtyards()?;
    Ok(result)
}

/// 主场景会把层级摊平，保留 Blender 灯光与读取作者摆放必须使用同一组世界矩阵。
fn visit_nodes<'a>(nodes: &'a [Value], roots: &[Value], mut visit: impl FnMut(&'a Value, Mat4) -> Result<(), String>) -> Result<(), String> {
    let mut stack = roots.iter().rev().map(|node| Ok((index(node)?, Mat4::IDENTITY))).collect::<Result<Vec<_>, String>>()?;
    let mut visited = HashSet::new();
    while let Some((i, parent)) = stack.pop() {
        if !visited.insert(i) { return Err("场景 GLB 的节点重复或形成环".into()); }
        let node = nodes.get(i).ok_or("场景 GLB 的节点索引越界")?;
        let world = parent * node_transform(node)?;
        if let Some(children) = node.get("children") {
            for child in children.as_array().ok_or("GLB 节点 children 无效")?.iter().rev() {
                stack.push((index(child)?, world));
            }
        }
        visit(node, world)?;
    }
    Ok(())
}

#[derive(Default)]
struct ExistingLights {
    attached: HashMap<String, Value>,
    standalone: Vec<(Value, Value)>,
    authored: HashMap<String, Value>,
}

impl ExistingLights {
    fn read(document: &Value, nodes: &[Value]) -> Result<Self, String> {
        let mut result = Self::default();
        let Some(definitions) = document["extensions"][LIGHTS]["lights"].as_array() else { return Ok(result); };
        let scene = document.get("scene").map(index).transpose()?.unwrap_or(0);
        let roots = array(document["scenes"].get(scene).ok_or("场景 GLB 缺少默认场景")?, "nodes")?;
        visit_nodes(nodes, roots, |node, world| {
            let Some(light) = node["extensions"][LIGHTS].get("light") else { return Ok(()); };
            let definition = definitions.get(index(light)?).ok_or("GLB 灯光索引越界")?.clone();
            let id = placement_node_id(node["extras"][PLACEMENT_ID].as_str(), node["name"].as_str(), true);
            if node.get("mesh").is_some() {
                if let Some(id) = id { result.attached.insert(id, definition); }
            } else if matches!(definition["type"].as_str(), Some("point" | "spot")) {
                if let Some(id) = id { result.authored.insert(id, definition); }
            } else {
                // 非作者灯光也要重新绑定到扩展表；保留名称和其他节点字段，移除已展开的层级和旧局部姿态。
                let mut passthrough = node.clone();
                let fields = passthrough.as_object_mut().ok_or("GLB 灯光节点无效")?;
                for key in ["children", "translation", "rotation", "scale"] { fields.remove(key); }
                passthrough["matrix"] = json!(world.to_cols_array());
                result.standalone.push((passthrough, definition));
            }
            Ok(())
        })?;
        Ok(result)
    }
}

/// 所有场景读取路径共享同一套摆放身份判定，几何配方读取不必解析无关网格。
fn placement_identity(node: &Value, mesh: bool, local_light: bool, wind: bool) -> Result<Option<String>, String> {
    let custom = node["extras"][PLACEMENT_ID].as_str();
    if !mesh && custom.is_none() && !local_light && !wind { return Ok(None); }
    let name = node["name"].as_str().filter(|name| !name.is_empty());
    placement_node_id(custom, name, mesh || local_light || wind)
        .map(Some).ok_or_else(|| "新增的 GLB 网格、灯光或风区节点需要名称".into())
}

fn collision(extras: &Value) -> bool {
    extras[COLLISION].as_bool()
        .or_else(|| extras[COLLISION].as_u64().map(|value| value != 0))
        .unwrap_or(false)
}

fn read_node<'a>(
    document: &'a Value,
    node: &'a Value,
    transform: Mat4,
    asset_path: &str,
    recipes: &mut builtin::Reader<'a>,
) -> Result<Option<ScenePlacementRecord>, String> {
    let extras = &node["extras"];
    let owned_mesh = node.get("mesh").map(index).transpose()?;
    let custom_id = extras[PLACEMENT_ID].as_str();
    let rect_light = extras.get(RECT_LIGHT);
    let wind_zone = extras.get(WIND_ZONE);
    let punctual_index = node["extensions"][LIGHTS].get("light");
    let light = punctual_index.map(index).transpose()?
        .map(|i| document["extensions"][LIGHTS]["lights"].get(i).ok_or("GLB 灯光索引越界")).transpose()?
        .filter(|light| matches!(light["type"].as_str(), Some("point" | "spot")));
    let local_light = rect_light.is_some() || light.is_some();
    let Some(id) = placement_identity(node, owned_mesh.is_some(), local_light, wind_zone.is_some())? else {
        return Ok(None); // 场景标识及 Blender 中的普通分组空节点没有摆放语义。
    };
    let name = node["name"].as_str().filter(|name| !name.is_empty());
    if rect_light.is_some() && (owned_mesh.is_some() || punctual_index.is_some()) {
        return Err(format!("节点 {id} 的矩形面光源须单独使用空节点"));
    }
    if wind_zone.is_some() && (owned_mesh.is_some() || rect_light.is_some() || punctual_index.is_some()) {
        return Err(format!("节点 {id} 的局部风区须单独使用空节点"));
    }
    let mut fields: Value = match extras[PLACEMENT_FIELDS].as_str() {
        Some(fields) => serde_json::from_str(fields).map_err(|error| format!("节点 {id} 的摆放属性无效：{error}"))?,
        None => json!({}),
    };
    if !fields.is_object() {
        return Err(format!("节点 {id} 的摆放属性必须为对象"));
    }
    let (translation, rotation, scale) = placement_transform(transform)
        .map_err(|error| format!("节点 {id}：{error}"))?;
    fields["id"] = json!(id);
    fields["translation"] = json!(translation);
    fields["yaw_degrees"] = json!(0.0);
    fields["scale"] = json!(scale);
    if let Some(name) = name.filter(|name| Some(*name) != custom_id || fields[EXPLICIT_ID_NAME] == true) {
        if fields["editor"].is_null() {
            fields["editor"] = json!({});
        }
        fields["editor"].as_object_mut().ok_or_else(|| format!("节点 {id} 的编辑属性无效"))?
            .insert("name".to_owned(), json!(name));
    }
    let target = if let Some(mesh) = owned_mesh {
        let collision = collision(extras);
        let materials = mesh_materials(document, mesh)?;
        let recipe = recipes.read(document, node, mesh).map_err(|error| format!("节点 {id}：{error}"))?;
        let target = if let Some(recipe) = recipe.filter(|target| builtin_material(target).2 == collision) {
            fields["asset_path"] = json!("");
            recipe
        } else {
            fields["asset_path"] = json!(asset_path);
            let mesh = u32::try_from(mesh).map_err(|_| "GLB 网格索引过大")?;
            if let [material] = materials.as_slice() {
                ScenePlacementAssetTarget::Primitive { mesh, primitive: 0, material: *material, collision }
            } else {
                // 多材质仍是同一个 glTF 节点；不得拆成多个独立摆放或只显示首个图元。
                ScenePlacementAssetTarget::Mesh { mesh, materials: materials.into(), collision }
            }
        };
        fields.as_object_mut().expect("已核对摆放字段对象").remove("asset_target");
        Some(target)
    } else if let Some(wind_zone) = wind_zone {
        let zone = serde_json::from_value::<SceneLocalWindZone>(wind_zone.clone())
            .map_err(|error| format!("节点 {id} 的局部风区无效：{error}"))?;
        fields["asset_path"] = json!("");
        Some(ScenePlacementAssetTarget::WindZone { zone })
    } else if let Some(light) = read_local_light(light, rect_light)
        .map_err(|error| format!("节点 {id} 的灯光无效：{error}"))? {
        fields["asset_path"] = json!("");
        Some(ScenePlacementAssetTarget::Light { light })
    } else {
        if fields["asset_path"].as_str().is_none_or(str::is_empty) {
            return Err(format!("节点 {id} 没有网格或共享资产引用"));
        }
        None
    };
    let mut record: ScenePlacementRecord = serde_json::from_value(fields)
        .map_err(|error| format!("节点 {id} 的摆放无效：{error}"))?;
    if let Some(target) = target {
        record.asset_target = target;
    }
    record.asset_target.validate()?;
    record.set_rotation(rotation).map_err(|error| format!("节点 {id}：{error}"))?;
    Ok(Some(record))
}

fn read_local_light(punctual: Option<&Value>, rect: Option<&Value>) -> Result<Option<SceneLocalLight>, String> {
    if let Some(rect) = rect {
        let definition = serde_json::from_value(rect.clone()).map_err(|error| error.to_string())?;
        return SceneLocalLight::from_rect_definition(definition).map(Some);
    }
    punctual.map(|value| serde_json::from_value(value.clone())).transpose().map_err(|error| error.to_string())
}

fn mesh_materials(document: &Value, mesh: usize) -> Result<Vec<Option<u32>>, String> {
    let mesh = array(document, "meshes")?.get(mesh).ok_or("GLB 网格索引越界")?;
    let primitives = array(mesh, "primitives")?;
    if primitives.is_empty() { return Err("场景 GLB 的摆放网格缺少图元".into()); }
    primitives.iter().map(|primitive| {
        if primitive["mode"].as_u64().unwrap_or(4) != 4 || primitive["attributes"].get("POSITION").is_none() {
            return Err("场景 GLB 的摆放网格必须是三角面".into());
        }
        primitive.get("material").map(|material| {
            let material = index(material)?;
            array(document, "materials")?.get(material).ok_or("GLB 材质索引越界")?;
            u32::try_from(material).map_err(|_| "GLB 材质索引过大".into())
        }).transpose()
    }).collect()
}

fn node_transform(node: &Value) -> Result<Mat4, String> {
    if let Some(matrix) = node.get("matrix") {
        let matrix = serde_json::from_value::<[f32; 16]>(matrix.clone())
            .map_err(|_| "GLB 节点矩阵无效")?;
        return Ok(Mat4::from_cols_array(&matrix));
    }
    let translation = vec_field(node, "translation", [0.0; 3])?;
    let scale = vec_field(node, "scale", [1.0; 3])?;
    let rotation = node.get("rotation").map(|value| serde_json::from_value::<[f32; 4]>(value.clone()))
        .transpose().map_err(|_| "GLB 节点旋转无效")?.unwrap_or([0.0, 0.0, 0.0, 1.0]);
    let rotation = Quat::from_array(rotation);
    if !rotation.is_finite() || (rotation.length_squared() - 1.0).abs() > 0.001 {
        return Err("GLB 节点旋转必须为单位四元数".into());
    }
    Ok(Mat4::from_scale_rotation_translation(scale, rotation.normalize(), translation))
}

fn vec_field(node: &Value, field: &str, default: [f32; 3]) -> Result<Vec3, String> {
    node.get(field).map(|value| serde_json::from_value::<[f32; 3]>(value.clone()))
        .transpose().map_err(|_| format!("GLB 节点 {field} 无效"))
        .map(|value| Vec3::from_array(value.unwrap_or(default)))
}

fn placement_transform(transform: Mat4) -> Result<([f32; 3], Quat, [f32; 3]), String> {
    if !transform.is_finite() || transform.determinant() <= 0.0 {
        return Err("摆放变换必须有限且为正缩放".into());
    }
    let (scale, rotation, translation) = transform.to_scale_rotation_translation();
    let reconstructed = Mat4::from_scale_rotation_translation(scale, rotation, translation);
    if !transform.abs_diff_eq(reconstructed, 0.0002 * scale.max_element().max(1.0)) {
        return Err("场景摆放不接受剪切，请先在 Blender 应用剪切变换再导出".into());
    }
    Ok((translation.to_array(), rotation, scale.to_array()))
}

/// 编辑器写入同一个 GLB。已有模型的缓冲和材质沿用原文件，变换修改只更新节点。
pub fn write_scene_placements_glb(
    placements: &ScenePlacementsAsset,
    asset_path: &str,
    previous: Option<&[u8]>,
) -> Result<Vec<u8>, String> {
    let (mut document, previous_bin) = if let Some(bytes) = previous {
        let (document, bin) = read_chunks(bytes)?;
        (document, bin)
    } else {
        (json!({"asset": {"version": "2.0", "generator": "Feathrise"}}), &[][..])
    };
    let mut bin = previous_bin.to_vec();
    let mut recipes = HashMap::new();
    let mut resources = BuiltinResources::default();
    let existing_nodes = document["nodes"].as_array().map(Vec::as_slice).unwrap_or_default();
    let mut existing_lights = ExistingLights::read(&document, existing_nodes)?;
    let previous_animation_targets = (!document["animations"].is_null()).then(|| {
        existing_nodes.iter().map(|node| placement_node_id(
            node["extras"][PLACEMENT_ID].as_str(), node["name"].as_str(),
            node.get("mesh").is_some() || node["extensions"][LIGHTS].get("light").is_some()
                || node["extras"].get(RECT_LIGHT).is_some() || node["extras"].get(WIND_ZONE).is_some(),
        )).collect::<Vec<_>>()
    });
    let authoritative_animation = existing_nodes.iter().any(|node| {
        node["extras"][SCENE_ID].as_str() == Some(placements.scene_id.as_str())
            && node["extras"]["feathrise_scene_animation"].as_bool() == Some(true)
    });
    let mut retained: HashMap<_, _> = existing_nodes.iter().filter_map(|node| {
        let extras = &node["extras"];
        let fields = ["feathrise_motion_collider", "feathrise_builtin_source"].into_iter()
            .filter_map(|key| extras.get(key).map(|value| (key.to_owned(), value.clone())))
            .collect::<serde_json::Map<_, _>>();
        if fields.is_empty() { return None; }
        Some((extras[PLACEMENT_ID].as_str()?.to_owned(), fields))
    }).collect();
    // 原网格按摆放身份复用，不能用相同几何配方把独立材质、纹理或扩展合并。
    let mut previous_meshes = HashMap::new();
    if let Some(marker) = existing_nodes.iter().map(|node| &node["extras"])
        .find(|extras| extras[SCENE_ID].as_str() == Some(placements.scene_id.as_str())) {
        let mut reader = builtin::Reader::new(&document, previous_bin, marker);
        for (node_index, node) in existing_nodes.iter().enumerate() {
            let extras = &node["extras"];
            if extras.get(BUILTIN_RECIPE).is_none() { continue; }
            let id = extras[PLACEMENT_ID].as_str().ok_or("旧内置配方缺少摆放身份，不能按名称猜测来源")?;
            let mesh = index(node.get("mesh").ok_or("旧内置配方缺少网格绑定")?)?;
            let target = reader.read(&document, node, mesh).map_err(|e| format!("节点 {id}：{e}"))?
                .filter(|target| builtin_material(target).2 == collision(extras));
            if previous_meshes.insert(id.to_owned(), (target, node_index)).is_some() {
                return Err(format!("旧内置网格的节点身份 {id} 重复"));
            }
        }
    }
    let mut nodes = vec![json!({"name": "Feathrise", "extras": {
        SCENE_ID: placements.scene_id, SCENE_VERSION: placements.schema_version
    }})];
    if authoritative_animation {
        nodes[0]["extras"]["feathrise_scene_animation"] = json!(true);
    }
    let mut lights = Vec::new();
    for record in &placements.placements {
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
                    node["extensions"][LIGHTS] = json!({ "light": lights.len() });
                    let mut definition = existing_lights.authored.remove(&record.id).unwrap_or_else(|| json!({}));
                    let fields = definition.as_object_mut().ok_or("GLB 灯光定义无效")?;
                    for key in ["range", "spot"] { fields.remove(key); }
                    fields.extend(json!(light).as_object().unwrap().clone());
                    lights.push(definition);
                }
                None
            }
            target if target.is_builtin_mesh() => {
                target.validate()?;
                let recipe = builtin::encode(target)?;
                let mesh = if let Some((Some(old), node_index)) = previous_mesh {
                    let mesh = index(&document["nodes"][node_index]["mesh"])?;
                    if &old != target || document["meshes"][mesh]["primitives"][0]["attributes"].get("TEXCOORD_0").is_none() {
                        author_patch::append_author_mesh(&mut document, &mut bin, node_index, &record.id, &old, target)?
                    } else { mesh }
                } else {
                    let key = (recipe.clone(), builtin_material(target));
                    match recipes.entry(key) {
                        std::collections::hash_map::Entry::Occupied(entry) => *entry.get(),
                        std::collections::hash_map::Entry::Vacant(entry) =>
                            *entry.insert(resources.append(&mut document, &mut bin, target)?),
                    }
                };
                builtin::bind(&mut extras, mesh, recipe, target);
                Some(mesh)
            }
            ScenePlacementAssetTarget::Primitive { mesh, primitive: 0, material, collision }
                if record.asset_path == asset_path => {
                if mesh_materials(&document, *mesh as usize)?.as_slice() != [*material] {
                    return Err(format!("场景 GLB 网格 {} 的材质已换代，请重新打开场景", record.id));
                }
                extras[COLLISION] = json!(collision);
                Some(*mesh as usize)
            }
            ScenePlacementAssetTarget::Mesh { mesh, materials, collision }
                if record.asset_path == asset_path => {
                if mesh_materials(&document, *mesh as usize)?.as_slice() != materials.as_slice() {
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
            if let Some(light) = existing_lights.attached.remove(&record.id) {
                node["extensions"][LIGHTS] = json!({"light":lights.len()});
                lights.push(light);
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
    for (mut node, light) in existing_lights.standalone {
        node["extensions"][LIGHTS] = json!({"light":lights.len()});
        lights.push(light);
        nodes.push(node);
    }
    // 点光与聚光的光学参数只写进标准扩展。主场景重新编排节点时，一并重建所有光源索引。
    if !lights.is_empty() {
        document["extensions"][LIGHTS]["lights"] = json!(lights);
        if document["extensionsUsed"].is_null() { document["extensionsUsed"] = json!([]); }
        let used = document["extensionsUsed"].as_array_mut().ok_or("GLB extensionsUsed 无效")?;
        if !used.iter().any(|extension| extension.as_str() == Some(LIGHTS)) { used.push(json!(LIGHTS)); }
    } else if document["extensions"].get(LIGHTS).is_some() {
        if let Some(extensions) = document["extensions"].as_object_mut() { extensions.remove(LIGHTS); }
        for key in ["extensionsUsed", "extensionsRequired"] {
            if let Some(used) = document[key].as_array_mut() {
                used.retain(|extension| extension.as_str() != Some(LIGHTS));
                if used.is_empty() { document.as_object_mut().unwrap().remove(key); }
            }
        }
    }
    if !bin.is_empty() {
        if document["buffers"].is_null() {
            document["buffers"] = json!([{"byteLength": bin.len()}]);
        } else if document["buffers"][0]["uri"].is_null() {
            document["buffers"][0]["byteLength"] = json!(bin.len());
        } else {
            return Err("场景 GLB 的第一个缓冲必须内嵌".into());
        }
    }
    nodes[0]["extras"][GEOMETRY_HASH] = json!(geometry_hash(&document, &bin));
    if let Some(targets) = previous_animation_targets {
        rebind_animation_nodes(&mut document, &targets, &nodes)?;
    }
    document["nodes"] = json!(nodes);
    let selected = document.get("scene").map(index).transpose()?.unwrap_or(0);
    let mut scene = document["scenes"].get(selected).cloned().unwrap_or_else(|| json!({}));
    scene.as_object_mut().ok_or("场景 GLB 的默认场景无效")?
        .insert("nodes".into(), json!((0..nodes.len()).collect::<Vec<_>>()));
    document["scenes"] = json!([scene]);
    document["scene"] = json!(0);
    match previous {
        Some(bytes) => write_chunks_preserving(&document, &bin, bytes),
        None => write_chunks(&document, &bin),
    }
}

/// 交换或删除场景对象时按稳定 ID 重绑标准动画通道，保留采样器、时间、片段属性和 BIN。
fn rebind_animation_nodes(
    document: &mut Value, old: &[Option<String>], nodes: &[Value],
) -> Result<(), String> {
    let new: HashMap<_, _> = nodes.iter().enumerate().filter_map(|(index, node)| {
        Some((node["extras"][PLACEMENT_ID].as_str()?, index))
    }).collect();
    let animations = document["animations"].as_array_mut().ok_or("场景 GLB 的动画列表无效")?;
    for animation in animations.iter_mut() {
        let channels = animation["channels"].as_array_mut().ok_or("场景 GLB 的动画通道无效")?;
        for channel in channels.iter_mut() {
            let Some(target) = channel["target"].get_mut("node") else { continue; };
            let id = old.get(index(target)?).ok_or("场景 GLB 动画节点超出范围")?.as_deref();
            *target = id.and_then(|id| new.get(id)).map_or(Value::Null, |index| json!(index));
        }
        channels.retain(|channel| channel["target"].get("node") != Some(&Value::Null));
    }
    animations.retain(|animation| animation["channels"].as_array().is_some_and(|channels| !channels.is_empty()));
    if animations.is_empty() {
        document.as_object_mut().expect("已读取的 GLB JSON 根是对象").remove("animations");
    }
    Ok(())
}

fn builtin_material(target: &ScenePlacementAssetTarget) -> ([u8; 3], u16, bool) {
    match *target {
        ScenePlacementAssetTarget::Cuboid { color_srgb, roughness_milli, collision, .. }
        | ScenePlacementAssetTarget::EditableCuboid { color_srgb, roughness_milli, collision, .. }
        | ScenePlacementAssetTarget::EditableMesh { color_srgb, roughness_milli, collision, .. } => {
            (color_srgb, roughness_milli, collision)
        }
        _ => unreachable!("只编码内置几何"),
    }
}

// 只复用本次由内置写入器创建的资源，不能按颜色合并外来材质或丢掉独立贴图和扩展。
#[derive(Default)]
struct BuiltinResources {
    geometry: HashMap<(feathrise_scene_data::EditableMeshGeometry, bool), [usize; 4]>,
    materials: HashMap<([u8; 3], u16, bool), usize>,
}

impl BuiltinResources {
    fn append(&mut self, document: &mut Value, bin: &mut Vec<u8>, target: &ScenePlacementAssetTarget) -> Result<usize, String> {
        use std::collections::hash_map::Entry;
        let geometry = target.editable_geometry().ok_or("内置几何无效")?;
        let (color, roughness, _) = builtin_material(target);
        let material = match self.materials.entry((color, roughness, geometry.is_open())) {
            Entry::Occupied(entry) => *entry.get(),
            Entry::Vacant(entry) => *entry.insert(append_builtin_material(document, target)?),
        };
        let [position, normal, indices, uv] = match self.geometry.entry((geometry, builtin::is_cuboid(target))) {
            Entry::Occupied(entry) => *entry.get(),
            Entry::Vacant(entry) => {
                let accessors = append_geometry(document, bin, &entry.key().0, entry.key().1)?;
                *entry.insert(accessors)
            }
        };
        push(document, "meshes", json!({"primitives": [{
            "attributes": {"POSITION": position, "NORMAL": normal, "TEXCOORD_0": uv}, "indices": indices,
            "material": material, "mode": 4
        }]}))
    }
}

fn append_geometry(document: &mut Value, bin: &mut Vec<u8>, geometry: &feathrise_scene_data::EditableMeshGeometry, cuboid: bool)
    -> Result<[usize; 4], String>
{
    // 与显示网格共用面角、法线和 UV0，线框 UV1 仍然只在构造 Bevy 网格时生成。
    let surface = feathrise_scene_data::mesh::expand_triangles(geometry);
    let count = surface.positions.len();
    let position = append_accessor(document, bin, count, "VEC3", 5126, 34962,
        surface.positions.iter().flatten().flat_map(|value| value.to_le_bytes()))?;
    document["accessors"][position]["min"] = json!(surface.min);
    document["accessors"][position]["max"] = json!(surface.max);
    let normal = append_accessor(document, bin, count, "VEC3", 5126, 34962,
        surface.normals.iter().flatten().flat_map(|value| value.to_le_bytes()))?;
    let indices = append_accessor(document, bin, count, "SCALAR", 5125, 34963,
        surface.indices().flat_map(u32::to_le_bytes))?;
    let uv = append_accessor(document, bin, count, "VEC2", 5126, 34962,
        feathrise_scene_data::mesh::builtin_uv0(geometry, cuboid).flatten().flat_map(f32::to_le_bytes))?;
    Ok([position, normal, indices, uv])
}

/// 原有写入器与局部事务共用同一作者材质编码；局部事务再合并原材质的其他字段。
fn append_builtin_material(document: &mut Value, target: &ScenePlacementAssetTarget) -> Result<usize, String> {
    let (color, roughness, _) = builtin_material(target);
    let [r, g, b] = color;
    let color = bevy::color::Color::srgb_u8(r, g, b).to_linear();
    push(document, "materials", json!({"doubleSided": builtin::open_surface(target), "pbrMetallicRoughness": {
        "baseColorFactor": [color.red, color.green, color.blue, color.alpha],
        "metallicFactor": 0.0, "roughnessFactor": f32::from(roughness) / 1000.0
    }}))
}

fn append_accessor(
    document: &mut Value,
    bin: &mut Vec<u8>,
    count: usize,
    shape: &str,
    component: u32,
    target: u32,
    bytes: impl Iterator<Item = u8>,
) -> Result<usize, String> {
    let offset = bin.len();
    bin.extend(bytes);
    let view = push(document, "bufferViews", json!({
        "buffer": 0, "byteOffset": offset, "byteLength": bin.len() - offset, "target": target
    }))?;
    push(document, "accessors", json!({"bufferView": view, "componentType": component, "count": count, "type": shape}))
}

fn push(document: &mut Value, key: &str, value: Value) -> Result<usize, String> {
    if document[key].is_null() {
        document[key] = json!([]);
    }
    let array = document[key].as_array_mut().ok_or_else(|| format!("GLB 的 {key} 必须是数组"))?;
    let index = array.len();
    array.push(value);
    Ok(index)
}

fn index(value: &Value) -> Result<usize, String> {
    value.as_u64().and_then(|value| usize::try_from(value).ok())
        .ok_or_else(|| "GLB 索引必须为非负整数".into())
}

fn array<'a>(value: &'a Value, key: &str) -> Result<&'a Vec<Value>, String> {
    value[key].as_array().ok_or_else(|| format!("GLB 缺少 {key} 数组"))
}

/// 作者工具按段提供待写的 BIN；仅在最后一段之后补齐到四字节，与落盘后完整读取的摘要一致。
/// 已有 GLB 必须先通过块长度与对齐校验，不能靠补零修复损坏的输入。
pub fn scene_geometry_hash<'a>(document: &Value, binary: impl IntoIterator<Item = &'a [u8]>) -> String {
    let mut hash = geometry_digest(document);
    let mut remainder = 0;
    for part in binary {
        hash.update(part);
        remainder = (remainder + part.len()) % 4;
    }
    hash.update(&[0u8; 3][..(4 - remainder) % 4]);
    digest_hex(hash)
}

fn digest_hex(hash: Sha256) -> String {
    hash.finalize().iter().map(|byte| format!("{byte:02x}")).collect()
}

// 文件操作只重定位外链。摘要字段和顺序与原生保存、打开时的配方校验完全一致。
fn geometry_digest(document: &Value) -> Sha256 {
    let mut hash = Sha256::new();
    for key in ["buffers", "bufferViews", "accessors", "meshes", "materials", "textures", "images"] {
        hash.update(document[key].to_string());
    }
    hash
}

fn uri_changes_only(before: &Value, after: &Value) -> bool {
    let (Some(a), Some(b)) = (before.as_array(), after.as_array()) else { return before == after; };
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| {
        if a == b { return true; }
        let (Some(a), Some(b)) = (a.as_object(), b.as_object()) else { return false; };
        let external = |v: Option<&Value>| v.and_then(Value::as_str).is_some_and(|s| !s.is_empty() && !s.starts_with("data:"));
        external(a.get("uri")) && external(b.get("uri")) && a.len() == b.len()
            && a.iter().all(|(key, value)| key == "uri" || b.get(key) == Some(value))
    })
}

/// 场景复制与文件搬移在完成 URI 替换后复核原几何摘要。输入从原 JSON 后开始，
/// 不复制 BIN，跳过未知块，并恢复读取位置以便调用方逐字节保留尾块。
pub fn rebind_scene_uri_geometry_hash(
    before: &Value, after: &Value, expected: &str, input: &mut (impl std::io::Read + std::io::Seek),
    mut tail: u64, mut check: impl FnMut() -> Result<(), String>,
) -> Result<Option<String>, String> {
    if ["bufferViews", "accessors", "meshes", "materials", "textures"].iter().any(|k| before[*k] != after[*k])
        || ["buffers", "images"].iter().any(|k| !uri_changes_only(&before[*k], &after[*k])) {
        return Err("外链重定位同时改变了场景几何或材质内容".into());
    }
    let mut old = geometry_digest(before);
    let mut next = geometry_digest(after);
    let start = input.stream_position().map_err(|e| e.to_string())?;
    let mut has_bin = false;
    while tail != 0 {
        check()?;
        let mut header = [0; 8];
        input.read_exact(&mut header).map_err(|e| e.to_string())?;
        let mut remaining = u64::from(u32::from_le_bytes(header[..4].try_into().unwrap()));
        tail = tail.checked_sub(8 + remaining).filter(|_| remaining % 4 == 0)
            .ok_or("场景 GLB 数据块长度无效")?;
        if header[4..] == JSON_CHUNK || (header[4..] == BIN_CHUNK && has_bin) {
            return Err("场景 GLB 包含重复的数据块".into());
        }
        if header[4..] != BIN_CHUNK {
            input.seek(std::io::SeekFrom::Current(remaining as i64)).map_err(|e| e.to_string())?;
            continue;
        }
        has_bin = true;
        let mut buffer = [0; 64 * 1024];
        while remaining != 0 {
            check()?;
            let size = remaining.min(buffer.len() as u64) as usize;
            input.read_exact(&mut buffer[..size]).map_err(|e| e.to_string())?;
            old.update(&buffer[..size]);
            next.update(&buffer[..size]);
            remaining -= size as u64;
        }
    }
    input.seek(std::io::SeekFrom::Start(start)).map_err(|e| e.to_string())?;
    // 摘要不匹配时保留失效状态，防止给此前已变形的几何重新授予参数化编辑能力。
    Ok((digest_hex(old) == expected).then(|| digest_hex(next)))
}

fn geometry_hash(document: &Value, bin: &[u8]) -> String {
    scene_geometry_hash(document, [bin])
}

fn read_chunks(bytes: &[u8]) -> Result<(Value, &[u8]), String> {
    fn word(bytes: &[u8], start: usize) -> Result<u32, String> {
        let word = bytes.get(start..start + 4).ok_or("场景 GLB 文件不完整")?;
        Ok(u32::from_le_bytes(word.try_into().expect("固定四字节")))
    }
    if !bytes.starts_with(b"glTF") || word(bytes, 4)? != 2 || word(bytes, 8)? as usize != bytes.len() {
        return Err("场景 GLB 文件头、版本或长度无效".into());
    }
    let mut offset = 12;
    let mut document = None;
    let mut bin = None;
    while offset < bytes.len() {
        let length = word(bytes, offset)? as usize;
        let kind = word(bytes, offset + 4)?.to_le_bytes();
        let start = offset + 8;
        let end = start.checked_add(length).ok_or("场景 GLB 数据块长度溢出")?;
        let chunk = bytes.get(start..end).ok_or("场景 GLB 数据块越界")?;
        if length % 4 != 0 {
            return Err("场景 GLB 数据块未四字节对齐".into());
        }
        match kind {
            JSON_CHUNK if offset == 12 => {
                document = Some(serde_json::from_slice(chunk).map_err(|error| error.to_string())?);
            }
            BIN_CHUNK if document.is_some() && bin.is_none() => bin = Some(chunk),
            JSON_CHUNK | BIN_CHUNK => return Err("场景 GLB 包含重复的数据块".into()),
            _ => {} // GLB 允许其他数据块；读取场景时忽略，但后续保存必须保留其原字节。
        }
        offset = end;
    }
    Ok((document.ok_or("场景 GLB 缺少结构数据块")?, bin.unwrap_or_default()))
}

fn write_chunks(document: &Value, bin: &[u8]) -> Result<Vec<u8>, String> {
    let mut json = serde_json::to_vec(document).map_err(|error| error.to_string())?;
    json.resize(json.len().next_multiple_of(4), b' ');
    let json_length = u32::try_from(json.len()).map_err(|_| "场景 GLB 结构超过格式容量")?;
    let bin_length = u32::try_from(bin.len()).map_err(|_| "场景 GLB 网格超过格式容量")?;
    let length = 20_u32.checked_add(json_length)
        .and_then(|length| if bin.is_empty() { Some(length) } else { length.checked_add(8)?.checked_add(bin_length) })
        .ok_or("场景 GLB 超过格式容量")?;
    let mut bytes = Vec::with_capacity(length as usize);
    bytes.extend_from_slice(b"glTF");
    bytes.extend_from_slice(&2_u32.to_le_bytes());
    bytes.extend_from_slice(&length.to_le_bytes());
    bytes.extend_from_slice(&json_length.to_le_bytes());
    bytes.extend_from_slice(&JSON_CHUNK);
    bytes.extend_from_slice(&json);
    if !bin.is_empty() {
        bytes.extend_from_slice(&bin_length.to_le_bytes());
        bytes.extend_from_slice(&BIN_CHUNK);
        bytes.extend_from_slice(bin);
    }
    Ok(bytes)
}

/// 非 JSON/BIN 数据块属于源文件，场景作者事务不能重建或丢弃它们。
fn unknown_chunks(bytes: &[u8]) -> Result<Vec<&[u8]>, String> {
    read_chunks(bytes)?; // 统一校验头、总长、块边界、四字节对齐和重复标准块。
    let mut result = Vec::new();
    let mut offset = 12;
    while offset < bytes.len() {
        let length = u32::from_le_bytes(bytes[offset..offset + 4].try_into().expect("已校验块头")) as usize;
        let end = offset + 8 + length;
        let kind = &bytes[offset + 4..offset + 8];
        if kind != JSON_CHUNK && kind != BIN_CHUNK { result.push(&bytes[offset..end]); }
        offset = end;
    }
    Ok(result)
}

fn write_chunks_preserving(document: &Value, bin: &[u8], original: &[u8]) -> Result<Vec<u8>, String> {
    let chunks = unknown_chunks(original)?;
    let mut bytes = write_chunks(document, bin)?;
    for chunk in chunks { bytes.extend_from_slice(chunk); }
    let length = u32::try_from(bytes.len()).map_err(|_| "场景 GLB 超过格式容量")?;
    bytes[8..12].copy_from_slice(&length.to_le_bytes());
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) const PATH: &str = "scenes/SCENE-glb/scene.glb";

    #[test]
    fn relocated_scene_uris_keep_only_previously_valid_author_geometry() {
        let old = json!({"images":[{"uri":"old/albedo.png","name":"albedo"}]});
        let mut new = old.clone();
        new["images"][0]["uri"] = json!("new/albedo.png");
        let bytes = b"\x04\0\0\0TESTmore\x04\0\0\0BIN\0mesh";
        let mut input = std::io::Cursor::new(bytes);
        let expected = geometry_hash(&old, b"mesh");
        let digest = rebind_scene_uri_geometry_hash(&old, &new, &expected, &mut input, bytes.len() as u64, || Ok(())).unwrap();
        assert_eq!(digest, Some(geometry_hash(&new, b"mesh")));
        assert_eq!(input.position(), 0);
        assert_eq!(rebind_scene_uri_geometry_hash(&old, &new, "stale", &mut input, bytes.len() as u64, || Ok(())).unwrap(), None);
        new["images"][0]["uri"] = json!("data:image/png;base64,Zm9v");
        assert!(rebind_scene_uri_geometry_hash(&old, &new, &expected, &mut input, bytes.len() as u64, || Ok(())).is_err());
    }

    #[test]
    fn segmented_scene_digest_pads_only_the_complete_bin() {
        // 固定向量锁定七个字段的顺序，节点变化与 BIN 切片位置不影响协议。
        let mut document = json!({
            "buffers":[1], "bufferViews":[2], "accessors":[3], "meshes":[4],
            "materials":[5], "textures":[6], "images":[7]
        });
        let bin = [1u8, 2, 3, 4, 5];
        let expected = "82327fd3c241dacb8c13d9a5175fd736023623b0d91804b839e3ebe343bc53b2";
        assert_eq!(geometry_hash(&document, &[1, 2, 3, 4, 5, 0, 0, 0]), expected);
        document["nodes"] = json!([{"name":"改名"}]);
        for split in 0..=bin.len() {
            let parts = [&bin[..split], &[], &bin[split..]];
            assert_eq!(scene_geometry_hash(&document, parts), expected);
        }
        document["images"] = json!([8]);
        assert_ne!(scene_geometry_hash(&document, bin.chunks(2)), expected);
    }

    #[test]
    fn segmented_digest_does_not_repair_unaligned_source_chunks() {
        let mut bytes = write_chunks(&json!({}), &[1, 0, 0, 0]).unwrap();
        let header = bytes.len() - 12;
        bytes[header..header + 4].copy_from_slice(&1u32.to_le_bytes());
        bytes.truncate(bytes.len() - 3);
        let total = bytes.len() as u32;
        bytes[8..12].copy_from_slice(&total.to_le_bytes());
        assert!(read_scene_placements(&bytes, PATH).is_err_and(|detail| detail.contains("未四字节对齐")));
    }

    pub(super) fn dock() -> ScenePlacementsAsset {
        serde_json::from_value(json!({
            "schema_version": SCENE_SCHEMA_VERSION, "scene_id": "SCENE-glb",
            "placements": [{
                "id": "bank-floor", "editor": {"name":"夯土河岸", "group":"河岸和栈道"},
                "asset_target": {"kind":"cuboid","size_mm":[26500,1200,46000],
                    "color_srgb":[164,132,88],"roughness_milli":850,"collision":true},
                "translation":[0.25,-0.6,-15], "yaw_degrees":0, "scale":[1,1,1]
            }]
        })).unwrap()
    }

    #[test]
    fn names_migrate_without_changing_identity_binary_or_unknown_fields() {
        let scene = dock();
        let bytes = write_scene_placements_glb(&scene, PATH, None).unwrap();
        let (mut raw, bin) = read_chunks(&bytes).unwrap();
        let fields = |v: &Value| serde_json::from_str::<Value>(v["nodes"][1]["extras"][PLACEMENT_FIELDS].as_str().unwrap()).unwrap();
        assert!(fields(&raw)["editor"].get("name").is_none());
        let mut edited = fields(&raw);
        edited["editor"]["name"] = json!("过期名称");
        edited["editor"]["vendor"] = json!(42);
        raw["nodes"][1]["extras"][PLACEMENT_FIELDS] = json!(edited.to_string());
        let old = write_chunks(&raw, bin).unwrap();
        assert!(sync_scene_glb_names(&old, "different", "码头").is_err());
        let next = sync_scene_glb_names(&old, "SCENE-glb", "码头").unwrap().unwrap();
        let (saved, tail) = read_chunks(&next).unwrap();
        assert_eq!(tail, bin);
        assert_eq!(saved["scenes"][0]["name"], "码头");
        assert_eq!(fields(&saved)["editor"], json!({"group":"河岸和栈道","vendor":42}));
        assert_eq!(read_scene_placements(&next, PATH).unwrap().placements, scene.placements);
        assert!(sync_scene_glb_names(&next, "SCENE-glb", "码头").unwrap().is_none());
        raw["nodes"][1]["name"] = json!("bank-floor");
        names::normalize_placement_names(&mut raw).unwrap();
        assert_eq!(raw["nodes"][1]["name"], "过期名称");
    }

    #[test]
    fn explicit_id_name_and_unnamed_placement_remain_distinct_on_repeated_saves() {
        let mut scene = dock();
        let id = scene.placements[0].id.clone();
        let mut bytes = write_scene_placements_glb(&scene, PATH, None).unwrap();
        for label in [&id[..], "", &id, "码头"] {
            std::sync::Arc::make_mut(&mut scene.placements[0].editor).name = label.to_owned();
            bytes = replace_scene_author_placements(&bytes, PATH, &scene).unwrap().unwrap();
            let (doc, _) = read_chunks(&bytes).unwrap();
            let fields: Value = serde_json::from_str(doc["nodes"][1]["extras"][PLACEMENT_FIELDS].as_str().unwrap()).unwrap();
            assert!(fields["editor"].get("name").is_none());
            assert_eq!(fields.get(EXPLICIT_ID_NAME).is_some(), label == id);
            assert_eq!(read_scene_placements(&bytes, PATH).unwrap().placements, scene.placements);
        }
    }

    #[test]
    fn archived_builtin_source_survives_full_write_and_placement_edits() {
        let mut scene = dock();
        let bytes = write_scene_placements_glb(&scene, PATH, None).unwrap();
        let (mut doc, bin) = read_chunks(&bytes).unwrap();
        let extras = doc["nodes"][1]["extras"].as_object_mut().unwrap();
        let source = extras.remove(BUILTIN_RECIPE).unwrap();
        extras.remove(BUILTIN_MESH);
        extras.insert("feathrise_builtin_source".into(), source.clone());
        let bytes = write_chunks(&doc, bin).unwrap();
        scene = read_scene_placements(&bytes, PATH).unwrap();
        let bytes = write_scene_placements_glb(&scene, PATH, Some(&bytes)).unwrap();
        scene.placements[0].translation[0] += 1.;
        let saved = replace_scene_author_placements(&bytes, PATH, &scene).unwrap().unwrap();
        let (doc, _) = read_chunks(&saved).unwrap();
        let extras = &doc["nodes"][1]["extras"];
        assert_eq!(extras["feathrise_builtin_source"], source);
        assert!(extras.get(BUILTIN_RECIPE).is_none());
    }

    #[test]
    fn builtin_draw_data_reuses_geometry_and_material_independently() {
        let mut scene = dock();
        for i in 1..=2 {
            let mut record = scene.placements[0].clone();
            record.id = format!("floor-{i}");
            if let ScenePlacementAssetTarget::Cuboid { color_srgb, size_mm, .. } = &mut record.asset_target {
                if i == 1 { *color_srgb = [1, 2, 3]; } else { size_mm[0] += 1; }
            }
            scene.placements.push(record);
        }
        let bytes = write_scene_placements_glb(&scene, PATH, None).unwrap();
        let (doc, _) = read_chunks(&bytes).unwrap();
        let primitive = |i: usize| &doc["meshes"][i]["primitives"][0];
        assert_eq!(primitive(0)["attributes"], primitive(1)["attributes"]);
        assert_eq!(primitive(0)["indices"], primitive(1)["indices"]);
        assert_ne!(primitive(0)["material"], primitive(1)["material"]);
        assert_ne!(primitive(0)["attributes"], primitive(2)["attributes"]);
        assert_eq!(primitive(0)["material"], primitive(2)["material"]);
        assert_eq!(array(&doc,"accessors").unwrap().len(), 8);
        assert_eq!(array(&doc,"materials").unwrap().len(), 2);
        assert_eq!(read_scene_placements(&bytes, PATH).unwrap().placements, scene.placements);
    }

    // 直接解码保存的 BIN，避免仅验证 extras 配方而漏掉实际可见网格的错误。
    fn assert_saved_mesh_matches_preview(bytes: &[u8], target: &ScenePlacementAssetTarget) {
        use bevy::{camera::primitives::{Aabb, MeshAabb}, gltf::gltf, mesh::{Indices, Mesh}};

        let preview = feathrise_mesh::editable_mesh_mesh(target.editable_geometry().unwrap());
        let file = gltf::Gltf::from_slice(bytes).unwrap();
        let mesh = file.nodes().find_map(|node| node.mesh()).unwrap();
        let primitive = mesh.primitives().next().unwrap();
        assert_eq!(primitive.mode(), gltf::mesh::Mode::Triangles);
        assert_eq!(primitive.attributes().count(), 3, "保存位置、法线和 UV0，排除预览线框");
        let reader = primitive.reader(|_| file.blob.as_deref());
        let geometry = target.editable_geometry().unwrap();
        assert!(reader.read_tex_coords(0).unwrap().into_f32()
            .eq(feathrise_scene_data::mesh::builtin_uv0(&geometry, builtin::is_cuboid(target))));
        let positions = preview.attribute(Mesh::ATTRIBUTE_POSITION).unwrap().as_float3().unwrap();
        let normals = preview.attribute(Mesh::ATTRIBUTE_NORMAL).unwrap().as_float3().unwrap();
        assert_eq!(reader.read_positions().unwrap().collect::<Vec<_>>(), positions);
        assert_eq!(reader.read_normals().unwrap().collect::<Vec<_>>(), normals);
        assert_eq!(primitive.indices().unwrap().data_type(), gltf::accessor::DataType::U32);
        let indices = reader.read_indices().unwrap().into_u32().collect();
        assert_eq!(preview.indices(), Some(&Indices::U32(indices)));
        let bounds = primitive.bounding_box();
        assert_eq!(preview.get_aabb(), Some(Aabb::from_min_max(bounds.min.into(), bounds.max.into())));
    }

    #[test]
    fn native_glb_bakes_mesh_and_restores_editable_cuboid_after_save() {
        let draft = dock();
        let bytes = write_scene_placements_glb(&draft, PATH, None).unwrap();
        assert_saved_mesh_matches_preview(&bytes, &draft.placements[0].asset_target);
        let (gltf, bin) = read_chunks(&bytes).unwrap();
        assert_eq!(gltf["nodes"][1]["extras"][PLACEMENT_ID], "bank-floor");
        assert_eq!(gltf["nodes"][1]["extras"][COLLISION], true);
        let positions = gltf["meshes"][0]["primitives"][0]["attributes"]["POSITION"].as_u64().unwrap() as usize;
        let max = gltf["accessors"][positions]["max"].as_array().unwrap();
        for (actual, expected) in max.iter().zip([13.25, 0.6, 23.0]) {
            assert!((actual.as_f64().unwrap() - expected).abs() < 0.000_01);
        }
        assert!(!bin.is_empty());
        assert_eq!(read_scene_placements(&bytes, PATH).unwrap().placements, draft.placements);
    }

    #[test]
    fn crossed_cube_keeps_its_corners_faces_and_recipe_after_glb_reload() {
        let mut draft = dock();
        let cube = ScenePlacementAssetTarget::DEFAULT_CUBOID;
        let source = cube.editable_geometry().unwrap();
        let mut vertices = source.vertices().to_vec();
        // 把右上角穿过对面内部，分别走固定八点和普通编辑网格的保存路径。
        vertices[7] = [-350, 400, -3400];
        let geometry = source.with_vertices(vertices).unwrap();
        for target in [
            cube.with_editable_geometry(geometry.clone()).unwrap(),
            ScenePlacementAssetTarget::EditableMesh {
                geometry: geometry.clone(), color_srgb: [1, 2, 3], roughness_milli: 450, collision: true,
            },
        ] {
            draft.placements[0].asset_target = target;
            let bytes = write_scene_placements_glb(&draft, PATH, None).unwrap();
            assert_saved_mesh_matches_preview(&bytes, &draft.placements[0].asset_target);
            let reopened = read_scene_placements(&bytes, PATH).unwrap();
            assert_eq!(reopened.placements, draft.placements);
            assert_eq!(reopened.placements[0].asset_target.editable_geometry().unwrap(), geometry);
            assert_eq!(geometry.triangles(), source.triangles());
        }
    }

    #[test]
    fn multi_primitive_node_preserves_materials_shared_mesh_and_round_trips() {
        let bytes = write_scene_placements_glb(&dock(), PATH, None).unwrap();
        let (mut document, bin) = read_chunks(&bytes).unwrap();
        let mut second = document["meshes"][0]["primitives"][0].clone();
        second.as_object_mut().unwrap().remove("material"); // 第二图元使用真实默认材质。
        document["meshes"][0]["primitives"].as_array_mut().unwrap().push(second);
        let mut shared = document["nodes"][1].clone();
        shared["name"] = json!("共享网格");
        shared["extras"][PLACEMENT_ID] = json!("shared-mesh");
        document["nodes"].as_array_mut().unwrap().push(shared);
        document["scenes"][0]["nodes"].as_array_mut().unwrap().push(json!(2));
        document["nodes"][1]["extras"]["vendor_field"] = json!({"keep": true});
        let bytes = write_chunks(&document, bin).unwrap();
        let mut placements = read_scene_placements(&bytes, PATH).unwrap();
        assert_eq!(placements.placements.len(), 2);
        assert!(matches!(&placements.placements[0].asset_target,
            ScenePlacementAssetTarget::Mesh { mesh: 0, materials, collision: true }
                if materials.as_slice() == [Some(0), None]));
        assert_eq!(placements.placements[0].asset_target, placements.placements[1].asset_target);

        placements.placements[0].translation[0] += 2.0;
        let saved = replace_scene_author_placements(&bytes, PATH, &placements).unwrap().unwrap();
        let (saved_document, saved_bin) = read_chunks(&saved).unwrap();
        assert_eq!(saved_bin, bin);
        assert_eq!(saved_document["nodes"][1]["extras"]["vendor_field"], json!({"keep": true}));
        assert_eq!(saved_document["nodes"][1]["mesh"], saved_document["nodes"][2]["mesh"]);
        assert_eq!(read_scene_placements(&saved, PATH).unwrap().placements, placements.placements);

        let ScenePlacementAssetTarget::Mesh { materials, .. } = &mut placements.placements[0].asset_target else { unreachable!() };
        *materials = vec![None, None].into();
        assert!(write_scene_placements_glb(&placements, PATH, Some(&saved)).unwrap_err().contains("材质已换代"));
    }

    #[test]
    fn local_lights_round_trip_standard_nodes_and_reindex_after_deletion() {
        let mut draft = dock();
        let mut point = draft.placements[0].clone();
        point.id = "courtyard-point".into();
        point.asset_target = ScenePlacementAssetTarget::from_local_light([1.0, 0.5, 0.25], 700.0, Some(9.0), None).unwrap();
        let mut spot = point.clone();
        spot.id = "door-spot".into();
        spot.asset_target = ScenePlacementAssetTarget::from_local_light([0.1, 0.5, 1.0], 450.0, None, Some([0.2, 0.7])).unwrap();
        spot.set_rotation(Quat::from_rotation_x(-0.75)).unwrap();
        let mut rect = point.clone();
        rect.id = "window-rect".into();
        rect.translation = [1.0, 4.0, 2.0];
        rect.set_rotation(Quat::from_rotation_x(-0.4)).unwrap();
        rect.asset_target = ScenePlacementAssetTarget::from_rect_light([0.75, 0.5, 1.0], 1_800.0, 12.0, 2.0, 1.5).unwrap();
        draft.placements.extend([point, spot, rect]);

        let mut bytes = write_scene_placements_glb(&draft, PATH, None).unwrap();
        for count in [2, 1, 0] {
            let (gltf, _) = read_chunks(&bytes).unwrap();
            let lights = &gltf["extensions"][LIGHTS]["lights"];
            assert_eq!(lights.as_array().map_or(0, Vec::len), count);
            assert_eq!(gltf["extensionsUsed"].as_array().is_some_and(|used| used.contains(&json!(LIGHTS))), count > 0);
            if count > 0 {
                assert_eq!(gltf["nodes"][2]["extensions"][LIGHTS]["light"], 0);
                assert_eq!(lights[count-1]["type"], "spot");
                assert_eq!(lights[count-1]["intensity"], 450.0);
                assert!(lights[count-1].get("range").is_none());
            }
            let rect = &gltf["nodes"][draft.placements.len()];
            assert!(rect.get("mesh").is_none() && rect.get("extensions").is_none());
            assert_eq!(rect["extras"][RECT_LIGHT], json!({
                "color":[0.75,0.5,1.0], "intensity":1_800.0, "range":12.0, "width":2.0, "height":1.5,
            }));
            let restored = read_scene_placements(&bytes, PATH).unwrap();
            assert_eq!(restored.placements.len(), draft.placements.len());
            for (record, expected) in restored.placements.iter().zip(&draft.placements) {
                assert_eq!(record.asset_target, expected.asset_target);
                assert_eq!(record.translation, expected.translation);
                assert!(record.rotation().dot(expected.rotation()).abs() > 0.999999);
            }
            if count > 0 {
                draft.placements.remove(1);
                bytes = write_scene_placements_glb(&draft, PATH, Some(&bytes)).unwrap();
            }
        }
        for cone in [[0.5, 0.5], [-0.1, 0.5], [0.0, 2.0]] {
            assert!(ScenePlacementAssetTarget::from_local_light([1.0; 3], 1.0, None, Some(cone)).is_err());
        }
        // 很小的正常尺寸有效，但无法用组件计算亮度的零面积、负值和舍入异常都要拒绝。
        for [width, height] in [[0.0, 1.0], [1.0, -1.0], [1e-30, 1e-30], [f32::MAX, 2.0]] {
            assert!(ScenePlacementAssetTarget::from_rect_light([1.0; 3], 1.0, 5.0, width, height).is_err());
        }
        let (mut gltf, bin) = read_chunks(&bytes).unwrap();
        gltf["nodes"][2]["extras"][RECT_LIGHT]["height"] = json!(-1.0);
        let invalid = write_chunks(&gltf, bin).unwrap();
        assert!(read_scene_placements(&invalid, PATH).unwrap_err().contains("window-rect"));

        draft.placements.pop();
        let deleted = write_scene_placements_glb(&draft, PATH, Some(&bytes)).unwrap();
        assert_eq!(read_scene_placements(&deleted, PATH).unwrap().placements, draft.placements);
    }

    #[test]
    fn wind_zone_round_trips_through_an_empty_node_with_standard_transform() {
        let mut draft = dock();
        let mut wind = draft.placements[0].clone();
        wind.id = "river-wind".into();
        wind.translation = [5.0, 1.0, -10.0];
        wind.scale = [12.0, 4.0, 6.0];
        wind.set_rotation(Quat::from_rotation_y(1.25)).unwrap();
        wind.asset_target = ScenePlacementAssetTarget::from_wind_zone(12.73, 1.5).unwrap();
        draft.placements.push(wind.clone());

        let bytes = write_scene_placements_glb(&draft, PATH, None).unwrap();
        let (mut document, bin) = read_chunks(&bytes).unwrap();
        let node = &document["nodes"][2];
        assert!(node.get("mesh").is_none() && node.get("extensions").is_none());
        assert_eq!(node["extras"][WIND_ZONE], json!({"wind_grade":12.73, "edge_fade":1.5}));
        assert_eq!(node["translation"], json!(wind.translation));
        assert_eq!(node["scale"], json!(wind.scale));

        let restored = &read_scene_placements(&bytes, PATH).unwrap().placements[1];
        assert_eq!(restored.id, wind.id);
        assert_eq!(restored.translation, wind.translation);
        // Blender 层级与标准 TRS 都经同一份世界矩阵分解，允许亚毫米的舍入。
        assert!(Vec3::from_array(restored.scale).abs_diff_eq(Vec3::from_array(wind.scale), 1e-5));
        assert!(restored.rotation().dot(wind.rotation()).abs() > 0.999999);
        assert_eq!(restored.asset_target.wind_zone_parameters(), Some((12.73, 1.5)));
        assert!(restored.asset_path.is_empty());

        // 由 Blender 或手工编辑引入的非法参数与混合节点都应拒收。
        document["nodes"][2]["extras"][WIND_ZONE]["wind_grade"] = json!(20.01);
        let invalid = write_chunks(&document, bin).unwrap();
        assert!(read_scene_placements(&invalid, PATH).unwrap_err().contains("river-wind"));
        document["nodes"][2]["extras"][WIND_ZONE]["wind_grade"] = json!(12.73);
        document["nodes"][2]["mesh"] = json!(0);
        let invalid = write_chunks(&document, bin).unwrap();
        assert!(read_scene_placements(&invalid, PATH).unwrap_err().contains("空节点"));
    }

    #[test]
    fn saving_local_lights_preserves_blender_light_metadata_and_unmanaged_sun_or_mesh_lights() {
        let mut draft = dock();
        let mut lamp = draft.placements[0].clone();
        lamp.id = "ceiling".into();
        lamp.asset_target = ScenePlacementAssetTarget::from_local_light([1.0;3], 500.0, Some(5.0), None).unwrap();
        draft.placements.push(lamp);
        let bytes = write_scene_placements_glb(&draft, PATH, None).unwrap();
        let (mut incoming, bin) = read_chunks(&bytes).unwrap();
        let lights = incoming["extensions"][LIGHTS]["lights"].as_array_mut().unwrap();
        lights[0]["extras"] = json!({"blender_link":"ceiling"});
        lights.push(json!({"type":"spot","extras":{"mesh_emitter":true}}));
        lights.push(json!({"type":"directional","name":"Sun"}));
        incoming["nodes"][1]["extensions"][LIGHTS] = json!({"light":1});
        incoming["nodes"][1]["children"] = json!([3]);
        incoming["nodes"].as_array_mut().unwrap().push(json!({"name":"Sun","translation":[0,2,0],"extensions":{LIGHTS:{"light":2}}}));
        let bytes = write_chunks(&incoming, bin).unwrap();
        let resaved = write_scene_placements_glb(&read_scene_placements(&bytes, PATH).unwrap(), PATH, Some(&bytes)).unwrap();
        let (document, _) = read_chunks(&resaved).unwrap();
        let definition = |node: &Value| &document["extensions"][LIGHTS]["lights"][node["extensions"][LIGHTS]["light"].as_u64().unwrap() as usize];
        assert_eq!(definition(&document["nodes"][1])["extras"]["mesh_emitter"], true);
        assert_eq!(definition(&document["nodes"][2])["extras"]["blender_link"], "ceiling");
        assert_eq!(definition(&document["nodes"][3])["type"], "directional");
        let sun = node_transform(&document["nodes"][3]).unwrap().transform_point3(Vec3::ZERO);
        assert!(sun.abs_diff_eq(Vec3::new(0.25,1.4,-15.0), 0.0001));
    }

    #[test]
    fn scene_placement_rotation_round_trips_standard_glb_and_legacy_json() {
        let mut draft = dock();
        let expected = Quat::from_rotation_x(0.6) * Quat::from_rotation_y(-0.7) * Quat::from_rotation_z(0.4);
        draft.placements[0].set_rotation(expected).unwrap();
        draft.placements[0].scale = [1.5, 0.75, 2.0];
        let legacy = serde_json::to_vec(&draft.placements[0]).unwrap();
        let reread: ScenePlacementRecord = serde_json::from_slice(&legacy).unwrap();
        assert_eq!(reread, draft.placements[0]);
        assert!(reread.rotation().dot(expected).abs() > 0.999999);

        let bytes = write_scene_placements_glb(&draft, PATH, None).unwrap();
        let (document, _) = read_chunks(&bytes).unwrap();
        let node = &document["nodes"][1];
        let rotation: [f32; 4] = serde_json::from_value(node["rotation"].clone()).unwrap();
        assert!(Quat::from_array(rotation).dot(expected).abs() > 0.999999);
        let extras: Value = serde_json::from_str(node["extras"][PLACEMENT_FIELDS].as_str().unwrap()).unwrap();
        assert!(extras["editor"].get("rotation_offset").is_none(), "GLB 只用标准节点四元数");
        let loaded = read_scene_placements(&bytes, PATH).unwrap().placements.remove(0);
        assert!(loaded.rotation().dot(expected).abs() > 0.999999);
        assert!(Vec3::from_array(loaded.scale).abs_diff_eq(Vec3::new(1.5, 0.75, 2.0), 0.00001));

        let mut old = dock().placements.remove(0);
        old.yaw_degrees = 60.0;
        assert_eq!(old.rotation(), Quat::from_rotation_y(60_f32.to_radians()));
        assert!(serde_json::to_value(&old).unwrap()["editor"].get("rotation_offset").is_none());
    }

    #[test]
    fn editor_components_round_trip_independent_references_and_unknown_fields() {
        let mut draft = dock();
        let first = &mut draft.placements[0];
        first.asset_path = "scenes/SCENE-glb/models/chest.glb".into();
        first.asset_target = ScenePlacementAssetTarget::Scene0;
        let mut second = first.clone();
        second.id = "second-chest".into();
        for (record, coins) in [(first, 7), (&mut second, 12)] {
            let fields = &mut std::sync::Arc::make_mut(&mut record.editor).components;
            fields.insert("example.chest".into(), json!({"coins": coins, "future": ["keep"]}));
            fields.insert("unregistered".into(), json!({"data":true}));
        }
        draft.placements.push(second);
        let mut expected = draft.clone();
        for _ in 0..2 {
            let bytes = write_scene_placements_glb(&expected, PATH, None).unwrap();
            expected = read_scene_placements(&bytes, PATH).unwrap();
            assert_eq!(expected.placements, draft.placements);
        }
    }

    #[test]
    fn referenced_scene0_saves_collision_and_animation_per_instance() {
        let mut draft = dock();
        draft.placements[0].asset_path = "scenes/SCENE-glb/models/floor.glb".to_owned();
        let controller = "characters/hero.animation_controller.json";
        draft.placements[0].asset_target = ScenePlacementAssetTarget::Scene {
            collision: true, animation_controller: Some(controller.into()),
        };
        let mut old = draft.placements[0].clone();
        old.id = "other-floor".to_owned();
        old.asset_target = serde_json::from_value(json!({"kind": "scene0"})).unwrap();
        assert_eq!(old.asset_target, ScenePlacementAssetTarget::Scene0);
        draft.placements.push(old);

        let bytes = write_scene_placements_glb(&draft, PATH, None).unwrap();
        let (document, bin) = read_chunks(&bytes).unwrap();
        assert!(bin.is_empty()); // 两项只保存各自的模型引用和实例属性。
        let fields = |index: usize| -> Value {
            serde_json::from_str(document["nodes"][index]["extras"][PLACEMENT_FIELDS].as_str().unwrap()).unwrap()
        };
        assert_eq!(fields(1)["asset_target"], json!({
            "kind": "scene0", "collision": true, "animation_controller": controller,
        }));
        assert!(fields(2).get("asset_target").is_none());
        assert_eq!(read_scene_placements(&bytes, PATH).unwrap().placements, draft.placements);
    }

    #[test]
    fn plane_glb_keeps_open_author_geometry_double_sided_material_and_collision() {
        let mut draft = dock();
        draft.placements[0].asset_target = ScenePlacementAssetTarget::EditableMesh {
            geometry: feathrise_scene_data::EditableMeshGeometry::from_plane_size_mm([3000, 5000]).unwrap(),
            color_srgb: [100, 150, 200], roughness_milli: 250, collision: true,
        };
        let bytes = write_scene_placements_glb(&draft, PATH, None).unwrap();
        assert_saved_mesh_matches_preview(&bytes, &draft.placements[0].asset_target);
        let (document, _) = read_chunks(&bytes).unwrap();
        assert_eq!(document["materials"][0]["doubleSided"], true);
        assert_eq!(document["nodes"][1]["extras"][COLLISION], true);
        let reopened = read_scene_placements(&bytes, PATH).unwrap();
        assert_eq!(reopened.placements, draft.placements);
        assert!(reopened.placements[0].asset_target.editable_geometry().unwrap().is_open());
    }

    #[test]
    fn changed_glb_geometry_supersedes_recipe_and_resaving_preserves_buffers() {
        let bytes = write_scene_placements_glb(&dock(), PATH, None).unwrap();
        let (gltf, bin) = read_chunks(&bytes).unwrap();
        // 模拟建模软件直接修改顶点；旧的可参数化配方不得覆盖新数据。
        let mut edited = bin.to_vec();
        edited[4..8].copy_from_slice(&1.25_f32.to_le_bytes());
        let exported = write_chunks(&gltf, &edited).unwrap();
        let mut draft = read_scene_placements(&exported, PATH).unwrap();
        assert_eq!(draft.placements[0].asset_path, PATH);
        assert!(draft.placements[0].asset_target.has_primitive_collision());
        draft.placements[0].translation[0] = 2.0;
        let saved = write_scene_placements_glb(&draft, PATH, Some(&exported)).unwrap();
        assert_eq!(read_chunks(&saved).unwrap().1, edited);
        assert_eq!(read_scene_placements(&saved, PATH).unwrap().placements, draft.placements);
    }

    #[test]
    fn glb_persisted_dense_builtin_copies_reuse_the_validated_recipe() {
        let mut draft = dock();
        let mut record = draft.placements[0].clone();
        for _ in 0..15 {
            record = feathrise_scene_data::extruded_placement_record(&record, 3, 0.1).unwrap();
        }
        let original = record.asset_target.editable_geometry().unwrap();
        assert_eq!(original.vertex_count(), 68);
        draft.placements[0] = record.clone();
        record.id = "bank-copy".into();
        record.translation[0] += 30.0;
        draft.placements.push(record);
        let saved = write_scene_placements_glb(&draft, PATH, None).unwrap();
        let loaded = read_scene_placements(&saved, PATH).unwrap();
        assert_eq!(loaded.placements, draft.placements);
        let restored = loaded.placements[0].asset_target.editable_geometry().unwrap();
        let copied = loaded.placements[1].asset_target.editable_geometry().unwrap();
        assert_eq!(restored, original);
        assert!(restored.same_storage(&copied));
    }
}
