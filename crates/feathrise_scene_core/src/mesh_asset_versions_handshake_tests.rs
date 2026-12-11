//! 单 IO 线程上用真实 GLB 验证异步加载握手、背压和取消；不安装生产流程。

use super::*;
use bevy::{
    asset::{AssetApp, AssetEventSystems, AssetPath, AssetPlugin, LoadContext,
        io::{AssetSourceBuilder, embedded::EmbeddedAssetRegistry, memory::{Dir, MemoryAssetReader}}},
    gltf::{Gltf, GltfAssetLabel, GltfLoaderSettings, GltfPlugin, extensions::{ErasedGltfExtensionHandler, GltfExtensionHandler, GltfExtensionHandlers}, gltf},
    mesh::MeshVertexAttribute,
    platform::collections::HashMap,
    tasks::{IoTaskPool, TaskPoolBuilder, futures_lite::future},
    world_serialization::{WorldAsset, WorldSerializationPlugin},
};
use std::{collections::LinkedList, sync::{Arc, atomic::{AtomicUsize, Ordering}}, time::{Duration, Instant}};

enum Receipt { Scene(Handle<WorldAsset>), Mesh(Handle<Mesh>) }
struct Request { items: LinkedList<Receipt>, ack: async_channel::Sender<()> }

#[derive(Clone)]
struct Gate {
    requests: async_channel::Sender<Request>,
    cancel: async_channel::Receiver<()>,
    observed_cancel: Arc<AtomicUsize>,
}

impl Gate {
    async fn offer(&self, items: LinkedList<Receipt>) {
        let (ack, done) = async_channel::bounded(1);
        let request = Request { items, ack };
        let accepted = future::race(
            async { self.requests.send(request).await.is_ok() && done.recv().await.is_ok() },
            async { let _ = self.cancel.recv().await; false },
        ).await && !self.cancel.is_closed();
        if !accepted { self.observed_cancel.fetch_add(1, Ordering::Release); }
    }
}

#[derive(Resource)]
struct Driver {
    requests: async_channel::Receiver<Request>,
    cancel: async_channel::Sender<()>,
    current: Option<Request>,
    enabled: bool,
    retiring: bool,
    duplicate: bool,
    scene: Option<Handle<WorldAsset>>,
    meshes: LinkedList<Handle<Mesh>>,
}

#[derive(Clone)]
struct AsyncHook { gate: Gate, path: AssetPath<'static>, scene: Option<Handle<WorldAsset>>, prepared: bool }

impl GltfExtensionHandler for AsyncHook {
    fn dyn_clone(&self) -> Box<dyn ErasedGltfExtensionHandler> {
        Box::new(Self { gate: self.gate.clone(), path: self.path.clone(), scene: None, prepared: false })
    }

    fn on_root(&mut self, context: &mut LoadContext<'_>, source: &gltf::Gltf, _: &GltfLoaderSettings) {
        if context.path().without_label() == self.path && source.scenes().next().is_some() {
            self.scene = Some(context.get_label_handle::<WorldAsset>("Scene0"));
        }
    }

