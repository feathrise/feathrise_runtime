//! 正式流送驱动的场景归属、摆放修订与单飞取消回归。这里只读任务输入，不替换生产选层逻辑。
use super::*;
use crate::shared::placement_data::{ScenePlacementRuntimeState, install_test_placement_rebuild};
use crate::{ScenePlacementRuntimePhase, ScenePlacementRuntimeStatus};
use feathrise_scene_content::{
    ActiveDynamicScene, BuildingPresetRegistry, SceneAuthorPreview, SceneAuthorPreviewHandles,
    SceneContentHandles, SceneContentRegistry, SceneManifestAsset, ScenePlacementsAsset, SceneTerrainKind,
};
use feathrise_scene_core::residency::{
    SceneInstanceContextAppExt, SceneRuntimeScope, SceneSourceFrame, initialize_instance_context,
    instance_resource, instance_resource_mut,
};
use feathrise_scene_core::state::ScenePhase;

fn requested(world: &World) -> &Identity {
    &instance_resource::<Runtime>(world).work.as_ref().expect("应按新需求派发一次窗口任务").identity
}

fn record(id: &Identity, label: &str, offset: f32) -> ScenePlacementRecord {
    let mut record = id.record.clone();
    record.id = label.into();
    record.translation[0] = offset;
    record
}

#[test]
fn stream_uses_only_the_preview_snapshot_published_by_the_placement_gate() {
    use crate::shared::world_asset_lifecycle::WorldAssetLifecycleIndex;
    use feathrise_scene_placement::planning::{BatchPlanner, PLACEMENT_PLAN_RECORD_BUDGET_PER_FRAME};
    let (mut app, id) = setup();
    let scene = id.scene_id.clone();
    app.add_plugins(bevy::asset::AssetPlugin::default())
        .init_asset::<SceneManifestAsset>()
        .init_asset::<ScenePlacementsAsset>()
        .init_resource::<WorldAssetLifecycleIndex>()
        .init_resource::<crate::ScenePlacementGateEpoch>()
        .init_resource::<crate::BuildingVegetationClearanceState>()
        .init_resource::<ScenePlacementRuntimeStatus>()
        .insert_resource(State::new(ScenePhase::Active))
        .insert_resource(crate::PlacementPlanningDriver::new::<BatchPlanner>())
        .insert_resource(BuildingPresetRegistry {
            catalog: default(),
            revision: 1,
            resolved: default(),
            last_error: None,
        })
        .insert_resource(ScenePlacementRuntimeState {
            active_scene: Some(ScenePhase::Active),
            active_scene_id: Some(scene.clone()),
            ..default()
        });
    install_test_placement_rebuild(&mut app);
    // 同图有磁盘记录和等长作者预览。首段含远层，最后一行才是最近的有效洞穴。
    let mut map: SceneManifestAsset = serde_json::from_value(serde_json::json!({
        "schema_version": feathrise_scene_content::SCENE_SCHEMA_VERSION, "id": scene,
        "display_name": "驻留作者层", "runtime_scene": "data_driven",
        "world_min": [-100, -100], "world_max": [100, 100], "default_spawn": [0, 0, 0]
    }))
    .unwrap();
    map.terrain.kind = SceneTerrainKind::SparseClipmap;
    let manifest = app.world_mut().resource_mut::<Assets<SceneManifestAsset>>().add(map);
    let mut rows = vec![record(&id, "far", 64.)];
    for index in 1..PLACEMENT_PLAN_RECORD_BUDGET_PER_FRAME {
        let mut disabled = record(&id, &format!("disabled-{index}"), 0.);
        Arc::make_mut(&mut disabled.editor).set_participation(false);
        rows.push(disabled);
    }
    rows.push(record(&id, "disk", 0.));
    let mut document = ScenePlacementsAsset { scene_id: scene.clone(), placements: rows, ..default() };
    let mut assets = app.world_mut().resource_mut::<Assets<ScenePlacementsAsset>>();
    let placements = assets.add(document.clone());
    document.placements.last_mut().unwrap().id = "preview".into();
    let preview = assets.add(document);
    app.insert_resource(SceneContentRegistry {
        scenes: [(
            scene.clone(),
            SceneContentHandles {
                manifest,
                placements,
                portals: default(),
                characters_path: None,
                surface: None,
                vegetation: None,
                water: None,
                boundaries: None,
            },
        )]
        .into(),
        ..default()
    })
    .insert_resource(SceneAuthorPreview {
        active: Some(SceneAuthorPreviewHandles {
            scene_id: scene,
            placements: preview.clone(),
            portals: default(),
            boundaries: None,
        }),
    });
    // 错图草稿不能在规划中或隐藏候选等待地形授信时催生不完整的窗口。
    app.world_mut().resource_mut::<TerrainVolumeStreamControl>().draft.as_mut().unwrap().0 =
        SceneId("MAP-other".into());
    app.update();
    let state = app.world().resource::<ScenePlacementRuntimeState>();
    assert_eq!(state.planning.as_ref().unwrap().next_record, PLACEMENT_PLAN_RECORD_BUDGET_PER_FRAME);
    assert!(state.streamed_volumes.is_empty());
    app.update();
    let state = app.world().resource::<ScenePlacementRuntimeState>();
    assert!(state.staging.is_some() && state.streamed_volumes.is_empty());
    assert!(app.world().resource::<Runtime>().work.is_none());
    tick(&mut app, |world| {
        world.resource::<ScenePlacementRuntimeStatus>().phase == ScenePlacementRuntimePhase::Ready
    });
    let state = app.world().resource::<ScenePlacementRuntimeState>();
    assert_eq!(state.streamed_volumes.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), ["far", "preview"]);
    // 资产原地改写先于下一次采用。流送必须读取正式批次的快照，不能回读新资产。
    app.world_mut()
        .resource_mut::<Assets<ScenePlacementsAsset>>()
        .get_mut(&preview)
        .unwrap()
        .placements
        .last_mut()
        .unwrap()
        .id = "unpublished".into();
    app.update();
    assert_eq!(requested(app.world()).record.id, "preview");
}

