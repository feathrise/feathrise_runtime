//! 走正式事件、传送图采用和视觉生成，逐点核对实体身份与真正的采用次数。
use super::*;
use feathrise_portal::{Portal, PortalAnchor, PortalLabel, PortalPlugin};
use feathrise_scene_content::{
    SceneAuthorPreview, SceneAuthorPreviewHandles, SceneContentHandles, SceneInstanceGraph,
    ScenePortalTarget, TerrainId,
};

fn point(id: &str, destination: &str) -> ScenePortalRecord {
    ScenePortalRecord {
        id: id.into(), label: String::new(), label_customized: false,
        position: [4., 0., 0.], arrival: [5., 2., 1.],
        color_srgba: [1.; 4], arrow_degrees: 12.,
        target: ScenePortalTarget::portal(SceneId(destination.into()), id),
        terrain_binding: None, arrival_terrain_binding: None,
    }
}

fn scene(app: &mut App, id: &str, points: Vec<ScenePortalRecord>) -> SceneContentHandles {
    let manifest: SceneManifestAsset = serde_json::from_value(serde_json::json!({
        "schema_version":2, "id":id, "display_name":id, "runtime_scene":"data_driven",
        "world_min":[-50,-50], "world_max":[50,50], "terrains":[]
    })).unwrap();
    let world = app.world_mut();
    let scene_id = manifest.id.clone();
    let handles = SceneContentHandles {
        manifest: world.resource_mut::<Assets<SceneManifestAsset>>().add(manifest),
        portals: world.resource_mut::<Assets<ScenePortalsAsset>>().add(ScenePortalsAsset {
            scene_id: scene_id.clone(), portals: points, ..default()
        }),
        characters_path: None, placements: default(), boundaries: None,
        surface: None, vegetation: None, water: None,
    };
    world.resource_mut::<SceneContentRegistry>().scenes.insert(scene_id, handles.clone());
    handles
}

fn setup() -> (App, SceneContentHandles, SceneContentHandles) {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default(), PortalPlugin, super::super::ScenePortalDataPlugin))
        .init_resource::<Assets<Mesh>>()
        .init_resource::<Assets<StandardMaterial>>()
        .init_resource::<Assets<SceneManifestAsset>>()
        .init_resource::<Assets<ScenePortalsAsset>>()
        .init_resource::<Assets<SceneBoundariesAsset>>()
        .add_message::<AssetEvent<SceneManifestAsset>>()
        .add_message::<AssetEvent<ScenePortalsAsset>>()
        .add_message::<AssetEvent<SceneBoundariesAsset>>()
        .init_resource::<SceneContentRegistry>()
        .insert_resource(State::new(ScenePhase::Active))
        .insert_resource(ActiveDynamicScene { scene_id: Some(SceneId("MAP-a".into())) });
    let source = scene(&mut app, "MAP-a", vec![point("gate","MAP-b"), point("local","MAP-a")]);
    let target = scene(&mut app, "MAP-b", vec![point("gate","MAP-a")]);
    (app, source, target)
}

fn pair(app: &App, id: &str) -> [Entity; 2] {
    let world = app.world();
    let pair = world.resource::<ScenePortalRuntimeState>().applied[id].1;
    let anchor = world.get::<PortalAnchor>(pair[0]).unwrap();
    assert_eq!(anchor.id, id);
    assert_eq!(anchor.label, pair[1]);
    assert!(world.get::<PortalLabel>(pair[1]).is_some());
    pair
}

fn status(app: &App) -> &ScenePortalRuntimeStatus {
    app.world().resource::<ScenePortalRuntimeStatus>()
}

fn edit(app: &mut App, handles: &SceneContentHandles, edit: impl FnOnce(&mut Vec<ScenePortalRecord>)) {
    let world = app.world_mut();
    edit(&mut world.resource_mut::<Assets<ScenePortalsAsset>>().get_mut(&handles.portals).unwrap().portals);
    world.write_message(AssetEvent::Modified { id: handles.portals.id() });
    app.update();
}

