//! 一次解析层级和场景成员，区分默认场景、其他场景与完全未挂载的对象。
use super::{ARCHIVE_KEY, array, index, is_archive_scene, node_index};
use serde_json::Value;
use std::collections::HashSet;

pub(super) struct Graph {
    pub roots: Vec<usize>,
    pub reachable: Vec<bool>,
    pub active: Vec<bool>,
    pub archive: Option<usize>,
}

impl Graph {
    pub fn read(doc: &Value) -> Result<Self, String> {
        if !doc.is_object() {
            return Err("GLB 根必须为对象".into());
        }
        let nodes = array(doc, "nodes")?;
        let scenes = array(doc, "scenes")?;
        let selected = doc
            .get("scene")
            .map(|v| index(v, scenes.len(), "scene", "scenes"))
            .transpose()?
            .unwrap_or(0);
        let mut roots: Vec<_> = (0..nodes.len()).collect();
        let mut parents = vec![None; nodes.len()];
        for (i, node) in nodes.iter().enumerate() {
            if !node.is_object() {
                return Err(format!("GLB nodes[{i}] 无效"));
            }
            for child in array(node, "children")? {
                let child = node_index(child, nodes, &format!("nodes[{i}].children"))?;
                if let Some(old) = parents[child].replace(i) {
                    return Err(format!("GLB nodes[{child}] 被 nodes[{old}] 和 nodes[{i}] 重复挂载"));
                }
            }
        }
        // 自顶向下传播所属根，避免深层级递归。单父树中剩余的节点一定依赖环。
        let mut stack: Vec<_> = (0..nodes.len()).filter(|i| parents[*i].is_none()).collect();
        let mut visited = vec![false; nodes.len()];
        while let Some(node) = stack.pop() {
            visited[node] = true;
            for child in array(&nodes[node], "children")? {
                let child = child.as_u64().expect("已校验子节点") as usize;
                roots[child] = roots[node];
                stack.push(child);
            }
        }
        if let Some(i) = visited.iter().position(|&hit| !hit) {
            return Err(format!("GLB nodes[{i}] 的父链存在循环"));
        }

        let mut archive = None;
        let mut active = vec![false; nodes.len()];
        let mut retained = HashSet::new();
        let mut regular = HashSet::new();
        for (i, scene) in scenes.iter().enumerate() {
            if !scene.is_object() {
                return Err(format!("GLB scenes[{i}] 无效"));
            }
            let detached = is_archive_scene(scene);
            if scene["extras"].get(ARCHIVE_KEY).is_some() && !detached {
                return Err(format!("GLB scenes[{i}] 的保留标记无效"));
            }
            if detached && (i == selected || archive.replace(i).is_some()) {
                return Err("GLB 保留场景不能是默认场景或重复定义".into());
            }
            let mut seen = HashSet::new();
            for entry in array(scene, "nodes")? {
                let root = node_index(entry, nodes, &format!("scenes[{i}].nodes"))?;
                if parents[root].is_some() || !seen.insert(root) {
                    return Err(format!("GLB scenes[{i}] 的根 nodes[{root}] 重复或仍有父节点"));
                }
                if detached {
                    retained.insert(root);
                } else {
                    regular.insert(root);
                }
                if i == selected {
                    active[root] = true;
                }
            }
        }
        if let Some(i) = retained.intersection(&regular).next() {
            return Err(format!("GLB nodes[{i}] 同时属于保留场景和作者场景，需先明确恢复归属"));
        }
        let mut reachable = vec![false; nodes.len()];
        for (i, &root) in roots.iter().enumerate() {
            active[i] = active[root];
            reachable[i] = regular.contains(&root) || retained.contains(&root);
        }
        let mut used = HashSet::new();
        for (i, node) in nodes.iter().enumerate() {
            let Some(raw) = node["extras"].get("feathrise_detached_anchor") else {
                continue;
            };
            let anchor = node_index(raw, nodes, &format!("nodes[{i}].extras.feathrise_detached_anchor"))?;
            let target = &nodes[anchor];
            if !used.insert(anchor)
                || !active[anchor]
                || reachable[i]
                || parents[i].is_some()
                || !array(node, "children")?.is_empty()
                || node["extras"]["feathrise_id"].as_str().is_none()
                || target.get("mesh").is_some()
                || target["extensions"].get("KHR_lights_punctual").is_some()
                || [
                    "feathrise_id",
                    "feathrise_placement",
                    "feathrise_wind_zone",
                    "feathrise_rect_light",
                ]
                .iter()
                .any(|key| target["extras"].get(*key).is_some())
            {
                return Err(format!("GLB nodes[{i}] 的恢复锚点 nodes[{anchor}] 无效或已被占用"));
            }
        }
        Ok(Self {
            roots,
            reachable,
            active,
            archive,
        })
    }
}
