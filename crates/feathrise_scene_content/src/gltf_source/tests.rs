//! 真实 glTF 加载与实例复制共用节点、图元来源的回归。

use super::*;
use bevy::{
    asset::{AssetPlugin, io::{AssetSourceBuilder, AssetSourceId, memory::{Dir, MemoryAssetReader}}},
    ecs::reflect::AppTypeRegistry,
    gltf::{Gltf, GltfAssetLabel, GltfPlugin},
    mesh::{MeshPlugin, morph::MeshMorphWeights, skinning::{SkinnedMesh, SkinnedMeshInverseBindposes}},
    transform::TransformPlugin,
    world_serialization::WorldAsset,
};
use serde_json::json;
use std::{path::Path, time::{Duration, Instant}};

#[test]
fn native_nodes_use_only_valid_morph_overrides() {
    let initial = [0.25, 0.5];
    let cases: [(Option<&[f32]>, [f32; 2]); 4] = [
        (Some(&[0.75, -0.25]), [0.75, -0.25]),
        (None, initial),
        (Some(&[1.0]), initial),
        (Some(&[0.5, f32::INFINITY]), initial),
    ];
    let mut world = World::new();
    for (defaults, expected) in cases {
        let mut node = world.spawn(MorphWeights::new(initial.to_vec(), None).unwrap());
        apply_node_morph_weights(&mut node, defaults);
        assert_eq!(node.get::<MorphWeights>().unwrap().weights(), &expected);
    }
    let mut no_mesh = world.spawn_empty();
    apply_node_morph_weights(&mut no_mesh, Some(&initial));
    assert!(no_mesh.get::<MorphWeights>().is_none());
}

#[test]
fn scene_and_independent_host_install_identity_once_in_both_orders() {
    for scene_first in [false, true] {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()));
        if scene_first {
            app.add_plugins(crate::SceneContentPlugin);
            let count = app.world().resource::<GltfExtensionHandlers>().0.try_read().unwrap().len();
            install_gltf_source_identity(&mut app);
            assert_eq!(app.world().resource::<GltfExtensionHandlers>().0.try_read().unwrap().len(), count);
        } else {
            install_gltf_source_identity(&mut app);
            install_gltf_source_identity(&mut app);
            assert_eq!(app.world().resource::<GltfExtensionHandlers>().0.try_read().unwrap().len(), 1);
            app.add_plugins(crate::SceneContentPlugin);
            let count = app.world().resource::<GltfExtensionHandlers>().0.try_read().unwrap().len();
            install_gltf_source_identity(&mut app);
            assert_eq!(app.world().resource::<GltfExtensionHandlers>().0.try_read().unwrap().len(), count);
        }
    }
}