#[test]
fn child_stream_uses_parent_camera_and_keeps_local_author_and_player_foci_distinct() {
    use crate::scenes::dynamic_scene::sparse_runtime::DynamicClipmapAuthoringView;
    for author in [false, true] {
        let (mut app, id) = setup();
        app.register_instance_resource::<ActiveDynamicScene>()
            .register_instance_resource::<DynamicSceneRuntimeState>()
            .init_instance_resource::<ScenePlacementRuntimeState>()
            .init_instance_resource::<ScenePlacementRuntimeStatus>()
            .register_instance_resource::<Runtime>()
            .register_instance_resource::<TerrainVolumeStreamStatus>()
            .register_instance_resource::<TerrainVolumeStreamControl>()
            .register_instance_resource::<TerrainVolumePreviewRequest>()
            .register_instance_resource::<DynamicSceneRuntimeStatus>();
        let world = app.world_mut();
        let frame =
            SceneSourceFrame::from_transform(Transform::from_xyz(80., 40., -80.).with_scale(Vec3::splat(2.)));
        let camera = world
            .spawn((
                Camera3d::default(),
                GlobalTransform::from_translation(frame.to_world(Vec3::new(12., 4., 20.))),
            ))
            .id();
        world.resource_mut::<DynamicSceneRuntimeState>().camera = Some(camera);
        let instance = world.spawn_empty().id();
        initialize_instance_context(world, instance);
        world.insert_resource(SceneRuntimeScope { instance: Some(instance), frame });
        instance_resource_mut::<ActiveDynamicScene>(world).select(id.scene_id.clone());
        *instance_resource_mut::<DynamicSceneRuntimeState>(world) = DynamicSceneRuntimeState {
            active_scene_id: Some(id.scene_id.clone()),
            root: Some(id.root),
            sparse_height_path: Some("height".into()),
            ..default()
        };
        let player = frame.to_world(Vec3::new(4., -4., 36.));
        if author {
            world.spawn((crate::SceneRuntimeObserver, Transform::from_translation(player)));
        } else {
            world
                .query_filtered::<&mut Camera, With<DynamicClipmapAuthoringView>>()
                .single_mut(world)
                .unwrap()
                .is_active = false;
        }
        // 草稿在来源局部空间；作者观察中心和人物保持世界坐标，只有后者需要逆变换。
        *instance_resource_mut::<TerrainVolumeStreamControl>(world) = TerrainVolumeStreamControl {
            draft: Some((id.scene_id.clone(), id.record)),
            focus_override: Some(Vec3::new(24., 8., -16.)),
            focus_anchor: Some(Vec3::ZERO),
            ..default()
        };
        let mut drive = Schedule::default();
        drive.add_systems(systems::drive);
        drive.run(world);
        let request = requested(world);
        if author {
            assert_eq!(request.center, [3, 1, -2]);
            assert_eq!(request.physics_center, Some([0, -1, 4]));
            assert_eq!(instance_resource::<TerrainVolumeStreamControl>(world).physics_focus, Some(player));
        } else {
            assert_eq!(request.center, [1, 0, 2]);
            assert_eq!(request.physics_center, None);
        }
    }
}

