//! 使用真实状态调度、实体关系和资源槽验证驻留；三个动态场景共享同一个枚举。

use super::resources::ResidentEntityIndex;
use super::*;
use avian3d::prelude::*;
use bevy::{
    asset::AssetPlugin,
    ecs::{entity_disabling::Disabled, query::Allow},
    state::app::StatesPlugin,
};
use feathrise_scene_content::{ActiveDynamicScene, SceneId};
use feathrise_scene_core::residency::{ResidentSceneEntity, SceneResidencyAppExt};
use std::sync::Arc;
#[path = "gpu_tests.rs"]
mod gpu_tests;
#[path = "camera_tests.rs"]
mod camera_tests; // 真实Window/camera_system经过驻留恢复后重取当前尺寸与投影。

#[derive(Resource, Default)]
struct SceneRuntimeProof {
    pixels: Arc<Vec<u8>>,
    image: Handle<Image>,
    serial: usize,
}
#[derive(Resource, Default)]
struct ConstructionCounts {
    entered: usize,
    exited: usize,
}
#[derive(Component)]
struct SceneActor(u64);
#[derive(Component)]
struct OriginalDisabled;

fn cold_enter(
    mut commands: Commands,
    mut proof: ResMut<SceneRuntimeProof>,
    mut counts: ResMut<ConstructionCounts>,
    mut images: ResMut<Assets<Image>>,
) {
    counts.entered += 1;
    proof.serial = counts.entered;
    proof.pixels = Arc::new(vec![counts.entered as u8; 16_384]);
    proof.image = images.add(Image::default());
    commands
        .spawn((
            Name::new(format!("场景{}完整场景根", counts.entered)),
            SceneActor(0),
            DespawnOnExit(ScenePhase::Active),
            Visibility::Inherited,
            RigidBody::Static,
            Collider::cuboid(2.0, 2.0, 2.0),
        ))
        .with_children(|parent| {
            parent.spawn((Name::new("原相机"), Camera::default()));
            parent.spawn((Name::new("原隐藏节点"), Visibility::Hidden));
            parent.spawn((
                OriginalDisabled,
                Disabled,
                ColliderDisabled,
                RigidBodyDisabled,
                Collider::sphere(0.5),
                RigidBody::Static,
            ));
        });
    let mut gate = feathrise_scene_core::state::SceneStartupGate::waiting_for_collision(ScenePhase::Active);
    gate.collision_ready = true;
    gate.ready = true;
    commands.insert_resource(gate);
}
fn cold_exit(mut counts: ResMut<ConstructionCounts>) {
    counts.exited += 1;
}
fn update_actors(mut actors: Query<&mut SceneActor>) {
    for mut actor in &mut actors {
        actor.0 += 1;
    }
}

pub(in crate::shared) fn fixture() -> App {
    let mut app = App::new();
    install_fixture(&mut app);
    app
}

fn install_fixture(app: &mut App) {
    app.add_plugins((MinimalPlugins, AssetPlugin::default(), StatesPlugin))
        .init_state::<ScenePhase>()
        .init_resource::<ActiveDynamicScene>()
        .init_resource::<Assets<Image>>()
        .init_resource::<ConstructionCounts>();
    install(app);
    app.world_mut()
        .resource_mut::<SceneResidencyActivity>()
        .enabled = true;
    app.init_resident_resource::<SceneRuntimeProof>()
        .add_systems(OnEnter(ScenePhase::Active), cold_enter)
        .add_systems(OnExit(ScenePhase::Active), cold_exit)
        .add_resident_systems(Update, update_actors);
}