fn fixture(external: bool, configure: impl FnOnce(&mut serde_json::Value)) -> (Vec<u8>, Vec<u8>) {
    let positions = [0.0_f32, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0]
        .into_iter().flat_map(f32::to_le_bytes).collect::<Vec<_>>();
    let mut binary = positions.clone();
    binary.extend([0.0_f32, 1.0].into_iter().flat_map(f32::to_le_bytes));
    binary.extend([0.0_f32, 0.0, 0.0, 0.0, 1.0, 0.0].into_iter().flat_map(f32::to_le_bytes));
    binary.extend([0_u16; 12].into_iter().flat_map(u16::to_le_bytes));
    binary.extend([1.0_f32, 0.0, 0.0, 0.0].into_iter().cycle().take(12).flat_map(f32::to_le_bytes));
    binary.extend([0.0_f32, 0.125, 0.0].into_iter().cycle().take(9).flat_map(f32::to_le_bytes));
    let mut doc = json!({
        "asset":{"version":"2.0"}, "scene":1,
        "scenes":[{"nodes":[0]},{"nodes":[1]}],
        "nodes":[{"name":"同名","mesh":0,"translation":[2,1,0],"children":[3,4,5]},
                 {"name":"同名","mesh":0,"skin":0,"translation":[-3,5,1],"scale":[-1,1,1],"weights":[0.25],"children":[2],
                  "extras":{"feathriseJoint":7}},
                 {"name":"子网格","mesh":1,"extras":{"feathriseJoint":"LeftHand","custom":1}},
                 {"name":"Socket_Grip","translation":[0,0,1]},
                 {"name":"Socket_OffHand","translation":[0,0,2]},
                 {"name":"Socket_Tip","translation":[0,0,5]}],
        "skins":[{"joints":[2]}],
        "meshes":[{"weights":[0.625],"primitives":[
                    {"attributes":{"POSITION":0,"JOINTS_0":3,"WEIGHTS_0":4},"material":0,"targets":[{"POSITION":5}]},
                    {"attributes":{"POSITION":0,"JOINTS_0":3,"WEIGHTS_0":4},"material":1,"targets":[{"POSITION":5}]}]},
                  {"primitives":[{"attributes":{"POSITION":0},"material":1}]}],
        "materials":[{"doubleSided":true},{}],
        "buffers":[{"byteLength":binary.len()}],
        "bufferViews":[{"buffer":0,"byteOffset":0,"byteLength":36},
                       {"buffer":0,"byteOffset":36,"byteLength":8},
                       {"buffer":0,"byteOffset":44,"byteLength":24},
                       {"buffer":0,"byteOffset":68,"byteLength":24},
                       {"buffer":0,"byteOffset":92,"byteLength":48},
                       {"buffer":0,"byteOffset":140,"byteLength":36}],
        "accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[1,1,0]},
                    {"bufferView":1,"componentType":5126,"count":2,"type":"SCALAR","min":[0],"max":[1]},
                    {"bufferView":2,"componentType":5126,"count":2,"type":"VEC3"},
                    {"bufferView":3,"componentType":5123,"count":3,"type":"VEC4"},
                    {"bufferView":4,"componentType":5126,"count":3,"type":"VEC4"},
                    {"bufferView":5,"componentType":5126,"count":3,"type":"VEC3","min":[0,0.125,0],"max":[0,0.125,0]}],
        "animations":[{"name":"动作","samplers":[{"input":1,"output":2}],
                       "channels":[{"sampler":0,"target":{"node":1,"path":"translation"}}]}]
    });
    if external {
        // 旧钩子仅标记单 BIN 或带动画的 GLB；此夹具用无动画多缓冲复现遗漏。
        doc.as_object_mut().unwrap().remove("animations");
        doc["buffers"].as_array_mut().unwrap().push(json!({"uri":"more.bin","byteLength":positions.len()}));
        doc["bufferViews"].as_array_mut().unwrap().push(json!({"buffer":1,"byteLength":positions.len()}));
        doc["accessors"].as_array_mut().unwrap().push(json!({"bufferView":6,"componentType":5126,"count":3,
            "type":"VEC3","min":[0,0,0],"max":[1,1,0]}));
        doc["meshes"][1]["primitives"][0]["attributes"]["POSITION"] = json!(6);
    }
    configure(&mut doc);
    let mut json = serde_json::to_vec(&doc).unwrap();
    json.resize(json.len().next_multiple_of(4), b' ');
    let mut glb = b"glTF".to_vec();
    glb.extend(2_u32.to_le_bytes());
    glb.extend(((28 + json.len() + binary.len()) as u32).to_le_bytes());
    glb.extend((json.len() as u32).to_le_bytes());
    glb.extend(b"JSON");
    glb.extend(json);
    glb.extend((binary.len() as u32).to_le_bytes());
    glb.extend(b"BIN\0");
    glb.extend(binary);
    (glb, positions)
}

fn load_fixture(external: bool, scene_host: bool) -> (App, Handle<Gltf>) {
    load_fixture_with(external, scene_host, |_| {})
}