    async fn on_gltf_primitive(&mut self, context: &mut LoadContext<'_>, source: &gltf::Gltf,
        _: &gltf::Mesh<'_>, _: &gltf::Primitive<'_>, _: &[Vec<u8>],
        _: &HashMap<Box<str>, MeshVertexAttribute>, _: bool, _: bool, _: &mut Option<Mesh>) {
        if context.path().without_label() != self.path || self.prepared { return; }
        self.prepared = true;
        let mut items = LinkedList::new();
        if let Some(scene) = self.scene.take() { items.push_back(Receipt::Scene(scene)); }
        // 仅枚举元数据并预留标签，不复制网格或材质；等待时让出唯一 IO 工作者。
        for mesh in source.meshes() {
            for primitive in mesh.primitives() {
                if self.gate.cancel.is_closed() { return; }
                let label = GltfAssetLabel::Primitive { mesh: mesh.index(), primitive: primitive.index() }.to_string();
                items.push_back(Receipt::Mesh(context.get_label_handle::<Mesh>(label)));
            }
        }
        self.gate.offer(items).await;
    }
}

fn register_receipts(mut driver: ResMut<Driver>, meshes: Res<Assets<Mesh>>, worlds: Res<Assets<WorldAsset>>,
    mut mesh_versions: ResMut<MeshAssetVersions>, mut world_versions: ResMut<WorldAssetVersions>) {
    if !driver.enabled { return; }
    let Some(mut request) = driver.current.take().or_else(|| driver.requests.try_recv().ok()) else { return; };
    for _ in 0..128 {
        let Some(item) = request.items.pop_front() else { break; };
        match item {
            Receipt::Scene(handle) => {
                if worlds.contains(handle.id()) || world_versions.watched.contains_key(&handle.id()) {
                    driver.duplicate = true; driver.cancel.close(); break;
                }
                world_versions.watch(handle.id());
                driver.scene = Some(handle);
            }
            Receipt::Mesh(handle) => {
                if meshes.contains(handle.id()) || mesh_versions.watched.contains_key(&handle.id()) {
                    driver.duplicate = true; driver.cancel.close(); break;
                }
                mesh_versions.watch(handle.id());
                driver.meshes.push_back(handle);
            }
        }
    }
    if request.items.is_empty() { let _ = request.ack.try_send(()); }
    else { driver.current = Some(request); }
}

fn retire_receipts(mut driver: ResMut<Driver>, mut meshes: ResMut<MeshAssetVersions>,
    mut worlds: ResMut<WorldAssetVersions>) {
    if !driver.retiring { return; }
    if driver.current.is_none() { driver.current = driver.requests.try_recv().ok(); }
    for _ in 0..128 {
        if let Some(request) = driver.current.as_mut() && request.items.pop_front().is_some() { continue; }
        let Some(handle) = driver.meshes.pop_front() else { break; };
        meshes.unwatch(handle.id());
    }
    if driver.current.as_ref().is_some_and(|request| request.items.is_empty()) { driver.current = None; }
    if driver.meshes.is_empty() && let Some(handle) = driver.scene.take() { worlds.unwatch(handle.id()); }
}

fn fixture_app(enabled: bool, count: usize) -> (App, Arc<AtomicUsize>) {
    let (sender, requests) = async_channel::bounded(1);
    let (cancel, cancelled) = async_channel::bounded(1);
    let observed = Arc::new(AtomicUsize::new(0));
    let gate = Gate { requests: sender, cancel: cancelled, observed_cancel: observed.clone() };
    let mut app = App::new();
    let other = Dir::default();
    other.insert_asset(std::path::Path::new("handoff-proof/model.glb"),
        super::gltf_tests::glb_fixture_with_primitives(1));
    app.register_asset_source("other", AssetSourceBuilder::new(move || Box::new(MemoryAssetReader { root: other.clone() })));
    app.add_plugins((MinimalPlugins, AssetPlugin::default(), WorldSerializationPlugin, GltfPlugin::default()))
        .init_asset::<Mesh>().init_asset::<Image>().init_asset::<StandardMaterial>()
        .init_asset::<AnimationClip>().init_asset::<bevy::mesh::skinning::SkinnedMeshInverseBindposes>()
        .insert_resource(Driver { requests, cancel, current: None, enabled, retiring: false,
            duplicate: false, scene: None, meshes: LinkedList::new() });
    install(&mut app);
    install_world_assets(&mut app);
    app.world().resource::<GltfExtensionHandlers>().0.try_write().unwrap()
        .push(Box::new(AsyncHook { gate, path: "embedded://handoff-proof/model.glb".into(), scene: None, prepared: false }));
    app.add_systems(PostUpdate, (register_receipts, retire_receipts).chain().after(AssetEventSystems));
    app.finish();
    app.cleanup();
    let path = std::path::PathBuf::from("handoff-proof/model.glb");
    app.world().resource::<EmbeddedAssetRegistry>().insert_asset(path.clone(), &path,
        super::gltf_tests::glb_fixture_with_primitives(count));
    (app, observed)
}

fn fixture(enabled: bool, count: usize) -> (App, Arc<AtomicUsize>, Handle<Gltf>) {
    let (app, observed) = fixture_app(enabled, count);
    let root = app.world().resource::<AssetServer>().load("embedded://handoff-proof/model.glb");
    (app, observed, root)
}

#[test]
fn async_gltf_handshake_yields_the_only_io_worker_and_retires_by_budget() {
    IoTaskPool::get_or_init(|| TaskPoolBuilder::new().num_threads(1).build());
    assert_eq!(IoTaskPool::get().thread_num(), 1, "此专项必须在独立进程运行");
    let (mut app, observed, blocked) = fixture(false, 1);
    let server = app.world().resource::<AssetServer>().clone();
    let unrelated_path = std::path::PathBuf::from("handoff-proof/unrelated.glb");
    app.world().resource::<EmbeddedAssetRegistry>().insert_asset(unrelated_path.clone(), &unrelated_path,
        super::gltf_tests::glb_fixture_with_primitives(1));
    // 相同路径但来源不同、相同来源但路径不同，均不得被候选握手拦截。
    let other: Handle<Gltf> = server.load("other://handoff-proof/model.glb");
    let unrelated: Handle<Gltf> = server.load("embedded://handoff-proof/unrelated.glb");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        app.update();
        if !app.world().resource::<Driver>().requests.is_empty()
            && server.is_loaded_with_dependencies(other.id())
            && server.is_loaded_with_dependencies(unrelated.id()) { break; }
        assert!(Instant::now() < deadline, "候选等待时无关 GLB 未能使用唯一 IO 工作者");
        std::thread::yield_now();
    }
    assert!(!server.is_loaded_with_dependencies(blocked.id()));
    app.world_mut().resource_mut::<Driver>().cancel.close();
    while observed.load(Ordering::Acquire) == 0 {
        app.update();
        assert!(Instant::now() < deadline, "取消未唤醒异步加载器");
        std::thread::yield_now();
    }
    drop(app);

