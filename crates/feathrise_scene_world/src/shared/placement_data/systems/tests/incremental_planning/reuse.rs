//! 分帧规划的静态结论必须与原候选条件一致，动态实体复核另由 candidate 的真实交接覆盖。

use super::*;
use feathrise_scene_content::{EditableMeshGeometry, SceneTerrainBinding, TerrainId};
use feathrise_scene_model::planning::{PlacementMotion, PlacementSource};
use feathrise_scene_placement::reuse_placement;

#[test]
fn placement_reuse_matches_original_candidate_checks() {
    use ScenePlacementAssetTarget as Target;

    let mut targets = vec![
        Target::DEFAULT_CUBOID,
        Target::DEFAULT_CUBOID.into_editable().unwrap(),
        Target::EditableMesh {
            geometry: EditableMeshGeometry::from_plane_size_mm([1000, 2000]).unwrap(),
            color_srgb: [160; 3],
            roughness_milli: 700,
            collision: true,
        },
        Target::from_local_light([1.; 3], 1., None, None).unwrap(),
        Target::from_local_light([1.; 3], 1., None, Some([0.1, 0.5])).unwrap(),
        Target::from_rect_light([1.; 3], 1., 5., 1., 1.).unwrap(),
        Target::from_wind_zone(2., 0.5).unwrap(),
    ];
    for collision in [false, true] {
        targets.extend([
            Target::Scene {
                collision,
                animation_controller: None,
            },
            Target::Mesh {
                mesh: 2,
                materials: vec![None, Some(0)].into(),
                collision,
            },
            Target::Primitive {
                mesh: 2,
                primitive: 0,
                material: None,
                collision,
            },
        ]);
    }
    for target in targets {
        let mut row = record(0);
        row.asset_target = target;
        // 地形、地面绑定、建筑预设与片段各有两态，每一项都要覆盖目录换代和未换代。
        for flags in 0..16 {
            row.terrain_patch = (flags & 1 != 0).then(Default::default);
            row.terrain_binding = (flags & 2 != 0).then(|| SceneTerrainBinding {
                terrain_id: TerrainId::legacy(),
                local_pose: Default::default(),
                local_height_offset: None,
            });
            row.building_preset_id = (flags & 4 != 0).then(|| "arch".into());
            let motion = flags & 8 != 0;
            let route = reuse_placement(&row, motion);
            let target = &row.asset_target;
            assert_eq!(route.source == PlacementSource::Scene, target.is_scene0());
            assert_eq!(
                route.source == PlacementSource::DirectMesh,
                matches!(target, Target::Mesh { .. } | Target::Primitive { .. })
            );
            assert_eq!(
                route.source == PlacementSource::BuiltinMesh,
                target.is_builtin_mesh()
            );
            assert_eq!(
                route.source == PlacementSource::LightOrWind,
                target.is_builtin() && !target.is_builtin_mesh()
            );
            assert_eq!(
                route.static_gltf_collision,
                !motion && target.has_gltf_collision()
            );
            for active in [16, 17] {
                let rebuild = row.terrain_patch.is_some()
                    || (!motion && target.has_gltf_collision())
                    || row.terrain_binding.is_some()
                    || (row.building_preset_id.is_some() && active != 17);
                assert_eq!(
                    route.allows_reuse(active, 17),
                    !rebuild,
                    "{target:?} {flags} {active}"
                );
            }
        }
    }
}

