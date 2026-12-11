//! 验证原生 glTF 加载钩子、标签 Mesh 发布和同帧资源事件的真实次序。

use super::*;
use bevy::{
    asset::{AssetApp, AssetEventSystems, AssetPlugin, LoadContext, io::embedded::EmbeddedAssetRegistry},
    gltf::{Gltf, GltfMesh, GltfPlugin, extensions::{ErasedGltfExtensionHandler, GltfExtensionHandler, GltfExtensionHandlers}, gltf},
    world_serialization::{WorldAsset, WorldSerializationPlugin},
};
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct Evidence {
    generated: Vec<(String, AssetId<Mesh>)>,
    events: Vec<(AssetId<Mesh>, &'static str)>,
    registered: Vec<AssetId<Mesh>>,
    unregistered_added: usize,
    changed: bool,
}

#[derive(Resource, Clone)]
struct Probe { evidence: Arc<Mutex<Evidence>>, mutate: bool }

#[derive(Clone)]
struct SourceHook(Arc<Mutex<Evidence>>);

impl GltfExtensionHandler for SourceHook {
    fn dyn_clone(&self) -> Box<dyn ErasedGltfExtensionHandler> { Box::new(self.clone()) }

    fn on_gltf_mesh(&mut self, context: &mut LoadContext<'_>, _: &gltf::Mesh, mesh: Handle<GltfMesh>) {
        // Bevy 完成标准转换、补法线和压缩后，标签资产仍由本次加载上下文独占。
        let gltf_mesh = context.get_labeled_by_id(&mesh).unwrap().get::<GltfMesh>().unwrap();
        let mut evidence = self.0.lock().unwrap();
        for primitive in &gltf_mesh.primitives {
            let generated = context.get_labeled_by_id(&primitive.mesh).unwrap().get::<Mesh>().unwrap();
            assert_eq!(generated.count_vertices(), 3);
            evidence.generated.push((context.path().path().to_string_lossy().into_owned(), primitive.mesh.id()));
        }
    }
}

fn register_and_optionally_modify(probe: Res<Probe>, mut assets: ResMut<Assets<Mesh>>,
    mut versions: ResMut<MeshAssetVersions>) {
    let mut evidence = probe.evidence.lock().unwrap();
    let Some((_, id)) = evidence.generated.iter().find(|(path, id)| path.ends_with("target.glb")
        && !evidence.registered.contains(id) && assets.get(*id).is_some()).cloned() else { return; };
    versions.watch(id);
    evidence.registered.push(id);
    if probe.mutate && !evidence.changed {
        // 首条 Added 送出前通过正式 Assets API 写同一句柄，验证两条事件顺序。
        assets.get_mut(id).unwrap().insert_attribute(Mesh::ATTRIBUTE_COLOR, vec![[0.1, 0.2, 0.3, 1.0]; 3]);
        evidence.changed = true;
    }
}

fn record_real_events(probe: Res<Probe>, mut messages: MessageReader<AssetEvent<Mesh>>) {
    let mut evidence = probe.evidence.lock().unwrap();
    for event in messages.read() {
        if let AssetEvent::Added { id } = *event && !evidence.registered.contains(&id) {
            evidence.unregistered_added += 1;
        }
        let item = match *event {
            AssetEvent::Added { id } => Some((id, "added")),
            AssetEvent::Modified { id } => Some((id, "modified")),
            _ => None,
        };
        if let Some(item) = item { evidence.events.push(item); }
    }
}

pub(super) fn glb_fixture_with_primitives(count: usize) -> Vec<u8> {
    let primitives = std::iter::repeat_n(r#"{"attributes":{"POSITION":0}}"#, count).collect::<Vec<_>>().join(",");
    let mut json = format!(r#"{{"asset":{{"version":"2.0"}},"scene":0,"scenes":[{{"nodes":[0]}}],"nodes":[{{"mesh":0}}],"meshes":[{{"primitives":[{primitives}]}}],"buffers":[{{"byteLength":36}}],"bufferViews":[{{"buffer":0,"byteLength":36}}],"accessors":[{{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[1,1,0]}}]}}"#).into_bytes();
    json.resize(json.len().next_multiple_of(4), b' ');
    let mut bytes = b"glTF".to_vec();
    bytes.extend(2_u32.to_le_bytes());
    bytes.extend((28_u32 + json.len() as u32 + 36).to_le_bytes());
    bytes.extend((json.len() as u32).to_le_bytes());
    bytes.extend(b"JSON");
    bytes.extend(json);
    bytes.extend(36_u32.to_le_bytes());
    bytes.extend(b"BIN\0");
    for value in [0.0_f32, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0] {
        bytes.extend(value.to_le_bytes());
    }
    bytes
}

fn glb_fixture() -> Vec<u8> { glb_fixture_with_primitives(1) }

#[test]
fn real_gltf_primitive_hook_precedes_added_and_same_frame_modified() {
    for mutate in [false, true] {
        let probe = Probe { evidence: Arc::default(), mutate };
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default(), WorldSerializationPlugin, GltfPlugin::default()))
            .init_asset::<Mesh>().init_asset::<Image>().init_asset::<StandardMaterial>()
            .init_asset::<AnimationClip>().init_asset::<bevy::mesh::skinning::SkinnedMeshInverseBindposes>()
            .insert_resource(probe.clone());
        install(&mut app);
        app.world().resource::<GltfExtensionHandlers>().0.try_write().unwrap()
            .push(Box::new(SourceHook(probe.evidence.clone())));
        app.add_systems(PostUpdate, register_and_optionally_modify.before(AssetEventSystems))
            .add_systems(PostUpdate, record_real_events.after(AssetEventSystems));
        app.finish();
        app.cleanup();
        let registry = app.world().resource::<EmbeddedAssetRegistry>();
        for name in ["target.glb", "unrelated.glb"] {
            let path = std::path::PathBuf::from(format!("world-version-proof/{name}"));
            registry.insert_asset(path.clone(), &path, glb_fixture());
        }
        let server = app.world().resource::<AssetServer>().clone();
        let target: Handle<Gltf> = server.load("embedded://world-version-proof/target.glb");
        let target_scene: Handle<WorldAsset> = server.load("embedded://world-version-proof/target.glb#Scene0");
        let unrelated: Handle<Gltf> = server.load("embedded://world-version-proof/unrelated.glb");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            app.update();
            let evidence = probe.evidence.lock().unwrap();
            let complete = evidence.registered.first().is_some_and(|id|
                evidence.events.iter().any(|event| event == &(*id, "added"))
                    && (!mutate || evidence.events.iter().any(|event| event == &(*id, "modified"))));
            if complete && server.is_loaded_with_dependencies(target.id())
                && server.is_loaded_with_dependencies(target_scene.id())
                && server.is_loaded_with_dependencies(unrelated.id()) { break; }
            assert!(std::time::Instant::now() < deadline, "真实 glTF 标签或事件尚未产生");
            drop(evidence);
            std::thread::yield_now();
        }
        for _ in 0..5 { app.update(); }
        let (id, other, relevant) = {
            let evidence = probe.evidence.lock().unwrap();
            let id = evidence.registered[0];
            let relevant: Vec<_> = evidence.events.iter().filter_map(|(event_id, kind)| (*event_id == id).then_some(*kind)).collect();
            let other = evidence.generated.iter().find_map(|(path, other)|
                (path.ends_with("unrelated.glb") && *other != id).then_some(*other)).unwrap();
            (id, other, relevant)
        };
        assert_eq!(relevant.first(), Some(&"added"), "原生加载首先发布 Added");
        if mutate { assert!(relevant.iter().position(|event| *event == "modified").is_some_and(|index| index > 0)); }
        println!("mutate={mutate} root_and_scene_events={relevant:?}");
        let before = app.world().resource::<MeshAssetVersions>().pair(id, id).unwrap();
        app.world_mut().resource_mut::<Assets<Mesh>>().get_mut(other).unwrap()
            .insert_attribute(Mesh::ATTRIBUTE_COLOR, vec![[0.9, 0.8, 0.7, 1.0]; 3]);
        app.update();
        assert_eq!(app.world().resource::<MeshAssetVersions>().pair(id, id), Some(before),
            "无关 GLB 的真实 Mesh 修改不能撤销目标来源");
    }
}