#[test]
fn a_new_root_or_glb_handoff_drops_stale_display_lods_until_a_matching_plan_is_adopted() {
    use feathrise_terrain::volume::sparse::paged::VolumeDisplayLod;
    for through_glb in [false, true] {
        let (mut app, id) = setup();
        adopt_window(&mut app, &id);
        // 作者控制量跨根保留，但上一块地形的显示方案不能充当新根的已采用方案。
        let world = app.world_mut();
        world.resource_mut::<TerrainVolumeStreamControl>().display_lods =
            Arc::from([VolumeDisplayLod { outer_half_extent_meters: 16., spacing_meters: 0.25 }]);
        let root = world.spawn_empty().id();
        if through_glb {
            world.resource_mut::<DynamicSceneRuntimeState>().sparse_height_path = None;
            app.update();
            assert!(app.world().resource::<TerrainVolumeStreamControl>().display_lods.is_empty());
            assert!(app.world().resource::<Runtime>().work.is_none());
        }
        let mut scene = app.world_mut().resource_mut::<DynamicSceneRuntimeState>();
        scene.root = Some(root);
        scene.sparse_height_path = Some("new-height".into());
        app.update();
        assert!(app.world().resource::<TerrainVolumePreviewRequest>().target.is_none());
        assert!(app.world().resource::<TerrainVolumeStreamControl>().display_lods.is_empty());
        let next = requested(app.world());
        assert_eq!(next.root, root);
        assert!(next.lods.is_empty());
    }
}

#[test]
fn missing_scene_root_drains_work_without_registering_or_waiting_for_a_new_root() {
    let (mut app, id) = setup();
    let finish = held_work(&mut app, &id);
    app.update();
    app.world_mut().resource_mut::<DynamicSceneRuntimeState>().root = None;
    app.update();
    assert!(app.world().resource::<TerrainVolumeStreamControl>().native_busy);
    finish.send(()).unwrap();
    tick(&mut app, |world| !world.resource::<TerrainVolumeStreamControl>().native_busy);
    let state = app.world().resource::<Runtime>();
    assert!(state.work.is_none() && state.release.is_none() && state.pending.is_none());
    assert!(app.world().resource::<TerrainVolumePreviewRequest>().target.is_none());
    assert_eq!(app.world().resource::<Assets<Mesh>>().len(), 0);
}

/// 在途变动只替换需求，不提前归还后台槽。正式源与作者草稿共用相同的任务验收。
fn published() -> (App, Identity) {
    let (mut app, id) = setup();
    app.world_mut().resource_mut::<TerrainVolumeStreamControl>().draft = None;
    app.insert_resource(ScenePlacementRuntimeState {
        active_scene_id: Some(id.scene_id.clone()),
        streamed_volumes: vec![id.record.clone(), record(&id, "far", 64.)],
        dirty: false,
        ..default()
    })
    .insert_resource(ScenePlacementRuntimeStatus {
        scene_id: Some(id.scene_id.clone()),
        phase: ScenePlacementRuntimePhase::Ready,
        revision: 1,
        ..default()
    });
    (app, id)
}

fn ready(world: &World) -> bool {
    world.resource::<TerrainVolumeStreamStatus>().ready_for(
        world.resource::<DynamicSceneRuntimeState>(),
        world.resource::<ScenePlacementRuntimeStatus>(),
    )
}

