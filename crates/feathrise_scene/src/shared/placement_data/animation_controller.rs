//! 完整摆放模型的控制器绑定，World 实例换代后重新使用自己的播放器。

use bevy::{prelude::*, world_serialization::{WorldInstance, WorldInstanceReady}};

use super::ScenePlacementInstance;
use crate::character_animation::{ControllerAsset, ControllerBinding, resolve_controller_player};

pub(crate) fn bind_ready_model(
    ready: On<WorldInstanceReady>,
    placements: Query<&ScenePlacementInstance>,
    mut commands: Commands,
) {
    let Ok(placement) = placements.get(ready.entity) else { return };
    let root = ready.entity;
    let instance = ready.instance_id;
    let target = placement.asset_target();
    if target.animation_controller().is_none() {
        commands.entity(root).try_remove::<ControllerBinding>();
        return;
    }
    // 这个回调处理的是实际 WorldAsset 子树，包括只有蒙皮、片段位于别的 GLB 的模型。
    commands.queue(move |world: &mut World| {
        if world.get::<WorldInstance>(root).is_none_or(|current| **current != instance) {
            return; // 旧 World 的迟到事件不能接管新骨架。
        }
        let Some(placement) = world.get::<ScenePlacementInstance>(root) else { return };
        let target = placement.asset_target();
        let Some(path) = target.animation_controller() else { return };
        let name = placement.id().to_owned();
        match resolve_controller_player(world, root) {
            Ok(player) => {
                let handle = world.resource::<AssetServer>().load::<ControllerAsset>(path.to_owned());
                world.entity_mut(root).insert(ControllerBinding::new(handle, player));
            }
            Err(error) => {
                world.entity_mut(root).remove::<ControllerBinding>();
                warn!("摆放 {name} 的控制器 {path} 无法绑定：{error}");
            }
        }
    });
}
