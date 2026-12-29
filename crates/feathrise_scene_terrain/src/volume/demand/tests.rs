//! 直接走已装配的体积需求入口，核对草稿归属、正式选层和双焦点。
use super::super::VOLUME_JOBS;
use super::*;
use feathrise_scene_content::{SceneId, ScenePlacementTerrainPatch, SceneTerrainCutout, TerrainId};
use feathrise_scene_model::planning::TerrainPlacementFilter;
use std::sync::Arc;

fn layer(id: &str, x: f32) -> ScenePlacementRecord {
    ScenePlacementRecord {
        collision_layer: default(),
        mesh_lod: None,
        terrain_binding: None,
        editor: default(),
        terrain_patch: Some(ScenePlacementTerrainPatch {
            sculpted_volume: true,
            streamed_volume: true,
            volume_cell_size: Some(0.25),
            cutouts: vec![SceneTerrainCutout {
                min: [x, 0.],
                max: [x + 2., 2.],
            }],
            ..default()
        }),
        id: id.into(),
        asset_path: format!("volume_sculpt/{id}.glb"),
        asset_target: default(),
        building_preset_id: None,
        courtyard: None,
        translation: [0.; 3],
        height_mode: default(),
        terrain_offset: 0.,
        yaw_degrees: 0.,
        scale: [1.; 3],
    }
}

fn input<'a>(
    scene_id: &'a SceneId,
    filter: &'a TerrainPlacementFilter,
    records: &'a [ScenePlacementRecord],
) -> VolumeDemand<'a> {
    VolumeDemand {
        scene_id,
        filter,
        records,
        draft: None,
        excluded: None,
        focus: Vec3::ZERO,
        local_override: None,
        physics_focus: None,
    }
}

#[test]
fn raw_terrain_yaw_and_composed_pose_keep_the_same_boundary_block() {
    use feathrise_scene_content::{SceneInstanceTransform, TerrainObjectTransform};

    // 手写清单保留原角。显式地形的局部姿态用原值，世界姿态先与父场景合成。
    let terrain = TerrainObjectTransform {
        yaw_degrees: -0.000001,
        ..default()
    };
    let local = SceneInstanceTransform {
        yaw_degrees: terrain.yaw_degrees,
        ..default()
    };
    let root = SceneInstanceTransform::default().compose(&local);
    let world = Vec3::new(8., 0., 4.);
    for pose in [
        terrain.as_transform(),
        local.as_transform(),
        root.as_transform(),
    ] {
        let point = pose.to_matrix().inverse().transform_point3(world);
        assert_eq!(block(point, 0.25), [1, 0, 0]);
    }

    // 恰比整圈小一格的可表示角仍要保留。
    let near = TerrainObjectTransform {
        yaw_degrees: 360.0_f32.next_down(),
        ..terrain
    };
    assert_ne!(near.rotation() * Vec3::Z, Vec3::Z);
}

#[test]
fn only_the_current_enabled_streamed_draft_overrides_the_formal_layer() {
    let scene = SceneId("map".into());
    let filter = TerrainPlacementFilter::Terrain(TerrainId::legacy());
    let records = [layer("formal", 0.), layer("under-brush", 80.)];
    let mut disabled = layer("disabled", 0.);
    Arc::make_mut(&mut disabled.editor).disabled = true;
    let mut static_patch = layer("static", 0.);
    static_patch.terrain_patch.as_mut().unwrap().streamed_volume = false;
    let mut candidates = default();
    let draft = (scene.clone(), layer("draft", 80.));
    let mut foreign = draft.clone();
    foreign.1.terrain_patch.as_mut().unwrap().terrain_id = Some(TerrainId::parse("east").unwrap());
    for other in [
        (SceneId("other".into()), layer("d", 0.)),
        foreign,
        (scene.clone(), disabled),
        (scene.clone(), static_patch),
    ] {
        let mut query = input(&scene, &filter, &records);
        query.draft = Some(&other);
        query.local_override = Some(Vec3::X * 80.);
        let selected = (VOLUME_JOBS.demand)(&mut candidates, query).unwrap();
        assert!(std::ptr::eq(selected.record, &records[0]));
        assert_eq!(selected.center, [0; 3]);
    }
    for published in [records.as_slice(), &[]] {
        let mut query = input(&scene, &filter, published);
        query.draft = Some(&draft);
        query.excluded = Some("draft");
        query.local_override = Some(Vec3::X * 80.);
        let selected = (VOLUME_JOBS.demand)(&mut candidates, query).unwrap();
        assert!(std::ptr::eq(selected.record, &draft.1));
        assert_eq!(selected.center, [10, 0, 0]);
    }
}

#[test]
fn saving_the_draft_keeps_the_local_stroke_until_the_view_moves() {
    let scene = SceneId("map".into());
    let filter = TerrainPlacementFilter::All;
    let records = [layer("view", 0.), layer("saved", 80.)];
    let mut candidates = default();
    for (stroke, expected) in [(Some(Vec3::X * 80.), 1), (None, 0)] {
        let mut query = input(&scene, &filter, &records);
        query.local_override = stroke;
        let selected = (VOLUME_JOBS.demand)(&mut candidates, query).unwrap();
        assert!(std::ptr::eq(selected.record, &records[expected]));
    }
}