fn load_fixture_with(
    external: bool, scene_host: bool, configure: impl FnOnce(&mut serde_json::Value),
) -> (App, Handle<Gltf>) {
    let files = Dir::default();
    let (glb, positions) = fixture(external, configure);
    files.insert_asset(Path::new("test.glb"), glb);
    files.insert_asset(Path::new("more.bin"), positions);
    let mut app = App::new();
    app.register_asset_source(AssetSourceId::Default, AssetSourceBuilder::new(move || {
        Box::new(MemoryAssetReader { root: files.clone() })
    }));
    app.add_plugins((MinimalPlugins, AssetPlugin::default(), TransformPlugin, MeshPlugin, GltfPlugin::default()));
    if scene_host {
        app.add_plugins(crate::SceneContentPlugin);
    } else {
        install_gltf_source_identity(&mut app);
    }
    app.add_plugins(bevy::world_serialization::WorldSerializationPlugin)
        .init_asset::<Image>().init_asset::<StandardMaterial>()
        .init_asset::<AnimationClip>().init_asset::<SkinnedMeshInverseBindposes>()
        .register_type::<MorphWeights>().register_type::<MeshMorphWeights>();
    app.finish();
    app.cleanup();
    let handle = app.world().resource::<AssetServer>().load::<Gltf>("test.glb");
    let deadline = Instant::now() + Duration::from_secs(10);
    while app.world().resource::<Assets<Gltf>>().get(&handle).is_none() {
        app.update();
        assert!(Instant::now() < deadline, "真实 GLB 加载超时：{:?}", app.world().resource::<AssetServer>().get_load_state(&handle));
        std::thread::sleep(Duration::from_millis(1));
    }
    (app, handle)
}

/// 两个宿主都要覆盖无事件、同名和匿名片段，按源动作身份跳过已经烘焙的约束。
#[test]
fn rig_layout_keeps_asset_identity_and_remaps_only_required_nodes() {
    use crate::rig::{JointProjection, RigLayout, RigSource};
    let (app, handle) = load_fixture_with(false, true, |doc| {
        doc["nodes"][1]["extras"] = json!({});
        doc["nodes"][1]["scale"] = json!([1,1,1]);
        doc["nodes"][1]["children"] = json!([2,6]);
        doc["nodes"][2]["extras"]["feathriseJointLimit"] =
            json!({"order":"XYZ","min":[-30,-60,-10],"max":[30,60,10]});
        doc["nodes"].as_array_mut().unwrap().push(json!({"name":"视线目标","translation":[1,1,0]}));
        doc["extras"]["feathriseRig"] = json!({"controllers": [], "constraints": [
            {"node":2,"target":6,"weight":0.,"enabled":true,"kind":{"type":"aim","axis":[1,0,0]}}
        ]});
    });
    let gltf = app.world().resource::<Assets<Gltf>>().get(&handle).unwrap();
    let scenes = app.world().resource::<Assets<WorldAsset>>();
    assert!(RigSource::from_asset(scenes.get(&gltf.scenes[0]).unwrap()).is_none());
    let asset = scenes.get(&gltf.scenes[1]).unwrap();
    let source = RigSource::from_asset(asset).unwrap();
    assert_eq!(source.defaults[0].weight, 0.);
    for _ in 0..2 {
        let copy = asset.clone_with(app.world().resource::<AppTypeRegistry>()).unwrap();
        let layout = copy.world.iter_entities().find_map(|e| e.get::<RigLayout>()).unwrap();
        assert!(Arc::ptr_eq(&source.plan, &layout.source.plan));
        assert_eq!(layout.nodes.len(), 3);
        for (i, &entity) in source.plan.required().zip(&layout.nodes) {
            assert_eq!(copy.world.get::<EmbeddedNodeIndex>(entity).unwrap().0, i);
            assert_eq!(copy.world.get::<JointProjection>(entity).is_some(), i == 2);
        }
    }
}

