//! 将作者改动合入受检的原始 JSON。只用类型序列化结果判断修改范围，未修改的值借用原文，避免长数字被舍入。
use super::{RawValue, parse_json_bytes, strip_json_bom};
use crate::authoring_transaction::encode_json_bytes;
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, value::to_raw_value};
use std::{borrow::Cow, collections::BTreeMap, io::ErrorKind, path::Path};

/// 仅确切不存在时按新文档处理。不可读、截断、版本不兼容均不得当作空白模板。
pub fn edit_json_file<T: Serialize + DeserializeOwned>(path: &Path, next: &T) -> Result<Vec<u8>, String> {
    match std::fs::read(path) {
        Ok(bytes) => edit_json_bytes(path, &bytes, next),
        Err(e) if e.kind() == ErrorKind::NotFound => {
            let bytes = encode_json_bytes(path, next)?;
            parse_json_bytes::<T>(&bytes).map_err(|e| format!("新建 {} 失败：{e}", path.display()))?;
            Ok(bytes)
        }
        Err(e) => Err(format!("无法读取原件 {}：{e}", path.display())),
    }
}

/// 只准备字节。实际发布仍走调用方的来源版本检查、暂存和回滚事务。
pub fn edit_json_bytes<T: Serialize + DeserializeOwned>(
    path: &Path, original: &[u8], next: &T,
) -> Result<Vec<u8>, String> {
    edit(path, original, next, |_, _| Ok(()))
}

/// 只有显式保存清单才升级旧语义。读取、复制和预览不能顺带把历史配置改写成新格式。
pub fn edit_manifest_bytes(
    path: &Path, original: &[u8], next: &crate::SceneManifestAsset,
) -> Result<Vec<u8>, String> {
    edit(path, original, next, |known, source| {
        let previous: Value = serde_json::from_slice(source)?;
        // 反序列化已经把旧出生点归零、旧光照拆成两个通道，并为稀疏地形补足碰撞层。
        // 仅将这些正式迁移的字段回填到比较基线，避免把隐式升级当作“未变化”。
        fn restore(typed: &mut Value, raw: &Value, names: &[&str]) {
            let Some(fields) = typed.as_object_mut() else { return };
            for &name in names {
                match raw.get(name) {
                    Some(value) => { fields.insert(name.to_owned(), value.clone()); }
                    None => { fields.remove(name); }
                }
            }
        }
        // 旧加载器忽略出生点，只能自动替换明确可识别的三轴坐标。
        if previous.get("default_spawn").is_some_and(|v|
            !v.as_array().is_some_and(|xyz| xyz.len() == 3 && xyz.iter().all(Value::is_number)))
        {
            return Err(serde::de::Error::custom("default_spawn 不是三轴坐标，无法安全迁移"));
        }
        restore(known, &previous, &["default_spawn"]);
        if previous.get("environment").is_none() {
            if let Some(fields) = known.as_object_mut() { fields.remove("environment"); }
        } else if previous["environment"].get("environment_light_intensity").is_some() {
            restore(&mut known["environment"], &previous["environment"], &[
                "environment_light_intensity", "environment_diffuse_intensity", "environment_specular_intensity",
            ]);
        }
        let terrain = |typed: &mut Value, raw: &Value| {
            if let Some(descriptor) = typed.get_mut("terrain") {
                restore(descriptor, &raw["terrain"], &[
                    "collision_mode", "player_collision_preload_radius_meters",
                    "role_collision_preload_radius_meters", "player_collision_chunk_cells",
                    "role_collision_chunk_cells", "player_collision_span_meters", "role_collision_span_meters",
                ]);
                // 仅缺省时补全列表。已有 LOD 内的未知键不能算作类型已理解的字段。
                if raw["terrain"].get("collision_lods").is_none()
                    && let Some(fields) = descriptor.as_object_mut()
                {
                    fields.remove("collision_lods");
                }
            }
        };
        terrain(known, &previous);
        if let Some(items) = known.get_mut("terrains").and_then(Value::as_array_mut) {
            for (i, item) in items.iter_mut().enumerate() {
                terrain(item, &previous["terrains"][i]);
            }
        }
        Ok(())
    })
}

