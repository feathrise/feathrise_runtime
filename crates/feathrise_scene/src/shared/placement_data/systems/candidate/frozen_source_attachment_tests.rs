//! 真实直接图元候选在切换冻结来源时，必须保留已采用实例及其外部附属状态。

use super::*;
use bevy::{asset::{AssetApp, io::embedded::EmbeddedAssetRegistry}, gltf::GltfPlugin,
    world_serialization::WorldAsset};
use feathrise_scene_content::SceneSourcePreviews;
use std::time::{Duration, Instant};

fn triangle_glb() -> Vec<u8> {
    let binary: Vec<_> = [0_f32, 0., 0., 1., 0., 0., 0., 1., 0.]
        .into_iter().flat_map(f32::to_le_bytes).collect();
    let mut json = serde_json::to_vec(&serde_json::json!({
        "asset":{"version":"2.0"}, "scene":0, "scenes":[{"nodes":[0]}],
        "nodes":[{"mesh":0}], "meshes":[{"primitives":[{"attributes":{"POSITION":0}}]}],
        "buffers":[{"byteLength":binary.len()}],
        "bufferViews":[{"buffer":0,"byteOffset":0,"byteLength":binary.len()}],
        "accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3",
            "min":[0,0,0],"max":[1,1,0]}]
    })).unwrap();
    json.resize(json.len().next_multiple_of(4), b' ');
    let mut bytes = b"glTF".to_vec();
    bytes.extend(2_u32.to_le_bytes());
    bytes.extend(((28 + json.len() + binary.len()) as u32).to_le_bytes());
    bytes.extend((json.len() as u32).to_le_bytes());
    bytes.extend(b"JSON");
    bytes.extend(json);
    bytes.extend((binary.len() as u32).to_le_bytes());
    bytes.extend(b"BIN\0");
    bytes.extend(binary);
    bytes
}