#[test]
fn spring_feedback_is_rejected_even_before_fading_in() {
    for (enabled, invalid) in [(true, true), (false, false)] {
        let (app, handle) = load_fixture_with(false, true, |doc| {
            doc["nodes"][1]["extras"] = json!({});
            doc["nodes"][1]["scale"] = json!([1,1,1]);
            doc["nodes"][1]["children"] = json!([2,6,7]);
            doc["nodes"].as_array_mut().unwrap().extend([
                json!({"name":"Hair","children":[8]}),
                json!({"name":"Goal"}), json!({"name":"Contact"}),
            ]);
            doc["extras"]["feathriseRig"] = json!({
                "controllers":[], "colliders":[{"start":2,"end":8,"radius":0.1}],
                "constraints":[{"node":6,"target":7,"enabled":enabled,"weight":0.,
                    "kind":{"type":"spring","stiffness":100.,"damping":16.}}]
            });
        });
        let gltf = app.world().resource::<Assets<Gltf>>().get(&handle).unwrap();
        let scenes = app.world().resource::<Assets<WorldAsset>>();
        let asset = scenes.get(gltf.default_scene.as_ref().unwrap()).unwrap();
        assert_eq!(crate::rig::RigSource::from_asset(asset).is_none(), invalid);
    }
}

#[test]
fn rig_baked_before_event_filter() {
    for scene_host in [true, false] {
        let (app, handle) = load_fixture_with(false, scene_host, |doc| {
            doc["nodes"][1]["extras"] = json!({});
            doc["nodes"][1]["scale"] = json!([1,1,1]);
            doc["nodes"][1]["children"] = json!([2, 6, 7, 8]);
            doc["nodes"].as_array_mut().unwrap().extend([
                json!({"name":"Hair","translation":[0.,1.,0.]}),
                json!({"name":"HairGoal","translation":[0.,1.,0.2]}),
                json!({"name":"NeckSpace","children":[9]}),
                json!({"name":"HeadContact","translation":[0.,1.,0.]}),
            ]);
            doc["extras"]["feathriseRig"] = json!({
                "controllers": [],
                "colliders":[{"start":9,"end":2,"radius":0.1}],
                "constraints": [{"node":6, "target":7, "enabled":true, "weight":1.,
                    "kind":{"type":"spring", "stiffness":90., "damping":9.}}]
            });
            let raw = doc["animations"][0].clone();
            let mut baked = raw.clone();
            baked["extras"] = json!({"feathriseRigBaked":true});
            let mut unnamed = baked.clone();
            unnamed.as_object_mut().unwrap().remove("name");
            let mut eventful = baked.clone();
            eventful["name"] = json!("有事件");
            eventful["extras"]["feathriseEvents"] = json!([{"name":"进入","start":0.25}]);
            // 前两段故意同名。后者无 extras，不能让前者的状态泄漏到后者。
            doc["animations"] = json!([baked, raw, unnamed, eventful]);
        });
        let gltf = app.world().resource::<Assets<Gltf>>().get(&handle).unwrap();
        let scenes = app.world().resource::<Assets<WorldAsset>>();
        let asset = scenes.get(gltf.default_scene.as_ref().unwrap()).unwrap();
        let pose = EmbeddedSceneRestPose::from_asset(asset).unwrap();
        for i in [1, 2, 6, 7] { assert!(pose.source_node(i).is_some()); }
        let source = crate::rig::RigSource::from_asset(asset).unwrap();
        assert!(source.plan.has_secondary());
        for i in [1, 2, 6, 7, 8, 9] {
            assert!(source.plan.required().any(|node| node == i), "碰撞端点或其父级 {i} 未进入实例映射");
        }
        let baked = EmbeddedBakedRigClips::from_asset(asset).unwrap();
        assert_eq!([0, 1, 2, 3, 4].map(|i| baked.contains(i)), [true, false, true, true, false]);
        let is_baked = |clip| EmbeddedBakedRigClips::is_baked(asset, gltf, clip);
        assert_eq!([0, 1, 2, 3].map(|i| is_baked(&gltf.animations[i])), [true, false, true, true]);
        assert!(!is_baked(&gltf.named_animations["动作"]), "同名回退取实际的后一段");
        assert!(is_baked(&gltf.named_animations["有事件"]));
        assert!(!is_baked(&Handle::default()));
        let events = AnimationEventTracks::from_asset(asset).unwrap();
        assert!(events.clip("动作").unwrap().is_none());
        assert_eq!(events.clip("有事件").unwrap().unwrap()[0].name, "进入");
    }
}