fn edit<T: Serialize + DeserializeOwned>(
    path: &Path, original: &[u8], next: &T,
    migration: impl FnOnce(&mut Value, &[u8]) -> serde_json::Result<()>,
) -> Result<Vec<u8>, String> {
    let error = |e: serde_json::Error| format!("无法安全更新 {}：{e}", path.display());
    let old: T = parse_json_bytes(original).map_err(error)?;
    // 常规作者文件可以按同类型逐字节重现，说明没有漏掉扩展。直接用原编码器，保留 f32 和字段顺序。
    let source = strip_json_bom(original);
    let preserve_bom = |mut bytes: Vec<u8>| {
        if original.len() != source.len() {
            bytes.splice(..0, original[..original.len() - source.len()].iter().copied());
        }
        bytes
    };
    if encode_json_bytes(path, &old)? == source {
        let bytes = preserve_bom(encode_json_bytes(path, next)?);
        let _: T = parse_json_bytes(&bytes).map_err(error)?;
        return Ok(bytes);
    }
    let mut before = serde_json::to_value(old).map_err(error)?;
    migration(&mut before, source).map_err(error)?;
    let after = serde_json::to_value(next).map_err(error)?;
    if before == after {
        return Ok(original.to_vec());
    }
    let raw: &RawValue = serde_json::from_slice(source).map_err(error)?;
    let output = merge(raw, &before, &after, "$")
        .map_err(|e| format!("无法安全更新 {}：{e}", path.display()))?;
    let bytes = preserve_bom(encode_json_bytes(path, &output)?);
    // 再从实际候选读回，避免别名、缺省值或类型转换让本次修改悄悄失效。
    let check: T = parse_json_bytes(&bytes).map_err(error)?;
    if serde_json::to_value(check).map_err(error)? != after {
        return Err(format!("{} 的修改与原字段不兼容，已保留原件", path.display()));
    }
    Ok(bytes)
}

/// 已解码的作者子表仍用同样的稳定 ID、未识别字段和重排保护。宿主写回时再按原文保留数字词元。
pub fn merge_json_value(current: &Value, before: &Value, after: &Value, at: &str) -> Result<Value, String> {
    let raw = encoded(current)?;
    let output = merge(&raw, before, after, at)?;
    serde_json::from_str(output.get()).map_err(|e| e.to_string())
}

type Fields<'a> = BTreeMap<String, &'a RawValue>;

fn encoded(value: &impl Serialize) -> Result<Box<RawValue>, String> {
    to_raw_value(value).map_err(|e| e.to_string())
}