fn editing_empty_layer() -> (App, Identity) {
    let (mut app, id) = published();
    let world = app.world_mut();
    world.resource_mut::<DynamicSceneRuntimeState>().ready_released = false;
    world.resource_mut::<ScenePlacementRuntimeState>().streamed_volumes.clear();
    world.resource_mut::<TerrainVolumeStreamControl>().editing = true;
    (app, id)
}

#[test]
fn long_editing_allows_an_empty_revision_but_never_starts_a_native_window() {
    let (mut app, id) = editing_empty_layer();
    // 非分页旧作者层只要尚未保存，editing 就可长期为真。无窗口需求时不能卡住新批次。
    for empty in [true, false] {
        if !empty {
            app.world_mut()
                .resource_mut::<ScenePlacementRuntimeState>()
                .streamed_volumes
                .push(id.record.clone());
            app.world_mut().resource_mut::<ScenePlacementRuntimeStatus>().revision += 1;
        }
        for _ in 0..3 {
            app.update();
            assert_eq!(ready(app.world()), empty);
            assert!(app.world().resource::<TerrainVolumePreviewRequest>().target.is_none());
            assert!(!app.world().resource::<TerrainVolumeStreamControl>().native_busy);
        }
    }
    app.world_mut().resource_mut::<TerrainVolumeStreamControl>().editing = false;
    app.update();
    assert!(requested(app.world()) == &id);
}

#[test]
fn editing_credits_only_the_adopted_author_operation_and_keeps_the_target_untouched() {
    use crate::shared::placement_data::terrain_topology_test_support::physical_collider;
    use crate::{ScenePlacementInstance, TerrainVolumeAuthorPreviewRoot};
    use feathrise_scene_content::{SceneInstancePath, TerrainId};

    let (mut app, id) = editing_empty_layer();
    let mut record = id.record;
    let patch = record.terrain_patch.as_mut().unwrap();
    patch.streamed_volume = false;
    patch.volume_cell_size = None;
    let world_cutout = patch.cutouts[0];
    let path = SceneInstancePath::root(id.scene_id.clone()).terrain(TerrainId::legacy());
    let world = app.world_mut();
    let root = world
        .spawn((
            Visibility::Hidden,
            GlobalTransform::IDENTITY,
            TerrainVolumeAuthorPreviewRoot(path),
            crate::DeferredTerrainPreviewCollider,
            ScenePlacementInstance::new(&id.scene_id, &record),
        ))
        .id();
    world.entity_mut(root).insert(collision_fixture(
        1,
        avian3d::prelude::Collider::trimesh(vec![Vec3::ZERO, Vec3::Z * 8., Vec3::X * 8.], vec![[0, 1, 2]]),
        Arc::from([(root, Handle::default())]),
    ));
    world.resource_mut::<TerrainVolumePreviewRequest>().target = Some(TerrainVolumePreviewTarget {
        scene_id: id.scene_id,
        entity: root,
        record,
        world_cutout,
        removal: false,
    });
    // 同一根由开洞转入撤销时，旧的显示回执不能代替同一实体的闭洞回执。
    for removal in [false, true] {
        app.world_mut().resource_mut::<TerrainVolumePreviewRequest>().target.as_mut().unwrap().removal =
            removal;
        for _ in 0..2 {
            app.update();
            assert!(!ready(app.world()));
            let request = app.world().resource::<TerrainVolumePreviewRequest>();
            assert!(!request.is_adopted(root, removal));
            assert_eq!(request.target.as_ref().map(|t| (t.entity, t.removal)), Some((root, removal)));
            assert_eq!(physical_collider(app.world(), root).is_some(), removal);
        }
        adopt_height(&mut app);
        tick(&mut app, ready);
        let request = app.world().resource::<TerrainVolumePreviewRequest>();
        assert!(request.is_adopted(root, removal));
        assert_eq!(request.target.as_ref().map(|t| (t.entity, t.removal)), Some((root, removal)));
        assert_eq!(physical_collider(app.world(), root).is_some(), !removal);
        assert!(!app.world().resource::<TerrainVolumeStreamControl>().native_busy);
        if !removal {
            // 清空请求后旧洞口还未恢复，此时与首载空层不同，不能借空目标放行。
            let target = app.world_mut().resource_mut::<TerrainVolumePreviewRequest>().target.take();
            app.update();
            assert!(!ready(app.world()) && physical_collider(app.world(), root).is_some());
            app.world_mut().resource_mut::<TerrainVolumePreviewRequest>().target = target;
        }
    }
    // 即使实体和撤销标志一致，换图后的作者请求也不能借旧回执放行。
    let other = SceneId("MAP-other".into());
    app.world_mut().resource_mut::<TerrainVolumePreviewRequest>().target.as_mut().unwrap().scene_id =
        other.clone();
    app.update();
    assert!(!ready(app.world()));
    assert_eq!(
        app.world().resource::<TerrainVolumePreviewRequest>().target.as_ref().unwrap().scene_id,
        other
    );
}