#[test]
fn live_preview_orphaned_heights_retire_through_existing_single_background_slot() {
    use feathrise_scene_content::{SparseHeightLiveOverride, SparseHeightSpec, SparseHeightTile, SparseHeightTileKey};
    let mut app = App::new();
    app.add_plugins(MinimalPlugins).init_resource::<ResidentScenes>();
    let spec = SparseHeightSpec::new([0.0; 2], [64.0; 2], 1.0, -8.0, 16.0).unwrap();
    let map = id("MAP-live-retire-slot");
    let mut weak = Vec::new();
    for revision in 1..=2 {
        let tile = Arc::new(SparseHeightTile::blank(&spec, SparseHeightTileKey { x: 0, z: 0 }).unwrap());
        weak.push(Arc::downgrade(&tile));
        let mut height = SparseHeightLiveOverride::default();
        height.retarget(Some(map.clone()), revision);
        height.publish_tiles(&map, revision, [tile]).unwrap();
        app.world_mut().resource_mut::<ResidentScenes>().retire_sparse_height(height);
    }
    assert!(weak.iter().all(|tile| tile.upgrade().is_some()));
    super::systems::retire_closed_scenes(app.world_mut());
    {
        let scenes = app.world().resource::<ResidentScenes>();
        assert!(scenes.retirement.is_some());
        assert_eq!(scenes.retired_resources.len(), 1, "一次只把一份根交给既有后台槽，不另开并发任务");
        assert!(weak[1].upgrade().is_some(), "第二份根仍在原队列，主帧不能提前释放");
    }
    for _ in 0..2000 {
        super::systems::retire_closed_scenes(app.world_mut());
        let scenes = app.world().resource::<ResidentScenes>();
        if scenes.retirement.is_none() && scenes.retired_resources.is_empty() { break; }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let scenes = app.world().resource::<ResidentScenes>();
    assert!(scenes.retirement.is_none() && scenes.retired_resources.is_empty());
    assert!(weak.iter().all(|tile| tile.upgrade().is_none()), "两份最后根最终都由唯一worker释放");
}
fn id(value: &str) -> SceneId {
    SceneId::parse(value).unwrap()
}

#[test]
fn cancelled_cold_loading_placeholder_is_retired_without_touching_other_scenes() {
    let mut app = fixture();
    let target = id("MAP-cancelled-before-enter");
    let other = id("MAP-other-resident");
    app.world_mut().resource_mut::<ResidentScenes>().ensure(target.clone(), ScenePhase::Active);
    app.world_mut().resource_mut::<ResidentScenes>().ensure(other.clone(), ScenePhase::Active);
    close_resident_scene(app.world_mut(), target.clone());
    systems::retire_closed_scenes(app.world_mut());
    assert!(!app.world().resource::<ResidentScenes>().contains(&target));
    assert!(app.world().resource::<ResidentScenes>().contains(&other));
}
pub(in crate::shared) fn enter_first(app: &mut App, map: &SceneId) -> Entity {
    app.world_mut()
        .resource_mut::<ActiveDynamicScene>()
        .select(map.clone());
    app.world_mut()
        .resource_mut::<NextState<ScenePhase>>()
        .set(ScenePhase::Active);
    app.update();
    mark_resident_document_open(app.world_mut(), map.clone());
    app.world_mut()
        .query_filtered::<Entity, With<SceneActor>>()
        .single(app.world())
        .unwrap()
}
pub(in crate::shared) fn prepare(app: &mut App, map: &SceneId) -> ResidentScenePreparation {
    prepare_resident_scene(app.world_mut(), map.clone(), ScenePhase::Active);
    for _ in 0..100 {
        app.update();
        let state = app.world().resource::<ResidentScenes>().preparation(map);
        if matches!(
            state,
            ResidentScenePreparation::ColdReady | ResidentScenePreparation::WarmReady
        ) {
            return state;
        }
        assert!(app.world().resource::<SceneResidencyActivity>().switching);
    }
    panic!("有界实体交接必须最终完成");
}
pub(in crate::shared) fn adopt(app: &mut App, map: &SceneId, warm: bool) {
    app.world_mut()
        .resource_mut::<ActiveDynamicScene>()
        .select(map.clone());
    arm_resident_scene_transition(app.world_mut());
    app.world_mut()
        .resource_mut::<NextState<ScenePhase>>()
        .set(if warm {
            ScenePhase::Active
        } else {
            ScenePhase::Loading
        });
    app.update();
    if !warm {
        app.world_mut()
            .resource_mut::<NextState<ScenePhase>>()
            .set(ScenePhase::Active);
        app.update();
    }
    mark_resident_document_open(app.world_mut(), map.clone());
    assert!(!app.world().resource::<SceneResidencyActivity>().switching);
}

#[test]
fn cold_loading_open_document_keeps_handoff_and_startup_gate_until_scene_entry() {
    // 作者草稿可早于三维冷载完成；LoadingScene里的目标标签不能被当作待暂停的源场景。
    for has_source in [false, true] {
        let mut app = fixture();
        let source = id("MAP-loading-source");
        let target = id("MAP-loading-target");
        let source_root = has_source.then(|| enter_first(&mut app, &source));
        assert_eq!(
            prepare(&mut app, &target),
            ResidentScenePreparation::ColdReady
        );
        app.world_mut()
            .resource_mut::<ActiveDynamicScene>()
            .select(target.clone());
        app.world_mut()
            .insert_resource(feathrise_scene_core::state::PendingSceneTransition::editor_scene(
                ScenePhase::Active,
                "测试冷载场景",
            ));
        arm_resident_scene_transition(app.world_mut());
        app.world_mut()
            .resource_mut::<NextState<ScenePhase>>()
            .set(ScenePhase::Loading);
        app.update();
        mark_resident_document_open(app.world_mut(), target.clone());
        for _ in 0..3 {
            app.update(); // 模拟关键资源仍在加载，但作者草稿已经采用且标签已经打开。
        }
        assert!(
            app.world()
                .contains_resource::<feathrise_scene_core::state::PendingSceneTransition>()
        );
        assert!(app.world().resource::<ResidentScenes>().active.is_none());
        assert!(
            app.world()
                .resource::<SceneResidencyActivity>()
                .active
                .is_none()
        );

        // 复用正式加载门的交接契约：消费请求、创建碰撞启动门并申请进入正式场景。
        app.world_mut()
            .remove_resource::<feathrise_scene_core::state::PendingSceneTransition>();
        app.world_mut()
            .insert_resource(feathrise_scene_core::state::SceneStartupGate::waiting_for_collision(
                ScenePhase::Active,
            ));
        app.world_mut()
            .resource_mut::<NextState<ScenePhase>>()
            .set(ScenePhase::Active);
        app.update();
        assert_eq!(
            *app.world().resource::<State<ScenePhase>>().get(),
            ScenePhase::Active,
            "加载请求已经消费后必须直接进入冷场景，不能再次暂停一个尚未创建的目标"
        );
        let scenes = app.world().resource::<ResidentScenes>();
        assert!(scenes.active_is(&target));
        assert!(!scenes.sleeping(&target));
        assert!(scenes.scenes[&target].resources.is_none());
        assert!(!app.world().resource::<SceneResidencyActivity>().switching);
        assert!(app.world().resource::<feathrise_scene_core::state::SceneStartupGate>().ready);
        let root = app
            .world_mut()
            .query_filtered::<Entity, With<SceneActor>>()
            .single(app.world())
            .unwrap();
        assert!(app.world().get::<Disabled>(root).is_none());
        assert_eq!(
            app.world().resource::<ConstructionCounts>().entered,
            1 + usize::from(has_source)
        );

        if let Some(source_root) = source_root {
            assert!(app.world().resource::<ResidentScenes>().sleeping(&source));
            assert!(app.world().get::<Disabled>(source_root).is_some());
            assert_eq!(
                prepare(&mut app, &source),
                ResidentScenePreparation::WarmReady
            );
            adopt(&mut app, &source, true);
            assert!(app.world().get::<Disabled>(source_root).is_none());
            assert!(app.world().resource::<feathrise_scene_core::state::SceneStartupGate>().ready);
            assert_eq!(app.world().resource::<ConstructionCounts>().entered, 2);
        }
    }
}

#[test]
fn external_cold_loading_preserves_source_and_enters_enabled_target_scene() {
    let mut app = fixture();
    let source = id("MAP-external-source");
    let target = id("MAP-external-target");
    let source_root = enter_first(&mut app, &source);
    app.world_mut()
        .resource_mut::<ActiveDynamicScene>()
        .select(target.clone());
    app.world_mut()
        .resource_mut::<NextState<ScenePhase>>()
        .set(ScenePhase::Loading);
    for _ in 0..20 {
        app.update();
        if *app.world().resource::<State<ScenePhase>>().get() == ScenePhase::Loading {
            break;
        }
    }
    // 传送等正式入口不预登记目标；仍应先暂停源图，再沿原加载页进入启用的目标场景。
    assert_eq!(
        *app.world().resource::<State<ScenePhase>>().get(),
        ScenePhase::Loading
    );
    assert!(app.world().resource::<ResidentScenes>().active.is_none());
    app.world_mut()
        .resource_mut::<NextState<ScenePhase>>()
        .set(ScenePhase::Active);
    app.update();
    assert!(app.world().resource::<ResidentScenes>().active_is(&target));
    assert!(app.world().resource::<ResidentScenes>().sleeping(&source));
    assert!(app.world().get::<Disabled>(source_root).is_some());
    let target_root = app
        .world_mut()
        .query_filtered::<Entity, With<SceneActor>>()
        .single(app.world())
        .unwrap();
    assert_ne!(target_root, source_root);
    assert!(app.world().get::<Disabled>(target_root).is_none());
    assert!(app.world().resource::<feathrise_scene_core::state::SceneStartupGate>().ready);
    assert_eq!(app.world().resource::<ConstructionCounts>().entered, 2);
}

#[test]
fn three_full_scenes_reuse_entities_resources_camera_and_collision_without_rebuilding() {
    let mut app = fixture();
    let (a, b, c) = (
        id("MAP-resident-a"),
        id("MAP-resident-b"),
        id("MAP-resident-c"),
    );
    let root_a = enter_first(&mut app, &a);
    let pixels_a = app.world().resource::<SceneRuntimeProof>().pixels.clone();
    let image_a = app.world().resource::<SceneRuntimeProof>().image.id();
    let camera_a = app.world().get::<Children>(root_a).unwrap()[0];
    let hidden_a = app.world().get::<Children>(root_a).unwrap()[1];
    let disabled_a = app.world().get::<Children>(root_a).unwrap()[2];
    assert_eq!(prepare(&mut app, &b), ResidentScenePreparation::ColdReady);
    let paused_tick = app.world().get::<SceneActor>(root_a).unwrap().0;
    adopt(&mut app, &b, false);
    assert_eq!(prepare(&mut app, &c), ResidentScenePreparation::ColdReady);
    adopt(&mut app, &c, false);
    for _ in 0..20 {
        app.update();
    }
    assert_eq!(
        app.world().get::<SceneActor>(root_a).unwrap().0,
        paused_tick
    );
    let mut all_actors = app
        .world_mut()
        .query_filtered::<&SceneActor, Allow<Disabled>>();
    assert_eq!(all_actors.iter(app.world()).count(), 3);
    assert!(app.world().get::<ColliderDisabled>(root_a).is_some());
    assert!(!app.world().get::<Camera>(camera_a).unwrap().is_active);
    assert_eq!(prepare(&mut app, &a), ResidentScenePreparation::WarmReady);
    assert!(!app.world().get::<Camera>(camera_a).unwrap().is_active); // 半采用场景不能先开启视图。
    adopt(&mut app, &a, true);
    let active = app
        .world_mut()
        .query_filtered::<Entity, With<SceneActor>>()
        .single(app.world())
        .unwrap();
    assert_eq!(active, root_a);
    let proof = app.world().resource::<SceneRuntimeProof>();
    assert!(Arc::ptr_eq(&pixels_a, &proof.pixels));
    assert_eq!(proof.image.id(), image_a);
    assert_eq!(proof.serial, 1);
    assert!(app.world().get::<Camera>(camera_a).unwrap().is_active);
    assert_eq!(
        *app.world().get::<Visibility>(hidden_a).unwrap(),
        Visibility::Hidden
    );
    assert!(app.world().get::<Disabled>(disabled_a).is_some());
    assert!(app.world().get::<ColliderDisabled>(disabled_a).is_some());
    assert!(app.world().get::<RigidBodyDisabled>(disabled_a).is_some());
    assert!(app.world().get::<ColliderDisabled>(root_a).is_none());
    assert!(app.world().get::<RigidBodyDisabled>(root_a).is_none());
    assert!(app.world().resource::<feathrise_scene_core::state::SceneStartupGate>().ready);
    let counts = app.world().resource::<ConstructionCounts>();
    assert_eq!((counts.entered, counts.exited), (3, 0));
}

#[test]
fn avian_spatial_query_only_hits_active_scene_and_restores_original_collider() {
    // 使用真实Avian碰撞树，而非只检查Disabled标记；同位置的两个场景不能互相命中。
    #[derive(Resource, Default)]
    struct RayProof(Option<Entity>);
    fn probe(query: SpatialQuery, mut proof: ResMut<RayProof>) {
        proof.0 = query
            .cast_ray(
                Vec3::Y * 4.0,
                Dir3::NEG_Y,
                10.0,
                true,
                &SpatialQueryFilter::default(),
            )
            .map(|hit| hit.entity);
    }
    let mut app = fixture();
    app.add_plugins((
        TransformPlugin,
        bevy::mesh::MeshPlugin,
        PhysicsPlugins::default(),
    ))
    .insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_secs_f64(1.0 / 60.0),
    ))
    .init_resource::<RayProof>()
    .add_systems(Last, probe.after(super::systems::advance_scene_residency));
    app.finish();
    let (a, b) = (id("MAP-physics-a"), id("MAP-physics-b"));
    let root_a = enter_first(&mut app, &a);
    app.update();
    assert_eq!(app.world().resource::<RayProof>().0, Some(root_a));
    prepare(&mut app, &b);
    assert_eq!(app.world().resource::<RayProof>().0, None);
    adopt(&mut app, &b, false);
    app.update();
    let root_b = app
        .world_mut()
        .query_filtered::<Entity, With<SceneActor>>()
        .single(app.world())
        .unwrap();
    assert_eq!(app.world().resource::<RayProof>().0, Some(root_b));
    prepare(&mut app, &a);
    assert_eq!(app.world().resource::<RayProof>().0, Some(root_a)); // 完整恢复但尚未开启相机；物理步仍由切换场景锁暂停。
    adopt(&mut app, &a, true);
    app.update();
    assert_eq!(app.world().resource::<RayProof>().0, Some(root_a));
    assert!(app.world().get::<Collider>(root_a).is_some());
    assert!(app.world().get::<Disabled>(root_b).is_some());
}