fn merge<'a>(
    raw: &'a RawValue, before: &Value, after: &Value, at: &str,
) -> Result<Cow<'a, RawValue>, String> {
    if before == after {
        return Ok(Cow::Borrowed(raw));
    }
    match (before, after) {
        (Value::Object(old), Value::Object(new)) if raw.get().starts_with('{') => {
            let fields: Fields = serde_json::from_str(raw.get()).map_err(|e| e.to_string())?;
            let mut output = BTreeMap::new();
            for (key, value) in fields {
                let location = format!("{at}.{key}");
                let updated = match (old.get(&key), new.get(&key)) {
                    (Some(a), Some(b)) => merge(value, a, b, &location)?,
                    (Some(a), None) => {
                        ensure_removable(value, a, &location, false)?;
                        continue;
                    }
                    (None, Some(b)) if matches!(value.get(), "null" | "[]" | "{}" | "false" | "\"\"") => {
                        Cow::Owned(encoded(b)?)
                    }
                    (None, Some(_)) => return Err(format!("{location} 与原有扩展字段冲突")),
                    (None, None) => Cow::Borrowed(value),
                };
                output.insert(key, updated);
            }
            for (key, value) in new {
                // 没写过的缺省字段只有在作者实际修改后才加入。
                if !output.contains_key(key) && old.get(key) != Some(value) {
                    output.insert(key.clone(), Cow::Owned(encoded(value)?));
                }
            }
            Ok(Cow::Owned(encoded(&output)?))
        }
        (Value::Array(old), Value::Array(new)) if raw.get().starts_with('[') => {
            let rows: Vec<&RawValue> = serde_json::from_str(raw.get()).map_err(|e| e.to_string())?;
            if rows.len() != old.len() {
                return Err(format!("{at} 的原始条目与解码结果不一致"));
            }
            // 场景、摆放和图层按稳定 ID 关联。删除或排序后绝不把原扩展落到同下标的另一条记录上。
            if old.iter().chain(new).all(|v| v["id"].is_string() || v["id"].is_u64()) {
                let mut index = std::collections::HashMap::new();
                for (item, row) in old.iter().zip(rows) {
                    let id = &item["id"];
                    if id.as_str() == Some("") || index.insert(id, (item, row)).is_some() {
                        return Err(format!("{at} 原始 ID 为空或重复：{id}"));
                    }
                }
                let mut seen = std::collections::HashSet::new();
                let mut out = Vec::new();
                for item in new {
                    let id = &item["id"];
                    if id.as_str() == Some("") || !seen.insert(id) {
                        return Err(format!("{at} 目标 ID 为空或重复：{id}"));
                    }
                    out.push(match index.remove(id) {
                        Some((prev, row)) => merge(row, prev, item, &format!("{at}[{id}]"))?,
                        None => Cow::Owned(encoded(item)?),
                    });
                }
                return Ok(Cow::Owned(encoded(&out)?));
            }
            // 没有 ID 时按槽位对照，不能把未识别字段带给另一个对象。GLB 表追加时仍保留原槽的长数字。
            let mut out = Vec::with_capacity(new.len());
            for (i, (row, a)) in rows.into_iter().zip(old).enumerate() {
                let location = format!("{at}[{i}]");
                if new.get(i) != Some(a) {
                    ensure_removable(row, a, &location, old.len() != new.len())?;
                }
                if let Some(b) = new.get(i) {
                    out.push(merge(row, a, b, &location)?);
                }
            }
            for b in new.iter().skip(old.len()) {
                out.push(Cow::Owned(encoded(b)?));
            }
            Ok(Cow::Owned(encoded(&out)?))
        }
        _ => {
            ensure_removable(raw, before, at, false)?;
            Ok(Cow::Owned(encoded(after)?))
        }
    }
}

// 数组插删且旧槽也被改动时，数字可能随条目移动，只接受可无损重建的值。
fn ensure_removable(raw: &RawValue, known: &Value, at: &str, moving: bool) -> Result<(), String> {
    if raw.get().starts_with('{') {
        let fields: Fields = serde_json::from_str(raw.get()).map_err(|e| e.to_string())?;
        for (key, field) in fields {
            let value = known.get(&key).ok_or_else(|| format!("{at}.{key} 含无法安全保留的字段"))?;
            ensure_removable(field, value, &format!("{at}.{key}"), moving)?;
        }
    } else if raw.get().starts_with('[') {
        let rows: Vec<&RawValue> = serde_json::from_str(raw.get()).map_err(|e| e.to_string())?;
        for (i, row) in rows.into_iter().enumerate() {
            let value = known.get(i).ok_or_else(|| format!("{at}[{i}] 无法安全保留"))?;
            ensure_removable(row, value, &format!("{at}[{i}]"), moving)?;
        }
    } else if moving && matches!(raw.get().as_bytes().first(), Some(b'-' | b'0'..=b'9')) {
        let n: serde_json::Number = serde_json::from_str(raw.get()).map_err(|e| e.to_string())?;
        if n.to_string() != raw.get() { return Err(format!("{at} 不可安全重排，原数字无法精确重建")); }
    }
    Ok(())
}