#[test]
fn a_replaced_editor_root_invalidates_the_old_credit_even_at_the_same_source_and_focus() {
    for mismatch in 0..3 {
        let (mut app, id) = published();
        let root = adopt_window(&mut app, &id);
        assert!(ready(app.world()));
        // F12 换根后请求仍指向同一路径和 ID。旧活动身份不能替新根证明已加载哪一块。
        let world = app.world_mut();
        let previous = world.spawn_empty().id();
        world.resource_mut::<Runtime>().observed_root = Some((previous, false));
        let mut resident = world.get_mut::<StreamedVolumeResident>(root).unwrap();
        match mismatch {
            0 => resident.center[0] += 1,
            1 => resident.physics_center = Some([1, 0, 0]),
            _ => resident.lod_signature ^= 1,
        }
        app.update();
        assert!(!ready(app.world()));
        assert!(app.world().resource::<Runtime>().active.is_none());
        assert!(requested(app.world()) == &id);
        assert_eq!(app.world().get::<Visibility>(root), Some(&Visibility::Inherited));
    }
}

#[test]
fn an_empty_layer_waits_for_the_old_hole_proxy_and_ray_source_to_be_withdrawn() {
    use crate::shared::placement_data::terrain_topology_test_support::physical_collider;
    for exclude in [false, true] {
        let (mut app, id) = published();
        app.world_mut().resource_mut::<ScenePlacementRuntimeState>().streamed_volumes.truncate(1);
        let root = adopt_window(&mut app, &id);
        assert!(ready(app.world()));
        if exclude {
            app.world_mut().resource_mut::<TerrainVolumeStreamControl>().excluded = Some(id.record.id);
        } else {
            app.world_mut().resource_mut::<ScenePlacementRuntimeState>().streamed_volumes.clear();
            app.world_mut().resource_mut::<ScenePlacementRuntimeStatus>().revision += 1;
        }
        // 需求已空，但高度面仍有洞。撤回必须等联合采用，不能提前放行首屏。
        for _ in 0..2 {
            app.update();
            assert!(!ready(app.world()));
            let topology = app.world().resource::<TerrainTopologyRuntime>();
            assert!(topology.desired.is_empty() && !topology.applied.is_empty());
            assert!(physical_collider(app.world(), root).is_some());
            assert_eq!(app.world().resource::<StaticTerrainRaytracingSources>().meshes().count(), 1);
        }
        adopt_height(&mut app);
        tick(&mut app, ready);
        assert!(app.world().resource::<TerrainVolumePreviewRequest>().adopted_root().is_none());
        assert!(app.world().resource::<TerrainTopologyRuntime>().applied.is_empty());
        assert!(physical_collider(app.world(), root).is_none());
        assert_eq!(app.world().resource::<StaticTerrainRaytracingSources>().meshes().count(), 0);
    }
    let (mut app, _) = published();
    app.world_mut().resource_mut::<ScenePlacementRuntimeState>().streamed_volumes.clear();
    app.update();
    assert!(ready(app.world()) && app.world().resource::<Runtime>().work.is_none());
}

