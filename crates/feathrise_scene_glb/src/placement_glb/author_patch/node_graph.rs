//! 在原节点图上删除和排序摆放，保留动画、骨架与节点索引。

use super::*;
use std::collections::{HashMap, HashSet};

/// 新增节点必须先作为默认场景根接入；这里只改变场景边和已删除摆放的显示语义。
pub(super) fn reconcile(
    document: &mut Value, original_ids: &HashSet<&str>, desired_ids: &[&str],
) -> Result<(), String> {
    let mut rank = HashMap::new();
    for (index, id) in desired_ids.iter().enumerate() {
        if rank.insert(*id, index).is_some() { return Err("场景对象身份重复".into()); }
    }
    let traversal = super::placements::nodes_in_order(document)?;
    let scene_index = document.get("scene").map(index).transpose()?.unwrap_or(0);
    let other_scene_nodes = other_scene_nodes(document, scene_index)?;
    let joints = skin_nodes(document)?;
    let animated_weights = animated_weights(document)?;

    // 先处理子节点：不再承载后代或骨骼引用的叶子只从当前场景断开，原节点和动画索引不变。
    for &(node_index, parent) in traversal.iter().rev() {
        let node = &document["nodes"][node_index];
        let Some(id) = super::placements::placement_id(node) else { continue; };
        if !original_ids.contains(id.as_str()) || rank.contains_key(id.as_str()) { continue; }
        let children = node.get("children").and_then(Value::as_array).is_some_and(|items| !items.is_empty());
        if !children && !joints.contains(&node_index) {
            detach(document, scene_index, parent, node_index)?;
            continue;
        }
        // 仍被子节点或蒙皮使用时只移除摆放本身；原局部变换与动画继续驱动原层级。
        if other_scene_nodes.contains(&node_index) || animated_weights.contains(&node_index)
            || node.get("skin").is_some() || node.get("weights").is_some()
            || node.get("extensions").and_then(Value::as_object).is_some_and(|extensions|
                extensions.keys().any(|name| name != LIGHTS))
        {
            return Err(format!("对象 {id} 仍被其他场景、形态动画或扩展引用，无法安全移除"));
        }
        let node = document["nodes"][node_index].as_object_mut().ok_or("场景节点无效")?;
        node.remove("mesh");
        if let Some(extras) = node.get_mut("extras").and_then(Value::as_object_mut) {
            for key in [PLACEMENT_ID, COLLISION, BUILTIN_RECIPE, BUILTIN_MESH, PLACEMENT_FIELDS,
                RECT_LIGHT, WIND_ZONE, "feathrise_motion_collider"] { extras.remove(key); }
        }
        if let Some(extensions) = node.get_mut("extensions").and_then(Value::as_object_mut) {
            extensions.remove(LIGHTS);
            if extensions.is_empty() { node.remove("extensions"); }
        }
    }

    // 只调整有摆放后代的兄弟节点，普通关节/分组的槽位保持不动。
    let traversal = super::placements::nodes_in_order(document)?;
    let mut first = vec![None; array(document, "nodes")?.len()];
    for &(node_index, parent) in traversal.iter().rev() {
        if let Some(id) = super::placements::placement_id(&document["nodes"][node_index]) {
            if let Some(&value) = rank.get(id.as_str()) {
                first[node_index] = Some(first[node_index].map_or(value, |current: usize| current.min(value)));
            } else if original_ids.contains(id.as_str()) {
                return Err("场景中仍存在已删除对象".into());
            }
        }
        if let (Some(parent), Some(value)) = (parent, first[node_index]) {
            first[parent] = Some(first[parent].map_or(value, |current: usize| current.min(value)));
        }
        if let Some(children) = document["nodes"][node_index].get_mut("children") {
            reorder(children, &first)?;
        }
    }
    reorder(&mut document["scenes"][scene_index]["nodes"], &first)?;
    let actual = super::placements::nodes_in_order(document)?.into_iter().filter_map(|(node, _)|
        super::placements::placement_id(&document["nodes"][node]))
        .filter(|id| rank.contains_key(id.as_str())).collect::<Vec<_>>();
    if actual.iter().map(String::as_str).ne(desired_ids.iter().copied()) {
        return Err("对象顺序与保留的原节点层级冲突，无法安全保存".into());
    }
    Ok(())
}

fn reorder(value: &mut Value, first: &[Option<usize>]) -> Result<(), String> {
    let entries = value.as_array_mut().ok_or("GLB 节点列表无效")?;
    let mut selected = entries.iter().filter_map(|entry| {
        let node = index(entry).ok()?;
        Some((first.get(node).copied().flatten()?, entry.clone()))
    }).collect::<Vec<_>>();
    selected.sort_by_key(|(position, _)| *position);
    let mut selected = selected.into_iter();
    for entry in entries {
        let node = index(entry)?;
        if first.get(node).copied().flatten().is_some() {
            *entry = selected.next().ok_or("场景节点排序无效")?.1;
        }
    }
    Ok(())
}

fn detach(document: &mut Value, scene: usize, parent: Option<usize>, node: usize) -> Result<(), String> {
    let entries = if let Some(parent) = parent {
        document["nodes"][parent]["children"].as_array_mut()
    } else {
        document["scenes"][scene]["nodes"].as_array_mut()
    }.ok_or("场景节点的父级已变化")?;
    let before = entries.len();
    entries.retain(|entry| index(entry).ok() != Some(node));
    if entries.len() + 1 != before { return Err("场景节点的父级已变化".into()); }
    Ok(())
}

