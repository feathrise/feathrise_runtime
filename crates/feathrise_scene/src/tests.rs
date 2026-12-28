//! 用旧调用路径验证真实插件装配、实例就绪和未装插件的内置模型预览。

use super::*;
use bevy::{
    app::SpawnScene,
    world_serialization::{WorldAsset, WorldAssetRoot, WorldSerializationPlugin},
};
use character_animation::{AnimationControllerPlugin, ControllerBinding};
use feathrise_scene_content::{SceneId, ScenePlacementAssetTarget, ScenePlacementRecord};

fn placement(target: ScenePlacementAssetTarget) -> ScenePlacementInstance {
    let record: ScenePlacementRecord = serde_json::from_value(serde_json::json!({
        "id":"entry", "asset_path":"", "asset_target":target,
        "translation":[0,0,0], "yaw_degrees":0, "scale":[1,1,1]
    })).unwrap();
    ScenePlacementInstance::new(&SceneId::parse("MAP-entry").unwrap(), &record)
}

#[test]
fn scene_and_character_share_one_controller_in_either_order() {
    for character_first in [true, false] {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default(), WorldSerializationPlugin))
            .init_asset::<Shader>()
            .register_asset_loader(bevy::shader::ShaderLoader)
            .init_asset::<Image>()
            .init_asset::<Mesh>();
        if character_first {
            feathrise_character::character_animation::AnimationControllerPlugin::install(&mut app);
        }
        app.add_plugins(GameScenePlugin);
        assert!(app.is_plugin_added::<AnimationControllerPlugin>());
        feathrise_character::character_animation::AnimationControllerPlugin::install(&mut app);
        assert_eq!(app.get_added_plugins::<AnimationControllerPlugin>().len(), 1);
        assert_eq!(app.get_added_plugins::<feathrise_scene_content::SceneContentPlugin>().len(), 1);
        assert!(app.world().contains_resource::<BuiltinMeshBuilder>());

        // 只推进实例化日程。空模型不指定控制器，正式就绪时应移除旧播放器的绑定。
        let world = app.world_mut();
        let asset = world.resource_mut::<Assets<WorldAsset>>().add(WorldAsset::new(World::new()));
        let player = world.spawn(AnimationPlayer::default()).id();
        let root = world.spawn((
            placement(ScenePlacementAssetTarget::Scene { collision: false, animation_controller: None }),
            WorldAssetRoot(asset),
            ControllerBinding::new(Handle::default(), player),
        )).id();
        assert!(world.get::<ControllerBinding>(root).is_some());
        world.run_schedule(SpawnScene);
        world.flush();
        assert!(world.get::<ControllerBinding>(root).is_none());
    }
}

#[test]
fn standalone_world_uses_original_three_argument_mesh_entry() {
    let mut world = World::new();
    world.init_resource::<Assets<Mesh>>();
    world.init_resource::<Assets<StandardMaterial>>();
    let target = ScenePlacementAssetTarget::DEFAULT_CUBOID;
    let root = world.spawn((placement(target.clone()), Transform::IDENTITY, Visibility::Inherited)).id();
    assert!(!world.contains_resource::<BuiltinMeshBuilder>());
    assert!(spawn_builtin_placement_visual(&mut world.commands(), root, target));
    world.flush();
    assert!(builtin_placement_visual_ready(&world, root));
    let child = world.get::<Children>(root).unwrap()[0];
    let mesh = &world.get::<Mesh3d>(child).unwrap().0;
    assert!(world.resource::<Assets<Mesh>>().get(mesh).unwrap().attribute(ATTRIBUTE_AUTHORING_WIRE).is_some());
}

#[test]
#[ignore = "正式场景插件需要离屏 GPU，夹具只使用独占内存资产"]
fn real_subscene_collision_batch_exchanges_without_raw_query_leaks() {
    feathrise_scene_world::runtime_test_support::run_subscene_collision_adoption(GameScenePlugin);
}
