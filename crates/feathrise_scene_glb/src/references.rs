//! GLB 引用完整性。保存、Blender 回传和交付按同一份节点图判定。读取时绝不修补作者原件。

mod animation;
mod graph;
mod paths;
mod resources;

use crate::placement_glb::read_chunks;
use feathrise_scene_data::unique_json::UniqueValue;
use serde_json::{Value, json};
use std::collections::BTreeSet;

pub(crate) use animation::{animation_targets, material_targets};

/// 只通过明确标记识别保留场景，作者同名场景不具有任何特殊语义。
pub const ARCHIVE_KEY: &str = "feathrise_detached_nodes";

pub fn is_archive_scene(scene: &Value) -> bool {
    scene["extras"][ARCHIVE_KEY] == true
}

/// 由场景根沿 children 实际到达的节点才可以被加载器解析为动画目标。
#[derive(Debug, PartialEq, Eq)]
pub struct MissingBinding {
    pub animation: usize,
    pub channel: usize,
    pub node: usize,
    pub root: usize,
    pub name: Option<String>,
}

/// 孤立网格、未使用的选件可能是作者保留的工作数据。仅对确实失去路径的通道报错。
#[derive(Debug, PartialEq, Eq)]
pub struct ReferenceReport {
    pub orphan_nodes: Vec<usize>,
    pub archive_scene: Option<usize>,
    pub missing_bindings: Vec<MissingBinding>,
}

impl ReferenceReport {
    fn require_bound(&self) -> Result<(), String> {
        let Some(first) = self.missing_bindings.first() else {
            return Ok(());
        };
        Err(format!(
            "GLB 动画引用缺少场景路径：animations[{}].channels[{}] 指向 nodes[{}]（{}），共 {} 条。请核对对象归属或将未挂载的目标保留在非默认场景",
            first.animation,
            first.channel,
            first.node,
            first.name.as_deref().unwrap_or("未命名"),
            self.missing_bindings.len()
        ))
    }
}

pub fn inspect_glb_references(bytes: &[u8]) -> Result<ReferenceReport, String> {
    let (document, _) = read_chunks(bytes)?;
    inspect_document(&document)
}

pub fn inspect_document(document: &Value) -> Result<ReferenceReport, String> {
    let graph = graph::Graph::read(document)?;
    resources::validate(document, &graph)?;
    let mut missing_bindings = Vec::new();
    let mut animated = std::collections::HashSet::new();
    animation::visit(document, |animation, channel, node| {
        if graph.archive.is_some() {
            animated.insert(node);
        }
        if !graph.reachable[node] {
            missing_bindings.push(MissingBinding {
                animation,
                channel,
                node,
                root: graph.roots[node],
                name: document["nodes"][node]["name"].as_str().map(str::to_owned),
            });
        }
    })?;
    if graph.archive.is_some() {
        paths::check(document, &graph, &animated)?;
    }
    animation::validate_material_targets(document, &graph)?;
    Ok(ReferenceReport {
        orphan_nodes: graph
            .reachable
            .iter()
            .enumerate()
            .filter_map(|(node, hit)| (!hit).then_some(node))
            .collect(),
        archive_scene: graph.archive,
        missing_bindings,
    })
}

pub fn validate_document(document: &Value) -> Result<(), String> {
    inspect_document(document)?.require_bound()
}

pub fn validate_glb_references(bytes: &[u8]) -> Result<(), String> {
    inspect_glb_references(bytes)?.require_bound()
}

/// 交付扫描已按块读取 JSON，引用关系只依赖索引表，避免为检查再加载大块 BIN。
pub fn validate_glb_json_references(json: &[u8]) -> Result<(), String> {
    let UniqueValue(document) = serde_json::from_slice(json).map_err(|e| format!("GLB JSON 无效：{e}"))?;
    validate_document(&document)
}

/// 仅恢复有确定来源的动画目标路径。先完成整图校验，错误时不允许部分修复。
/// 沿原父链取根，复用全部原索引和动画。原默认场景与其它作者场景均不增删成员。
pub fn repair_document(document: &mut Value) -> Result<bool, String> {
    let report = inspect_document(document)?;
    if report.missing_bindings.is_empty() {
        return Ok(false);
    }
    let roots = report
        .missing_bindings
        .iter()
        .map(|item| item.root)
        .collect::<BTreeSet<_>>();
    let scenes = document
        .get_mut("scenes")
        .and_then(Value::as_array_mut)
        .filter(|s| !s.is_empty())
        .ok_or("GLB 没有现有场景，无法安全指定非默认保留场景")?;
    let saved = report.archive_scene.map(|index| scenes[index].clone());
    if let Some(index) = report.archive_scene {
        let scene = scenes[index].as_object_mut().ok_or("GLB 保留场景结构无效")?;
        let nodes = scene
            .entry("nodes")
            .or_insert_with(|| json!([]))
            .as_array_mut()
            .ok_or("GLB 保留场景根无效")?;
        nodes.extend(roots.into_iter().map(Value::from));
    } else {
        // 仅新增非默认场景。不改动原场景名或 scene 字段，避免覆盖加载器按名登记的场景。
        let names = scenes
            .iter()
            .filter_map(|s| s["name"].as_str())
            .collect::<std::collections::HashSet<_>>();
        let base = "Feathrise · Detached";
        let mut name = base.to_owned();
        let mut n = 1;
        while names.contains(name.as_str()) {
            name = format!("{base}.{n}");
            n += 1;
        }
        scenes.push(json!({"name":name,"nodes":roots,"extras":{(ARCHIVE_KEY):true}}));
    }
    // 新增场景后再验证动画目标和关节的场景归属，出错只回滚本次修改的场景。
    if let Err(error) = validate_document(document) {
        let scenes = document["scenes"].as_array_mut().expect("已校验场景");
        if let (Some(index), Some(saved)) = (report.archive_scene, saved) {
            scenes[index] = saved;
        } else {
            scenes.pop();
        }
        return Err(error);
    }
    Ok(true)
}

