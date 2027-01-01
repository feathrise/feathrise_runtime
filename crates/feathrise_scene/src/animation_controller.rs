//! 完整摆放模型的控制器绑定，World 实例换代后重新使用自己的播放器。

use bevy::{prelude::*, world_serialization::{WorldInstance, WorldInstanceReady}};

use super::ScenePlacementInstance;
use crate::character_animation::{ControllerAsset, ControllerBinding, resolve_controller_player};

pub(crate) fn bind_ready_model(
    ready: On<WorldInstanceReady>,
    placements: Query<(), With<ScenePlacementInstance>>,
    mut commands: Commands,
) {
    if !placements.contains(ready.entity) { return; }
    let root = ready.entity;
    let instance = ready.instance_id;
    // 这个回调处理的是实际 WorldAsset 子树，包括只有蒙皮、片段位于别的 GLB 的模型。
    commands.queue(move |world: &mut World| {
        if world.get::<WorldInstance>(root).is_none_or(|current| **current != instance) {
            return; // 旧 World 的迟到事件不能接管新骨架。
        }
        let Some(placement) = world.get::<ScenePlacementInstance>(root) else { return };
        let target = placement.asset_target();
        // 解绑同样要核对实例代次，旧模型的就绪通知不能移除新模型刚接管的播放器。
        let Some(path) = target.animation_controller() else {
            world.entity_mut(root).remove::<ControllerBinding>();
            return;
        };
        let name = placement.id().to_owned();
        match resolve_controller_player(world, root) {
            Ok(player) => {
                let handle = world.resource::<AssetServer>().load::<ControllerAsset>(std::path::PathBuf::from(path));
                world.entity_mut(root).insert(ControllerBinding::new(handle, player));
            }
            Err(error) => {
                world.entity_mut(root).remove::<ControllerBinding>();
                warn!("摆放 {name} 的控制器 {path} 无法绑定：{error}");
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::world_serialization::{WorldAsset, WorldAssetRoot, WorldSerializationPlugin};
    use feathrise_scene_content::{SceneId, ScenePlacementRecord};

    #[test]
    fn old_world_ready_cannot_unbind_replacement_player() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default(), WorldSerializationPlugin))
            .add_observer(bind_ready_model);
        let record: ScenePlacementRecord = serde_json::from_str(
            r#"{"id":"actor","asset_path":"actor.glb","translation":[0,0,0],"yaw_degrees":0,"scale":[1,1,1]}"#,
        ).unwrap();
        let placement = ScenePlacementInstance::new(&SceneId("MAP-player".into()), &record);
        let [first, second] = [(); 2].map(|_| {
            app.world_mut().resource_mut::<Assets<WorldAsset>>().add(WorldAsset::new(World::new()))
        });
        let root = app.world_mut().spawn((placement, WorldAssetRoot(first))).id();
        app.update();
        let old = **app.world().get::<WorldInstance>(root).unwrap();
        app.world_mut().entity_mut(root).insert(WorldAssetRoot(second));
        app.update();
        let current = **app.world().get::<WorldInstance>(root).unwrap();
        assert_ne!(old, current);

        // 新宿主通过独立角色库绑定，旧场景接口只有在当前实例就绪时才能解绑。
        let world = app.world_mut();
        let player = world.spawn((AnimationPlayer::default(), ChildOf(root))).id();
        world.entity_mut(root).insert(feathrise_character::character_animation::ControllerBinding::new(
            Handle::default(), player,
        ));
        world.trigger(WorldInstanceReady { entity: root, instance_id: old });
        world.flush();
        assert_eq!(world.get::<ControllerBinding>(root).unwrap().player, player);
        world.trigger(WorldInstanceReady { entity: root, instance_id: current });
        world.flush();
        assert!(world.get::<ControllerBinding>(root).is_none());
    }
}
