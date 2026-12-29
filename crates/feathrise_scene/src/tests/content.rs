//! 旧场景插件和直接读取数据的宿主必须看到同一套反射类型、资产与目录。

use bevy::{ecs::reflect::AppTypeRegistry, prelude::*, reflect::TypePath};
use feathrise_scene_content as data;
use feathrise_scene_content_facade as legacy;

#[test]
fn scene_content_keeps_original_reflection_and_loader_paths() {
    use std::any::TypeId;

    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default(), legacy::SceneContentPlugin));
    // 用旧场景保存的完整路径查真实注册表。仅比较两侧重导出的 Rust 类型无法发现路径失效。
    let registry = app.world().resource::<AppTypeRegistry>().read();
    for (path, id) in [
        ("humanoid::retarget::snapshot::Skeleton", TypeId::of::<data::humanoid::retarget::Skeleton>()),
        ("rig::source::RigLayout", TypeId::of::<data::rig::RigLayout>()),
    ] {
        let name = format!("feathrise_scene_content::{path}");
        assert_eq!(registry.get_with_type_path(&name).map(|ty| ty.type_id()), Some(id), "{name}");
    }
    assert_eq!(data::SparseHeightManifestAsset::type_path(), "feathrise_scene_content::sparse_height::assets::SparseHeightManifestAsset");
    assert_eq!(legacy::SceneSurfaceSourceLoader::type_path(), "feathrise_scene_content::surface_crater::SceneSurfaceSourceLoader");
}

#[test]
fn scene_content_plugin_publishes_to_direct_data_readers() {
    use bevy::asset::io::{AssetSourceBuilder, AssetSourceId, memory::{Dir, MemoryAssetReader}};
    use std::{path::Path, time::{Duration, Instant}};

    let files = Dir::default();
    files.insert_asset(Path::new(data::SCENE_CATALOG_ASSET_PATH), br#"{"schema_version":2,"scenes":[]}"#.to_vec());
    files.insert_asset(Path::new("weights.rgba8"), vec![11_u8, 22, 33, 44]);
    let mut app = App::new();
    app.register_asset_source(AssetSourceId::Default, AssetSourceBuilder::new(move || {
        Box::new(MemoryAssetReader { root: files.clone() })
    }));
    app.add_plugins((MinimalPlugins, AssetPlugin::default(), legacy::SceneContentPlugin));
    app.finish();
    app.cleanup();

    // 经过真实加载器和目录采用系统，不能直接写入 Assets 或预填注册表来绕开类型不一致。
    let weights: Handle<data::SceneSurfaceSourceAsset> =
        app.world().resource::<AssetServer>().load::<legacy::SceneSurfaceSourceAsset>("weights.rgba8");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        app.update();
        let registry = app.world().resource::<data::SceneContentRegistry>();
        assert!(registry.last_error.is_none(), "{:?}", registry.last_error);
        if registry.revision > 0
            && let Some(source) = app.world().resource::<Assets<data::SceneSurfaceSourceAsset>>().get(&weights)
        {
            assert_eq!(source.bytes().as_ref(), &[11, 22, 33, 44]);
            let catalogs = app.world().resource::<Assets<legacy::SceneCatalogAsset>>();
            assert!(catalogs.get(&registry.catalog).unwrap().scenes.is_empty());
            return;
        }
        assert!(Instant::now() < deadline, "目录修订 {}，地表加载状态 {:?}",
            registry.revision, app.world().resource::<AssetServer>().get_load_state(&weights));
        std::thread::sleep(Duration::from_millis(1));
    }
}