#[test]
fn without_residency_original_scoped_scene_and_exit_contract_are_unchanged() {
    let mut app = fixture();
    app.world_mut()
        .resource_mut::<SceneResidencyActivity>()
        .enabled = false;
    let root = enter_first(&mut app, &id("MAP-original-lifecycle"));
    assert!(app.world().get::<ResidentSceneEntity>(root).is_none());
    assert!(
        app.world()
            .resource::<ResidentEntityIndex>()
            .scenes
            .is_empty()
    );
    assert!(
        !app.world()
            .resource::<ResidentScenes>()
            .contains(&id("MAP-original-lifecycle"))
    );
    app.world_mut()
        .resource_mut::<NextState<ScenePhase>>()
        .set(ScenePhase::Loading);
    app.update();
    assert!(app.world().get_entity(root).is_err());
    assert_eq!(app.world().resource::<ConstructionCounts>().exited, 1);
}

#[test]
fn leaving_a_scene_without_an_author_tab_releases_its_deletion_guard() {
    // 玩法进入的场景没有作者标签，不会再有一次“关闭标签”通知来释放删除门。
    let mut app = fixture();
    let (a, b) = (id("SCENE-copy"), id("SCENE-source"));
    app.world_mut().resource_mut::<ActiveDynamicScene>().select(a.clone());
    app.world_mut().resource_mut::<NextState<ScenePhase>>().set(ScenePhase::Active);
    app.update();
    let root = app.world_mut().query_filtered::<Entity, With<SceneActor>>().single(app.world()).unwrap();
    assert!(app.world().resource::<ResidentScenes>().active_is(&a));
    app.world_mut().resource_mut::<NextState<ScenePhase>>().set(ScenePhase::Loading);
    app.update();
    assert!(app.world().get_entity(root).is_err());
    assert_eq!(app.world().resource::<ConstructionCounts>().exited, 1);
    let other = enter_first(&mut app, &b);
    for _ in 0..4 { app.update(); }
    let scenes = app.world().resource::<ResidentScenes>();
    assert!(scenes.active_is(&b) && app.world().get_entity(other).is_ok());
    assert!(!scenes.contains(&a), "原场景实体已退出，不能让已无文档的驻留记录永远拦截删除");
}

