//! 隐藏批次拥有自己的拓扑回执，只有激活后的窗口可以参与真实物理。
use super::*;
use crate::scenes::dynamic_scene::instances::{
    TerrainObjectTransformPreview, terrain_sources::apply_preview,
};
use crate::shared::placement_data::terrain_topology_test_support::{
    install_proxy_observers, physical_collider,
};
use avian3d::prelude::{
    Collider, ColliderOf, ContactGraph, LockedAxes, PhysicsPlugins, Position, SleepingDisabled,
    SpatialQuery, SpatialQueryFilter,
};
use bevy::ecs::system::RunSystemOnce;
use feathrise_scene_content::{SceneTerrainDisplayLodPhase, SceneTerrainDisplayLodStatus};
use feathrise_scene_model::collision::TerrainColliderProxy;
use std::collections::BTreeSet;
use std::time::Duration;

const SHIFT: f32 = 4.;

fn physics_scene(offset: f32) -> (App, SceneId, SceneInstancePath, Entity) {
    // Avian 须在首个子场景批次创建刚体前注册其必备组件。
    let (mut app, map) = installed_with(|app| {
        app.add_plugins((TransformPlugin, PhysicsPlugins::default()))
            .init_resource::<Assets<Mesh>>();
    });
    install_proxy_observers(&mut app);
    app.finish();
    app.cleanup();
    let probe = app
        .world_mut()
        .spawn((
            RigidBody::Dynamic,
            Collider::sphere(0.22),
            LockedAxes::TRANSLATION_LOCKED,
            SleepingDisabled,
            Transform::from_xyz(offset + 0.5, 0.14, 0.5),
        ))
        .id();
    let id = TerrainId::parse("volume-physics").unwrap();
    let path = SceneInstancePath::root(map.clone()).terrain(id);
    (app, map, path, probe)
}

fn assert_support(world: &mut World, probe: Entity, root: Option<Entity>) {
    world.resource_mut::<SceneRuntimeScope>().instance = None;
    let x = world.get::<Transform>(probe).unwrap().translation.x;
    let expected: BTreeSet<_> = root
        .into_iter()
        .map(|root| {
            assert!(physical_collider(world, root).is_some());
            let proxy = world.get::<TerrainColliderProxy>(root).unwrap().0;
            let owner = world.get::<SceneInstanceOwner>(root).unwrap();
            let batch = world.get::<SubsceneInstance>(owner.0).unwrap().batch;
            assert_eq!(world.get::<SceneInstanceOwner>(proxy), Some(owner));
            assert_eq!(world.get::<ChildOf>(proxy).unwrap().parent(), batch);
            assert_eq!(world.get::<ColliderOf>(proxy).unwrap().body, batch);
            assert!(world.get::<RigidBody>(proxy).is_none());
            assert_eq!(world.get::<RigidBody>(batch), Some(&RigidBody::Static));
            proxy
        })
        .collect();
    // 首个固定步就必须切换完成。各代三角面完全重叠，只验最近命中无法证明旧形状已撤回。
    for step in 1..=3 {
        world
            .resource_mut::<Time>()
            .advance_by(Duration::from_millis(17));
        world.run_schedule(FixedPostUpdate);
        for &proxy in &expected {
            let local = world
                .get::<avian3d::collision::collider::collider_transform::ColliderTransform>(proxy)
                .unwrap();
            let position = world.get::<Position>(proxy).unwrap().0.x;
            let world_x = world.get::<GlobalTransform>(proxy).unwrap().translation().x;
            let shape_x = world.get::<Transform>(proxy).unwrap().translation.x;
            assert_eq!(
                (local.translation.x, position, world_x, shape_x),
                (x - 0.5, x - 0.5, x - 0.5, x - 0.5),
                "第 {step} 步的批次局部碰撞、物理位置和两份变换必须同步"
            );
        }
        let rays: BTreeSet<_> = world
            .run_system_once(move |query: SpatialQuery| {
                let hits = |x| {
                    query
                        .ray_hits(
                            Vec3::new(x, 2., 0.5),
                            Dir3::NEG_Y,
                            4.,
                            u32::MAX,
                            true,
                            &SpatialQueryFilter::default(),
                        )
                        .into_iter()
                        .map(|hit| hit.entity)
                        .filter(|entity| *entity != probe)
                        .collect::<BTreeSet<_>>()
                };
                for other in [0.5, SHIFT + 0.5, 2. * SHIFT + 0.5] {
                    if other != x {
                        assert!(
                            hits(other).is_empty(),
                            "固定步 {step} 在非活动位置 x={other} 命中"
                        );
                    }
                }
                hits(x)
            })
            .unwrap();
        assert_eq!(rays, expected, "第 {step} 个固定步的射线必须仅命中活动窗口");
        let contacts: BTreeSet<_> = world
            .resource::<ContactGraph>()
            .contact_pairs_with(probe)
            .filter(|pair| pair.is_touching() && pair.generates_constraints())
            .map(|pair| {
                if pair.collider1 == probe {
                    pair.collider2
                } else {
                    pair.collider1
                }
            })
            .collect();
        assert_eq!(
            contacts, expected,
            "第 {step} 个固定步的实际承托必须与可命中的窗口相同"
        );
    }
}