fn skin_nodes(document: &Value) -> Result<HashSet<usize>, String> {
    let mut result = HashSet::new();
    for skin in document.get("skins").and_then(Value::as_array).into_iter().flatten() {
        if let Some(skeleton) = skin.get("skeleton") { result.insert(index(skeleton)?); }
        for joint in skin.get("joints").and_then(Value::as_array).into_iter().flatten() {
            result.insert(index(joint)?);
        }
    }
    Ok(result)
}

fn animated_weights(document: &Value) -> Result<HashSet<usize>, String> {
    let mut result = HashSet::new();
    for animation in document.get("animations").and_then(Value::as_array).into_iter().flatten() {
        for channel in animation.get("channels").and_then(Value::as_array).into_iter().flatten() {
            let target = &channel["target"];
            if target["path"].as_str() == Some("weights") && let Some(node) = target.get("node") {
                result.insert(index(node)?);
            }
        }
    }
    Ok(result)
}

fn other_scene_nodes(document: &Value, current: usize) -> Result<HashSet<usize>, String> {
    let nodes = array(document, "nodes")?;
    let mut visited = HashSet::new();
    let mut pending = Vec::new();
    for (scene, entry) in array(document, "scenes")?.iter().enumerate() {
        if scene == current { continue; }
        for root in entry.get("nodes").and_then(Value::as_array).into_iter().flatten() {
            pending.push(index(root)?);
        }
    }
    while let Some(node) = pending.pop() {
        if !visited.insert(node) { continue; }
        let node = nodes.get(node).ok_or("其他场景的节点索引越界")?;
        for child in node.get("children").and_then(Value::as_array).into_iter().flatten() {
            pending.push(index(child)?);
        }
    }
    Ok(visited)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deleted_animated_parent_keeps_children_joints_and_unknown_metadata() {
        let mut document = json!({
            "scene": 0, "scenes": [{"nodes": [0, 1, 3, 4]}],
            "nodes": [
                {"name":"marker"},
                {"name":"a", "mesh":0, "children":[2], "translation":[2,0,0],
                    "extras":{"feathrise_id":"a", "vendor":{"keep":true}}},
                {"name":"b", "mesh":0, "extras":{"feathrise_id":"b"}},
                {"name":"joint"},
                {"name":"model", "mesh":0, "extras":{"feathrise_id":"model"}}
            ],
            "skins":[{"joints":[1,3],"skeleton":1}],
            "animations":[{"channels":[{"target":{"node":1,"path":"translation"}}]}]
        });
        let originals = HashSet::from(["a", "b", "model"]);
        let before_skins = document["skins"].clone();
        let before_animation = document["animations"].clone();
        reconcile(&mut document, &originals, &["model", "b"]).unwrap();
        assert_eq!(document["nodes"][1]["children"], json!([2]));
        assert_eq!(document["nodes"][1]["translation"], json!([2,0,0]));
        assert!(document["nodes"][1].get("mesh").is_none());
        assert_eq!(document["nodes"][1]["extras"]["vendor"], json!({"keep":true}));
        assert_eq!(document["skins"], before_skins);
        assert_eq!(document["animations"], before_animation);
        assert_eq!(document["scenes"][0]["nodes"], json!([0,4,3,1]));
    }

    #[test]
    fn removed_leaf_is_only_detached_from_current_scene() {
        let mut document = json!({
            "scene":0, "scenes":[{"nodes":[0,1,2]}, {"nodes":[1]}],
            "nodes":[{"name":"marker"}, {"name":"a", "mesh":0, "skin":0,
                "extras":{"feathrise_id":"a", "vendor":3}},
                {"name":"b", "mesh":0, "extras":{"feathrise_id":"b"}}],
            "animations":[{"channels":[{"target":{"node":1,"path":"weights"}}]}]
        });
        let before = document["nodes"][1].clone();
        reconcile(&mut document, &HashSet::from(["a", "b"]), &["b"]).unwrap();
        assert_eq!(document["nodes"][1], before);
        assert_eq!(document["scenes"][0]["nodes"], json!([0,2]));
        assert_eq!(document["scenes"][1]["nodes"], json!([1]));
        assert_eq!(document["animations"][0]["channels"][0]["target"]["node"], 1);
    }

    #[test]
    fn reject_reordering_that_would_require_losing_the_original_hierarchy() {
        let mut document = json!({"scene":0, "scenes":[{"nodes":[0]}],
            "nodes":[{"name":"a", "mesh":0, "children":[1], "extras":{"feathrise_id":"a"}},
                {"name":"b", "mesh":0, "extras":{"feathrise_id":"b"}}]});
        let error = reconcile(&mut document, &HashSet::from(["a", "b"]), &["b", "a"]).unwrap_err();
        assert!(error.contains("原节点层级"));
    }

    #[test]
    fn reject_removing_parent_shared_by_another_scene() {
        let mut document = json!({"scene":0, "scenes":[{"nodes":[0]}, {"nodes":[0]}],
            "nodes":[{"name":"a", "mesh":0, "children":[1], "extras":{"feathrise_id":"a"}},
                {"name":"b", "mesh":0, "extras":{"feathrise_id":"b"}}]});
        let error = reconcile(&mut document, &HashSet::from(["a", "b"]), &["b"]).unwrap_err();
        assert!(error.contains("其他场景"));
        assert_eq!(document["nodes"][0]["mesh"], 0);
    }
}
