//! 在已就绪模型中查找播放器。没有内置动画时，从 Bevy 实际的蒙皮关节关系建立控制器目标。

use std::collections::{HashMap, HashSet};

use bevy::{
    animation::{AnimatedBy, AnimationTargetId},
    mesh::skinning::SkinnedMesh,
    prelude::*,
};

/// 应在模型的 WorldInstance 就绪后调用。只接受一个可确定的骨架，从不跨模型重绑关节。
pub fn resolve_controller_player(world: &mut World, model_root: Entity) -> Result<Entity, String> {
    if world.get_entity(model_root).is_err() {
        return Err("模型已离开当前世界".into());
    }
    let mut nodes = HashSet::new();
    let mut stack = vec![model_root];
    let mut existing = None;
    let mut skins = Vec::new();
    while let Some(entity) = stack.pop() {
        if !nodes.insert(entity) {
            continue;
        }
        if world.get::<AnimationPlayer>(entity).is_some() && existing.replace(entity).is_some() {
            return Err("模型有多个动画播放器，请选择独立的角色骨架".into());
        }
        if let Some(skin) = world.get::<SkinnedMesh>(entity)
            && !skin.joints.is_empty()
        {
            skins.push(&skin.joints);
        }
        if let Some(children) = world.get::<Children>(entity) {
            stack.extend(children.iter());
        }
    }
    if let Some(player) = existing {
        return Ok(player);
    }

    let mut player = None;
    let mut targets = HashMap::new();
    for joints in skins {
        let paths = joints
            .iter()
            .map(|&joint| path_to_model(world, &nodes, model_root, joint))
            .collect::<Result<Vec<_>, _>>()?;
        let root = skin_player(world, joints, &paths)?;
        if player
            .replace(root)
            .is_some_and(|previous| previous != root)
        {
            return Err("模型有多个独立蒙皮骨架，请选择单独的角色模型".into());
        }
        for path in paths {
            let start = path
                .iter()
                .position(|entity| *entity == root)
                .expect("根来自所有关节的共同路径");
            let mut names = Vec::new();
            for &entity in &path[start..] {
                if world
                    .get::<AnimatedBy>(entity)
                    .is_some_and(|owner| owner.0 != root)
                {
                    return Err("模型骨骼已由其他播放器拥有".into());
                }
                if let Some(name) = world.get::<Name>(entity) {
                    names.push(name);
                    targets
                        .entry(entity)
                        .or_insert_with(|| AnimationTargetId::from_names(names.iter().copied()));
                } else if joints.contains(&entity) {
                    return Err("蒙皮关节缺少名称，无法匹配外部动作".into());
                }
            }
        }
    }
    let root = player.ok_or("模型没有可用于角色控制器的动画播放器或蒙皮关节")?;
    let mut target_ids = HashSet::new();
    if !targets.values().all(|target| target_ids.insert(*target)) {
        return Err("蒙皮骨骼名称路径重复，无法唯一绑定外部动作".into());
    }
    // 校验完成后再同时发布播放器和目标。根选在真实骨架而非视口或摆放容器，根曲线不接管场景坐标。
    world.entity_mut(root).insert(AnimationPlayer::default());
    for (entity, target) in targets {
        world.entity_mut(entity).insert((target, AnimatedBy(root)));
    }
    Ok(root)
}

fn path_to_model(
    world: &World,
    nodes: &HashSet<Entity>,
    model_root: Entity,
    mut joint: Entity,
) -> Result<Vec<Entity>, String> {
    let mut path = Vec::new();
    loop {
        if !nodes.contains(&joint) || path.len() >= nodes.len() {
            return Err("蒙皮关节不属于当前模型的完整层级".into());
        }
        path.push(joint);
        if joint == model_root {
            path.reverse();
            return Ok(path);
        }
        joint = world
            .get::<ChildOf>(joint)
            .ok_or("当前模型的蒙皮关节缺少父节点")?
            .parent();
    }
}

fn skin_player(world: &World, joints: &[Entity], paths: &[Vec<Entity>]) -> Result<Entity, String> {
    let first = &paths[0];
    let mut common = first.len();
    for path in &paths[1..] {
        common = first[..common]
            .iter()
            .zip(path)
            .take_while(|(a, b)| a == b)
            .count();
    }
    let common_path = &first[..common];
    // 优先从首根蒙皮关节的具名父节点取样。这样外部片段可沿用 Bevy 的「动画根 / 关节」路径。
    let depth = common_path
        .iter()
        .position(|entity| joints.contains(entity))
        .map_or(common_path.len() - 1, |index| index.saturating_sub(1));
    common_path[..=depth]
        .iter()
        .rev()
        .find(|&&entity| world.get::<Name>(entity).is_some())
        .copied()
        .ok_or_else(|| "蒙皮骨架缺少可识别的具名根节点".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_skin_without_embedded_animations_gets_a_real_rig() {
        let mut world = World::new();
        let model = world.spawn_empty().id();
        let rig = world.spawn((ChildOf(model), Name::new("Armature"))).id();
        let hips = world.spawn((ChildOf(rig), Name::new("Hips"))).id();
        let spine = world.spawn((ChildOf(hips), Name::new("Spine"))).id();
        world.spawn((
            ChildOf(model),
            SkinnedMesh {
                inverse_bindposes: Handle::default(),
                joints: vec![hips, spine],
            },
        ));
        assert_eq!(resolve_controller_player(&mut world, model).unwrap(), rig);
        assert_eq!(resolve_controller_player(&mut world, model).unwrap(), rig);
        assert!(world.get::<AnimationPlayer>(rig).is_some());
        assert_eq!(world.get::<AnimatedBy>(spine).unwrap().0, rig);
        assert_eq!(
            *world.get::<AnimationTargetId>(spine).unwrap(),
            ["Armature", "Hips", "Spine"].into_iter().collect(),
        );
    }
}