fn wait_for_revision(app: &mut App, revision: u64) -> Entity {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        app.update();
        let status = app.world().resource::<ScenePlacementRuntimeStatus>();
        if status.phase == ScenePlacementRuntimePhase::Ready && status.revision == revision {
            return app.world().resource::<ScenePlacementRuntimeState>().active.as_ref().unwrap().roots[0];
        }
        assert!(Instant::now() < deadline && status.phase != ScenePlacementRuntimePhase::Failed,
            "真实来源候选未能采用：{}", status.detail);
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn frozen_source_switch_preserves_the_real_root_and_attached_runtime_state() {
    let mut app = candidate_app();
    app.add_plugins(GltfPlugin::default())
        .init_asset::<WorldAsset>().init_asset::<Image>().init_asset::<StandardMaterial>()
        .init_asset::<AnimationClip>().init_asset::<bevy::mesh::skinning::SkinnedMeshInverseBindposes>()
        .init_asset::<bevy::shader::Shader>().register_asset_loader(bevy::shader::ShaderLoader)
        .init_asset::<bevy::light::atmosphere::ScatteringMedium>()
        // 与正式宿主一样由 PBR 的 glTF 扩展发布 DefaultMaterial/std，而非伪造材质 Ready。
        .add_plugins(bevy::pbr::PbrPlugin { add_default_deferred_lighting_plugin: false, ..default() })
        .add_systems(Update, (cleanup_active_placement_markers, cleanup_retired_placement_plan).after(tick));
    app.finish();
    app.cleanup();
    let bytes = triangle_glb();
    let registry = app.world().resource::<EmbeddedAssetRegistry>();
    for name in ["old", "frozen"] {
        let path = std::path::PathBuf::from(format!("feathrise/source-handoff-{name}/model.glb"));
        registry.insert_asset(path.clone(), &path, bytes.clone());
    }
    let server = app.world().resource::<AssetServer>();
    let old: Handle<WorldAsset> = server.load("embedded://feathrise/source-handoff-old/model.glb#Scene0");
    let frozen: Handle<WorldAsset> = server.load("embedded://feathrise/source-handoff-frozen/model.glb#Scene0");
    let frozen_scene_id = frozen.id();
    let frozen_mesh: Handle<Mesh> = server.load("embedded://feathrise/source-handoff-frozen/model.glb#Mesh0/Primitive0");
    let scene = SceneId("MAP-reuse".into());
    let mut record = record("same-source");
    record.asset_path = "models/source.glb".into();
    record.asset_target = feathrise_scene_content::ScenePlacementAssetTarget::Primitive {
        mesh: 0, primitive: 0, material: None, collision: false,
    };
    let mut sources = SceneSourcePreviews::default();
    sources.set(scene.clone(), record.asset_path.clone(), old).unwrap();
    let selected = super::super::super::placement_scene_source(server, Some(&sources), &scene, &record);
    begin(&mut app, vec![record.clone()]);
    app.world_mut().resource_mut::<ScenePlacementRuntimeState>().pending.as_mut().unwrap().plans[0].scene = selected;
    let old_root = wait_for_revision(&mut app, 1);
    let visual = app.world().get::<Children>(old_root).unwrap().iter().find(|&child|
        app.world().get::<crate::shared::placement_data::ScenePlacementPrimitiveVisual>(child).is_some())
        .expect("正式来源必须建立真实图元");
    let override_material = app.world_mut().resource_mut::<Assets<StandardMaterial>>()
        .add(StandardMaterial { base_color: Color::srgb(0.1, 0.8, 0.3), ..default() });
    app.world_mut().entity_mut(visual).insert((GameplayMemory(77), MeshMaterial3d(override_material.clone())));
    let visual_attachment = app.world_mut().spawn((GameplayMemory(88), ChildOf(visual))).id();
    app.world_mut().entity_mut(old_root).insert((GameplayMemory(42), Transform::from_xyz(17.0, 3.0, 4.0)));
    let attachment = app.world_mut().spawn((GameplayMemory(99), ChildOf(old_root))).id();

    sources.set(scene.clone(), record.asset_path.clone(), frozen).unwrap();
    let selected = super::super::super::placement_scene_source(app.world().resource::<AssetServer>(), Some(&sources), &scene, &record);
    begin(&mut app, vec![record]);
    app.world_mut().resource_mut::<ScenePlacementRuntimeState>().pending.as_mut().unwrap().plans[0].scene = selected;
    let new_root = wait_for_revision(&mut app, 2);
    assert_eq!(new_root, old_root, "冻结同源不能销毁业务系统持有的真实摆放根");
    assert_eq!(app.world().get::<GameplayMemory>(new_root), Some(&GameplayMemory(42)));
    assert_eq!(app.world().get::<Transform>(new_root).unwrap().translation, Vec3::new(17.0, 3.0, 4.0));
    assert_eq!(app.world().get::<ChildOf>(attachment).unwrap().parent(), new_root);
    assert_eq!(app.world().get::<GameplayMemory>(attachment), Some(&GameplayMemory(99)));
    assert_eq!(app.world().get::<super::super::super::super::components::PlacementDirectSource>(new_root)
        .unwrap().0.id(), frozen_scene_id, "保根仍须真正交接冻结来源");
    assert_eq!(app.world().get::<ChildOf>(visual).unwrap().parent(), new_root);
    assert_eq!(app.world().get::<GameplayMemory>(visual), Some(&GameplayMemory(77)));
    assert_eq!(app.world().get::<ChildOf>(visual_attachment).unwrap().parent(), visual);
    assert_eq!(app.world().get::<GameplayMemory>(visual_attachment), Some(&GameplayMemory(88)));
    assert_eq!(app.world().get::<Mesh3d>(visual).unwrap().0.id(), frozen_mesh.id(),
        "不能保留根后继续显示旧来源网格");
    assert_eq!(app.world().get::<MeshMaterial3d<StandardMaterial>>(visual).unwrap().0.id(), override_material.id(),
        "外部系统已接管的材质必须保留");
}