#[test]
fn identical_reloads_keep_grounded_pairs_and_changes_only_replace_affected_points() {
    let (mut app, source, target) = setup();
    app.update();
    let gate = pair(&app, "gate");
    let local = pair(&app, "local");
    let materials = app.world().resource::<Assets<StandardMaterial>>().len();
    for entity in gate { app.world_mut().get_mut::<Transform>(entity).unwrap().translation.y += 31.; }
    edit(&mut app, &source, |points| points.reverse());
    app.world_mut().resource_mut::<SceneContentRegistry>().revision += 1;
    app.world_mut().write_message(AssetEvent::LoadedWithDependencies { id: target.manifest.id() });
    app.update();
    app.world_mut().write_message(AssetEvent::<SceneBoundariesAsset>::Modified { id: default() });
    app.update();
    assert_eq!(status(&app).revision, 1);
    assert_eq!(gate, pair(&app, "gate"));
    assert_eq!(local, pair(&app, "local"));
    assert!(gate.iter().all(|entity| app.world().get::<Transform>(*entity).unwrap().translation.y >= 31.));
    assert_eq!(app.world().resource::<Assets<StandardMaterial>>().len(), materials);
    // 跨图仅安全落点有变化，本图指向它的传送点要采用新数据，邻点不得跟着重建。
    edit(&mut app, &target, |points| points[0].arrival = [9., 1., 0.]);
    let replacement = pair(&app, "gate");
    assert_eq!(app.world().get::<Portal>(replacement[0]).unwrap().spawn_position, Vec3::new(9., 1., 0.));
    assert!(gate.iter().all(|e| app.world().get_entity(*e).is_err()));
    assert_eq!(local, pair(&app, "local"));
    app.update();
    assert_eq!(status(&app).revision, 2);
    assert!(!app.world().resource::<ScenePortalRuntimeState>().dirty);
    edit(&mut app, &source, |points| points.retain(|point| point.id == "local"));
    assert_eq!(status(&app).portal_count, 1);
    assert_eq!(status(&app).revision, 3);
    assert_eq!(local, pair(&app, "local"));
}

#[test]
fn duplicate_ids_fail_before_reuse_and_restoring_the_same_graph_clears_failure() {
    let (mut app, source, target) = setup();
    app.update();
    let gate = pair(&app, "gate");
    for handles in [&source, &target] {
        edit(&mut app, handles, |points| points.push(points[0].clone()));
        assert_eq!(status(&app).phase, ScenePortalRuntimePhase::Failed);
        assert!(status(&app).detail.contains("重复"));
        assert_eq!(gate, pair(&app, "gate"));
        edit(&mut app, handles, |points| { points.pop(); });
        assert_eq!(status(&app).phase, ScenePortalRuntimePhase::Ready);
        assert_eq!(status(&app).revision, 1);
    }
}

#[test]
fn losing_an_anchor_or_root_repairs_only_its_pair_and_switches_do_not_borrow_it() {
    let (mut app, _, _) = setup();
    app.update();
    let local = pair(&app, "local");
    for index in [1, 0] {
        let old = pair(&app, "gate");
        app.world_mut().despawn(old[index]);
        app.update();
        assert_ne!(old, pair(&app, "gate"));
        assert_eq!(local, pair(&app, "local"));
        assert!(old.iter().all(|e| app.world().get_entity(*e).is_err()));
    }
    assert_eq!(status(&app).revision, 3);
    app.world_mut().resource_mut::<ActiveDynamicScene>().scene_id = None;
    app.update();
    assert_eq!(status(&app).portal_count, 0);
    app.world_mut().resource_mut::<ActiveDynamicScene>().select(SceneId("MAP-a".into()));
    app.update();
    assert_ne!(local, pair(&app, "local"));
    assert_eq!(status(&app).revision, 4);
}

fn assert_support(app: &App, pair: [Entity; 2], source: Option<GroundSnapSource>) {
    for entity in pair {
        assert_eq!(app.world().get::<GroundSnapFilter>(entity).map(|filter| filter.source), source);
    }
}

