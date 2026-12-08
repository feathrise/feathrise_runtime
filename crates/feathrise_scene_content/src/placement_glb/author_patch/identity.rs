//! 节点不参与几何 hash；需额外核对仍存在的作者对象与其网格配方绑定。

use super::*;
use std::collections::{HashMap, HashSet};

pub(super) fn verify(
    before: &Value, after: &Value,
    original: &author_reader::AuthorScene, updated: &author_reader::AuthorScene,
) -> Result<(), String> {
    if original.scene_id != updated.scene_id { return Err("结构修改改变了场景身份".into()); }
    let reachable = super::placements::nodes_in_order(after)?.into_iter()
        .map(|(node, _)| node).collect::<HashSet<_>>();
    let updated = updated.records.iter().map(|(&node, record)| (record.id.as_str(), (node, record)))
        .collect::<HashMap<_, _>>();
    for (&old_node, original) in &original.records {
        let old_mesh = index(&before["nodes"][old_node]["mesh"])?;
        // 只有旧节点已从场景断开才是删除；挂接中的节点不得通过改写身份伪装成删除。
        let Some(&(node, current)) = updated.get(original.id.as_str()) else {
            if reachable.contains(&old_node) { return Err(format!("结构修改改变了对象 {} 的场景身份", original.id)); }
            continue;
        };
        if original.asset_target != current.asset_target || node != old_node
            || index(&after["nodes"][node]["mesh"])? != old_mesh
        {
            return Err(format!("结构修改改变了对象 {} 的作者网格配方或绑定", original.id));
        }
    }
    Ok(())
}
