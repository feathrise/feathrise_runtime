//! 用旧调用路径验证真实插件装配、实例就绪和未装插件的内置模型预览。

mod content;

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
        assert!(app.world().contains_resource::<feathrise_scene_world::SourceGroundSolver>());
        // 兼容入口必须安装真正的源节点组件，即使场景与角色插件的安装顺序交换。
        let registry = app.world().resource::<bevy::ecs::reflect::AppTypeRegistry>();
        assert!(registry.read().get_with_type_path(
            "feathrise_scene::shared::placement_data::source_mesh_properties::SourceMeshProperties"
        ).is_some());
        assert!(app.is_plugin_added::<AnimationControllerPlugin>());
        feathrise_character::character_animation::AnimationControllerPlugin::install(&mut app);
        assert_eq!(app.get_added_plugins::<AnimationControllerPlugin>().len(), 1);
        assert_eq!(app.get_added_plugins::<feathrise_scene_content_facade::SceneContentPlugin>().len(), 1);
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
fn scene_terrain_methods_keep_one_surface_identity_without_a_physics_collider() {
    use crate::{TerrainObjectQueries as Queries, paint_surface::PaintSurfaceSnapshot};
    use bevy::ecs::system::RunSystemOnce;
    use feathrise_scene_content::{SceneInstanceId, SceneInstancePath, SceneTerrainBinding, TerrainId};

    // 直接从原场景入口按类型调用。仅靠自动解引用，方法语法仍能编译，已有函数指针却会失效。
    let (mut world, scene) = feathrise_scene_world::runtime_test_support::paint_query_fixture();
    world.run_system_once(move |queries: Queries| {
        let id = TerrainId::parse("volume").unwrap();
        let path = SceneInstancePath::root(scene.clone()).terrain(id.clone());
        let binding = SceneTerrainBinding::capture(id.clone(), default(), default()).unwrap();
        type Lookup<'w, 's> = fn(&Queries<'w, 's>, &SceneId, &TerrainId) -> Option<Entity>;
        let lookup: Lookup<'_, '_> = Queries::instance;
        let entity = lookup(&queries, &scene, &id).unwrap();
        let (source, object, _) = Queries::instance_source(&queries, &scene, &id).unwrap();
        assert_eq!((source, &object.id), (entity, &id));
        assert!(Queries::ground_epoch(&queries, &scene).is_some());
        assert!(Queries::binding_pose(&queries, &scene, None, &binding).is_ok());
        let missing = SceneInstanceId::parse("missing").unwrap();
        assert!(Queries::subscene_instance(&queries, &scene, &missing).is_none());
        assert!(Queries::next_instance(&queries, None).is_none());
        assert!(!Queries::collision_is_ready(&queries, &scene, &id));
        assert!(Queries::render_mesh(&queries, &scene, &id).is_none());
        assert!(Queries::root_render_mesh(&queries, &scene).is_none());

        let (terrain, ray): (_, TerrainObjectRaySnapshot) = Queries::snapshot(&queries, entity, &scene).unwrap();
        let (definition, _, version) = Queries::snapshot_versioned(&queries, entity, &scene).unwrap();
        let paint: PaintSurfaceSnapshot = Queries::paint_surface_snapshot(&queries, &path).unwrap();
        assert!(Queries::is_surface_current(&queries, &scene, &version));
        assert_eq!(terrain, definition.id);
        assert_eq!(paint.instance_path, path);
        assert_eq!(paint.geometry_revision, version.geometry_revision());
        let origin = Vec3::Y * 4.;
        let hit = paint.ray_surface(origin, Vec3::NEG_Y, 10.).unwrap();
        assert_eq!(ray.ray(origin, Vec3::NEG_Y), Some(hit.position));

        #[cfg(feature = "test_panel")]
        assert!(Queries::voxel_diagnostic_snapshot(&queries, &scene, &id).is_some());
        #[cfg(feature = "author_view")]
        assert!(Queries::height_render_entity(&queries, &scene, &TerrainId::parse("height").unwrap()).is_none());
    }).unwrap();
}

#[test]
fn scene_save_checks_the_real_collision_budget_without_an_app() {
    use feathrise_scene_content::{SceneCollisionLod, SparseHeightSpec, validate_collision_lods};

    let spec = SparseHeightSpec::new([-1024.; 2], [1024.; 2], 1., -8., 16.).unwrap();
    let lod = |radius| [SceneCollisionLod { max_distance_meters: radius, spacing_multiplier: 1 }];
    crate::validate_layered_collision_settings(&spec, &lod(2.)).unwrap();
    // 距离和倍率合法，但按一米格覆盖千米半径会超出实际窗口预算。只校验字段会误放行。
    validate_collision_lods(&lod(1000.), &spec).unwrap();
    let error = crate::validate_layered_collision_settings(&spec, &lod(1000.)).unwrap_err();
    assert!(error.contains("预算"), "{error}");
}

#[test]
fn scene_volume_signature_distinguishes_extent_and_spacing() {
    use feathrise_terrain::volume::sparse::paged::VolumeDisplayLod;

    let signature = |extent, spacing| {
        crate::volume_lod_signature(&[VolumeDisplayLod {
            outer_half_extent_meters: extent,
            spacing_meters: spacing,
        }])
    };
    assert_eq!(crate::volume_lod_signature(&[]), 0);
    assert_ne!(signature(8., 1.), 0);
    assert_ne!(signature(8., 1.), signature(16., 1.));
    assert_ne!(signature(8., 1.), signature(8., 2.));
}

#[test]
#[ignore = "正式场景插件需要离屏 GPU，夹具只使用独占内存资产"]
fn real_subscene_collision_batch_exchanges_without_raw_query_leaks() {
    feathrise_scene_world::runtime_test_support::run_subscene_collision_adoption(GameScenePlugin);
}