#[test]
fn same_pose_rebinding_and_batch_replacement_move_only_the_bound_pair() {
    let (mut app, source, _) = setup();
    let owner = SceneId("MAP-a".into());
    let ids = ["low", "high"].map(|id| TerrainId::parse(id).unwrap());
    let [low, high] = crate::TerrainQuerySources::test_binding_batch(app.world_mut(), &owner, None, ids.clone());
    let bind = |app: &mut App, terrain_id| edit(app, &source, |points| {
        points[0].terrain_binding = Some(SceneTerrainBinding { terrain_id, local_pose: default(), local_height_offset: None });
    });
    bind(&mut app, ids[0].clone());
    let first = pair(&app, "gate");
    let local = pair(&app, "local");
    assert_support(&app, first, Some(GroundSnapSource::Instance(low)));
    assert_support(&app, local, None);
    bind(&mut app, ids[1].clone());
    let second = pair(&app, "gate");
    assert_ne!(first, second);
    assert_support(&app, second, Some(GroundSnapSource::Instance(high)));
    app.world_mut().write_message(AssetEvent::Modified { id: source.manifest.id() });
    app.update();
    assert_eq!(second, pair(&app, "gate"));
    assert_eq!(status(&app).revision, 2);
    bind(&mut app, TerrainId::parse("gone").unwrap());
    assert_eq!(status(&app).phase, ScenePortalRuntimePhase::Failed);
    assert!(status(&app).detail.contains("gone"));
    assert_eq!(second, pair(&app, "gate"));
    bind(&mut app, ids[1].clone());
    assert_eq!(status(&app).phase, ScenePortalRuntimePhase::Ready);
    assert_eq!(status(&app).revision, 2);
    // 不发任何资产事件，同 ID 同姿态换代也必须转向新的碰撞来源。
    let [_, next] = crate::TerrainQuerySources::test_binding_batch(app.world_mut(), &owner, None, ids);
    app.update();
    assert_support(&app, pair(&app, "gate"), Some(GroundSnapSource::Instance(next)));
    assert_eq!(local, pair(&app, "local"));
    assert_eq!(status(&app).revision, 3);
    edit(&mut app, &source, |points| points[0].terrain_binding = None);
    assert_support(&app, pair(&app, "gate"), None);
    assert_eq!(status(&app).revision, 4);
}

#[test]
fn legacy_single_terrain_uses_the_scene_collider_without_an_instance_address() {
    let (mut app, source, _) = setup();
    {
        let mut manifests = app.world_mut().resource_mut::<Assets<SceneManifestAsset>>();
        let mut manifest = manifests.get_mut(&source.manifest).unwrap();
        manifest.terrains = None;
        manifest.terrain.kind = feathrise_scene_content::SceneTerrainKind::Gltf;
    }
    edit(&mut app, &source, |points| {
        points[0].terrain_binding = Some(SceneTerrainBinding {
            terrain_id: TerrainId::legacy(), local_pose: default(), local_height_offset: None,
        });
    });
    assert_eq!(status(&app).phase, ScenePortalRuntimePhase::Ready);
    assert_support(&app, pair(&app, "gate"), Some(GroundSnapSource::OwnScene));
}

#[test]
fn new_terrain_index_changes_binding_pose_and_foreign_arrival_only_once() {
    use feathrise_scene_content::SceneTerrainKind;
    let (mut app, source, target) = setup();
    let terrain = |app: &mut App, handles: &SceneContentHandles, translation| {
        let mut manifests = app.world_mut().resource_mut::<Assets<SceneManifestAsset>>();
        let mut manifest = manifests.get_mut(&handles.manifest).unwrap();
        manifest.terrains = None;
        manifest.terrain.kind = SceneTerrainKind::Gltf;
        let mut objects = manifest.terrain_objects_for_edit();
        std::sync::Arc::make_mut(&mut objects)[0].transform = TerrainObjectTransform {
            translation, yaw_degrees: 30., scale: [2., 3., 4.], ..default()
        };
        manifest.terrains = Some(objects);
        drop(manifest);
        app.world_mut().write_message(AssetEvent::Modified { id: handles.manifest.id() });
    };
    let binding = SceneTerrainBinding {
        terrain_id: TerrainId::legacy(), local_pose: default(), local_height_offset: None,
    };
    let mut assets = app.world_mut().resource_mut::<Assets<ScenePortalsAsset>>();
    assets.get_mut(&source.portals).unwrap().portals[0].terrain_binding = Some(binding.clone());
    assets.get_mut(&target.portals).unwrap().portals[0].arrival_terrain_binding = Some(binding);
    terrain(&mut app, &source, [1., 2., 3.]);
    terrain(&mut app, &target, [7., 8., 9.]);
    let settle = |app: &mut App| {
        let start = std::time::Instant::now();
        loop {
            app.update();
            if status(app).phase != ScenePortalRuntimePhase::Waiting { break; }
            assert!(start.elapsed().as_secs() < 10, "{}", status(app).detail);
            std::thread::yield_now();
        }
        assert_eq!(status(app).phase, ScenePortalRuntimePhase::Ready);
    };
    settle(&mut app);
    let gate = pair(&app, "gate");
    assert_support(&app, gate, Some(GroundSnapSource::Unavailable));
    assert_support(&app, pair(&app, "local"), None);
    let root = app.world().get::<Transform>(gate[0]).unwrap();
    assert_eq!(root.translation, Vec3::new(1., 2., 3.));
    assert_eq!(root.scale, Vec3::new(2., 3., 4.));
    assert_eq!(app.world().resource::<ScenePortalRuntimeState>().applied["gate"].0.arrow_degrees, 30.);
    assert_eq!(app.world().get::<Portal>(gate[0]).unwrap().spawn_position, Vec3::new(7., 8., 9.));
    terrain(&mut app, &source, [1., 2., 3.]);
    settle(&mut app);
    assert_eq!(gate, pair(&app, "gate"));
    assert_eq!(status(&app).revision, 1);
    terrain(&mut app, &source, [1., 5., 3.]);
    terrain(&mut app, &target, [4., 5., 6.]);
    settle(&mut app);
    let changed = pair(&app, "gate");
    assert_eq!(status(&app).revision, 2);
    assert_eq!(app.world().get::<Transform>(changed[0]).unwrap().translation.y, 5.);
    assert_eq!(app.world().get::<Portal>(changed[0]).unwrap().spawn_position, Vec3::new(4., 5., 6.));
    let [actual] = crate::TerrainQuerySources::test_binding_batch(
        app.world_mut(), &SceneId("MAP-a".into()), None, [TerrainId::legacy()],
    );
    settle(&mut app);
    assert_support(&app, pair(&app, "gate"), Some(GroundSnapSource::Instance(actual)));
    assert_eq!(status(&app).revision, 3);
    edit(&mut app, &source, |points| points[0].terrain_binding = None);
    assert_support(&app, pair(&app, "gate"), None); // 对图仍有关联到达点，本图没有来源限定。
}

