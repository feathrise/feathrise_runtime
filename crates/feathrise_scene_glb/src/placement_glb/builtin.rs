//! 内置网格的 extras 只记录标准图元无法还原的作者点、面和生成参数。
use super::*;
use std::sync::LazyLock;

mod standard_mesh;
#[cfg(test)]
mod tests;

/// 原有摆放记录仍有完整材质，只有 GLB 中的活动配方由标准 PBR 提供这两个值。
pub(super) fn encode(target: &ScenePlacementAssetTarget) -> Result<String, String> {
    let mut value = serde_json::to_value(target).map_err(|error| error.to_string())?;
    let fields = value.as_object_mut().ok_or("内置网格配方格式无效")?;
    fields.remove("color_srgb");
    fields.remove("roughness_milli");
    Ok(value.to_string())
}

pub(super) fn is_cuboid(target: &ScenePlacementAssetTarget) -> bool {
    matches!(target, ScenePlacementAssetTarget::Cuboid { .. })
}

pub(super) fn open_surface(target: &ScenePlacementAssetTarget) -> bool {
    matches!(target, ScenePlacementAssetTarget::EditableMesh { geometry, .. } if geometry.is_open())
}

pub(super) fn bind(extras: &mut Value, mesh: usize, recipe: String, target: &ScenePlacementAssetTarget) {
    extras[BUILTIN_RECIPE] = Value::String(recipe);
    extras[BUILTIN_MESH] = json!(mesh);
    extras[COLLISION] = json!(builtin_material(target).2);
}

// 直接查正向变换的精确 f32 值，不靠容差把外部颜色或粗糙度四舍五入成作者数据。
static CHANNELS: LazyLock<[f32; 256]> = LazyLock::new(|| std::array::from_fn(|value|
    bevy::color::Color::srgb_u8(value as u8, 0, 0).to_linear().red));

fn factor(value: &Value) -> Result<f32, String> {
    value.as_f64().filter(|v| (0.0..=1.0).contains(v)).map(|v| v as f32)
        .ok_or_else(|| "标准 PBR 分量必须为 0～1 的数值".into())
}

fn material(material: &Value) -> Result<([u8; 3], u16), String> {
    let mut color = [255; 3];
    let mut roughness = 1000;
    let Some(pbr) = material.get("pbrMetallicRoughness") else { return Ok((color, roughness)); };
    let pbr = pbr.as_object().ok_or("标准 PBR 格式无效")?;
    if let Some(values) = pbr.get("baseColorFactor") {
        let values = values.as_array().filter(|v| v.len() == 4).ok_or("标准基础颜色需要 RGBA 四个分量")?;
        factor(&values[3])?; // 透明度保留在原标准材质中。
        for (component, value) in color.iter_mut().zip(values) {
            let linear = factor(value)?;
            *component = CHANNELS.binary_search_by(|v| v.total_cmp(&linear))
                .map_err(|_| "标准基础颜色无法无损还原为 sRGB 字节")? as u8;
        }
    }
    if let Some(value) = pbr.get("roughnessFactor") {
        let linear = factor(value)?;
        roughness = (linear * 1000.0).round() as u16;
        if f32::from(roughness) / 1000.0 != linear {
            return Err("标准粗糙度无法无损还原为千分值".into());
        }
    }
    Ok((color, roughness))
}

fn decode(document: &Value, mesh: usize, bin: &[u8], encoded: &str) -> Result<ScenePlacementAssetTarget, String> {
    let [primitive] = array(&document["meshes"][mesh], "primitives")?.as_slice() else {
        return Err("内置网格应仅有一个标准图元".into());
    };
    let source = array(document, "materials")?.get(index(&primitive["material"])?)
        .filter(|m| m.is_object()).ok_or("内置网格缺少标准材质")?;
    let (color, roughness) = material(source)?;
    let mut value: Value = serde_json::from_str(encoded).map_err(|error| format!("内置配方无法解析：{error}"))?;
    let legacy = match (value.get("color_srgb"), value.get("roughness_milli")) {
        (None, None) => false,
        (Some(rgb), Some(milli)) if *rgb == json!(color) && *milli == json!(roughness) => true,
        _ => return Err("旧内置配方材质不完整或与标准 PBR 冲突".into()),
    };
    // serde 默认忽略未知字段；在授权编辑前明确排除新版本的内容，避免保存时被吞掉。
    let field = match value["kind"].as_str() {
        Some("cuboid") => "size_mm",
        Some("editable_cuboid") => "vertices_half_mm",
        Some("editable_mesh") => "geometry",
        _ => return Err("未知的内置网格类型".into()),
    };
    let geometry = &value["geometry"];
    let unknown = |v: &Value, known: &[&str]| v.as_object().is_some_and(|o|
        o.keys().any(|key| !known.contains(&key.as_str())));
    if unknown(&value, &["kind", field, "collision", "color_srgb", "roughness_milli"])
        || unknown(geometry, &["vertices_half_mm", "faces", "vertex_count", "face_count", "open_surface"])
        || geometry["faces"].as_array().is_some_and(|faces| faces.iter().any(|f| unknown(f, &["vertex_count", "vertices"])))
    { return Err("内置网格配方包含未知字段，不能覆盖".into()); }
    value["color_srgb"] = json!(color);
    value["roughness_milli"] = json!(roughness);
    let target: ScenePlacementAssetTarget = serde_json::from_value(value).map_err(|e| format!("内置网格配方无效：{e}"))?;
    target.validate()?;
    standard_mesh::verify(document, bin, primitive, &target, legacy)?;
    Ok(target)
}

/// 摘要覆盖了所有材质，标准材质单独换代时允许用真实面角和精确 PBR 重新校验。
/// 相同配方的不同网格可能绑定不同材质，不能只按配方字符串复用解析结果。
pub(super) struct Reader<'a> {
    bin: &'a [u8],
    pub verified: bool,
    pub enabled: bool,
    cache: HashMap<(&'a str, usize), Option<ScenePlacementAssetTarget>>,
}

impl<'a> Reader<'a> {
    pub fn new(document: &Value, bin: &'a [u8], marker: &Value) -> Self {
        let hash = marker[GEOMETRY_HASH].as_str().unwrap_or_default();
        let enabled = hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit());
        Self { bin, verified: enabled && hash == geometry_hash(document, bin), enabled, cache: HashMap::new() }
    }

    pub fn read(&mut self, document: &Value, node: &'a Value, mesh: usize) -> Result<Option<ScenePlacementAssetTarget>, String> {
        let extras = &node["extras"];
        if !self.enabled || extras[BUILTIN_MESH].as_u64() != Some(mesh as u64) { return Ok(None); }
        let Some(encoded) = extras.get(BUILTIN_RECIPE) else { return Ok(None); };
        let encoded = encoded.as_str().ok_or("内置网格配方应为字符串")?;
        let entry = self.cache.entry((encoded, mesh));
        if let std::collections::hash_map::Entry::Occupied(entry) = entry { return Ok(entry.get().clone()); }
        let recipe = match decode(document, mesh, self.bin, encoded) {
            Ok(target) => Some(target),
            Err(reason) if self.verified => return Err(reason),
            Err(_) => None, // 摘要已变且无法复原时沿用标准网格，保存时保护原始配方。
        };
        Ok(entry.or_insert(recipe).clone())
    }
}