/// 生成内存候选，不写磁盘。无修复项时保持原文件逐字节一致。
pub fn repair_glb_references(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let (mut document, _) = read_chunks(bytes)?;
    if !repair_document(&mut document)? {
        return Ok(bytes.to_vec());
    }
    // 仅修改保留场景的根列表。直接按原 JSON 借用切片定位，避免重写其他场景、未知字段的大整数、
    // 浮点数字面量、扩展块顺序或显式空 BIN。保留场景来自已通过完整性复检的内存候选。
    let updated = patch_archive(bytes, &document)?;
    let (parsed, _) = read_chunks(&updated)?;
    if parsed != document {
        return Err("GLB 引用修复读回与候选不一致".into());
    }
    Ok(updated)
}

fn patch_archive(bytes: &[u8], document: &Value) -> Result<Vec<u8>, String> {
    use serde_json::value::RawValue;
    type Fields<'a> = std::collections::HashMap<String, &'a RawValue>;
    let error = |e: serde_json::Error| e.to_string();
    let length = u32::from_le_bytes(bytes[12..16].try_into().expect("已核验 GLB 块头")) as usize;
    let end = 20 + length;
    let root = serde_json::from_slice::<Fields>(&bytes[20..end]).map_err(error)?;
    let list = root["scenes"].get();
    let scenes = serde_json::from_str::<Vec<&RawValue>>(list).map_err(error)?;
    let (i, scene) = array(document, "scenes")?
        .iter()
        .enumerate()
        .find(|(_, scene)| is_archive_scene(scene))
        .ok_or("找不到修复后的保留场景")?;
    // RawValue 借用自原始切片。新场景总在数组末尾，已有场景只更新 nodes。
    let offset = |s: &str| s.as_ptr() as usize - bytes.as_ptr() as usize;
    let append = |s: &str, text: String| {
        let pos = offset(s) + s.len() - 1;
        (pos, pos, text)
    };
    let (start, stop, replacement) = if let Some(old) = scenes.get(i) {
        let fields = serde_json::from_str::<Fields>(old.get()).map_err(error)?;
        let nodes = scene["nodes"].to_string();
        if let Some(raw) = fields.get("nodes") {
            let pos = offset(raw.get());
            (pos, pos + raw.get().len(), nodes)
        } else {
            append(old.get(), format!(",\"nodes\":{nodes}"))
        }
    } else {
        append(list, format!(",{scene}"))
    };
    let mut out = bytes[..start].to_vec();
    out.extend_from_slice(replacement.as_bytes());
    out.extend_from_slice(&bytes[stop..end]);
    out.resize(out.len().next_multiple_of(4), b' ');
    let json_len = u32::try_from(out.len() - 20).map_err(|_| "修复后的 JSON 过大")?;
    out.extend_from_slice(&bytes[end..]);
    let total = u32::try_from(out.len()).map_err(|_| "修复后的 GLB 过大")?;
    out[8..12].copy_from_slice(&total.to_le_bytes());
    out[12..16].copy_from_slice(&json_len.to_le_bytes());
    Ok(out)
}

fn array<'a>(parent: &'a Value, field: &str) -> Result<&'a [Value], String> {
    match parent.get(field) {
        None => Ok(&[]),
        Some(value) => value
            .as_array()
            .map(Vec::as_slice)
            .ok_or_else(|| format!("GLB {field} 应为数组")),
    }
}

fn index(value: &Value, count: usize, path: &str, kind: &str) -> Result<usize, String> {
    value
        .as_u64()
        .and_then(|i| usize::try_from(i).ok())
        .filter(|i| *i < count)
        .ok_or_else(|| format!("GLB {path} 的引用 {value} 无效，{kind} 共有 {count} 项"))
}

fn node_index(value: &Value, nodes: &[Value], path: &str) -> Result<usize, String> {
    let node = index(value, nodes.len(), path, "nodes")?;
    if nodes[node]["extras"]["feathrise_empty_placement_slot"] == true {
        return Err(format!("GLB {path} 引用了已回收的 nodes[{node}]"));
    }
    Ok(node)
}

#[cfg(test)]
mod tests;