#[test]
fn same_source_instances_repair_their_own_roots_and_follow_parent_entry_changes() {
    use feathrise_scene_core::residency::{
        initialize_instance_context, InstanceResourceTable, SceneInstanceContextAppExt, SceneRuntimeScope,
    };
    use feathrise_scene_content::SceneInstanceRootRequest;
    let (mut app, source, _) = setup();
    let owner = SceneId("MAP-a".into());
    let [root_ground] = crate::TerrainQuerySources::test_binding_batch(
        app.world_mut(), &owner, None, [TerrainId::legacy()],
    );
    app.init_instance_resource::<ActiveDynamicScene>()
        .register_instance_resource::<State<ScenePhase>>()
        .insert_resource(SceneInstanceRootRequest { scene_id: Some(SceneId("MAP-parent".into())) });
    edit(&mut app, &source, |points| points[1].terrain_binding = Some(SceneTerrainBinding {
        terrain_id: TerrainId::legacy(), local_pose: default(), local_height_offset: None,
    }));
    let parent = pair(&app, "local");
    assert_support(&app, parent, Some(GroundSnapSource::Instance(root_ground)));
    let instance = app.world_mut().spawn_empty().id();
    initialize_instance_context(app.world_mut(), instance);
    // 候选子图必须在父批次宣布 ready 前解析同名地形，不能借用已激活的父图实体。
    let [child_ground] = crate::TerrainQuerySources::test_binding_batch(
        app.world_mut(), &owner, Some(instance), [TerrainId::legacy()],
    );
    app.insert_resource(SceneInstanceGraph { root_scene_id: Some(owner), revision: 2, ..default() })
        .insert_resource(crate::SubsceneRuntimeStatus { ready: false, ..default() });
    app.world_mut().resource_mut::<InstanceResourceTable<State<ScenePhase>>>()
        .values.insert(instance, State::new(ScenePhase::Active));
    app.world_mut().resource_mut::<InstanceResourceTable<ActiveDynamicScene>>().values
        .get_mut(&instance).unwrap().select(SceneId("MAP-a".into()));
    app.insert_resource(SceneRuntimeScope { instance: Some(instance), ..default() });
    app.update();
    let child = |app: &App| app.world().resource::<InstanceResourceTable<ScenePortalRuntimeState>>()
        .values[&instance].applied["local"].1;
    let revision = |app: &App| app.world().resource::<InstanceResourceTable<ScenePortalRuntimeStatus>>()
        .values[&instance].revision;
    let first = child(&app);
    assert_ne!(first, parent);
    assert_support(&app, first, Some(GroundSnapSource::Instance(child_ground)));
    assert_eq!(revision(&app), 1);
    assert_eq!(app.world().get::<Portal>(first[0]).unwrap().target_scene_id.as_deref(), Some("MAP-parent"));
    app.insert_resource(SceneRuntimeScope::default());
    app.world_mut().despawn(first[1]);
    app.update();
    assert_eq!(pair(&app, "local"), parent);
    assert_eq!(status(&app).revision, 1);
    app.insert_resource(SceneRuntimeScope { instance: Some(instance), ..default() });
    app.update();
    assert_ne!(child(&app), first);
    assert_eq!(revision(&app), 2);
    app.world_mut().resource_mut::<SceneInstanceRootRequest>().scene_id = Some(SceneId("MAP-other".into()));
    app.update();
    assert_eq!(revision(&app), 3);
    assert_eq!(app.world().get::<Portal>(child(&app)[0]).unwrap().target_scene_id.as_deref(), Some("MAP-other"));
    // 同一地址只更新子地形定义时，父图无需重新发布修订。
    let mut updated = app.world().get::<crate::TerrainObjectInstance>(child_ground).unwrap().clone();
    std::sync::Arc::make_mut(&mut updated.definition).transform.translation = [2., 4., 6.];
    app.world_mut().entity_mut(child_ground).insert(updated.clone());
    app.update();
    let moved = child(&app);
    assert_eq!(app.world().get::<Transform>(moved[0]).unwrap().translation, Vec3::new(2., 4., 6.));
    assert_support(&app, moved, Some(GroundSnapSource::Instance(child_ground)));
    app.world_mut().entity_mut(child_ground).insert(updated);
    app.update();
    assert_eq!(child(&app), moved);
    assert_eq!(revision(&app), 4);
    assert_eq!(pair(&app, "local"), parent);
    assert_eq!(status(&app).revision, 1);
}