#[test]
fn hidden_volume_collision_is_published_and_retired_with_its_batch() {
    let (mut app, map, path, probe) = physics_scene(0.);
    let world = app.world_mut();
    let old = generation(world, &map, &path, 2);
    let first = adopt(world, old, false);
    assert_support(world, probe, None);
    activate(world);
    assert_support(world, probe, Some(first));
    let next = generation(world, &map, &path, 3);
    let second = adopt(world, next, false);
    assert_support(world, probe, Some(first));
    activate(world);
    assert_support(world, probe, Some(second));
    world.resource_scope(|world, runtime: Mut<SubsceneRuntime>| {
        hide(world, runtime.active.as_ref().unwrap());
    });
    assert_support(world, probe, None);
}

#[test]
fn failed_volume_candidate_and_its_withdrawal_leave_active_support_intact() {
    let (mut app, map, path, probe) = physics_scene(0.);
    let world = app.world_mut();
    let old = generation(world, &map, &path, 2);
    activate(world);
    let first = adopt(world, old, false);
    assert_support(world, probe, Some(first));
    let next = generation(world, &map, &path, 3);
    adopt(world, next, false);
    reject_candidate(world, next, probe, first);
}

fn reject_candidate(world: &mut World, next: Entity, probe: Entity, first: Entity) {
    world.resource_mut::<SceneRuntimeScope>().instance = None;
    // 局部体积已取得回执，整批却因首屏失败而不能接管。等待修订和撤回后均由旧地面承托。
    let failure = "候选地形显示失败";
    let mut display = table_mut::<SceneTerrainDisplayLodStatus>(world, next);
    display.phase = SceneTerrainDisplayLodPhase::Failed;
    display.detail = failure.into();
    assert_eq!(readiness::check_terrain(world, next), Err(failure.into()));
    assert_support(world, probe, Some(first));
    world.resource_scope(|world, mut runtime: Mut<SubsceneRuntime>| {
        retire(world, &mut runtime); // 先结清夹具中没有上下文的最初空批。
        retire_stale_candidate(world, &mut runtime, 4, 0);
        assert!(runtime.candidate.is_none());
    });
    assert_support(world, probe, Some(first));
}

#[test]
fn borrowed_author_collision_survives_transfer_and_old_batch_cleanup() {
    check_author_transfer(0., 0.);
}

#[test]
fn translated_author_proxy_uses_world_pose_once_before_and_after_transfer() {
    check_author_transfer(SHIFT, SHIFT);
}

#[test]
fn transferred_author_proxy_uses_the_new_pose_on_the_first_fixed_step() {
    check_author_transfer(0., SHIFT);
}

