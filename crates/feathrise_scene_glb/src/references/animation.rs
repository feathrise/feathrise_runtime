//! 按 glTF 的局部采样器及全局节点、访问器索引检查通道；材质轨道沿用 SDK 原有寻址规则。
use super::{array, graph::Graph, index, node_index};
use feathrise_scene_data::{SCENE_MOTION_MATERIAL_TRACKS_EXTRA as TRACKS, SceneMotionMaterialTrack, placement_node_id};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

pub(super) fn visit(doc: &Value, mut emit: impl FnMut(usize, usize, usize)) -> Result<(), String> {
    let nodes = array(doc, "nodes")?;
    let accessors = array(doc, "accessors")?.len();
    for (a, animation) in array(doc, "animations")?.iter().enumerate() {
        let samplers = array(animation, "samplers")?;
        for (i, sampler) in samplers.iter().enumerate() {
            for key in ["input", "output"] {
                index(
                    &sampler[key],
                    accessors,
                    &format!("animations[{a}].samplers[{i}].{key}"),
                    "accessors",
                )?;
            }
        }
        let mut seen = HashSet::new();
        for (c, channel) in array(animation, "channels")?.iter().enumerate() {
            let at = format!("animations[{a}].channels[{c}]");
            index(
                &channel["sampler"],
                samplers.len(),
                &format!("{at}.sampler"),
                "samplers",
            )?;
            let target = &channel["target"];
            let path = target["path"]
                .as_str()
                .ok_or_else(|| format!("GLB {at}.target.path 缺失"))?;
            let pointer = target["extensions"].get("KHR_animation_pointer");
            let (node, key) = if path == "pointer" || pointer.is_some() {
                let raw = pointer
                    .and_then(|v| v["pointer"].as_str())
                    .filter(|s| s.starts_with('/'))
                    .ok_or_else(|| format!("GLB {at} 动画指针无效"))?;
                if path != "pointer" || target.get("node").is_some() {
                    return Err(format!("GLB {at} 动画指针与普通节点目标冲突"));
                }
                // 部分可动画属性可省略，不能要求默认 TRS 字段已经写入。
                if raw == "/nodes" || raw.starts_with("/nodes/") {
                    let (number, field) = raw
                        .strip_prefix("/nodes/")
                        .and_then(|s| s.split_once('/'))
                        .filter(|(_, field)| !field.is_empty())
                        .ok_or_else(|| format!("GLB {at} 节点指针没有目标属性：{raw}"))?;
                    let id = number
                        .parse::<usize>()
                        .ok()
                        .filter(|id| id.to_string() == number)
                        .ok_or_else(|| format!("GLB {at} 节点指针无效：{raw}"))?;
                    let n = node_index(&Value::from(id), nodes, &format!("{at} {raw}"))?;
                    if !matches!(field, "translation" | "rotation" | "scale" | "weights") && doc.pointer(raw).is_none()
                    {
                        return Err(format!("GLB {at} 动画指针失效：{raw}"));
                    }
                    (Some(n), format!("/nodes/{n}/{field}"))
                } else {
                    if doc.pointer(raw).is_none() {
                        return Err(format!("GLB {at} 动画指针失效：{raw}"));
                    }
                    (None, raw.to_owned())
                }
            } else {
                let node = node_index(&target["node"], nodes, &format!("{at}.target.node"))?;
                (Some(node), format!("/nodes/{node}/{path}"))
            };
            if let Some(n) = node
                && key == format!("/nodes/{n}/weights")
                && nodes[n].get("mesh").is_none()
            {
                return Err(format!("GLB {at} 的形态权重目标 nodes[{n}] 缺少网格"));
            }
            if !seen.insert(key) {
                return Err(format!("GLB {at} 动画目标重复"));
            }
            if let Some(n) = node {
                if nodes[n]["extras"].get("feathrise_detached_anchor").is_some() {
                    return Err(format!("GLB {at} 引用了已脱离锚点的载荷 nodes[{n}]"));
                }
                emit(a, c, n);
            }
        }
    }
    Ok(())
}

pub(crate) fn animation_targets(doc: &Value) -> Result<HashSet<usize>, String> {
    let mut targets = HashSet::new();
    visit(doc, |_, _, i| {
        targets.insert(i);
    })?;
    Ok(targets)
}

pub(crate) fn material_targets(doc: &Value) -> Result<HashSet<String>, String> {
    let mut ids = HashSet::new();
    let mut collect = |source: &Value, at: String| -> Result<(), String> {
        let Some(value) = source.get(TRACKS) else { return Ok(()) };
        let map = value.as_object().ok_or_else(|| format!("GLB {at}.{TRACKS} 应为对象"))?;
        ids.extend(map.keys().cloned());
        Ok(())
    };
    for (i, animation) in array(doc, "animations")?.iter().enumerate() {
        collect(&animation["extras"], format!("animations[{i}].extras"))?;
    }
    for (i, node) in array(doc, "nodes")?.iter().enumerate() {
        let extras = &node["extras"];
        let one = extras.get("feathrise_scene_animation_draft");
        let many = "feathrise_scene_animation_drafts";
        if one.is_some() && extras.get(many).is_some() {
            return Err(format!("GLB nodes[{i}] 同时存在两份动画草稿来源"));
        }
        for (j, draft) in one.into_iter().chain(array(extras, many)?).enumerate() {
            if !draft.is_object() {
                return Err(format!("GLB nodes[{i}] 动画草稿 {j} 无效"));
            }
            collect(draft, format!("nodes[{i}] 动画草稿 {j}"))?;
        }
    }
    Ok(ids)
}

pub(super) fn validate_material_targets(doc: &Value, graph: &Graph) -> Result<(), String> {
    let targets = material_targets(doc)?;
    if targets.is_empty() {
        return Ok(());
    }
    let nodes = array(doc, "nodes")?;
    let mut bindings = HashMap::new();
    for (i, node) in nodes.iter().enumerate() {
        if let Some(id) = placement_node_id(
            node["extras"]["feathrise_id"].as_str(),
            node["name"].as_str(),
            node.get("mesh").is_some(),
        ) {
            bindings.entry(id).and_modify(|slot| *slot = None).or_insert(Some(i));
        }
    }
    for id in targets {
        let model = SceneMotionMaterialTrack::is_model_target(&id);
        let i = if model {
            id[5..]
                .parse::<usize>()
                .ok()
                .filter(|n| *n < nodes.len() && format!("node:{n}") == id)
        } else {
            bindings.get(&id).copied().flatten().filter(|&n| graph.active[n])
        }
        .ok_or_else(|| format!("GLB {TRACKS} 的材质目标 {id} 不存在、重复或未挂载"))?;
        let node = &nodes[i];
        // 模型轨道按节点直接访问图元，蒙皮不会使材质失效。只有场景摆放按 ID
        // 绑定时才排除蒙皮，并允许外链指定的单个网格或图元。
        let mesh = node["mesh"].is_u64();
        let supported = if model {
            mesh
        } else {
            SceneMotionMaterialTrack::supports_node(
                mesh,
                node.get("skin").is_some(),
                node["extras"]["feathrise_placement"].as_str(),
            )
        };
        if !supported {
            return Err(format!("GLB {TRACKS} 的目标 {id}（nodes[{i}]）不支持材质轨道"));
        }
    }
    Ok(())
}