#[test]
fn real_gltf_burst_requires_registration_before_native_added_batch() {
    const COUNT: usize = 1_025;
    let probe = Probe { evidence: Arc::default(), mutate: false };
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default(), WorldSerializationPlugin, GltfPlugin::default()))
        .init_asset::<Mesh>().init_asset::<Image>().init_asset::<StandardMaterial>()
        .init_asset::<AnimationClip>().init_asset::<bevy::mesh::skinning::SkinnedMeshInverseBindposes>()
        .insert_resource(probe.clone());
    install(&mut app);
    app.world().resource::<GltfExtensionHandlers>().0.try_write().unwrap()
        .push(Box::new(SourceHook(probe.evidence.clone())));
    app.add_systems(PostUpdate, register_and_optionally_modify.before(AssetEventSystems))
        .add_systems(PostUpdate, record_real_events.after(AssetEventSystems));
    app.finish();
    app.cleanup();
    let path = std::path::PathBuf::from("world-version-proof/target.glb");
    app.world().resource::<EmbeddedAssetRegistry>().insert_asset(path.clone(), &path, glb_fixture_with_primitives(COUNT));
    let server = app.world().resource::<AssetServer>().clone();
    let root: Handle<Gltf> = server.load("embedded://world-version-proof/target.glb");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        app.update();
        let evidence = probe.evidence.lock().unwrap();
        if server.is_loaded_with_dependencies(root.id()) && evidence.events.iter().filter(|(_, event)| *event == "added").count() >= COUNT { break; }
        assert!(std::time::Instant::now() < deadline, "大批真实标签 Mesh 尚未发布");
        drop(evidence);
        std::thread::yield_now();
    }
    let evidence = probe.evidence.lock().unwrap();
    assert_eq!(evidence.generated.len(), COUNT);
    assert!(evidence.unregistered_added > 0,
        "同一原生事件批次内生成多个句柄时，发布后才逐帧登记会漏掉首个 Added");
}