#[test]
fn weapon_frames_use_their_own_instance_and_include_all_ancestors() {
    use crate::sockets::{AlignGrip, WeaponSockets};
    let (mut app, gltf) = load_fixture(false, false);
    let scenes = app.world().resource::<Assets<Gltf>>().get(&gltf).unwrap().scenes.clone();
    let roots = [0, 0, 1].map(|i| app.world_mut().spawn((
        WorldAssetRoot(scenes[i].clone()), Transform::IDENTITY, AlignGrip(Transform::IDENTITY),
    )).id());
    let deadline = Instant::now() + Duration::from_secs(10);
    while roots.iter().any(|&node| app.world().get::<WeaponSockets>(node).is_none()) {
        app.update();
        assert!(Instant::now() < deadline, "武器实例未就绪");
        std::thread::sleep(Duration::from_millis(1));
    }
    let world = app.world();
    for &root in &roots[..2] {
        let sockets = world.get::<WeaponSockets>(root).unwrap();
        let pose = world.get::<Transform>(root).unwrap();
        assert_eq!(pose.translation, Vec3::new(-2., -1., -1.));
        for (node, name) in [(sockets.tip, "Socket_Tip"), (sockets.off_hand, "Socket_OffHand")] {
            let mut entity = node.unwrap();
            assert_eq!(world.get::<Name>(entity).unwrap().as_str(), name);
            while entity != root { entity = world.get::<ChildOf>(entity).unwrap().parent(); }
        }
    }
    assert!(world.get::<WeaponSockets>(roots[2]).unwrap().tip.is_none());
    assert_eq!(*world.get::<Transform>(roots[2]).unwrap(), Transform::IDENTITY);
}

fn identities(world: &World) -> Vec<(usize, usize, Option<usize>, bool, bool)> {
    let mut result = Vec::new();
    for entity in world.iter_entities() {
        if let Some(primitive) = entity.get::<EmbeddedPrimitive>() {
            let parent = entity.get::<ChildOf>().unwrap().parent();
            let node = world.get::<EmbeddedNodeIndex>(parent).unwrap();
            result.push((node.0, primitive.index, primitive.material, primitive.inverted,
                entity.contains::<RayCastBackfaces>()));
        }
    }
    result.sort();
    result
}

fn skin_joints(world: &World) -> Vec<(usize, usize, Vec<usize>)> {
    let mut result = Vec::new();
    for entity in world.iter_entities() {
        if let (Some(primitive), Some(skin), Some(parent)) =
            (entity.get::<EmbeddedPrimitive>(), entity.get::<SkinnedMesh>(), entity.get::<ChildOf>())
        {
            let node = world.get::<EmbeddedNodeIndex>(parent.parent()).unwrap().0;
            let joints = skin.joints.iter().map(|joint| world.get::<EmbeddedNodeIndex>(*joint).unwrap().0).collect();
            result.push((node, primitive.index, joints));
        }
    }
    result.sort();
    result
}

#[test]
fn real_glb_default_scene_keeps_sources_across_instances() {
    fn check_roles(world: &World) {
        use crate::humanoid::JointRole;
        for (index, name, role) in [(1, "同名", JointRole::invalid()), (2, "子网格", JointRole("LeftHand".into()))] {
            let node = world.iter_entities().find(|e| e.get::<EmbeddedNodeIndex>().is_some_and(|n| n.0 == index)).unwrap();
            assert_eq!(node.get::<Name>().unwrap().as_str(), name);
            assert_eq!(node.get::<JointRole>(), Some(&role));
        }
    }
    // 正式场景入口与独立动画宿主分别驱动真实加载器，验证共用插件并非只在单元夹具中生效。
    let (app, gltf_handle) = load_fixture(false, true);
    let scene = {
        let gltfs = app.world().resource::<Assets<Gltf>>();
        let gltf = gltfs.get(&gltf_handle).unwrap();
        assert_eq!(gltf.default_scene.as_ref(), Some(&gltf.scenes[1]));
        gltf.default_scene.clone().unwrap()
    };
    let expected = vec![(1, 0, Some(0), true, true), (1, 1, Some(1), true, false),
                        (2, 0, Some(1), true, false)];
    let worlds = app.world().resource::<Assets<WorldAsset>>();
    let asset = worlds.get(&scene).unwrap();
    check_roles(&asset.world);
    assert_eq!(identities(&asset.world), expected);
    assert_eq!(skin_joints(&asset.world), vec![(1, 0, vec![2]), (1, 1, vec![2])]);
    assert!(asset.world.iter_entities().any(|entity| entity.get::<EmbeddedSceneAnimations>()
        .is_some_and(|names| names.0.as_ref() == ["动作"])));
    let registry = app.world().resource::<AppTypeRegistry>();
    for _ in 0..2 {
        let instance = asset.clone_with(registry).unwrap();
        check_roles(&instance.world);
        assert_eq!(identities(&instance.world), expected);
        // 蒙皮关节引用必须映射到每一份实例自身的节点，不能仍指向源 World。
        assert_eq!(skin_joints(&instance.world), vec![(1, 0, vec![2]), (1, 1, vec![2])]);
        assert!(!instance.world.iter_entities().any(|entity| entity.contains::<EmbeddedSceneAnimations>()));
    }
}