#[test]
fn late_registration_after_closing_the_last_tab_can_retire_but_an_open_scene_cannot() {
    let mut app = fixture();
    let (copy, source) = (id("SCENE-copy"), id("SCENE-source"));
    enter_first(&mut app, &copy);
    close_resident_scene(app.world_mut(), copy.clone());
    app.world_mut().resource_mut::<NextState<ScenePhase>>().set(ScenePhase::Idle);
    for _ in 0..8 { app.update(); }
    assert!(!app.world().resource::<ResidentScenes>().contains(&copy));

    // Idle 仍保留上次动态 ID。迟到根在原观察器里登记，根消失也不能当作删除已完成。
    let late = app.world_mut().spawn(DespawnOnExit(ScenePhase::Active)).id();
    assert!(app.world_mut().despawn(late));
    assert!(app.world().resource::<ResidentScenes>().contains(&copy));
    prepare_resident_scene(app.world_mut(), source.clone(), ScenePhase::Active);
    assert!(!app.world_mut().resource_mut::<ResidentScenes>().request_unused_retirement(&copy));
    app.update();
    adopt(&mut app, &source, false);
    {
        let mut scenes = app.world_mut().resource_mut::<ResidentScenes>();
        assert!(!scenes.request_unused_retirement(&source));
        assert!(scenes.request_unused_retirement(&copy));
        assert!(scenes.request_unused_retirement(&copy));
        assert_eq!(scenes.closing.len(), 1);
        assert!(scenes.contains(&copy));
    }
    app.update();
    assert!(!app.world().resource::<ResidentScenes>().contains(&copy));
    prepare(&mut app, &copy);
    adopt(&mut app, &copy, false);
    assert!(!app.world_mut().resource_mut::<ResidentScenes>().request_unused_retirement(&source));
    assert!(app.world().resource::<ResidentScenes>().sleeping(&source));
}

#[test]
fn gameplay_reentry_during_retirement_keeps_the_new_root_in_the_world() {
    let mut app = fixture();
    let scene = id("SCENE-reenter");
    let old = enter_first(&mut app, &scene);
    for _ in 0..2048 { app.world_mut().spawn(ChildOf(old)); }
    close_resident_scene(app.world_mut(), scene.clone());
    app.world_mut().resource_mut::<NextState<ScenePhase>>().set(ScenePhase::Idle);
    for _ in 0..64 {
        app.update();
        if *app.world().resource::<State<ScenePhase>>().get() == ScenePhase::Idle { break; }
    }
    assert_eq!(*app.world().resource::<State<ScenePhase>>().get(), ScenePhase::Idle);
    assert!(app.world().get_entity(old).is_ok());
    // 玩法入口不调用作者 prepare，走正式的 Loading → Active。
    app.world_mut().resource_mut::<NextState<ScenePhase>>().set(ScenePhase::Loading);
    app.update();
    let new = enter_first(&mut app, &scene);
    for _ in 0..16 { app.update(); }
    assert!(app.world().get_entity(old).is_err() && app.world().get_entity(new).is_ok());
    assert!(app.world().resource::<ResidentScenes>().closing.is_empty());
}

#[test]
fn closing_active_copy_then_warm_return_releases_copy_for_deletion() {
    let mut app = fixture();
    let (a, b) = (id("SCENE-original"), id("SCENE-copy"));
    let original = enter_first(&mut app, &a);
    assert_eq!(prepare(&mut app, &b), ResidentScenePreparation::ColdReady);
    adopt(&mut app, &b, false);
    let copy = app.world_mut().query_filtered::<Entity, With<SceneActor>>().single(app.world()).unwrap();
    let owner = *app.world().get::<ResidentSceneEntity>(copy).unwrap();
    for _ in 0..1024 {
        let root = app.world_mut().spawn(ChildOf(copy)).id();
        app.world_mut().spawn(ChildOf(root));
    }
    close_resident_scene(app.world_mut(), b.clone());
    assert_eq!(prepare(&mut app, &a), ResidentScenePreparation::WarmReady);
    adopt(&mut app, &a, true);
    for _ in 0..32 {
        let mut scenes = app.world_mut().resource_mut::<ResidentScenes>();
        assert!(scenes.active_is(&a));
        if !scenes.contains(&b) { break; }
        assert!(scenes.request_unused_retirement(&b));
        app.update();
    }
    let scenes = app.world().resource::<ResidentScenes>();
    assert!(!scenes.contains(&b), "暖回原图后副本未退出");
    assert_eq!(app.world().resource::<ResidentEntityIndex>().snapshot(owner.0), (0, &[][..]));
    assert!(app.world().get_entity(copy).is_err());
    assert!(app.world().get::<SceneActor>(original).is_some() && app.world().get::<Disabled>(original).is_none());
    assert_eq!(app.world().resource::<ConstructionCounts>().entered, 2);
}

#[test]
fn retirement_ignores_obsolete_children_without_detaching_the_live_parent() {
    let mut app = fixture();
    let (a, b) = (id("SCENE-original"), id("SCENE-copy"));
    let original = enter_first(&mut app, &a);
    let sibling = app.world_mut().spawn(ChildOf(original)).id();
    prepare(&mut app, &b);
    adopt(&mut app, &b, false);
    let copy = app.world_mut().query_filtered::<Entity, With<SceneActor>>().single(app.world()).unwrap();
    let moved = app.world_mut().spawn(ChildOf(copy)).id();
    app.update();
    // 已有子节点的父级批量更新孩子时，旧父的反向列表可能仍指向已经改挂的节点。
    app.world_mut().entity_mut(original).replace_children(&[sibling, moved]);
    assert_eq!(app.world().get::<ChildOf>(moved).unwrap().parent(), original);
    close_resident_scene(app.world_mut(), b.clone());
    assert_eq!(prepare(&mut app, &a), ResidentScenePreparation::WarmReady);
    adopt(&mut app, &a, true);
    for _ in 0..8 { app.update(); }
    assert!(!app.world().resource::<ResidentScenes>().contains(&b));
    assert!(app.world().get_entity(copy).is_err());
    assert_eq!(app.world().get::<ChildOf>(moved).unwrap().parent(), original);
    assert_eq!(app.world().get::<ResidentSceneEntity>(moved), app.world().get::<ResidentSceneEntity>(original));
}

#[test]
fn delayed_enrollment_does_not_reclaim_a_moved_child_for_the_closed_scene() {
    let mut app = fixture();
    let (a, b) = (id("SCENE-original"), id("SCENE-copy"));
    let original = enter_first(&mut app, &a);
    let sibling = app.world_mut().spawn(ChildOf(original)).id();
    prepare(&mut app, &b);
    adopt(&mut app, &b, false);
    let branch = app.world_mut().spawn(DespawnOnExit(ScenePhase::Active)).id();
    let moved = app.world_mut().spawn(ChildOf(branch)).id();
    // 分帧补登记尚未读到 branch，此时把孩子挂向已经有子节点的另一张图。
    app.world_mut().entity_mut(original).replace_children(&[sibling, moved]);
    app.update();
    assert_eq!(app.world().get::<ChildOf>(moved).unwrap().parent(), original);
    assert_eq!(app.world().get::<ResidentSceneEntity>(moved), app.world().get::<ResidentSceneEntity>(original));
}

