//! 真实直接图元候选在切换冻结来源时，必须保留已采用实例及其外部附属状态。

use super::*;
use bevy::{asset::{AssetApp, io::embedded::EmbeddedAssetRegistry}, gltf::GltfPlugin,
    world_serialization::WorldAsset};
use feathrise_scene_content::{ScenePlacementAssetTarget, SceneSourcePreviews, gltf_source::EmbeddedPrimitive};
use std::time::{Duration, Instant};

fn triangle_glb() -> Vec<u8> {
    let binary: Vec<_> = [0_f32, 0., 0., 1., 0., 0., 0., 1., 0.]
        .into_iter().flat_map(f32::to_le_bytes).collect();
    let mut json = serde_json::to_vec(&serde_json::json!({
        "asset":{"version":"2.0"}, "scene":0, "scenes":[{"nodes":[0]}],
        "nodes":[{"mesh":0}], "materials":[{}],
        "meshes":[{"primitives":[{"attributes":{"POSITION":0}},{"attributes":{"POSITION":0},"material":0}]}],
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

const FROZEN_MODEL: &str = "feathrise/source-handoff-frozen/Tree #1.glb";

fn frozen_path() -> bevy::asset::AssetPath<'static> {
    bevy::asset::AssetPath::from_path(std::path::Path::new(FROZEN_MODEL)).with_source("embedded")
}

fn install_model_loader(app: &mut App) {
    app.add_plugins(GltfPlugin::default())
        .init_resource::<SceneSourcePreviews>()
        .init_asset::<WorldAsset>().init_asset::<Image>().init_asset::<StandardMaterial>()
        .init_asset::<AnimationClip>().init_asset::<bevy::mesh::skinning::SkinnedMeshInverseBindposes>()
        .init_asset::<bevy::shader::Shader>().register_asset_loader(bevy::shader::ShaderLoader)
        .init_asset::<bevy::light::atmosphere::ScatteringMedium>()
        // 与正式宿主一样由 PBR 的 glTF 扩展发布 DefaultMaterial/std，而非伪造材质 Ready。
        .add_plugins(bevy::pbr::PbrPlugin { add_default_deferred_lighting_plugin: false, ..default() })
        .add_systems(Update, (cleanup_active_placement_markers, cleanup_retired_placement_plan).after(tick));
    feathrise_scene_placement::collision::install(app);
    crate::shared::mesh_lod::install(app);
    app.finish();
    app.cleanup();
}

fn source_app() -> (App, Handle<WorldAsset>, Handle<WorldAsset>) {
    let mut app = candidate_app();
    install_model_loader(&mut app);
    let bytes = triangle_glb();
    let registry = app.world().resource::<EmbeddedAssetRegistry>();
    // 冻结来源同时含独立资产源和文件名内的 #，图元和材质标签都必须单独附加。
    for path in ["feathrise/source-handoff-old/model.glb", FROZEN_MODEL] {
        let path = std::path::PathBuf::from(path);
        registry.insert_asset(path.clone(), &path, bytes.clone());
    }
    let server = app.world().resource::<AssetServer>();
    let old: Handle<WorldAsset> = server.load("embedded://feathrise/source-handoff-old/model.glb#Scene0");
    let frozen: Handle<WorldAsset> = server.load(frozen_path().with_label("Scene0"));
    (app, old, frozen)
}

#[test]
fn placement_root_and_literal_hash_reach_the_same_registered_scene_mesh_and_material() {
    use bevy::asset::io::{AssetSourceBuilder, AssetSourceId, memory::{Dir, MemoryAssetReader}};
    use std::path::Path;
    const FILE: &str = "models/tree#青.glb";
    let mut app = App::new();
    // 默认根同时存在可加载的同名文件，不能只凭“成功取到图元”判定命中来源。
    for source in [AssetSourceId::Default, AssetSourceId::from("root1")] {
        let files = Dir::default();
        files.insert_asset(Path::new(FILE), triangle_glb());
        app.register_asset_source(source, AssetSourceBuilder::new(move ||
            Box::new(MemoryAssetReader { root: files.clone() })));
    }
    let mut app = init_candidate_app(app);
    install_model_loader(&mut app);
    let scene = SceneId("MAP-reuse".into());
    let server = app.world().resource::<AssetServer>().clone();
    let mut direct = record("shared-name");
    direct.asset_target = ScenePlacementAssetTarget::Primitive { mesh: 0, primitive: 1, material: Some(0), collision: false };
    direct.asset_path = FILE.into();
    let default = super::super::super::placement_scene_source(&server, None, &scene, &direct);
    direct.asset_path = format!("root1://{FILE}");
    let selected = super::super::super::placement_scene_source(&server, None, &scene, &direct);
    assert_ne!(default.id(), selected.id());
    let expected = bevy::asset::AssetPath::from_path(Path::new(FILE)).with_source("root1");
    assert_eq!(selected.path().unwrap(), &expected.clone().with_label("Scene0"));
    advance_until(&mut app, |_| server.is_loaded_with_dependencies(default.id()) && server.is_loaded_with_dependencies(selected.id()));
    let mut builder = SceneDirectMeshBuilder::for_record(&direct).unwrap();
    advance_until(&mut app, |world| {
        builder.advance_with(&server, world.resource::<Assets<Mesh>>(), |_, _, _, _, visual| {
            assert_eq!(visual.mesh.path().unwrap(), &expected.clone().with_label("Mesh0/Primitive1"));
            assert_eq!(visual.material.path().unwrap(), &expected.clone().with_label("Material0/std"));
            Ok(())
        }).unwrap() == SceneDirectMeshAdvance::Finished
    });
}

fn begin_source(app: &mut App, source: &Handle<WorldAsset>, target: ScenePlacementAssetTarget, wait_for_scene: bool) {
    let scene = SceneId("MAP-reuse".into());
    let mut direct = record("same-source");
    direct.asset_path = "models/source.glb".into();
    direct.asset_target = target;
    app.world_mut().resource_mut::<SceneSourcePreviews>()
        .set(scene.clone(), direct.asset_path.clone(), source.clone()).unwrap();
    let selected = super::super::super::placement_scene_source(app.world().resource::<AssetServer>(),
        Some(app.world().resource::<SceneSourcePreviews>()), &scene, &direct);
    let mut records = vec![direct];
    if wait_for_scene {
        // 同一资产的完整 Scene0 要等 World 实例回执。夹具只运行直接图元构建，绝不代签它的 Ready。
        let mut other = record("waiting-scene");
        other.asset_path = records[0].asset_path.clone();
        other.asset_target = ScenePlacementAssetTarget::Scene0;
        records.push(other);
    }
    begin(app, records);
    let mut state = app.world_mut().resource_mut::<ScenePlacementRuntimeState>();
    for plan in &mut state.pending.as_mut().unwrap().plans { plan.scene = selected.clone(); }
}

fn full_mesh() -> ScenePlacementAssetTarget {
    ScenePlacementAssetTarget::Mesh { mesh: 0, materials: vec![None, Some(0)].into(), collision: false }
}

#[derive(Debug, PartialEq)]
struct ActiveSource {
    root: Entity,
    scene: Handle<WorldAsset>,
    visuals: Vec<(Entity, Handle<Mesh>, Handle<StandardMaterial>)>,
}

/// 按实际图元编号核对，外部附属节点和 ChildOf 的排列顺序不参与来源对应。
fn active_source(world: &World) -> ActiveSource {
    let root = world.resource::<ScenePlacementRuntimeState>().active.as_ref().unwrap().roots[0];
    assert!(world.get::<ScenePlacementInstance>(root).unwrap().is_active());
    let scene = world.get::<PlacementDirectSource>(root).unwrap().0.clone();
    let mut visuals: Vec<_> = world.get::<Children>(root).unwrap().iter().filter_map(|child| {
        world.get::<crate::shared::placement_data::ScenePlacementPrimitiveVisual>(child)?;
        Some((child, world.get::<Mesh3d>(child).unwrap().0.clone(),
            world.get::<MeshMaterial3d<StandardMaterial>>(child).unwrap().0.clone()))
    }).collect();
    visuals.sort_by_key(|(child, ..)| world.get::<EmbeddedPrimitive>(*child).unwrap().index);
    ActiveSource { root, scene, visuals }
}

fn advance_until(app: &mut App, mut done: impl FnMut(&mut World) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        app.update();
        cleanup_retired_placement_trees(app.world_mut());
        // 故障注入也等待正式失败回执。其他请求在未达到预期状态时仍立即报告失败。
        if done(app.world_mut()) { break; }
        let status = app.world().resource::<ScenePlacementRuntimeStatus>();
        assert!(Instant::now() < deadline && status.phase != ScenePlacementRuntimePhase::Failed,
            "真实来源候选未能采用：{}", status.detail);
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn wait_for_revision(app: &mut App, revision: u64) -> Entity {
    let previous = app.world().resource::<ScenePlacementRuntimeState>().active.as_ref()
        .map(|_| active_source(app.world()));
    advance_until(app, |world| {
        let status = world.resource::<ScenePlacementRuntimeStatus>();
        if status.phase == ScenePlacementRuntimePhase::Ready && status.revision == revision {
            return world.resource::<ScenePlacementRuntimeState>().retired_trees.is_empty();
        }
        if let Some(previous) = &previous {
            assert_eq!(&active_source(world), previous, "整批采用前不能提前换根、网格或材质");
        }
        false
    });
    active_source(app.world()).root
}

#[test]
fn frozen_source_switch_preserves_the_real_root_and_attached_runtime_state() {
    let (mut app, old, frozen) = source_app();
    let frozen_scene_id = frozen.id();
    let frozen_mesh: Handle<Mesh> = app.world().resource::<AssetServer>()
        .load(frozen_path().with_label("Mesh0/Primitive0"));
    let target = ScenePlacementAssetTarget::Primitive {
        mesh: 0, primitive: 0, material: None, collision: false,
    };
    begin_source(&mut app, &old, target.clone(), false);
    let old_root = wait_for_revision(&mut app, 1);
    let visual = active_source(app.world()).visuals[0].0;
    let override_material = app.world_mut().resource_mut::<Assets<StandardMaterial>>()
        .add(StandardMaterial { base_color: Color::srgb(0.1, 0.8, 0.3), ..default() });
    app.world_mut().entity_mut(visual).insert((GameplayMemory(77), MeshMaterial3d(override_material.clone())));
    let visual_attachment = app.world_mut().spawn((GameplayMemory(88), ChildOf(visual))).id();
    app.world_mut().entity_mut(old_root).insert((GameplayMemory(42), Transform::from_xyz(17.0, 3.0, 4.0)));
    let attachment = app.world_mut().spawn((GameplayMemory(99), ChildOf(old_root))).id();

    begin_source(&mut app, &frozen, target, false);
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

#[test]
fn full_mesh_switches_both_source_materials_and_can_return_to_the_original() {
    let (mut app, old, frozen) = source_app();
    begin_source(&mut app, &old, full_mesh(), false);
    wait_for_revision(&mut app, 1);
    let original = active_source(app.world());
    assert_eq!(original.scene, old);
    assert_eq!(original.visuals.len(), 2);

    begin_source(&mut app, &frozen, full_mesh(), false);
    assert_eq!(wait_for_revision(&mut app, 2), original.root);
    let current = active_source(app.world());
    assert_eq!(current.scene, frozen);
    assert_eq!(current.visuals.len(), 2);
    let server = app.world().resource::<AssetServer>();
    for (index, label) in ["DefaultMaterial/std", "Material0/std"].into_iter().enumerate() {
        let (visual, mesh, material) = &current.visuals[index];
        assert_eq!(*visual, original.visuals[index].0);
        assert_eq!(*mesh, server.load::<Mesh>(frozen_path().with_label(format!("Mesh0/Primitive{index}"))));
        assert_eq!(*material, server.load::<StandardMaterial>(frozen_path().with_label(label)));
    }

    begin_source(&mut app, &old, full_mesh(), false);
    wait_for_revision(&mut app, 3);
    assert_eq!(active_source(app.world()), original, "切回原来源时两套源材质都应随图元恢复");
}

#[test]
fn cancelling_frozen_source_while_another_scene_waits_keeps_the_original_visuals() {
    let (mut app, old, frozen) = source_app();
    begin_source(&mut app, &old, full_mesh(), false);
    wait_for_revision(&mut app, 1);
    let original = active_source(app.world());
    begin_source(&mut app, &frozen, full_mesh(), true);
    advance_until(&mut app, |world| {
        assert_eq!(active_source(world), original);
        // 第二项已排入说明前面的两个图元都完成准备，不依赖资产加载速度或固定帧数。
        world.query::<&ScenePlacementInstance>().iter(world)
            .any(|instance| instance.id() == "waiting-scene" && !instance.is_active())
    });
    app.world_mut().run_system_once(|mut commands: Commands, mut state: ResMut<ScenePlacementRuntimeState>| {
        retire_candidate(&mut commands, &mut state);
    }).unwrap();
    advance_until(&mut app, |world| {
        assert_eq!(active_source(world), original);
        world.resource::<ScenePlacementRuntimeState>().retired_trees.is_empty()
    });
    let status = app.world().resource::<ScenePlacementRuntimeStatus>();
    assert_ne!(status.phase, ScenePlacementRuntimePhase::Failed, "{}", status.detail);
    assert_eq!(status.revision, 1);
}

#[test]
fn detached_frozen_source_visual_rejects_the_whole_handoff() {
    reject_stale_visual(true);
}

#[test]
fn externally_replaced_mesh_cannot_be_overwritten_by_a_pending_handoff() {
    reject_stale_visual(false);
}

fn reject_stale_visual(detach: bool) {
    let (mut app, old, frozen) = source_app();
    begin_source(&mut app, &old, full_mesh(), false);
    wait_for_revision(&mut app, 1);
    let mut original = active_source(app.world());
    assert_eq!(original.visuals.len(), 2);
    let revision = app.world().resource::<ScenePlacementRuntimeStatus>().revision;

    // 暂缓来源事件收口。等真实图元全部准备好，再模拟外部系统接管第二个图元。
    app.world_mut().resource_mut::<ScenePlacementRuntimeState>().world_asset_events_caught_up = false;
    begin_source(&mut app, &frozen, full_mesh(), false);
    advance_until(&mut app, |world| {
        assert_eq!(active_source(world), original);
        world.resource::<ScenePlacementRuntimeState>().staging.as_ref()
            .is_some_and(|batch| batch.next_plan == batch.total_instances)
    });
    let moved = original.visuals[1].0;
    let parent = if detach {
        let external = app.world_mut().spawn_empty().id();
        app.world_mut().entity_mut(moved).insert(ChildOf(external));
        external
    } else {
        let mesh = app.world_mut().resource_mut::<Assets<Mesh>>().add(Cuboid::default());
        app.world_mut().entity_mut(moved).insert(Mesh3d(mesh));
        // 换柄后、PostUpdate 重新登记前，LOD 仍保留旧来源，不能凭这份旧记录覆盖外部网格。
        assert_eq!(app.world().get::<crate::StaticMeshLodOriginal>(moved).unwrap().mesh, original.visuals[1].1);
        original.root
    };
    let mesh = app.world().get::<Mesh3d>(moved).unwrap().0.clone();
    let material = original.visuals[1].2.clone();
    if detach { original.visuals.pop(); } else { original.visuals[1].1 = mesh.clone(); }
    app.world_mut().resource_mut::<ScenePlacementRuntimeState>().world_asset_events_caught_up = true;

    advance_until(&mut app, |world| {
        assert_eq!(active_source(world), original, "后一个图元归属失效，不能先发布第一个图元");
        assert_eq!(world.get::<ChildOf>(moved).unwrap().parent(), parent);
        assert_eq!(world.get::<Mesh3d>(moved).unwrap().0, mesh);
        assert_eq!(world.get::<MeshMaterial3d<StandardMaterial>>(moved).unwrap().0, material);
        let status = world.resource::<ScenePlacementRuntimeStatus>();
        assert_eq!(status.revision, revision, "损坏候选不能推进正式采用修订");
        status.phase == ScenePlacementRuntimePhase::Failed
    });
}

/// 超过一帧索引、图元构建和回收预算。中途取消后同一组实体应能立即用于下一轮正式换源。
#[test]
fn shared_source_cancels_across_frames_then_updates_all_original_entities() {
    let (mut app, old, frozen) = source_app();
    let count = PLACEMENT_SPAWN_BUDGET_PER_FRAME + 1;
    let start = |app: &mut App, source: &Handle<WorldAsset>| {
        begin_source(app, source, full_mesh(), false);
        let mut state = app.world_mut().resource_mut::<ScenePlacementRuntimeState>();
        let plans = &mut state.pending.as_mut().unwrap().plans;
        for index in 1..count {
            let mut record = plans[0].record.clone();
            record.id = format!("copy-{index}");
            plans.push(PendingPlacementPlan {
                route: feathrise_scene_placement::reuse_placement(&record, false),
                record, scene: plans[0].scene.clone(), rotation: plans[0].rotation, motion: None,
            });
        }
    };
    start(&mut app, &old);
    wait_for_revision(&mut app, 1);
    let roots = app.world().resource::<ScenePlacementRuntimeState>().active.as_ref().unwrap().roots.clone();
    let visuals = |world: &World| roots.iter().flat_map(|&root| {
        world.get::<Children>(root).unwrap().iter()
    }).collect::<Vec<_>>();
    let original = visuals(app.world());
    assert_eq!(original.len(), count * 2);
    start(&mut app, &frozen);
    let mut prepared = 0;
    advance_until(&mut app, |world| {
        let batch = world.resource::<ScenePlacementRuntimeState>().staging.as_ref().unwrap();
        let now = batch.reuse.prepared.len();
        assert!(now - prepared <= PLACEMENT_SPAWN_BUDGET_PER_FRAME);
        prepared = now;
        assert!(roots.iter().all(|&root| world.get::<PlacementDirectSource>(root).unwrap().0 == old));
        now > PLACEMENT_SPAWN_BUDGET_PER_FRAME
    });
    app.world_mut().run_system_once(|mut commands: Commands, mut state: ResMut<ScenePlacementRuntimeState>| {
        retire_candidate(&mut commands, &mut state);
    }).unwrap();
    cleanup_retired_placement_trees(app.world_mut());
    assert!(!app.world().resource::<ScenePlacementRuntimeState>().retired_trees.is_empty());
    advance_until(&mut app, |world| {
        let state = world.resource::<ScenePlacementRuntimeState>();
        state.retired_trees.is_empty() && state.retired_plan.is_none()
    });
    assert_eq!(visuals(app.world()), original);
    start(&mut app, &frozen);
    wait_for_revision(&mut app, 2);
    assert_eq!(app.world().resource::<ScenePlacementRuntimeState>().active.as_ref().unwrap().roots, roots);
    assert_eq!(visuals(app.world()), original);
    assert!(roots.iter().all(|&root| app.world().get::<PlacementDirectSource>(root).unwrap().0 == frozen));
}