#[test]
fn cancelling_then_returning_to_the_same_identity_never_revives_the_old_ticket() {
    let changes: [fn(&mut World, bool); 5] = [
        |w, away| w.resource_mut::<TerrainVolumeStreamControl>().editing = away,
        |w, away| {
            w.resource_mut::<TerrainVolumeStreamControl>().focus_override = away.then_some(Vec3::X * 64.)
        },
        |w, away| w.resource_mut::<TerrainVolumeStreamControl>().excluded = away.then(|| "volume".into()),
        |w, _| w.resource_mut::<ScenePlacementRuntimeStatus>().revision += 1,
        |w, away| {
            // 相机、正式修订和来源都未变化，仅作者中途接管再撤回了同一块的目标。
            let target = away.then(|| {
                let identity = requested(w).clone();
                TerrainVolumePreviewTarget {
                    entity: w.spawn_empty().id(),
                    scene_id: identity.scene_id,
                    world_cutout: identity.record.terrain_patch.as_ref().unwrap().cutouts[0],
                    record: identity.record,
                    removal: false,
                }
            });
            w.resource_mut::<TerrainVolumePreviewRequest>().target = target;
        },
    ];
    for change in changes {
        let (mut app, id) = published();
        let finish = held_work(&mut app, &id);
        let ticket = app.world().resource::<Runtime>().work.as_ref().unwrap().progress.clone();
        app.update();
        change(app.world_mut(), true);
        app.update();
        change(app.world_mut(), false);
        app.update();
        assert!(Arc::ptr_eq(&ticket, &app.world().resource::<Runtime>().work.as_ref().unwrap().progress));
        finish.send(()).unwrap();
        tick(&mut app, |world| {
            let state = world.resource::<Runtime>();
            state.pending.is_some()
                || state.work.as_ref().is_some_and(|next| !Arc::ptr_eq(&next.progress, &ticket))
        });
        assert!(app.world().resource::<TerrainVolumePreviewRequest>().target.is_none());
        assert_eq!(app.world().resource::<Assets<Mesh>>().len(), 0);
        assert!(requested(app.world()) == &id);
    }
}

#[test]
fn startup_credit_tracks_the_current_focus_and_waits_for_ready_placements() {
    let (mut app, id) = published();
    app.world_mut().resource_mut::<DynamicSceneRuntimeState>().ready_released = false;
    work(&mut app, id.clone(), None, 0.);
    tick(&mut app, |world| !world.resource::<TerrainVolumeStreamControl>().native_busy);
    assert!(ready(app.world()));
    app.world_mut().resource_mut::<ScenePlacementRuntimeStatus>().phase =
        ScenePlacementRuntimePhase::Building;
    app.world_mut().resource_mut::<TerrainVolumeStreamControl>().focus_override = Some(Vec3::X * 64.);
    app.update();
    assert!(!ready(app.world()));
    let state = app.world().resource::<Runtime>();
    assert!(state.active.as_ref() == Some(&id) && state.work.is_none());
    app.world_mut().resource_mut::<ScenePlacementRuntimeStatus>().phase = ScenePlacementRuntimePhase::Ready;
    // 即使仍是同一摆放修订，窗口中心已变，不能用旧窗口让启动门提前放行。
    app.update();
    assert_eq!(requested(app.world()).record.id, "far");
    assert!(!ready(app.world()));
    assert!(app.world().resource::<Runtime>().active.as_ref() == Some(&id));
}

#[test]
fn withdrawing_a_pending_window_never_restores_over_a_new_author_target() {
    let (mut app, id) = setup();
    work(&mut app, id, Some(mesh()), 0.);
    tick(&mut app, |world| world.resource::<Runtime>().pending.is_some());
    let old = app.world().resource::<Runtime>().pending.as_ref().unwrap().root;
    let author = app.world_mut().spawn_empty().id();
    app.world_mut().resource_mut::<TerrainVolumePreviewRequest>().target.as_mut().unwrap().entity = author;
    app.world_mut().resource_mut::<TerrainVolumeStreamControl>().editing = true;
    app.update();
    assert!(app.world().resource::<Runtime>().pending.is_none());
    assert!(app.world().get_entity(old).is_err());
    assert_eq!(app.world().resource::<TerrainVolumePreviewRequest>().target.as_ref().unwrap().entity, author);
}