#[test]
fn transferred_author_surface_is_local_at_activation_before_another_topology_pass() {
    let (mut app, _, _, next, root) = borrowed_window(0., SHIFT);
    let world = app.world_mut();
    activate(world);
    assert_owner(world, root, next);
    let table = world.resource::<InstanceResourceTable<TerrainTopologyRuntime>>();
    let surfaces = &table.values[&next].surfaces;
    assert_eq!(surfaces.len(), 1);
    // 作者网格的源坐标未变。采用点立即可拾取，不能等下一轮重建才纠正旧实例的世界姿态。
    assert_eq!(
        surfaces[0].ray(Vec3::new(0.5, 2., 0.5), Vec3::NEG_Y, 4.),
        Some(2.)
    );
}

fn move_probe(world: &mut World, probe: Entity, offset: f32) {
    let point = Vec3::new(offset + 0.5, 0.14, 0.5);
    world.entity_mut(probe).insert((
        Transform::from_translation(point),
        GlobalTransform::from_translation(point),
        Position(point),
    ));
}

#[test]
fn ordinary_subscene_pose_updates_its_volume_before_the_first_fixed_step() {
    let (mut app, map, _, probe) = physics_scene(0.);
    app.init_instance_resource::<crate::ScenePortalRuntimeStatus>()
        .init_resource::<InstanceAssetJournalEpoch>()
        .insert_resource(SceneInstanceRootRequest {
            scene_id: Some(map.clone()),
        });
    let (mut app, map, _, _, child) = ordinary_and_cave_in(app, map);
    let world = app.world_mut();
    let root = adopt(world, child, false);
    assert_support(world, probe, Some(root));

    // 只隔离素材加载。沿用正式姿态比较和协调器，不能直接调同步函数或重发窗口。
    let mut runtime = world.resource_mut::<SubsceneRuntime>();
    let active = runtime.active.as_mut().unwrap();
    for context in &mut active.contexts {
        context.initialized = true;
        context.schedule = Schedule::default();
        context.follow = Schedule::default();
    }
    let batch = active.root;
    let mut nodes = active.graph.to_vec();
    assert_eq!(active.contexts[0].entity, child);
    assert!(nodes[1].terrain.is_none());
    nodes[1].local_transform.translation[0] = SHIFT;
    nodes[1].transform.translation[0] = SHIFT;
    let next: Arc<[_]> = nodes.into();
    let update = planning::compare(batch, 3, active.graph.clone(), next.clone());
    assert!(!update.structural && update.poses.len() == 1);
    runtime.transform_update = Some(update);
    world.insert_resource(SceneInstanceGraph {
        root_scene_id: Some(map),
        revision: 3,
        instances: next,
        phase: SceneInstanceGraphPhase::Ready,
        ..default()
    });
    drive(world);
    assert_eq!(world.get::<SubsceneInstance>(child).unwrap().batch, batch);
    assert_eq!(world.get::<Transform>(child).unwrap().translation.x, SHIFT);
    move_probe(world, probe, SHIFT);
    assert_support(world, probe, Some(root));
}

#[test]
fn active_volume_collision_follows_terrain_preview_and_cancellation_in_place() {
    let (mut app, map, path, probe) = physics_scene(0.);
    let world = app.world_mut();
    let instance = generation(world, &map, &path, 2);
    activate(world);
    let root = adopt(world, instance, false);
    assert_support(world, probe, Some(root));
    // 编辑器拖动与取消均沿用当前批次，期间不会重新发布体积拓扑。
    let id = path.terrain_id.unwrap();
    for (offset, yaw_degrees) in [(SHIFT, 0.), (SHIFT, 20.), (0., 0.)] {
        let pose = feathrise_scene_content::TerrainObjectTransform {
            translation: [offset, 0., 0.],
            yaw_degrees,
            ..default()
        };
        world.resource_mut::<TerrainObjectTransformPreview>().pose =
            (offset != 0.).then(|| (map.clone(), id.clone(), pose));
        world.run_system_cached(apply_preview).unwrap();
        let frame = world.get::<SceneSourceFrame>(instance).unwrap();
        assert_eq!(frame.to_world(Vec3::ZERO).x, offset);
        let proxy = world.get::<TerrainColliderProxy>(root).unwrap().0;
        assert_eq!(
            world.get::<Transform>(proxy).unwrap().translation.x,
            offset,
            "拖动后未同步代理姿态"
        );
        assert_eq!(
            world.get::<Position>(proxy).unwrap().0.x,
            offset,
            "拖动后未同步物理位置"
        );
        move_probe(world, probe, offset);
        assert_support(world, probe, Some(root));
        // 原地旋转和取消不改变承托点，但物理引擎不能在固定步恢复旧朝向。
        let rotation = world.get::<avian3d::prelude::Rotation>(proxy).unwrap().0;
        assert!((rotation * Vec3::X).abs_diff_eq(pose.rotation() * Vec3::X, 1e-5));
    }
}