#[test]
fn direct_route_uses_the_motion_accepted_by_the_planner() {
    let (_app, clips) = crate::shared::placement_data::motion::manual_motion_app();
    // 纯材质片段不需要移动碰撞盒。两条路径均须验证规划最终接受的轨道和碰撞门。
    let node = serde_json::json!({
        "asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[0,1]}],
        "nodes":[{"extras":{"feathrise_scene_id":"SCENE-motion","feathrise_scene_animation":true,
            "feathrise_scene_animation_draft":{"name":"颜色","duration_seconds":1.0,"playback":"once","auto_play":false,
                "feathrise_material_tracks":{"door":{"color":[{"time":0.0,"value":[1.0,0.0,0.0]}]}}}}},
            {"extras":{"feathrise_id":"door","feathrise_placement":r#"{"asset_target":{"kind":"primitive","mesh":0,"primitive":0}}"#}}]
    });
    let file = bevy::gltf::gltf::Gltf::from_slice(&serde_json::to_vec(&node).unwrap()).unwrap();
    let material = feathrise_scene_content::SceneMotionAsset::from_standard_glb(&file, default());
    let map = SceneId::parse("SCENE-motion").unwrap();
    let registry = empty_building_registry();
    // 同一份手动 GLB 位置轨没有移动碰撞盒。开启碰撞后必须回退到静态图元，不能提前冻结为可复用。
    for (clips, collision) in [(&clips, false), (&clips, true), (&material.clips, false), (&material.clips, true)] {
        let expected = PlacementMotion::Glb(clips.placement("door").unwrap().clone());
        assert!(clips.automatic().is_empty());
        let mut row = record(0);
        row.id = "door".into();
        row.asset_target = ScenePlacementAssetTarget::Primitive { mesh: 0, primitive: 0, material: None, collision };
        let document = ScenePlacementsAsset { scene_id: map.clone(), placements: vec![row], ..default() };
        let mut work = planning::begin_planning(
            1, 1, map.clone(), 1, registry.revision,
            asset_id::<SceneManifestAsset>(1), asset_id::<ScenePlacementsAsset>(2),
            Rect::from_corners(Vec2::splat(-10.), Vec2::splat(10.)), 1,
        );
        work.motion_tracks = Some(Default::default());
        work.motion_clips = Some(clips.clone());
        let step = planning::advance_planning(&mut work, &document, &registry, &mut |_| Handle::default()).unwrap();
        assert!(step.complete);
        let (pending, _) = planning::finish_planning(work);
        let plan = &pending.plans[0];
        assert_eq!(plan.route.source, PlacementSource::DirectMesh);
        assert_eq!(plan.route.static_gltf_collision, collision);
        assert_eq!(plan.route.allows_reuse(1, 1), !collision);
        if collision && !expected.has_material() {
            assert!(plan.motion.is_none());
        } else {
            assert!(plan.motion.as_ref().unwrap().shares_definition(&expected));
        }
    }
}

#[test]
fn placement_plan_layout_compared_with_original_fields() {
    // 同一目标平台、相同编译选项与真实字段类型，包含 Rust 的对齐填充。
    #[allow(dead_code)]
    struct Original {
        motion: Option<PlacementMotion>,
        record: ScenePlacementRecord,
        scene: Handle<WorldAsset>,
        transform: Transform,
    }
    let before = size_of::<Original>();
    let after = size_of::<PendingPlacementPlan>();
    eprintln!(
        "摆放计划每项 {before} → {after} 字节，{LARGE_SCENE_FIXTURE_COUNT} 项夹具减少 {} 字节",
        before.saturating_sub(after) * LARGE_SCENE_FIXTURE_COUNT
    );
    assert!(after <= before);
}

#[test]
fn placement_plan_keeps_the_exact_source_and_resolved_transform_bits() {
    use feathrise_scene_content::TerrainObjectTransform;
    use feathrise_scene_model::planning::PlacementPlanner;
    use feathrise_scene_placement::planning::BatchPlanner;

    let map = SceneId::parse("MAP-exact-placement").unwrap();
    let bounds = Rect::from_corners(Vec2::splat(-10.), Vec2::splat(10.));
    let mut source = record(0);
    source.translation = [-0.0, 0.125, -1.25];
    source.scale = [0.5, 3.5, 0.125];
    source
        .set_rotation(Quat::from_euler(EulerRot::YXZ, 0.44, 1.24, -0.125))
        .unwrap();
    let mut bound = record(1);
    bound.terrain_binding = Some(SceneTerrainBinding {
        terrain_id: TerrainId::legacy(),
        local_pose: Default::default(),
        local_height_offset: None,
    });
    let resolved = TerrainObjectTransform {
        translation: [7.25, -0.0, -3.5],
        yaw_degrees: 189.5,
        pitch_degrees: 35.25,
        roll_degrees: -82.5,
        scale: [2.5, 0.75, 5.],
    };
    let expected = [
        source.validated_transform(&map, bounds).unwrap(),
        resolved.as_transform(),
    ];
    let document = ScenePlacementsAsset {
        schema_version: feathrise_scene_content::SCENE_SCHEMA_VERSION,
        scene_id: map.clone(),
        placements: vec![source, bound],
    };
    let registry = empty_building_registry();
    let mut work = planning::begin_planning(
        1,
        1,
        map,
        1,
        registry.revision,
        asset_id::<SceneManifestAsset>(1),
        asset_id::<ScenePlacementsAsset>(2),
        bounds,
        2,
    );
    let step = BatchPlanner::advance_planning_bound(
        &mut work,
        &document,
        &registry,
        &mut |_| Handle::default(),
        &mut |source| Ok(source.terrain_binding.as_ref().map(|_| resolved)),
    )
    .unwrap();
    assert!(step.complete);
    let (pending, _) = planning::finish_planning(work);
    assert_eq!(pending.plans.len(), expected.len());
    for (plan, pose) in pending.plans.iter().zip(expected) {
        let actual = plan.transform();
        assert_eq!(
            actual.translation.to_array().map(f32::to_bits),
            pose.translation.to_array().map(f32::to_bits)
        );
        assert_eq!(
            actual.rotation.to_array().map(f32::to_bits),
            pose.rotation.to_array().map(f32::to_bits)
        );
        assert_eq!(
            actual.scale.to_array().map(f32::to_bits),
            pose.scale.to_array().map(f32::to_bits)
        );
    }
    assert!(pending.plans[0].route.allows_reuse(1, 2));
    assert!(!pending.plans[1].route.allows_reuse(1, 1));
}
