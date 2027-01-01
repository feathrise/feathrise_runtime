//! 旧游戏扩展路径只兼容往返；普通场景装配不请求或重写角色文件。
use super::*;

#[test]
fn legacy_character_path_round_trips_without_loading_private_asset() {
    let path = "scenes/MAP#legacy/characters.scene_characters.json";
    let entry: SceneCatalogEntry = serde_json::from_value(serde_json::json!({
        "id": "MAP-legacy", "display_name": "旧扩展场景", "folder": "scenes/MAP#legacy/", "placements_glb": true,
        "surface_path": "scenes/MAP#legacy/地表#1.scene_surface.json",
        "vegetation_path": "scenes/MAP#legacy/植被#2.scene_vegetation.json",
        "water_path": "scenes/MAP#legacy/水#3.scene_water.json",
        "boundary_path": "scenes/MAP#legacy/边界#4.scene_boundaries.json",
        "published": true, "characters_path": path
    })).unwrap();
    let reopened: SceneCatalogEntry = serde_json::from_slice(&serde_json::to_vec(&entry).unwrap()).unwrap();
    assert_eq!(reopened.characters_path.as_deref(), Some(path));

    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default(), SceneContentPlugin));
    app.update(); // 原公共Startup只创建目录及预设请求，不存在游戏角色加载器。
    let catalog = app.world_mut().resource_mut::<Assets<SceneCatalogAsset>>().add(SceneCatalogAsset {
        schema_version: SCENE_SCHEMA_VERSION, scenes: vec![reopened],
    });
    app.world_mut().resource_mut::<SceneContentRegistry>().catalog = catalog.clone();
    app.world_mut().write_message(AssetEvent::<SceneCatalogAsset>::Added { id: catalog.id() });
    app.update();
    let registry = app.world().resource::<SceneContentRegistry>();
    let handles = registry.handles(&entry.id).unwrap();
    assert_eq!(handles.characters_path.as_deref(), Some(path));
    assert!(app.world().resource::<AssetServer>().get_path_ids(std::path::PathBuf::from(path)).is_empty());
    // 真实目录装配必须保留每一个井号，只有显式申请场景动画时才附加标签。
    for (actual, expected) in [
        (handles.manifest.path(), entry.manifest_path()),
        (handles.portals.path(), entry.portals_path()),
        (handles.placements.path(), entry.placements_path()),
        (handles.surface.as_ref().unwrap().path(), entry.surface_path.clone().unwrap()),
        (handles.vegetation.as_ref().unwrap().path(), entry.vegetation_path.clone().unwrap()),
        (handles.water.as_ref().unwrap().path(), entry.water_path.clone().unwrap()),
        (handles.boundaries.as_ref().unwrap().path(), entry.boundary_path.clone().unwrap()),
    ] {
        let actual = actual.unwrap();
        assert_eq!(actual.path(), std::path::Path::new(&expected));
        assert_eq!(actual.label(), None);
    }
    let animation = SceneMotionAsset::placement_path(&handles.placements).unwrap();
    assert_eq!(animation.path(), std::path::Path::new(&entry.placements_path()));
    assert_eq!(animation.label(), Some(SceneMotionAsset::ASSET_LABEL));
    assert_eq!(SceneMotionPreviewSource::from_glb(entry.id.clone(), &entry.placements_path()).unwrap().path, animation);
}

#[test]
fn legacy_scene_without_character_extension_does_not_gain_one_on_save() {
    let entry: SceneCatalogEntry = serde_json::from_str(
        r#"{"id":"MAP-empty","display_name":"空场景","folder":"scenes/MAP-empty/"}"#,
    ).unwrap();
    assert!(entry.characters_path.is_none());
    assert!(serde_json::to_value(entry).unwrap().get("characters_path").is_none());
}
