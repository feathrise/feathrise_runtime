//! 真实 GltfLoader 与正式摆放读取器共享场景 GLB，重排和清空动作时保留绑定并触发热更新。

#[test]
fn scene_motion_uses_standard_glb_after_placement_reordering() {
    use bevy::{
        asset::{AssetApp, AssetPlugin, AssetServer, Assets, Handle, io::{
            AssetSourceBuilder, AssetSourceId, memory::{Dir, MemoryAssetReader},
        }},
        gltf::GltfPlugin,
        prelude::{AnimationClip, App, Mesh, StandardMaterial, TaskPoolPlugin, Transform},
        world_serialization::WorldAsset,
    };
    use std::{path::Path, time::{Duration, Instant}};
    use crate::{SceneMotionAsset, loaders::ScenePlacementsLoader};

    use bevy::gltf::gltf::binary::{Glb, Header};
    use bevy::prelude::{Quat, Vec3};
    use crate::{ScenePlacementAssetTarget, ScenePlacementsAsset, rebind_scene_animation_geometry_hash, write_scene_placements_glb};
    use serde_json::{Value, json};

    const PATH: &str = "scenes/SCENE-glb/scene.glb";
    let mut draft: ScenePlacementsAsset = serde_json::from_value(json!({
        "schema_version": crate::SCENE_SCHEMA_VERSION, "scene_id": "SCENE-glb",
        "placements": [{
            "id":"bank-floor", "asset_target":ScenePlacementAssetTarget::DEFAULT_CUBOID,
            "translation":[0.25,-0.6,-15], "yaw_degrees":0, "scale":[1,1,1]
        }]
    })).unwrap();
    let mut other = draft.placements[0].clone();
    other.id = "other".into();
    draft.placements.push(other);
    let bytes = write_scene_placements_glb(&draft, PATH, None).unwrap();
    // 用标准库构造外部动画输入，几何身份由正式的作者事务更新，加载测试无需访问私有编解码函数。
    let write = |doc: &Value, bin: &[u8]| Glb {
        header: Header { magic: *b"glTF", version: 2, length: 0 },
        json: serde_json::to_vec(doc).unwrap().into(), bin: Some(bin.into()),
    }.to_vec().unwrap();
    let glb = Glb::from_slice(&bytes).unwrap();
    let mut document: Value = serde_json::from_slice(&glb.json).unwrap();
    let mut bin = glb.bin.unwrap().into_owned();
    document["nodes"][1]["extras"]["feathrise_motion_collider"] = json!({
        "center":[0.25,0.0,0.0],"half_extents":[1.5,0.2,1.5]
    });
    let original = write(&document, &bin);
    let mut append = |shape: &str, values: &[f32]| {
        let offset = bin.len();
        bin.extend(values.iter().flat_map(|value| value.to_le_bytes()));
        let views = document["bufferViews"].as_array_mut().unwrap();
        let view = views.len();
        views.push(json!({"buffer":0,"byteOffset":offset,"byteLength":bin.len()-offset}));
        let accessors = document["accessors"].as_array_mut().unwrap();
        accessors.push(json!({"bufferView":view,"componentType":5126,"count":2,"type":shape}));
        accessors.len() - 1
    };
    let time = append("SCALAR", &[0.0, 2.0]);
    let position = append("VEC3", &[0.0, 1.0, 0.0, 0.0, 3.0, 0.0]);
    let quarter = std::f32::consts::FRAC_1_SQRT_2;
    let rotation = append("VEC4", &[0.0, 0.0, 0.0, 1.0, 0.0, quarter, 0.0, quarter]);
    document["accessors"][time]["min"] = json!([0.0]);
    document["accessors"][time]["max"] = json!([2.0]);
    document["buffers"][0]["byteLength"] = json!(bin.len());
    document["animations"] = json!([
        {"name":"其他动作","samplers":[{"input":time,"output":position}],
         "channels":[{"sampler":0,"target":{"node":2,"path":"translation"}}]},
        {"name":"场景动画","extras":{"feathrise_scene_animation":true,"feathrise_autoplay":true,
            "feathrise_duration":2.0,"feathrise_playback":"ping_pong"},
         "samplers":[{"input":time,"output":position},{"input":time,"output":rotation}],
         "channels":[{"sampler":0,"target":{"node":1,"path":"translation"}},
                     {"sampler":1,"target":{"node":1,"path":"rotation"}}]},
        {"name":"开门","extras":{"feathrise_scene_animation":true,"feathrise_clip_id":"door-open"},
         "samplers":[{"input":time,"output":position}],
         "channels":[{"sampler":0,"target":{"node":2,"path":"translation"}}]}
    ]);
    let animated = rebind_scene_animation_geometry_hash(&original, &write(&document, &bin)).unwrap().unwrap();
    draft.placements.swap(0, 1);
    let saved = write_scene_placements_glb(&draft, PATH, Some(&animated)).unwrap();
    let saved_glb = Glb::from_slice(&saved).unwrap();
    let mut rebound: Value = serde_json::from_slice(&saved_glb.json).unwrap();
    let contents = saved_glb.bin.as_deref().unwrap();
    assert_eq!(rebound["animations"][0]["channels"][0]["target"]["node"], 1);
    assert_eq!(rebound["animations"][1]["channels"][1]["target"]["node"], 2);
    assert_eq!(rebound["animations"][2]["channels"][0]["target"]["node"], 1);
    assert_eq!(rebound["animations"][1]["samplers"], document["animations"][1]["samplers"]);
    assert_eq!(rebound["nodes"][2]["extras"]["feathrise_motion_collider"],
        document["nodes"][1]["extras"]["feathrise_motion_collider"]);
    assert_eq!(contents, bin);

    // 真实 GltfLoader 和原摆放读取器同时访问数据库登记的同一个主 GLB。
    let files = Dir::default();
    files.insert_asset(Path::new(PATH), saved.clone());
    let mut manual = rebound.clone();
    manual["animations"][1]["extras"].as_object_mut().unwrap().remove("feathrise_autoplay");
    let manual_path = "manual/scene.glb";
    files.insert_asset(Path::new(manual_path), write(&manual, contents));
    manual["animations"][1].as_object_mut().unwrap().remove("extras");
    manual["animations"].as_array_mut().unwrap().remove(2);
    let blender_path = "blender/scene.glb";
    files.insert_asset(Path::new(blender_path), write(&manual, contents));
    let source = files.clone();
    let mut app = App::new();
    app.register_asset_source(AssetSourceId::Default, AssetSourceBuilder::new(move || {
        Box::new(MemoryAssetReader { root: source.clone() })
    }))
    .add_plugins((TaskPoolPlugin::default(), AssetPlugin {
        watch_for_changes_override: Some(false), ..Default::default()
    }, GltfPlugin::default()))
    .init_asset::<Mesh>()
    .init_asset::<StandardMaterial>()
    .init_asset::<WorldAsset>()
    .init_asset::<AnimationClip>()
    .init_asset::<ScenePlacementsAsset>()
    .init_asset::<SceneMotionAsset>()
    .init_asset_loader::<ScenePlacementsLoader>();
    crate::scene_motion::install_gltf_motion(&mut app);
    app.finish();
    app.cleanup();
    let server = app.world().resource::<AssetServer>().clone();
    let placements: Handle<ScenePlacementsAsset> = server.load(PATH);
    let motion: Handle<SceneMotionAsset> = server.load(SceneMotionAsset::placement_path(&placements).unwrap());
    let manual: Handle<SceneMotionAsset> = server.load(format!("{manual_path}#SceneMotion"));
    let blender: Handle<SceneMotionAsset> = server.load(format!("{blender_path}#SceneMotion"));
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        app.update();
        let data = app.world().resource::<Assets<SceneMotionAsset>>();
        if let (Some(asset), Some(manual), Some(blender)) = (data.get(&motion), data.get(&manual), data.get(&blender)) {
            for source in [manual, blender] {
                assert!(source.authoritative && source.tracks.as_ref().unwrap().is_empty(),
                    "省略自动播放时主 GLB 继续覆盖旧运动旁档且沿用普通摆放");
            }
            assert_eq!(asset.clips.clips().len(), 2, "只登记带场景动画标记的两个片段");
            let legacy = &asset.clips.clips()[asset.clips.clip_index("scene-clip-1").unwrap()];
            assert!(legacy.auto_play, "已有片段使用 glTF 的绝对动画序号");
            let door_index = asset.clips.clip_index("door-open").unwrap();
            assert_eq!(asset.clips.clips()[door_index].name, "开门");
            assert!(!asset.clips.clips()[door_index].auto_play);
            assert_eq!(asset.clips.placement("other").unwrap()[0].clip_index, door_index);
            assert_eq!(manual.clips.clips().len(), 2, "关闭自动播放仍保留两个可触发片段");
            assert_eq!(blender.clips.clips().len(), 1, "未标记的 Blender 文件沿用第一个相容片段");
            assert_eq!(blender.clips.clip_index("scene-clip-0"), Some(0));
            let tracks = asset.tracks.as_ref().unwrap();
            assert_eq!(tracks.len(), 1, "优先播放已标记的场景片段");
            let track = &tracks["bank-floor"];
            let (position, rotation) = track.sample(3.0, Transform::IDENTITY);
            assert_eq!(position, Vec3::Y * 2.0);
            assert!(rotation.dot(Quat::from_rotation_y(std::f32::consts::FRAC_PI_4)).abs() > 0.9999);
            assert_eq!(track.collider_for(&draft.placements[1]).unwrap().center.x, 0.25);
            break;
        }
        assert!(Instant::now() < deadline, "共同 GLB 加载状态：{:?}", server.get_load_state(motion.id()));
        std::thread::sleep(Duration::from_millis(1));
    }

    // 删除管理片段后，场景根标记保留，其他标准片段不能被误认成当前场景动画。
    rebound["nodes"][0]["extras"]["feathrise_scene_animation"] = json!(true);
    rebound["animations"].as_array_mut().unwrap().truncate(1);
    let empty = write(&rebound, contents);
    let empty = write_scene_placements_glb(&draft, PATH, Some(&empty)).unwrap();
    files.insert_asset(Path::new(PATH), empty);
    server.reload(PATH);
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        app.update();
        let data = app.world().resource::<Assets<SceneMotionAsset>>();
        if let Some(asset) = data.get(&motion).filter(|asset| asset.authoritative && asset.clips.clips().is_empty()) {
            assert!(asset.tracks.as_ref().unwrap().is_empty());
            break;
        }
        assert!(Instant::now() < deadline, "主 GLB 动画清空后未热更新");
        std::thread::sleep(Duration::from_millis(1));
    }
}
