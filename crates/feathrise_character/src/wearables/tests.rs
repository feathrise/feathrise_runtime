//! 从内存 GLB 走真实加载、WorldInstance 和独立染色，检查服装没有引入另一副骨架。

use super::*;
use bevy::{
    asset::io::{AssetSourceBuilder, AssetSourceId, memory::{Dir, MemoryAssetReader}},
    gltf::{GltfPlugin, GltfMaterial, gltf::{self, binary::{Glb, Header}},
        extensions::{GltfExtensionHandler, ErasedGltfExtensionHandler, GltfExtensionHandlers}},
    mesh::{MeshPlugin, skinning::{SkinnedMesh, SkinnedMeshInverseBindposes}},
    transform::TransformPlugin,
    world_serialization::{WorldInstanceSpawner, WorldSerializationPlugin},
};
use feathrise_scene_content::gltf_source::EmbeddedNodeIndex;
use serde_json::{json, Value};
use std::{path::Path, time::{Duration, Instant}};

#[test]
fn wearable_instances_keep_the_original_reflection_path() {
    assert_eq!(catalog::InstanceNodes::type_path(), "feathrise_scene::wearables::catalog::InstanceNodes");
}

/// 无 GPU 单元宿主没有 PbrPlugin。仍使用 Bevy 的 glTF 材质转换，只补齐测试宿主的组件登记。
#[derive(Default)]
struct FixtureMaterials(HashMap<String, Handle<StandardMaterial>>);

impl GltfExtensionHandler for FixtureMaterials {
    fn dyn_clone(&self) -> Box<dyn ErasedGltfExtensionHandler> { Box::<Self>::default() }
    fn on_material(&mut self, context: &mut bevy::asset::LoadContext<'_>, _: &gltf::Material, _: Handle<GltfMaterial>,
        material: &GltfMaterial, label: &str) {
        self.0.insert(label.to_owned(), context.add_labeled_asset(format!("{label}/fixture"),
            bevy::pbr::gltf::standard_material_from_gltf_material(material)));
    }
    fn on_spawn_mesh_and_material(&mut self, _: &mut bevy::asset::LoadContext<'_>, _: &gltf::Primitive, _: &gltf::Mesh,
        _: &gltf::Material, entity: &mut EntityWorldMut, label: &str) {
        entity.insert(MeshMaterial3d(self.0[label].clone()));
    }
}

fn model(marker: Option<Value>, height: f32) -> Vec<u8> {
    let mut bytes: Vec<u8> = [0_f32,0.,0., 1.,0.,0., 0.,1.,0.].into_iter().flat_map(f32::to_le_bytes).collect();
    bytes.extend([0_u16; 12].into_iter().flat_map(u16::to_le_bytes));
    bytes.extend([1_f32,0.,0.,0.].into_iter().cycle().take(12).flat_map(f32::to_le_bytes));
    let mut inverse = [Mat4::IDENTITY, Mat4::from_translation(Vec3::NEG_Y * height)];
    if marker.is_some() { inverse.reverse(); }
    bytes.extend(inverse.into_iter().flat_map(|matrix| matrix.to_cols_array()).flat_map(f32::to_le_bytes));
    let mut doc = json!({
        "asset":{"version":"2.0"}, "scene":0, "scenes":[{"nodes":[0]}],
        "nodes":[{"name":"Rig","children":[1,3]},{"name":"pelvis","children":[2]},
                 {"name":"hand_l","translation":[0,height,0]},{"name":"身体","mesh":0,"skin":0}],
        "skins":[{"joints":[1,2],"inverseBindMatrices":3}],
        "materials":[{"pbrMetallicRoughness":{"baseColorFactor":[0.25,0.5,1,1]}}],
        "meshes":[{"primitives":[{"attributes":{"POSITION":0,"JOINTS_0":1,"WEIGHTS_0":2},"material":0}]}],
        "buffers":[{"byteLength":bytes.len()}],
        "bufferViews":[{"buffer":0,"byteLength":36},{"buffer":0,"byteOffset":36,"byteLength":24},
                       {"buffer":0,"byteOffset":60,"byteLength":48},{"buffer":0,"byteOffset":108,"byteLength":128}],
        "accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[1,1,0]},
                     {"bufferView":1,"componentType":5123,"count":3,"type":"VEC4"},
                     {"bufferView":2,"componentType":5126,"count":3,"type":"VEC4"},
                     {"bufferView":3,"componentType":5126,"count":2,"type":"MAT4"}]
    });
    if let Some(marker) = marker {
        doc["nodes"][1]["name"] = json!("mixamorig:Hips");
        doc["nodes"][2]["name"] = json!("Orbit_A7");
        doc["nodes"][2]["extras"] = json!({"feathriseJoint":"LeftHand"});
        doc["skins"][0]["joints"] = json!([2,1]);
        // 故意保留未标记身体。每件衣服只应产出一个图元。
        doc["nodes"][0]["children"] = json!([1,3,4]);
        doc["nodes"].as_array_mut().unwrap().push(json!({
            "name":"长袖","mesh":0,"skin":0,"extras":{"feathriseGarment":marker}
        }));
    }
    Glb { header: Header { magic: *b"glTF", version: 2, length: 0 },
        json: serde_json::to_vec(&doc).unwrap().into(), bin: Some(bytes.into()) }.to_vec().unwrap()
}