    const COUNT: usize = 1_025;
    let (mut app, _, root) = fixture(true, COUNT);
    let server = app.world().resource::<AssetServer>().clone();
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        app.update();
        if server.is_loaded_with_dependencies(root.id()) { break; }
        assert!(Instant::now() < deadline, "大批 GLB 回执未完成登记");
        std::thread::yield_now();
    }
    let driver = app.world().resource::<Driver>();
    assert!(driver.scene.is_some() && !driver.duplicate);
    assert_eq!(driver.meshes.len(), COUNT);
    assert!(driver.meshes.iter().all(|handle| app.world().resource::<Assets<Mesh>>().contains(handle.id())));
    app.world_mut().resource_mut::<Driver>().retiring = true;
    let mut previous = COUNT;
    loop {
        app.update();
        let driver = app.world().resource::<Driver>();
        let remaining = driver.meshes.len();
        assert!(previous - remaining <= 128);
        if remaining == 0 && driver.scene.is_none() { break; }
        previous = remaining;
        assert!(Instant::now() < deadline, "监听未按预算退休");
    }
    assert!(app.world().resource::<MeshAssetVersions>().watched.is_empty());
}

#[test]
fn asynchronous_handshake_rejects_or_deduplicates_real_dual_requests() {
    IoTaskPool::get_or_init(|| TaskPoolBuilder::new().num_threads(1).build());
    assert_eq!(IoTaskPool::get().thread_num(), 1, "此专项必须在独立进程运行");
    let (mut app, _, root) = fixture(true, 1);
    let server = app.world().resource::<AssetServer>().clone();
    let scene: Handle<WorldAsset> = server.load("embedded://handoff-proof/model.glb#Scene0");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        app.update();
        let driver = app.world().resource::<Driver>();
        if driver.duplicate || (server.is_loaded_with_dependencies(root.id())
            && server.is_loaded_with_dependencies(scene.id())) { break; }
        assert!(Instant::now() < deadline, "双请求未完成或安全拒绝");
        std::thread::yield_now();
    }
    let driver = app.world().resource::<Driver>();
    if driver.duplicate {
        assert!(driver.cancel.is_closed(), "重复来源必须取消候选");
    } else {
        assert_eq!(driver.meshes.len(), 1);
        assert_eq!(driver.scene.as_ref().map(Handle::id), Some(scene.id()));
    }
}

#[test]
fn cancelling_a_partially_registered_large_gltf_drains_receipts_by_budget() {
    IoTaskPool::get_or_init(|| TaskPoolBuilder::new().num_threads(1).build());
    assert_eq!(IoTaskPool::get().thread_num(), 1, "此专项必须在独立进程运行");
    const COUNT: usize = 1_025;
    let (mut app, observed, _root) = fixture(true, COUNT);
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        app.update();
        let driver = app.world().resource::<Driver>();
        if !driver.meshes.is_empty() && driver.current.is_some() { break; }
        assert!(Instant::now() < deadline, "没有到达大批回执中途");
        std::thread::yield_now();
    }
    {
        let mut driver = app.world_mut().resource_mut::<Driver>();
        driver.enabled = false;
        driver.retiring = true;
        driver.cancel.close();
    }
    let mut previous = {
        let driver = app.world().resource::<Driver>();
        driver.meshes.len() + driver.current.as_ref().map_or(0, |request| request.items.len())
    };
    loop {
        app.update();
        let driver = app.world().resource::<Driver>();
        let remaining = driver.meshes.len() + driver.current.as_ref().map_or(0, |request| request.items.len());
        assert!(previous - remaining <= 128, "关闭期间回执只能按预算归还");
        if remaining == 0 && driver.scene.is_none() && observed.load(Ordering::Acquire) != 0 { break; }
        previous = remaining;
        assert!(Instant::now() < deadline, "取消后加载或退休未完成");
        std::thread::yield_now();
    }
    assert!(app.world().resource::<MeshAssetVersions>().watched.is_empty());
}

include!("mesh_asset_versions_handshake_extra_tests.rs");
include!("mesh_asset_versions_scene_first_probe.rs");
include!("mesh_asset_versions_root_first_probe.rs");
