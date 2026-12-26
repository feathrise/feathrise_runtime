//! 内存内真实 GLB 加载与控制器采用流程，事件、骨架和步幅测试共用。
use super::*;
use bevy::{
    asset::io::{AssetSourceBuilder, AssetSourceId, memory::{Dir, MemoryAssetReader}},
    gltf::{GltfPlugin, gltf::binary::{Glb, Header}},
    mesh::MeshPlugin, transform::TransformPlugin, world_serialization::WorldAsset,
};

pub(super) fn load_glb(document: serde_json::Value, binary: Vec<u8>) -> (App, Handle<Gltf>) {
    let bytes = Glb {
        header: Header { magic: *b"glTF", version: 2, length: 0 },
        json: serde_json::to_vec(&document).unwrap().into(), bin: Some(binary.into()),
    }.to_vec().unwrap();
    let files = Dir::default();
    files.insert_asset(std::path::Path::new("motion.glb"), bytes);
    let mut app = App::new();
    app.register_asset_source(AssetSourceId::Default, AssetSourceBuilder::new(move || {
        Box::new(MemoryAssetReader { root: files.clone() })
    })).add_plugins((MinimalPlugins, AssetPlugin::default(), TransformPlugin, MeshPlugin, GltfPlugin::default(),
        AnimationPlugin, AnimationControllerPlugin))
        .init_asset::<WorldAsset>().init_asset::<StandardMaterial>().init_asset::<Image>();
    app.finish();
    app.cleanup();
    // 工作台先采用模型，再把同一路径的动作绑定到它。二次读取任何失去强引用的标签
    // 都会让 Bevy 重载父 Gltf，视口因此销毁刚挂上控制器的角色并重复进入准备阶段。
    let model = app.world().resource::<AssetServer>().load::<Gltf>("motion.glb");
    let deadline = Instant::now() + Duration::from_secs(8);
    while app.world().resource::<Assets<Gltf>>().get(&model).is_none() {
        app.update();
        assert!(Instant::now() < deadline, "真实预览模型未能就绪");
        std::thread::yield_now();
    }
    for _ in 0..4 { app.update(); }
    (app, model)
}

pub(super) fn bind(app: &mut App, player: Entity, definition: ControllerDefinition, overlays: &[(LayerKind, String)]) -> Entity {
    let world = app.world_mut();
    let controller = world.resource_mut::<Assets<ControllerAsset>>().add(ControllerAsset::new(definition).unwrap());
    let mut inputs = ControllerInputs::default();
    inputs.set_paused(true);
    inputs.set_overlays(overlays);
    let actor = world.spawn((ControllerBinding::new(controller, player), inputs)).id();
    let deadline = Instant::now() + Duration::from_secs(8);
    while !app.world().get::<ControllerStatus>(actor).unwrap().ready() {
        app.update();
        let status = app.world().get::<ControllerStatus>(actor).unwrap();
        assert!(status.error.is_none() && Instant::now() < deadline, "{status:?}");
        std::thread::yield_now();
    }
    actor
}
