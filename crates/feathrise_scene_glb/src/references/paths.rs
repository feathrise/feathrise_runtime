//! 防止保留场景的动画按 Bevy 节点名称路径绑定到其他对象，或反向接收其他对象的曲线。

use super::{array, graph::Graph};
use serde_json::Value;
use std::{borrow::Cow, collections::{HashMap, HashSet, hash_map::Entry}};

pub(super) fn check(doc: &Value, graph: &Graph, animated: &HashSet<usize>) -> Result<(), String> {
    let Some(archive) = graph.archive else { return Ok(()) };
    let nodes = array(doc, "nodes")?;
    // Bevy 为含动画通道的根创建播放器，根下无独立通道的节点也会得到 AnimationTargetId。
    let mut roots = vec![false; nodes.len()];
    for &i in animated {
        if graph.reachable[i] { roots[graph.roots[i]] = true; }
    }
    let mut stack = Vec::new();
    for root in array(&doc["scenes"][archive], "nodes")? {
        let i = root.as_u64().expect("节点图已校验场景根") as usize;
        if std::mem::take(&mut roots[i]) { stack.push((i, None)); }
    }
    if stack.is_empty() { return Ok(()); }

    // 先用保留区第一个同路径节点的编号表示路径前缀，再按段查作者场景。
    // 不复制整条父链，不拼接分隔符。不同场景名不参与匹配，只有缺名才回退到 GltfNode{下标}。
    let mut paths = HashMap::new();
    for retaining in [true, false] {
        if !retaining {
            stack.extend(roots.iter().enumerate().filter_map(|(i, &used)| used.then_some((i, None))));
        }
        while let Some((i, parent)) = stack.pop() {
            let name = nodes[i]["name"].as_str().map(Cow::Borrowed)
                .unwrap_or_else(|| Cow::Owned(format!("GltfNode{i}")));
            let prefix = match paths.entry((parent, name)) {
                Entry::Vacant(slot) if retaining => *slot.insert(i),
                Entry::Vacant(_) => continue, // 祖先路径不匹配，整棵子树都不可能冲突。
                Entry::Occupied(slot) => {
                    let other = *slot.get();
                    if animated.contains(&i) || animated.contains(&other) {
                        return Err(format!(
                            "GLB 保留场景 nodes[{other}] 与 nodes[{i}] 的动画名称路径相同，无法区分动画目标"
                        ));
                    }
                    other
                }
            };
            for child in array(&nodes[i], "children")? {
                stack.push((child.as_u64().expect("节点图已校验子节点") as usize, Some(prefix)));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn verify(doc: &Value, animated: &[usize]) -> Result<(), String> {
        check(doc, &Graph::read(doc)?, &animated.iter().copied().collect())
    }

    #[test]
    fn either_scene_can_supply_a_curve_to_an_unkeyed_peer() {
        let mut doc = json!({"scenes":[{"name":"主场景","nodes":[0]},
            {"name":"保留区","nodes":[3],"extras":{"feathrise_detached_nodes":true}}],
            "nodes":[{"name":"根","children":[1,2]},{"name":"手"},{"name":"左臂"},
                     {"name":"根","children":[4,5]},{"name":"手"},{"name":"右臂"}]});
        for targets in [[1,4], [1,5], [2,4]] {
            let error = verify(&doc, &targets).unwrap_err();
            assert!(error.contains("nodes[1]") && error.contains("nodes[4]"));
        }
        verify(&doc, &[1]).unwrap();
        verify(&doc, &[4]).unwrap();
        verify(&doc, &[2,5]).unwrap();
        doc["scenes"][1]["extras"] = json!({});
        verify(&doc, &[1,4]).unwrap();
    }

    #[test]
    fn bevy_segments_preserve_parents_case_empty_names_and_unnamed_fallback() {
        let mut doc = json!({"scenes":[{"nodes":[0]},{"nodes":[2],"extras":{"feathrise_detached_nodes":true}}],
            "nodes":[{"children":[1]},{"name":"手"},{"name":"GltfNode0","children":[3]},{"name":"手"}]});
        assert!(verify(&doc, &[1,3]).is_err());
        doc["nodes"][0]["name"] = json!("");
        verify(&doc, &[1,3]).unwrap();
        for (a, b, c, d) in [("A","手","a","手"), ("a/b","c","a","b/c"), ("ab","c","a","bc")] {
            for (i, name) in [a,b,c,d].into_iter().enumerate() { doc["nodes"][i]["name"] = json!(name); }
            verify(&doc, &[1,3]).unwrap();
        }
    }

    #[test]
    fn other_author_scenes_are_checked_only_against_archived_paths() {
        let doc = json!({"scenes":[{"nodes":[0]},{"nodes":[1]},
            {"nodes":[2,3,4],"extras":{"feathrise_detached_nodes":true}}],
            "nodes":[{"name":"同名"},{"name":"同名"},{"name":"同名"},{"name":"同名"},{"name":"另一根"},{"name":"同名"}]});
        verify(&doc, &[0,1,4]).unwrap();
        verify(&doc, &[2,5]).unwrap(); // 尚未挂载的 5 交由缺失引用检查处理。
        assert!(verify(&doc, &[1,2]).is_err());
        assert!(verify(&doc, &[2,3]).is_err());
    }

    #[test]
    fn deep_paths_match_at_the_leaf_without_recursive_traversal() {
        let depth = 4096;
        let nodes: Vec<_> = (0..depth * 2).map(|i| {
            if (i + 1) % depth == 0 { json!({"name":"叶"}) }
            else { json!({"name":"层","children":[i+1]}) }
        }).collect();
        let doc = json!({"nodes":nodes,"scenes":[{"nodes":[0]},
            {"nodes":[depth],"extras":{"feathrise_detached_nodes":true}}]});
        assert!(verify(&doc, &[depth - 1, depth * 2 - 1]).is_err());
    }
}