fn fixture() -> (App, Dir, Handle<WorldAsset>) {
    let source = Dir::default();
    let coat = json!({"hide":["身体"], "tint":[0.5,1,0.75,1]});
    source.insert_asset(Path::new("body.glb"), model(None, 1.));
    source.insert_asset(Path::new("coat.glb"), model(Some(coat.clone()), 1.));
    source.insert_asset(Path::new("wrong.glb"), model(Some(coat), 2.));
    source.insert_asset(Path::new("bad.glb"), model(Some(json!({"tint":[4,1,1,1]})), 1.));
    let mut app = App::new();
    let files = source.clone();
    app.register_asset_source(AssetSourceId::Default, AssetSourceBuilder::new(move || {
        Box::new(MemoryAssetReader { root: files.clone() })
    })).add_plugins((MinimalPlugins, AssetPlugin::default(), TransformPlugin, MeshPlugin,
        WorldSerializationPlugin, GltfPlugin::default(), WearablesPlugin))
        .init_asset::<Image>().init_asset::<StandardMaterial>().init_asset::<AnimationClip>()
        .init_asset::<SkinnedMeshInverseBindposes>()
        .register_type::<MeshMaterial3d<StandardMaterial>>();
    app.world().resource::<GltfExtensionHandlers>().0.try_write().unwrap().push(Box::<FixtureMaterials>::default());
    app.finish();
    app.cleanup();
    let body = app.world().resource::<AssetServer>().load(GltfAssetLabel::Scene(0).from_asset("body.glb"));
    (app, source, body)
}

fn spawn(app: &mut App, body: &Handle<WorldAsset>, layer: usize) -> Entity {
    app.world_mut().spawn((WorldAssetRoot(body.clone()), RenderLayers::layer(layer),
        Wearables(vec!["coat.glb".into()]))).id()
}

fn until(app: &mut App, owner: Entity, done: impl Fn(&WearablesStatus) -> bool) {
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        app.update();
        let status = app.world().get::<WearablesStatus>(owner).unwrap();
        if done(status) { return; }
        assert!(Instant::now() < end, "等待装配超时 {status:?}");
        std::thread::yield_now();
    }
}

fn node(world: &World, owner: Entity, index: usize) -> Entity {
    let instance = world.get::<WorldInstance>(owner).unwrap();
    world.resource::<WorldInstanceSpawner>().iter_instance_entities(**instance)
        .find(|&e| world.get::<EmbeddedNodeIndex>(e).is_some_and(|n| n.0 == index)).unwrap()
}

fn part(world: &World, owner: Entity) -> Entity {
    let status = world.get::<WearablesStatus>(owner).unwrap();
    assert_eq!(status.parts.len(), 1);
    status.parts[0]
}