#[test]
fn moving_a_parked_child_into_the_active_copy_cannot_block_closing_it() {
    let mut app = fixture();
    let (a, b) = (id("SCENE-original"), id("SCENE-copy"));
    let original = enter_first(&mut app, &a);
    let leaf = app.world_mut().spawn((ChildOf(original), Visibility::Visible, Camera::default())).id();
    prepare(&mut app, &b);
    adopt(&mut app, &b, false);
    let copy = app.world_mut().query_filtered::<Entity, With<SceneActor>>().single(app.world()).unwrap();
    assert!(app.world().get::<Disabled>(leaf).is_some());
    app.world_mut().entity_mut(leaf).insert(ChildOf(copy));
    app.update();
    assert_eq!(app.world().get::<ResidentSceneEntity>(leaf), app.world().get::<ResidentSceneEntity>(copy));
    assert!(app.world().get::<Disabled>(leaf).is_none());
    assert_eq!(app.world().get::<Visibility>(leaf), Some(&Visibility::Visible));
    assert!(app.world().get::<Camera>(leaf).unwrap().is_active);
    close_resident_scene(app.world_mut(), b.clone());
    assert_eq!(prepare(&mut app, &a), ResidentScenePreparation::WarmReady);
    adopt(&mut app, &a, true);
    for _ in 0..8 { app.update(); }
    assert!(!app.world().resource::<ResidentScenes>().contains(&b));
    assert!(app.world().get_entity(leaf).is_err());
}

#[test]
fn a_dead_entry_among_the_vegetation_children_cannot_stall_retirement() {
    let mut app = fixture();
    let (a, b) = (id("SCENE-original"), id("SCENE-copy"));
    let original = enter_first(&mut app, &a);
    prepare(&mut app, &b);
    adopt(&mut app, &b, false);
    let chunk = app.world_mut().spawn((DespawnOnExit(ScenePhase::Active), Name::new("动态Mesh植被块"))).id();
    let stale = app.world_mut().spawn(ChildOf(chunk)).id();
    let survivor = app.world_mut().spawn(ChildOf(chunk)).id();
    // 新父已经有孩子，批量更新关系后销毁被改挂的节点，让旧列表只留下过期 ID。
    let sibling = app.world_mut().spawn(ChildOf(original)).id();
    app.world_mut().entity_mut(original).replace_children(&[sibling, stale]);
    app.world_mut().despawn(stale);
    close_resident_scene(app.world_mut(), b.clone());
    prepare(&mut app, &a);
    adopt(&mut app, &a, true);
    for _ in 0..8 { app.update(); }
    assert!(!app.world().resource::<ResidentScenes>().contains(&b));
    assert!(app.world().get_entity(chunk).is_err() && app.world().get_entity(survivor).is_err());
    assert_eq!(app.world().get::<ChildOf>(sibling).unwrap().parent(), original);
}

#[test]
fn reopening_a_partly_retired_scene_cannot_block_the_next_closed_scene() {
    let mut app = fixture();
    let (a, b) = (id("SCENE-large"), id("SCENE-copy"));
    let old = enter_first(&mut app, &a);
    for _ in 0..4096 { app.world_mut().spawn(ChildOf(old)); }
    prepare(&mut app, &b);
    adopt(&mut app, &b, false);
    close_resident_scene(app.world_mut(), a.clone());
    app.update();
    assert!(app.world().resource::<ResidentScenes>().contains(&a));

    // 快速重开部分退役的 A，再关闭 B。旧 A 不能留在队首阻塞 B 或作为完整场景被恢复。
    let old_owner = *app.world().get::<ResidentSceneEntity>(old).unwrap();
    assert_eq!(prepare(&mut app, &a), ResidentScenePreparation::ColdReady);
    adopt(&mut app, &a, false);
    let new = app.world_mut().query_filtered::<Entity, With<SceneActor>>().single(app.world()).unwrap();
    let new_owner = *app.world().get::<ResidentSceneEntity>(new).unwrap();
    assert_ne!(old_owner, new_owner);
    let late = app.world_mut().spawn(ChildOf(old)).id();
    assert_eq!(app.world().get::<ResidentSceneEntity>(late), Some(&old_owner));
    close_resident_scene(app.world_mut(), b.clone());
    for _ in 0..64 { app.update(); }
    let scenes = app.world().resource::<ResidentScenes>();
    assert!(!scenes.contains(&b), "后关闭的副本仍排在已重开的场景之后");
    assert!(scenes.active_is(&a));
    assert!(app.world().get_entity(old).is_err() && app.world().get_entity(late).is_err());
    assert_eq!(app.world().get::<ResidentSceneEntity>(new), Some(&new_owner));
    assert_eq!(app.world().resource::<ResidentEntityIndex>().snapshot(old_owner.0), (0, &[][..]));
    assert_eq!(app.world().resource::<ConstructionCounts>().entered, 3);
}

#[test]
fn large_tree_is_enrolled_and_switched_in_bounded_frames_and_closed_independently() {
    let mut app = fixture();
    let (a, b) = (id("MAP-tree-a"), id("MAP-tree-b"));
    let root = enter_first(&mut app, &a);
    for _ in 0..1_025 {
        app.world_mut()
            .spawn((ChildOf(root), Visibility::Inherited));
    }
    prepare_resident_scene(app.world_mut(), b.clone(), ScenePhase::Active);
    let before = app.world().get::<SceneActor>(root).unwrap().0;
    app.update();
    assert_eq!(
        app.world().resource::<ResidentScenes>().preparation(&b),
        ResidentScenePreparation::Parking
    );
    assert_eq!(app.world().get::<SceneActor>(root).unwrap().0, before);
    for _ in 0..100 {
        app.update();
        if app.world().resource::<ResidentScenes>().preparation(&b)
            == ResidentScenePreparation::ColdReady
        {
            break;
        }
    }
    adopt(&mut app, &b, false);
    let token = app.world().get::<ResidentSceneEntity>(root).unwrap().0;
    assert!(app.world().resource::<ResidentEntityIndex>().scenes[&token].len() > 1_025);
    let root_b = app
        .world_mut()
        .query_filtered::<Entity, With<SceneActor>>()
        .single(app.world())
        .unwrap();
    close_resident_scene(app.world_mut(), a.clone());
    app.update();
    assert!(app.world().get_entity(root).is_ok()); // 关闭不能在一帧递归despawn整图。
    for _ in 0..100 {
        app.update();
        if !app.world().resource::<ResidentScenes>().contains(&a) {
            break;
        }
    }
    assert!(!app.world().resource::<ResidentScenes>().contains(&a));
    assert!(app.world().get_entity(root).is_err());
    assert!(app.world().get_entity(root_b).is_ok());
    assert!(app.world().resource::<ResidentScenes>().contains(&b));
}

