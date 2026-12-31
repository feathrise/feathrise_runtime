//! 只记录无法由摆放草稿恢复的根位置。按前面非摆放根的个数分组，同组次序沿用草稿排序。

use super::*;
const ORDER: &str = "feathrise_detached_order";

/// 组节点有摆放后代时随草稿一起排序。已移出显示载荷的原锚仍占用原摆放的层级位置。
fn managed(document: &Value) -> Result<HashSet<usize>, String> {
    let mut placed = HashSet::new();
    for node in array(document, "nodes")? {
        if let Some(anchor) = node["extras"].get(ANCHOR) { placed.insert(index(anchor)?); }
    }
    for (i, parent) in placements::nodes_in_order(document)?.into_iter().rev() {
        if placements::placement_id(&document["nodes"][i]).is_some() { placed.insert(i); }
        if placed.contains(&i) && let Some(parent) = parent { placed.insert(parent); }
    }
    Ok(placed)
}

fn read(scene: &Value) -> Result<(BTreeMap<String, usize>, bool), String> {
    let Some(order) = scene["extras"].get(ORDER) else { return Ok((BTreeMap::new(), scene.get("extras").is_none())); };
    let conflict = "默认场景的摆放顺序保留字段冲突，不能覆盖";
    if order.as_object().is_none_or(|fields| fields.len() != 2) { return Err(conflict.into()); }
    let created = order["created_extras"].as_bool().ok_or(conflict)?;
    let slots = order["slots"].as_object().filter(|map| !map.is_empty()).ok_or(conflict)?;
    let slots = slots.iter().map(|(id, value)| Ok((id.clone(), index(value)?))).collect::<Result<_, String>>()?;
    Ok((slots, created))
}

fn write(scene: &mut Value, slots: BTreeMap<String, usize>, created: bool) -> Result<(), String> {
    let scene = scene.as_object_mut().ok_or("默认场景无效")?;
    let extras = scene.entry("extras").or_insert_with(|| json!({})).as_object_mut()
        .ok_or("默认场景 extras 非对象，无法无损保存摆放顺序")?;
    if slots.is_empty() {
        extras.remove(ORDER);
        if created && extras.is_empty() { scene.remove("extras"); }
    } else {
        extras.insert(ORDER.into(), json!({"slots":slots, "created_extras":created}));
    }
    Ok(())
}

pub(super) fn detach(
    document: &mut Value, scene: usize, detached: HashMap<usize, String>, deleted: &HashSet<String>,
) -> Result<(), String> {
    if detached.is_empty() { return Ok(()); }
    let placed = managed(document)?;
    let scene = &mut document["scenes"][scene];
    let (mut slots, created) = read(scene)?;
    let roots = scene["nodes"].as_array_mut().ok_or("默认场景根列表无效")?;
    let mut fixed = 0;
    let mut save = false;
    for entry in roots.iter().rev() {
        let i = index(entry)?;
        if !placed.contains(&i) { fixed += 1; }
    }
    let mut preceding = 0;
    for entry in roots.iter() {
        let i = index(entry)?;
        if let Some(id) = detached.get(&i) {
            if slots.contains_key(id) { return Err(format!("对象 {id} 已有保留的摆放顺序，不能覆盖")); }
            if preceding < fixed && !deleted.contains(id) {
                slots.insert(id.clone(), preceding);
                save = true;
            }
        }
        if !placed.contains(&i) { preceding += 1; }
    }
    let previous = roots.len();
    roots.retain(|v| !index(v).is_ok_and(|i| detached.contains_key(&i)));
    if roots.len() + detached.len() != previous { return Err("场景根列表已变化".into()); }
    if save { write(scene, slots, created)?; }
    Ok(())
}

pub(super) fn restore(document: &mut Value, scene: usize, roots: BTreeMap<usize, String>) -> Result<(), String> {
    let placed = managed(document)?;
    let scene = &mut document["scenes"][scene];
    let (mut slots, created) = read(scene)?;
    let before = slots.len();
    let mut groups = BTreeMap::<usize, Vec<Value>>::new();
    for (i, id) in roots {
        let group = slots.remove(&id).unwrap_or(usize::MAX);
        groups.entry(group).or_default().push(json!(i));
    }
    let entries = scene["nodes"].as_array_mut().ok_or("默认场景根列表无效")?;
    let mut preceding = 0;
    for root in std::mem::take(entries) {
        if !placed.contains(&index(&root)?) {
            if let Some(group) = groups.remove(&preceding) { entries.extend(group); }
            preceding += 1;
        }
        entries.push(root);
    }
    // 未记录顺序的旧文件或后方没有其它根的对象追加到末尾，再由正式摆放排序排列同级对象。
    entries.extend(groups.into_values().flatten());
    if slots.len() != before { write(scene, slots, created)?; }
    Ok(())
}