fn borrowed_window(offset: f32, next_offset: f32) -> (App, Entity, Entity, Entity, Entity) {
    let (mut app, map, path, probe) = physics_scene(offset);
    let world = app.world_mut();
    // 夹具直接发布，不运行整套 PostUpdate。先按正式来源坐标补齐这次纯平移的根姿态。
    world.add_observer(
        |add: On<Add<StreamedVolumeResident>>,
         mut roots: Query<(&ChildOf, &Transform, &mut GlobalTransform)>,
         frames: Query<&SceneSourceFrame>| {
            let (parent, local, mut global) = roots.get_mut(add.entity).unwrap();
            let frame = frames.get(parent.parent()).unwrap();
            *global = GlobalTransform::from_translation(frame.to_world(local.translation));
        },
    );
    let generation = |world: &mut World, revision, x| {
        let mut terrain = object(path.terrain_id.as_ref().unwrap().as_str());
        terrain.transform.translation[0] = x;
        let nodes = graph(&map, Arc::from([terrain]), revision);
        let instance = candidate(world, &path, revision, nodes.to_vec());
        let frame = *world.get::<SceneSourceFrame>(instance).unwrap();
        world.resource_mut::<SceneRuntimeScope>().frame = frame;
        world
            .entity_mut(instance)
            .insert(GlobalTransform::from_translation(
                frame.to_world(Vec3::ZERO),
            ));
        instance
    };
    let old = generation(world, 2, offset);
    activate(world);
    focus(world, &map, path.terrain_id.as_ref());
    let root = adopt(world, old, true);
    assert_support(world, probe, Some(root));
    let next = generation(world, 3, next_offset);
    publish_window(world, next, root);
    assert_owner(world, root, old);
    assert_support(world, probe, Some(root));
    (app, probe, old, next, root)
}

#[test]
fn failed_borrower_keeps_the_active_author_collision() {
    let (mut app, probe, old, next, root) = borrowed_window(SHIFT, SHIFT);
    let world = app.world_mut();
    reject_candidate(world, next, probe, root);
    assert_owner(world, root, old);
}

#[test]
fn borrowed_author_collision_is_not_removed_until_the_closing_batch_is_activated() {
    for removal in [false, true] {
        let (mut app, probe, old, next, root) = borrowed_window(SHIFT, SHIFT);
        let world = app.world_mut();
        let target = removal.then(|| {
            let mut target = world.resource::<Request>().target.clone().unwrap();
            target.removal = true;
            target
        });
        world.resource_mut::<SceneRuntimeScope>().instance = Some(next);
        world.run_system_cached_with(submit, target).unwrap();
        assert_eq!(publish_topology(world, next), 0);
        assert_owner(world, root, old);
        assert_support(world, probe, Some(root));
        activate(world);
        assert_owner(world, root, if removal { next } else { old });
        assert_support(world, probe, None);
    }
}

fn check_author_transfer(offset: f32, next_offset: f32) {
    let (mut app, probe, old, next, root) = borrowed_window(offset, next_offset);
    let world = app.world_mut();
    let old_batch = world.get::<SubsceneInstance>(old).unwrap().batch;
    activate(world);
    assert_owner(world, root, next);
    if offset != next_offset {
        move_probe(world, probe, next_offset);
    }
    assert_support(world, probe, Some(root));
    // 作者根已换父节点。仅改 ChildOf 而让物理代理留在旧批次的错误在实际清理后才暴露。
    cleanup_entities(world, &mut vec![old_batch], CLEANUP_BUDGET);
    assert!(world.get_entity(old).is_err());
    assert_support(world, probe, Some(root));
}