#[test]
fn closing_last_scene_finishes_residency_switch_and_releases_its_tree() {
    let mut app = fixture();
    let scene = id("MAP-close-last-resident");
    let root = enter_first(&mut app, &scene);
    for _ in 0..1_025 {
        app.world_mut().spawn((ChildOf(root), Visibility::Inherited));
    }
    close_resident_scene(app.world_mut(), scene.clone());
    assert!(app.world().resource::<SceneResidencyActivity>().switching);
    app.world_mut().resource_mut::<NextState<ScenePhase>>().set(ScenePhase::Idle);
    let mut switching_frames = 0;
    for _ in 0..200 {
        app.update(); // 使用正式 StateTransition 和分帧驻留回收系统，不手动清除 switching。
        switching_frames += usize::from(app.world().resource::<SceneResidencyActivity>().switching);
        if !app.world().resource::<SceneResidencyActivity>().switching
            && !app.world().resource::<ResidentScenes>().contains(&scene) { break; }
    }
    assert!(!app.world().resource::<SceneResidencyActivity>().switching,
        "关闭末张场景后仍在切换，冻结源与作者后台退休无法继续；等待 {switching_frames} 帧");
    assert!(!app.world().resource::<ResidentScenes>().contains(&scene));
    assert!(app.world().get_entity(root).is_err());
}

#[test]
fn newly_spawned_dormant_children_inherit_pause_and_external_physics_disable_is_preserved() {
    let mut app = fixture();
    let (a, b) = (id("MAP-late-a"), id("MAP-late-b"));
    let root = enter_first(&mut app, &a);
    prepare(&mut app, &b);
    adopt(&mut app, &b, false);
    let child = app
        .world_mut()
        .spawn((
            ChildOf(root),
            DespawnOnExit(ScenePhase::Active),
            RigidBody::Static,
            Collider::sphere(0.5),
            ColliderDisabled,
        ))
        .id();
    app.update();
    assert_eq!(
        app.world().get::<ResidentSceneEntity>(child),
        app.world().get::<ResidentSceneEntity>(root)
    );
    assert!(app.world().get::<Disabled>(child).is_some());
    prepare(&mut app, &a);
    adopt(&mut app, &a, true);
    assert!(app.world().get::<Disabled>(child).is_none());
    assert!(app.world().get::<RigidBodyDisabled>(child).is_none());
    assert!(app.world().get::<ColliderDisabled>(child).is_some());
}

#[test]
fn gameplay_loading_and_menu_paths_preserve_open_scenes_and_resume_existing_scene() {
    let mut app = fixture();
    let a = id("MAP-portal-return");
    let root = enter_first(&mut app, &a);
    let pixels = app.world().resource::<SceneRuntimeProof>().pixels.clone();
    app.world_mut()
        .resource_mut::<NextState<ScenePhase>>()
        .set(ScenePhase::Idle);
    for _ in 0..40 {
        app.update();
        if *app.world().resource::<State<ScenePhase>>().get() == ScenePhase::Idle {
            break;
        }
    }
    assert!(app.world().resource::<ResidentScenes>().sleeping(&a));
    app.world_mut()
        .resource_mut::<NextState<ScenePhase>>()
        .set(ScenePhase::Loading);
    app.update();
    app.world_mut()
        .resource_mut::<NextState<ScenePhase>>()
        .set(ScenePhase::Active);
    for _ in 0..40 {
        app.update();
        if app.world().resource::<ResidentScenes>().restored(&a) {
            break;
        }
    }
    assert!(app.world().resource::<ResidentScenes>().restored(&a));
    assert!(Arc::ptr_eq(
        &pixels,
        &app.world().resource::<SceneRuntimeProof>().pixels
    ));
    assert!(app.world().get::<Disabled>(root).is_none());
    assert_eq!(app.world().resource::<ConstructionCounts>().entered, 1);
}

#[test]
fn warm_identity_survives_resource_move_during_multiframe_restoration() {
    let mut app = fixture();
    let (a, b) = (id("MAP-restore-phase-a"), id("MAP-restore-phase-b"));
    let root = enter_first(&mut app, &a);
    for _ in 0..800 {
        app.world_mut().spawn(ChildOf(root));
    }
    prepare(&mut app, &b);
    adopt(&mut app, &b, false);
    prepare_resident_scene(app.world_mut(), a.clone(), ScenePhase::Active);
    for _ in 0..50 {
        app.update();
        let scenes = app.world().resource::<ResidentScenes>();
        if scenes.preparation(&a) == ResidentScenePreparation::Restoring {
            assert!(scenes.restoring(&a));
            assert!(!scenes.sleeping(&a)); // 原快照已经移到活动槽，作者预览仍应视为暖恢复。
            assert!(app.world().resource::<SceneResidencyActivity>().switching);
            return;
        }
    }
    panic!("应观察到分帧恢复阶段");
}

#[test]
fn fresh_load_reconstructs_world_while_ordinary_return_reuses_it() {
    check_fresh_load(false);
}

#[test]
fn replacing_a_loading_request_for_the_same_map_starts_one_fresh_world() {
    check_fresh_load(true);
}

fn check_fresh_load(replace: bool) {
    use feathrise_scene_core::state::{LoadingProgress, PendingSceneTransition};

    let mut app = fixture();
    let a = id("MAP-save-reload");
    let root = enter_first(&mut app, &a);
    let pixels = app.world().resource::<SceneRuntimeProof>().pixels.clone();
    let ordinary = PendingSceneTransition::new(ScenePhase::Active);
    let fresh = PendingSceneTransition::new(ScenePhase::Active).with_fresh_world();
    app.insert_resource(if replace { ordinary.clone() } else { fresh.clone() });
    app.world_mut()
        .resource_mut::<NextState<ScenePhase>>()
        .set(ScenePhase::Loading);
    for _ in 0..40 {
        app.update();
        if *app.world().resource::<State<ScenePhase>>().get() == ScenePhase::Loading {
            break;
        }
    }
    assert_eq!(*app.world().resource::<State<ScenePhase>>().get(), ScenePhase::Loading);
    if replace {
        app.insert_resource(LoadingProgress::for_transition(&ordinary));
        assert!(app.world().resource::<ResidentScenes>().sleeping(&a));
        app.insert_resource(fresh.clone())
            .insert_resource(LoadingProgress::for_transition(&ordinary));
        assert_eq!(app.world().resource::<ResidentScenes>().world_epoch, 0);
        app.insert_resource(LoadingProgress::for_transition(&fresh));
    }
    // 无加载器的 OnEnter 和同态换单都必须在进入 Active 前撤销旧快照。
    assert_eq!(app.world().resource::<ResidentScenes>().world_epoch, 1);
    assert!(!app.world().resource::<ResidentScenes>().sleeping(&a));
    app.insert_resource(LoadingProgress::for_transition(&fresh));
    app.world_mut().resource_mut::<NextState<ScenePhase>>().set(ScenePhase::Loading);
    app.update();
    assert_eq!(app.world().resource::<ResidentScenes>().world_epoch, 1, "同一请求重入不能二次换代");
    app.world_mut()
        .remove_resource::<feathrise_scene_core::state::PendingSceneTransition>();
    app.world_mut()
        .resource_mut::<NextState<ScenePhase>>()
        .set(ScenePhase::Active);
    app.update();
    let new_root = app
        .world_mut()
        .query_filtered::<Entity, With<SceneActor>>()
        .single(app.world())
        .unwrap();
    assert_ne!(new_root, root);
    assert!(!Arc::ptr_eq(
        &pixels,
        &app.world().resource::<SceneRuntimeProof>().pixels
    ));
    assert_eq!(app.world().resource::<ConstructionCounts>().entered, 2);
    assert!(app.world().resource::<ResidentScenes>().scenes[&a].document_open);
    for _ in 0..10 {
        app.update();
    }
    assert!(app.world().get_entity(root).is_err());
}