#[test]
fn wearables_reuse_current_joints_and_isolate_layers_color_and_visibility() {
    let (mut app, _, body) = fixture();
    let a = spawn(&mut app, &body, 4);
    let b = spawn(&mut app, &body, 6);
    for owner in [a, b] { until(&mut app, owner, |s| s.ready); }
    let world = app.world();
    let (first, second) = (part(world, a), part(world, b));
    for (owner, piece, layer) in [(a, first, 4), (b, second, 6)] {
        assert_eq!(world.get::<ChildOf>(piece).unwrap().parent(), owner);
        assert_eq!(world.get::<Visibility>(node(world, owner, 3)), Some(&Visibility::Hidden));
        assert_eq!(world.get::<RenderLayers>(piece), Some(&RenderLayers::layer(layer)));
        let skin = world.get::<SkinnedMesh>(piece).unwrap();
        assert_eq!(skin.joints, [node(world, owner, 2), node(world, owner, 1)]);
        let bind = world.resource::<Assets<SkinnedMeshInverseBindposes>>().get(&skin.inverse_bindposes).unwrap();
        assert_eq!(bind[0].transform_point3(Vec3::Y), Vec3::ZERO);
    }
    let first_mat = world.get::<MeshMaterial3d<StandardMaterial>>(first).unwrap();
    let second_mat = world.get::<MeshMaterial3d<StandardMaterial>>(second).unwrap();
    assert_ne!(first_mat.0.id(), second_mat.0.id());
    assert_eq!(world.get::<Mesh3d>(first).unwrap().0.id(), world.get::<Mesh3d>(second).unwrap().0.id());
    let original = &world.get::<Dressing>(a).unwrap().plan.as_ref().unwrap().parts[0].1.material;
    let materials = world.resource::<Assets<StandardMaterial>>();
    let base = materials.get(&original.0).unwrap().base_color.to_srgba();
    let tinted = materials.get(&first_mat.0).unwrap().base_color.to_srgba();
    assert!((base.red * 0.5 - tinted.red).abs() < 1e-5 && (base.blue - 1.).abs() < 1e-5);
    let hand = node(world, a, 2);
    app.world_mut().get_mut::<Transform>(hand).unwrap().translation.x += 2.;
    app.world_mut().entity_mut(a).insert(RenderLayers::layer(10));
    app.update();
    assert_eq!(app.world().get::<RenderLayers>(first), Some(&RenderLayers::layer(10)));
    let skin = app.world().get::<SkinnedMesh>(first).unwrap();
    let bind = app.world().resource::<Assets<SkinnedMeshInverseBindposes>>().get(&skin.inverse_bindposes).unwrap();
    let animated = app.world().get::<GlobalTransform>(skin.joints[0]).unwrap().to_matrix() * bind[0];
    assert_eq!(animated.transform_point3(Vec3::ZERO), Vec3::X * 2.);
    app.world_mut().entity_mut(a).remove::<Wearables>();
    app.update();
    assert!(app.world().get_entity(first).is_err() && app.world().get_entity(second).is_ok());
    assert_eq!(app.world().get::<Visibility>(node(app.world(), a, 3)), Some(&Visibility::Inherited));
    assert_eq!(app.world().get::<Visibility>(node(app.world(), b, 3)), Some(&Visibility::Hidden));
}