#[test]
fn real_glb_rest_pose_keeps_node_and_mesh_morph_defaults() {
    let (app, handle) = load_fixture(false, true);
    let gltfs = app.world().resource::<Assets<Gltf>>();
    let scene_assets = app.world().resource::<Assets<WorldAsset>>();
    let scenes = &gltfs.get(&handle).unwrap().scenes;
    let first_asset = scene_assets.get(&scenes[0]).unwrap();
    let second_asset = scene_assets.get(&scenes[1]).unwrap();
    let first = EmbeddedSceneRestPose::from_asset(first_asset).unwrap();
    let second = EmbeddedSceneRestPose::from_asset(second_asset).unwrap();

    let mesh_default = first.node(0).unwrap();
    assert_eq!(mesh_default.transform.translation, Vec3::new(2.0, 1.0, 0.0));
    assert_eq!(mesh_default.morph_weights, Some(&[0.625][..]));
    assert!(first.node(1).is_none());

    let node_override = second.node(1).unwrap();
    assert_eq!(node_override.transform.translation, Vec3::new(-3.0, 5.0, 1.0));
    assert_eq!(node_override.transform.scale, Vec3::new(-1.0, 1.0, 1.0));
    assert_eq!(node_override.morph_weights, Some(&[0.25][..]));
    assert!(second.node(0).is_none());
    assert!(second.node(2).unwrap().morph_weights.is_none());

    let registry = app.world().resource::<AppTypeRegistry>();
    let mut instance = second_asset.clone_with(registry).unwrap();
    assert!(EmbeddedSceneRestPose::from_asset(&instance).is_none());
    let entity = instance.world.iter_entities().find(|entity| {
        entity.get::<EmbeddedNodeIndex>().is_some_and(|node| node.0 == 1)
    }).unwrap().id();
    assert!(instance.world.iter_entities().any(|child| {
        matches!(child.get::<MeshMorphWeights>(), Some(MeshMorphWeights::Reference(parent)) if *parent == entity)
    }));
    instance.world.get_mut::<Transform>(entity).unwrap().translation = Vec3::Z;
    instance.world.get_mut::<MorphWeights>(entity).unwrap().weights_mut()[0] = 0.875;
    // 实例的动画/作者写入不能反向改变用于建模归还的作者默认值。
    let saved = second.node(1).unwrap();
    assert_eq!(saved.transform.translation, Vec3::new(-3.0, 5.0, 1.0));
    assert_eq!(saved.morph_weights, Some(&[0.25][..]));
}

#[test]
fn glb_with_external_buffer_and_no_animation_keeps_primitive_sources() {
    let (app, _) = load_fixture(true, false);
    let scene: Handle<WorldAsset> = app.world().resource::<AssetServer>()
        .load(GltfAssetLabel::Scene(1).from_asset("test.glb"));
    let worlds = app.world().resource::<Assets<WorldAsset>>();
    assert_eq!(identities(&worlds.get(&scene).unwrap().world),
        vec![(1, 0, Some(0), true, true), (1, 1, Some(1), true, false), (2, 0, Some(1), true, false)]);
}