#[derive(Resource, Default)]
struct WatchedMesh(Handle<Mesh>);
#[derive(Resource, Default)]
struct MeshChanges(Vec<usize>);
fn capture_mesh_change(
    mut events: feathrise_scene_core::residency::ResidentAssetEventReader<Mesh>,
    mesh: Res<WatchedMesh>,
    proof: Res<SceneRuntimeProof>,
    mut changes: ResMut<MeshChanges>,
) {
    for event in events.read() {
        if event.is_modified(mesh.0.id()) {
            changes.0.push(proof.serial);
        }
    }
}

#[test]
fn dormant_shared_asset_changes_replay_once_without_bouncing_between_scenes() {
    let mut app = fixture();
    app.init_asset::<Mesh>()
        .init_resident_resource::<WatchedMesh>()
        .init_resource::<MeshChanges>()
        .add_resident_systems(Update, capture_mesh_change);
    let (a, b) = (id("MAP-assets-a"), id("MAP-assets-b"));
    let root_a = enter_first(&mut app, &a);
    let mesh = app
        .world_mut()
        .resource_mut::<Assets<Mesh>>()
        .add(Cuboid::new(2.0, 2.0, 2.0));
    app.world_mut()
        .entity_mut(root_a)
        .insert(Mesh3d(mesh.clone()));
    app.world_mut().resource_mut::<WatchedMesh>().0 = mesh.clone();
    for _ in 0..4 {
        app.update();
    }
    prepare(&mut app, &b);
    adopt(&mut app, &b, false);
    let root_b = app
        .world_mut()
        .query_filtered::<Entity, With<SceneActor>>()
        .single(app.world())
        .unwrap();
    app.world_mut()
        .entity_mut(root_b)
        .insert(Mesh3d(mesh.clone()));
    app.world_mut().resource_mut::<WatchedMesh>().0 = mesh.clone();
    for _ in 0..4 {
        app.update();
    }
    app.world_mut()
        .resource_mut::<Assets<Mesh>>()
        .insert(mesh.id(), Mesh::from(Cuboid::new(3.0, 3.0, 3.0)))
        .unwrap();
    for _ in 0..5 {
        app.update();
    }
    assert_eq!(app.world().resource::<MeshChanges>().0, vec![2]);
    prepare(&mut app, &a);
    adopt(&mut app, &a, true);
    for _ in 0..5 {
        app.update();
    }
    assert_eq!(app.world().resource::<MeshChanges>().0, vec![2, 1]);
    prepare(&mut app, &b);
    adopt(&mut app, &b, true);
    for _ in 0..5 {
        app.update();
    }
    assert_eq!(app.world().resource::<MeshChanges>().0, vec![2, 1]);
}

#[test]
fn shared_image_without_scene_path_replays_only_real_changes_to_dormant_runtime() {
    // 高度/密度源可能来自共享目录，仅存在资源中而不挂在Mesh3d或WorldAssetRoot上。
    #[derive(Resource, Default)]
    struct ImageChanges(Vec<usize>);
    fn capture(
        mut events: feathrise_scene_core::residency::ResidentAssetEventReader<Image>,
        proof: Res<SceneRuntimeProof>,
        mut changes: ResMut<ImageChanges>,
    ) {
        for event in events.read() {
            if event.is_modified(proof.image.id()) {
                changes.0.push(proof.serial);
            }
        }
    }
    let mut app = fixture();
    app.init_asset::<Image>()
        .init_resource::<ImageChanges>()
        .add_resident_systems(Update, capture);
    let (a, b) = (id("MAP-shared-image-a"), id("MAP-shared-image-b"));
    enter_first(&mut app, &a);
    let image_a = app.world().resource::<SceneRuntimeProof>().image.clone();
    for _ in 0..4 {
        app.update();
    }
    prepare(&mut app, &b);
    adopt(&mut app, &b, false);
    app.world_mut()
        .resource_mut::<Assets<Image>>()
        .get_mut(image_a.id())
        .unwrap()
        .data = Some(vec![73; 4]);
    for _ in 0..4 {
        app.update();
    }
    assert!(app.world().resource::<ImageChanges>().0.is_empty());
    prepare(&mut app, &a);
    adopt(&mut app, &a, true);
    for _ in 0..4 {
        app.update();
    }
    assert_eq!(app.world().resource::<ImageChanges>().0, vec![1]);
    prepare(&mut app, &b);
    adopt(&mut app, &b, true);
    for _ in 0..4 {
        app.update();
    }
    prepare(&mut app, &a);
    adopt(&mut app, &a, true);
    for _ in 0..4 {
        app.update();
    }
    assert_eq!(app.world().resource::<ImageChanges>().0, vec![1]); // 未修改的下一次切回不伪造热重载。
}