#[test]
fn wearables_failed_group_preserves_previous_then_reloads_and_clears() {
    let (mut app, source, body) = fixture();
    let owner = spawn(&mut app, &body, 1);
    until(&mut app, owner, |s| s.ready);
    let previous = part(app.world(), owner);
    for bad in ["wrong.glb", "bad.glb", "body.glb", "missing.glb", "../invalid.glb"] {
        app.world_mut().get_mut::<Wearables>(owner).unwrap().0 = vec!["coat.glb".into(), bad.into()];
        until(&mut app, owner, |s| s.error.is_some());
        let status = app.world().get::<WearablesStatus>(owner).unwrap();
        assert!(!status.ready && status.active == ["coat.glb"] && status.parts == [previous]);
        assert_eq!(app.world().get::<Visibility>(node(app.world(), owner, 3)), Some(&Visibility::Hidden));
    }
    app.world_mut().get_mut::<Wearables>(owner).unwrap().0 = vec!["coat.glb".into()];
    until(&mut app, owner, |s| s.ready);
    source.insert_asset(Path::new("coat.glb"), model(Some(json!({})), 1.));
    app.world().resource::<AssetServer>().reload("coat.glb");
    until(&mut app, owner, |s| s.ready && s.parts != [previous]);
    assert!(app.world().get_entity(previous).is_err());
    assert_eq!(app.world().get::<Visibility>(node(app.world(), owner, 3)), Some(&Visibility::Inherited));
    let last = part(app.world(), owner);
    app.world_mut().get_mut::<Wearables>(owner).unwrap().0.clear();
    until(&mut app, owner, |s| s.ready && s.parts.is_empty());
    assert!(app.world().get_entity(last).is_err());
}

#[test]
fn stale_body_ready_preserves_replacement_outfit_after_rejected_request() {
    let (mut app, source, body) = fixture();
    let owner = spawn(&mut app, &body, 1);
    until(&mut app, owner, |s| s.ready);
    let old = **app.world().get::<WorldInstance>(owner).unwrap();
    let old_part = part(app.world(), owner);
    source.insert_asset(Path::new("replacement.glb"), model(None, 1.));
    let replacement = app.world().resource::<AssetServer>().load(GltfAssetLabel::Scene(0).from_asset("replacement.glb"));
    app.world_mut().entity_mut(owner).insert(WorldAssetRoot(replacement));
    until(&mut app, owner, |s| s.ready && s.parts != [old_part]);
    assert_ne!(old, **app.world().get::<WorldInstance>(owner).unwrap());

    // 非法路径不会排队重装，迟到的旧回执若误拆当前衣物，身体会永久露出。
    app.world_mut().get_mut::<Wearables>(owner).unwrap().0 = vec!["../invalid.glb".into()];
    until(&mut app, owner, |s| s.error.is_some());
    let world = app.world_mut();
    let current = world.get::<WearablesStatus>(owner).unwrap().clone();
    let piece = part(world, owner);
    world.trigger(WorldInstanceReady { entity: owner, instance_id: old });
    world.flush();
    assert_eq!(world.get::<WearablesStatus>(owner), Some(&current));
    assert_eq!(world.get::<SkinnedMesh>(piece).unwrap().joints[0], node(world, owner, 2));
    assert_eq!(world.get::<Visibility>(node(world, owner, 3)), Some(&Visibility::Hidden));
}

#[test]
fn wearables_body_reload_rebinds_and_queued_requests_do_not_starve() {
    let (mut app, _, body) = fixture();
    // 数量跨过一帧的装配调度预算。撤回一项不能影响其他实例取得同一份配对结果。
    let owners = (0..6).map(|i| spawn(&mut app, &body, i)).collect::<Vec<_>>();
    app.update();
    app.world_mut().get_mut::<Wearables>(owners[0]).unwrap().0.clear();
    for &owner in &owners { until(&mut app, owner, |s| s.ready); }
    assert!(app.world().get::<WearablesStatus>(owners[0]).unwrap().parts.is_empty());
    let owner = owners[5];
    let instance = **app.world().get::<WorldInstance>(owner).unwrap();
    let old_part = part(app.world(), owner);
    let old_joint = node(app.world(), owner, 2);
    app.world().resource::<AssetServer>().reload("body.glb");
    until(&mut app, owner, |s| s.ready && s.parts != [old_part]);
    let world = app.world();
    assert_eq!(**world.get::<WorldInstance>(owner).unwrap(), instance);
    assert!(world.get_entity(old_joint).is_err() && world.get_entity(old_part).is_err());
    let skin = world.get::<SkinnedMesh>(part(world, owner)).unwrap();
    assert_eq!(skin.joints[0], node(world, owner, 2));
    assert_eq!(world.get::<Visibility>(node(world, owner, 3)), Some(&Visibility::Hidden));
}