#[test]
fn preview_boundary_and_terrain_notifications_recompute_only_effective_pose() {
    let (mut app, source, _) = setup();
    app.init_resource::<SceneAuthorPreview>();
    app.update();
    let gate = pair(&app, "gate");
    let mut portals = app.world_mut().resource_mut::<Assets<ScenePortalsAsset>>();
    let snapshot = portals.get(&source.portals).unwrap().clone();
    let preview = portals.add(snapshot.clone());
    let map = snapshot.scene_id;
    app.world_mut().resource_mut::<SceneAuthorPreview>().active = Some(SceneAuthorPreviewHandles {
        scene_id: map.clone(), portals: preview.clone(), placements: default(), boundaries: None,
    });
    app.update();
    assert_eq!(gate, pair(&app, "gate"));
    assert_eq!(status(&app).revision, 1);
    app.insert_resource(SceneInstanceGraph { root_scene_id: Some(map.clone()), revision: 1, ..default() })
        .insert_resource(crate::SubsceneRuntimeStatus { ready: true, applied_revision: 1, ..default() });
    app.update();
    assert_eq!(gate, pair(&app, "gate"));
    assert_eq!(status(&app).revision, 1);
    let boundary = SceneBoundariesAsset::rectangular_default(&map, [-20., -30.], [20., 30.], -2., 10.).unwrap();
    let handle = app.world_mut().resource_mut::<Assets<SceneBoundariesAsset>>().add(boundary);
    app.world_mut().resource_mut::<SceneAuthorPreview>().active.as_mut().unwrap().boundaries = Some(handle.clone());
    app.update();
    let east = pair(&app, "gate");
    assert_ne!(gate, east);
    assert_eq!(app.world().resource::<ScenePortalRuntimeState>().applied["gate"].0.arrow_degrees, 90.);
    app.world_mut().write_message(AssetEvent::Modified { id: handle.id() });
    app.update();
    assert_eq!(east, pair(&app, "gate"));
    // 旧地形尚未采用时，保留完整旧图，不能将临时作者位置提前发布给碰撞。
    app.world_mut().resource_mut::<SceneInstanceGraph>().revision = 2;
    edit(&mut app, &SceneContentHandles { portals: preview, ..source }, |points| points[0].position = [-8., 3., 1.]);
    assert_eq!(status(&app).phase, ScenePortalRuntimePhase::Waiting);
    assert_eq!(east, pair(&app, "gate"));
    app.world_mut().resource_mut::<crate::SubsceneRuntimeStatus>().applied_revision = 2;
    app.update();
    let west = pair(&app, "gate");
    assert_ne!(east, west);
    assert_eq!(app.world().get::<Transform>(west[0]).unwrap().translation, Vec3::new(-8., 3., 1.));
    assert_eq!(app.world().resource::<ScenePortalRuntimeState>().applied["gate"].0.arrow_degrees, 270.);
    assert_eq!(status(&app).revision, 3);
    app.world_mut().resource_mut::<SceneAuthorPreview>().active = None;
    app.update();
    assert_eq!(status(&app).revision, 4);
    assert_eq!(app.world().resource::<ScenePortalRuntimeState>().applied["gate"].0.arrow_degrees, 12.);
}