#[test]
fn removing_the_only_layer_or_excluding_it_does_not_return_the_cached_record() {
    let scene = SceneId("map".into());
    let filter = TerrainPlacementFilter::All;
    let records = [layer("only", 0.)];
    let mut candidates = default();
    for excluded in [None, Some("only"), None] {
        let mut query = input(&scene, &filter, &records);
        query.excluded = excluded;
        assert_eq!(
            (VOLUME_JOBS.demand)(&mut candidates, query).is_none(),
            excluded.is_some()
        );
    }
    assert!((VOLUME_JOBS.demand)(&mut candidates, input(&scene, &filter, &[])).is_none());
}

#[test]
fn same_chunk_motion_and_exclusion_keep_document_order_on_ties() {
    let scene = SceneId("map".into());
    let filter = TerrainPlacementFilter::All;
    let records = [layer("z", 0.), layer("a", 4.)];
    let mut candidates = default();
    for (x, excluded, expected) in [
        (3., None, 0),
        (3.01, None, 1),
        (3.01, Some("a"), 0),
        (3.01, None, 1),
        (3., None, 0),
    ] {
        let mut query = input(&scene, &filter, &records);
        query.focus.x = x;
        query.excluded = excluded;
        let selected = (VOLUME_JOBS.demand)(&mut candidates, query).unwrap();
        assert_eq!(selected.center, [0; 3]);
        assert!(std::ptr::eq(selected.record, &records[expected]));
    }
}

#[test]
fn streamed_editor_draft_keeps_both_windows_with_a_shifted_origin() {
    // 对照编辑器真实 v3 重开。笔触经记录原点往返，玩家从地形坐标直接进入窗口。
    let scene = SceneId("STREAM-EDITOR".into());
    let filter = TerrainPlacementFilter::Terrain(TerrainId::legacy());
    let mut record = layer("volume", -8.);
    record.terrain_patch.as_mut().unwrap().cutouts[0].max = [0., 16.];
    let hit = 12.0_f32.next_up();
    let origin = 4.0_f32.next_up();
    let local = Vec3::new(-4., 0., hit - origin);
    for (z, player, display_z, expected) in [
        (-11., None, 1, None),
        (-11., Some(Vec3::new(177., 10., 153.)), 1, Some([20, 0, 20])),
        (origin, Some(Vec3::new(9., 10., hit)), 0, Some([-1, 0, 1])),
        (0.4, None, 0, None),
    ] {
        record.translation = [13., 10., z];
        let draft = (scene.clone(), record.clone());
        let focus = (VOLUME_JOBS.focus)(VolumeFocusInput {
            author: Some(Vec3::ZERO),
            focus_anchor: Some(Vec3::ZERO),
            focus_override: Some(local + Vec3::from_array(record.translation)),
            player,
            ..default()
        });
        let mut query = input(&scene, &filter, &[]);
        query.draft = Some(&draft);
        query.focus = focus.focus;
        query.local_override = focus.local_override;
        query.physics_focus = focus.physics_focus;
        let window = (VOLUME_JOBS.demand)(&mut default(), query).unwrap();
        assert_eq!(window.center, [-1, 0, display_z]);
        assert_eq!(window.physics_center, expected);
    }
}

#[test]
fn stationary_xz_keeps_the_layer_but_not_old_vertical_and_physics_blocks() {
    let scene = SceneId("map".into());
    let filter = TerrainPlacementFilter::All;
    let mut records = [layer("migrated", 0.)];
    records[0].translation = [-10., 4., 16.];
    records[0].terrain_patch.as_mut().unwrap().volume_cell_size = Some(0.125);
    let mut candidates = default();
    for (y, player, expected) in [(4., 16., 0), (3.99, 12., -1), (8., 20., 1)] {
        let mut query = input(&scene, &filter, &records);
        query.focus = Vec3::new(-10.1, y, 16.);
        query.physics_focus = Some(Vec3::new(-6., 4., player));
        let selected = (VOLUME_JOBS.demand)(&mut candidates, query).unwrap();
        assert_eq!(selected.center, [-1, expected, 0]);
        assert_eq!(selected.physics_center, Some([1, 0, expected]));
    }
}

#[test]
fn author_override_uses_world_distance_and_player_stays_independent() {
    for (distance, clear) in [(0.25, false), (0.251, true)] {
        let view = Vec3::Y * distance;
        let selected = (VOLUME_JOBS.focus)(VolumeFocusInput {
            author: Some(view),
            player: Some(Vec3::X),
            camera: Some(Vec3::Z),
            focus_override: Some(Vec3::NEG_Y),
            focus_anchor: Some(Vec3::ZERO),
        });
        assert_eq!(selected.clear_override, clear);
        assert_eq!(selected.focus, view);
        assert_eq!(selected.local_override, (!clear).then_some(Vec3::NEG_Y));
        assert_eq!(selected.physics_focus, Some(Vec3::X));
    }
    for player in [Some(Vec3::X), None] {
        let selected = (VOLUME_JOBS.focus)(VolumeFocusInput {
            player,
            camera: Some(Vec3::Z),
            focus_override: Some(Vec3::NEG_Y),
            ..default()
        });
        assert_eq!(selected.focus, player.unwrap_or(Vec3::Z));
        assert_eq!(selected.local_override, None);
        assert_eq!(selected.physics_focus, None);
    }
}