#[test]
fn dormant_scene_replays_motion_and_voxel_source_changes_once() {
    use bevy::asset::io::{AssetSourceBuilder, AssetSourceId, memory::{Dir, MemoryAssetReader}};
    use bevy::ecs::message::MessageCursor;
    use feathrise_scene_content_facade::{SCENE_SCHEMA_VERSION, SceneContentPlugin,
        SceneMotionAsset, SceneVoxelTerrainSource};
    use feathrise_scene_core::residency::{ResidentAssetEventReader, SceneRuntimeScope, install_instance_asset_journal};
    use std::{path::Path, time::{Duration, Instant}};

    #[derive(Resource, Default)]
    struct Adopted {
        root: [usize; 2],
        other_root: [usize; 2],
        child_volume: usize,
    }

    let (a, b) = (id("MAP-author-source-a"), id("MAP-author-source-b"));
    let manifest_path = format!("scenes/{a}/scene.scene_manifest.json");
    let voxel_path = format!("scenes/{a}/terrains/box/volume.scene_voxel_source.json");
    let files = Dir::default();
    files.insert_asset(Path::new(&manifest_path), serde_json::to_vec(&serde_json::json!({
        "schema_version": SCENE_SCHEMA_VERSION, "id": a, "display_name": "驻留回归",
        "runtime_scene": "data_driven", "world_min": [0, 0], "world_max": [10, 10],
        "default_spawn": [0, 0, 0]
    })).unwrap());
    files.insert_asset(Path::new(&voxel_path), serde_json::to_vec(&serde_json::json!({
        "schema_version": SCENE_SCHEMA_VERSION, "scene_id": a, "terrain_id": "box",
        "cell_size_meters": 0.25, "min": [0, 0, 0], "max": [2, 2, 2]
    })).unwrap());

    let mut app = App::new();
    app.register_asset_source(AssetSourceId::from("resident-fixture"), AssetSourceBuilder::new(move || {
        Box::new(MemoryAssetReader { root: files.clone() })
    }));
    install_fixture(&mut app);
    app.add_plugins(SceneContentPlugin).init_resource::<Adopted>().init_resource::<SceneRuntimeScope>()
        .insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(1.0 / 60.0)));
    install_instance_asset_journal::<SceneVoxelTerrainSource>(&mut app);
    let server = app.world().resource::<AssetServer>();
    // 只请求标签，避免同时单独请求父清单产生第二份首载通知。
    let motion = server.load::<SceneMotionAsset>(format!("resident-fixture://{manifest_path}#SceneMotion"));
    let volume = server.load::<SceneVoxelTerrainSource>(format!("resident-fixture://{voxel_path}"));
    let deadline = Instant::now() + Duration::from_secs(5);
    while !(app.world().resource::<Assets<SceneMotionAsset>>().contains(motion.id())
        && app.world().resource::<Assets<SceneVoxelTerrainSource>>().contains(volume.id())) {
        assert!(Instant::now() < deadline, "正式资产加载器必须使用本轮夹具");
        app.update();
        std::thread::sleep(Duration::from_millis(1));
    }
    for _ in 0..4 { app.update(); } // 场景消费者尚未安装，初始事件结清后再统计故意发布的变更。
    let (motion_id, volume_id) = (motion.id(), volume.id());
    app.add_resident_systems(Update, {
        let a = a.clone();
        move |active: Res<ActiveDynamicScene>, mut adopted: ResMut<Adopted>,
              mut motions: ResidentAssetEventReader<SceneMotionAsset>,
              mut volumes: ResidentAssetEventReader<SceneVoxelTerrainSource>| {
            let motion_updates = motions.read_invalidations().filter(|event| event.is_modified(motion_id)).count();
            let volume_updates = volumes.read_invalidations().filter(|event| event.is_modified(volume_id)).count();
            let counts = if active.scene_id.as_ref() == Some(&a) {
                &mut adopted.root
            } else {
                &mut adopted.other_root
            };
            counts[0] += motion_updates;
            counts[1] += volume_updates;
        }
    });
    let instance = app.world_mut().spawn_empty().id();
    let mut child = Schedule::default();
    child.add_systems(move |mut volumes: ResidentAssetEventReader<SceneVoxelTerrainSource>,
        mut adopted: ResMut<Adopted>| {
        adopted.child_volume += volumes.read_invalidations().filter(|event| event.is_modified(volume_id)).count();
    });
    app.add_resident_systems(Update, {
        let a = a.clone();
        move |world: &mut World| {
            if world.resource::<ActiveDynamicScene>().scene_id.as_ref() == Some(&a) {
                world.resource_mut::<SceneRuntimeScope>().instance = Some(instance);
                child.run(world);
                world.resource_mut::<SceneRuntimeScope>().instance = None;
            }
        }
    });

    let root = enter_first(&mut app, &a);
    prepare(&mut app, &b);
    adopt(&mut app, &b, false);
    // A 停放时使用真实 AssetMut，等原通知期过后再从原暖恢复入口回到 A。
    app.world_mut().resource_mut::<Assets<SceneMotionAsset>>()
        .get_mut(&motion).unwrap().authoritative = true;
    app.world_mut().resource_mut::<Assets<SceneVoxelTerrainSource>>()
        .get_mut(&volume).unwrap().cell_size_meters = 0.5;
    for _ in 0..4 { app.update(); }
    assert!(MessageCursor::default().is_empty(app.world().resource::<Messages<AssetEvent<SceneMotionAsset>>>()));
    assert!(MessageCursor::default().is_empty(app.world().resource::<Messages<AssetEvent<SceneVoxelTerrainSource>>>()));
    assert_eq!(app.world().resource::<Adopted>().root, [0, 0]);
    assert_eq!(app.world().resource::<Adopted>().other_root, [1, 1],
        "B 的运行时已推进原生游标，A 仍必须取得自己驻留期间的变更");
    for _ in 0..2 {
        assert_eq!(prepare(&mut app, &a), ResidentScenePreparation::WarmReady);
        adopt(&mut app, &a, true);
        assert_eq!(app.world().resource::<Adopted>().child_volume, 1, "暖采用当帧的子域从轮转日志取得失效");
        for _ in 0..4 { app.update(); }
        assert!(app.world().get::<SceneActor>(root).is_some());
        assert_eq!(app.world().resource::<Adopted>().root, [1, 1]);
        assert_eq!(app.world().resource::<Adopted>().child_volume, 1, "后续场景回放不能重复触发子域构建");
        prepare(&mut app, &b);
        adopt(&mut app, &b, true);
    }
}


#[derive(Resource)]
struct ReplaceLoadingAfterStateEntry(feathrise_scene_core::state::LoadingProgress);

#[test]
fn warm_restore_publishes_only_the_transaction_captured_before_actual_state_entry() {
    use feathrise_scene_core::state::{LoadingProgress, LoadingStage, PendingSceneTransition, SceneStartupGate};
    for replace_during_entry in [false, true] {
        let mut app = fixture();
        let a = id("MAP-completed-resident-a");
        let b = id("MAP-completed-resident-b");
        let original = enter_first(&mut app, &a);
        // 与正式加载器一致：首次真正完成后已经移除启动门，暖恢复不能要求重新创建它。
        app.world_mut().remove_resource::<SceneStartupGate>();
        assert_eq!(prepare(&mut app, &b), ResidentScenePreparation::ColdReady);
        adopt(&mut app, &b, false);
        app.world_mut().remove_resource::<SceneStartupGate>();
        assert_eq!(prepare(&mut app, &a), ResidentScenePreparation::WarmReady);
        let request = PendingSceneTransition::named(ScenePhase::Active, "恢复场景A");
        let progress = LoadingProgress::for_transition(&request);
        let dispatched = progress.transaction();
        app.insert_resource(progress);
        if replace_during_entry {
            // 请求拥有事务身份；模拟真正的新请求，而不是重建同一请求的进度视图。
            let newer_request = PendingSceneTransition::named(ScenePhase::Active, "恢复场景A");
            app.insert_resource(ReplaceLoadingAfterStateEntry(LoadingProgress::for_transition(&newer_request)))
                .add_systems(StateTransition, (|world: &mut World| {
                    if let Some(newer) = world.remove_resource::<ReplaceLoadingAfterStateEntry>() {
                        world.insert_resource(newer.0);
                    }
                }).after(bevy::state::state::StateTransitionSystems::EnterSchedules)
                    .before(systems::finish_scene_transition));
        }
        adopt(&mut app, &a, true);
        assert!(app.world().get::<Disabled>(original).is_none());
        assert!(!app.world().contains_resource::<SceneStartupGate>());
        assert_eq!(app.world().resource::<ConstructionCounts>().entered, 2);
        let progress = app.world().resource::<LoadingProgress>();
        let activity = app.world().resource::<SceneResidencyActivity>();
        if replace_during_entry {
            assert_ne!(progress.transaction(), dispatched);
            assert_ne!(progress.stage, LoadingStage::Complete);
            assert!(!progress.resident_restore_ready(ScenePhase::Active, activity));
        } else {
            assert_eq!(progress.transaction(), dispatched);
            assert_eq!(progress.stage, LoadingStage::Complete);
            assert!(progress.resident_restore_ready(ScenePhase::Active, activity));
        }
    }
}
