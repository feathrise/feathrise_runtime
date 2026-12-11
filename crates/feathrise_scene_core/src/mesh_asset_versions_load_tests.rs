//! 用真实 AssetServer 加载标签场景，验证首次依赖就绪事件进入同一资产屏障。

use super::*;
use bevy::{asset::{AssetLoader, AssetPlugin, LoadContext, io::{Reader, embedded::EmbeddedAssetRegistry}},
    ecs::change_detection::DetectChanges, world_serialization::WorldSerializationPlugin};

#[derive(Asset, TypePath)]
struct ProbeRoot {
    #[dependency]
    scene: Handle<WorldAsset>,
}

#[derive(TypePath)]
struct ProbeLoader;

impl AssetLoader for ProbeLoader {
    type Asset = ProbeRoot;
    type Settings = ();
    type Error = std::io::Error;

    async fn load(&self, _: &mut dyn Reader, _: &(), context: &mut LoadContext<'_>) -> Result<ProbeRoot, Self::Error> {
        let scene = context.add_labeled_asset("Scene0", WorldAsset::new(World::new()));
        Ok(ProbeRoot { scene })
    }

    fn extensions(&self) -> &[&str] { &["world-proof"] }
}

#[test]
fn real_asset_server_delivers_first_labeled_world_dependencies_before_freezing() {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default(), WorldSerializationPlugin))
        .init_asset::<ProbeRoot>().register_asset_loader(ProbeLoader);
    install_world_assets(&mut app);
    let path = std::path::PathBuf::from("world-proof/model.world-proof");
    app.world().resource::<EmbeddedAssetRegistry>().insert_asset(path.clone(), &path, b"fixture".as_slice());
    let server = app.world().resource::<AssetServer>().clone();
    let root: Handle<ProbeRoot> = server.load("embedded://world-proof/model.world-proof");
    let scene: Handle<WorldAsset> = server.load("embedded://world-proof/model.world-proof#Scene0");
    // 先登记标签句柄，再让真正的 AssetServer 发布 Added 和 LoadedWithDependencies。
    app.world_mut().resource_mut::<WorldAssetVersions>().watch(scene.id());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        app.update();
        let tick = app.world().get_resource_ref::<Assets<WorldAsset>>().unwrap().last_changed();
        let versions = app.world().resource::<WorldAssetVersions>();
        if server.is_loaded_with_dependencies(root.id()) && versions.dependencies_loaded(scene.id())
            && versions.caught_up_notified(tick, app.world().resource::<Messages<AssetEvent<WorldAsset>>>()) { break; }
        assert!(std::time::Instant::now() < deadline, "真实标签场景未完成依赖事件收口");
        std::thread::yield_now();
    }
    assert_eq!(app.world().resource::<Assets<ProbeRoot>>().get(&root).unwrap().scene, scene);
    assert!(app.world().resource::<Assets<WorldAsset>>().contains(scene.id()));
    let versions = app.world().resource::<WorldAssetVersions>();
    assert!(versions.pair(scene.id(), scene.id()).is_some());
    assert!(versions.content_pair(scene.id(), scene.id()).is_some());
}
