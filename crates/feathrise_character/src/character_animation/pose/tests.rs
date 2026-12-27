//! 用真正的 PostUpdate 顺序观察暂存、提交和下一帧恢复，独立入口不装时间或动画插件。
mod secondary;
use super::*;
use crate::{
    humanoid::retarget::{Joint, Skeleton},
    rig::{Drive, Plan, RigKind, RigLayout, RigSource, Rule},
};
use feathrise_scene_content::gltf_source::EmbeddedNodeIndex;
use std::sync::Arc;

fn app() -> App {
    let mut app = App::new();
    app.add_plugins(TransformPlugin);
    install_pose(&mut app);
    install_pose(&mut app);
    app
}

fn head() -> Arc<Plan> {
    let joint = Joint {
        name: "头".into(), rest: Transform::IDENTITY, parent: None,
        skin: true, role: None, animated_rotation: true,
    };
    Arc::new(Plan::new(
        Skeleton::new(vec![joint], default()).unwrap(),
        vec![Rule::point(0, RigKind::Aim { axis: Vec3::X })], vec![None],
    ).unwrap())
}

fn spawn(app: &mut App, plan: Arc<Plan>, target: PoseTarget) -> (Entity, Entity) {
    let world = app.world_mut();
    let actor = world.spawn(Transform::IDENTITY).id();
    let joint = world.spawn((Transform::IDENTITY, ChildOf(actor))).id();
    let mut rig = PoseRig::bind(plan, actor, [(0, joint)]).unwrap();
    rig.inputs[0] = PoseInput { weight: 1., target: Some(target), ..default() };
    world.entity_mut(actor).insert(rig);
    (actor, joint)
}

fn look(app: &App, joint: Entity, axis: Vec3) {
    let actual = app.world().get::<GlobalTransform>(joint).unwrap().rotation() * Vec3::X;
    assert!(actual.abs_diff_eq(axis, 1e-4), "实际朝向 {actual}，期望 {axis}");
}

#[test]
fn moving_external_target_uses_this_frame_and_disappearance_restores_only_owned_channels() {
    let mut app = app();
    let plan = head();
    let goal = app.world_mut().spawn(Transform::from_translation(Vec3::Y)).id();
    let (actor, joint) = spawn(&mut app, plan.clone(), PoseTarget::Entity(goal));
    let (_, other) = spawn(&mut app, plan, PoseTarget::Model(Vec3::NEG_Y));
    app.update();
    look(&app, joint, Vec3::Y);
    look(&app, other, Vec3::NEG_Y);
    // 传播尚未执行，目标与实例均已在同帧移动。
    app.world_mut().get_mut::<Transform>(actor).unwrap().translation = Vec3::Y;
    app.world_mut().get_mut::<Transform>(goal).unwrap().translation = Vec3::Y + Vec3::Z;
    app.update();
    look(&app, joint, Vec3::Z);
    app.world_mut().despawn(goal);
    app.world_mut().get_mut::<Transform>(joint).unwrap().translation = Vec3::X;
    app.update();
    look(&app, joint, Vec3::X);
    assert_eq!(app.world().get::<Transform>(joint).unwrap().translation, Vec3::X);
    assert!(app.world().resource::<PoseWrites>().committed(actor));
    look(&app, other, Vec3::NEG_Y);
}

#[test]
fn samples_before_ground_and_publishes_only_after_grip_and_secondary() {
    let mut app = app();
    let (actor, joint) = spawn(&mut app, head(), PoseTarget::World(Vec3::new(1., 2., 0.)));
    let sword = app.world_mut().spawn((Transform::from_translation(Vec3::X), ChildOf(joint))).id();
    let mut fk = Transform::from_translation(Vec3::X);
    fk.rotation = Quat::from_rotation_z(-0.3);
    app.add_systems(PostUpdate, (
        (move |mut nodes: Query<&mut Transform>| {
            *nodes.get_mut(joint).unwrap() = fk;
        }).after(PoseStep::Restore).before(PoseStep::Ground),
        (move |mut work: WorkingPose| {
            let mut local = work.local(actor, joint).unwrap();
            assert_eq!(local, fk);
            local.translation += Vec3::Y;
            assert!(work.stage(actor, joint, local));
        }).in_set(PoseStep::Ground),
        (move |mut work: WorkingPose, nodes: Query<&Transform>| {
            assert_eq!(*nodes.get(joint).unwrap(), fk);
            let target = work.world(actor, sword).unwrap().translation();
            assert!(target.abs_diff_eq(Vec3::new(1., 2., 0.), 1e-4));
            assert!(work.stage(actor, sword, Transform::from_translation(Vec3::X * 2.)));
        }).in_set(PoseStep::Grip),
        (move |mut work: WorkingPose, nodes: Query<&Transform>| {
            assert_eq!(*nodes.get(joint).unwrap(), fk);
            assert_eq!(nodes.get(sword).unwrap().translation, Vec3::X);
            let target = work.world(actor, sword).unwrap().translation();
            assert!(target.abs_diff_eq(Vec3::new(1., 3., 0.), 1e-4));
        }).in_set(PoseStep::Secondary),
    ));
    for _ in 0..2 {
        app.update();
        assert!(app.world().resource::<PoseWrites>().committed(actor));
        let result = app.world().get::<GlobalTransform>(sword).unwrap().translation();
        assert!(result.abs_diff_eq(Vec3::new(1., 3., 0.), 1e-4));
    }
}

#[test]
fn changing_an_unwritten_parent_or_removing_a_target_rejects_the_whole_actor() {
    for remove in [false, true] {
        let mut app = app();
        let goal = app.world_mut().spawn(Transform::from_translation(Vec3::Y)).id();
        let (actor, joint) = spawn(&mut app, head(), PoseTarget::Entity(goal));
        let other = app.world_mut().spawn(Transform::IDENTITY).id();
        app.add_systems(PostUpdate, (
            (move |mut work: WorkingPose| {
                assert!(work.stage(actor, other, Transform::from_translation(Vec3::Z)));
            }).in_set(PoseStep::Ground),
            (move |mut commands: Commands, mut locals: Query<&mut Transform>| {
                if remove { commands.entity(goal).despawn(); }
                else { locals.get_mut(actor).unwrap().translation = Vec3::X; }
            }).after(PoseStep::Secondary).before(PoseStep::Commit),
        ));
        app.update();
        assert!(!app.world().resource::<PoseWrites>().committed(actor));
        assert_eq!(*app.world().get::<Transform>(other).unwrap(), Transform::IDENTITY);
        assert_eq!(*app.world().get::<Transform>(joint).unwrap(), Transform::IDENTITY);
    }
}

#[test]
fn second_stage_cannot_replace_the_sample_with_an_external_write() {
    let mut app = app();
    let actor = app.world_mut().spawn(Transform::IDENTITY).id();
    app.add_systems(PostUpdate, (
        (move |mut work: WorkingPose| {
            assert!(work.stage(actor, actor, Transform::from_translation(Vec3::X)));
        }).in_set(PoseStep::Ground),
        (move |mut locals: Query<&mut Transform>| {
            locals.get_mut(actor).unwrap().translation = Vec3::Y;
        }).in_set(PoseStep::Primary),
        (move |mut work: WorkingPose| {
            assert!(!work.stage(actor, actor, Transform::from_translation(Vec3::Z)));
        }).in_set(PoseStep::Grip),
    ));
    app.update();
    assert!(!app.world().resource::<PoseWrites>().committed(actor));
    assert_eq!(app.world().get::<Transform>(actor).unwrap().translation, Vec3::Y);
}

#[test]
fn shared_joint_conflict_rejects_both_owners_without_touching_a_third_actor() {
    let mut app = app();
    let a = app.world_mut().spawn_empty().id();
    let b = app.world_mut().spawn_empty().id();
    let joint = app.world_mut().spawn(Transform::IDENTITY).id();
    let (c, head) = spawn(&mut app, head(), PoseTarget::Model(Vec3::Y));
    app.add_systems(PostUpdate, (move |mut work: WorkingPose| {
        assert!(work.stage(a, joint, Transform::from_translation(Vec3::X)));
        assert!(!work.stage(b, joint, Transform::from_translation(Vec3::Y)));
    }).in_set(PoseStep::Grip));
    app.update();
    let writes = app.world().resource::<PoseWrites>();
    assert!(!writes.committed(a) && !writes.committed(b) && writes.committed(c));
    assert_eq!(*app.world().get::<Transform>(joint).unwrap(), Transform::IDENTITY);
    look(&app, head, Vec3::Y);
}

#[test]
fn one_failed_frame_keeps_the_last_successful_blend_and_baked_playback_breaks_it() {
    let mut app = app();
    let (actor, joint) = spawn(&mut app, head(), PoseTarget::Model(Vec3::Y));
    let mut time = Time::<()>::default();
    time.advance_by(std::time::Duration::from_secs(1));
    app.insert_resource(time);
    app.world_mut().get_mut::<PoseRig>(actor).unwrap().inputs[0].blend_seconds = 1.;
    app.update();
    look(&app, joint, Vec3::X);
    app.update();
    look(&app, joint, Vec3::Y);
    app.world_mut().get_mut::<PoseRig>(actor).unwrap().inputs[0].target = Some(PoseTarget::Model(Vec3::ZERO));
    app.update();
    assert!(!app.world().resource::<PoseWrites>().committed(actor));
    look(&app, joint, Vec3::X);
    app.world_mut().get_mut::<PoseRig>(actor).unwrap().inputs[0].target = Some(PoseTarget::Model(Vec3::Y));
    app.update();
    look(&app, joint, Vec3::Y);
    app.world_mut().get_mut::<PoseRig>(actor).unwrap().baked = true;
    app.update();
    look(&app, joint, Vec3::X);
    app.world_mut().get_mut::<PoseRig>(actor).unwrap().baked = false;
    app.update();
    look(&app, joint, Vec3::X);
}

#[test]
fn adoption_requires_the_same_asset_and_never_replaces_a_programmatic_rig() {
    use bevy::ecs::system::RunSystemOnce;
    let mut app = app();
    let plan = head();
    let source = RigSource {
        plan: plan.clone(), defaults: vec![Drive { weight: 0.6, ..default() }].into(),
    };
    let actor = app.world_mut().spawn(Transform::IDENTITY).id();
    let root = app.world_mut().spawn((Transform::IDENTITY, ChildOf(actor))).id();
    let player = app.world_mut().spawn((Transform::IDENTITY, ChildOf(root),
        EmbeddedNodeIndex(0), plan.skeleton().clone())).id();
    app.world_mut().entity_mut(root).insert(RigLayout { source, nodes: vec![player] });
    let adopt = |app: &mut App, plan: Arc<Plan>| {
        app.world_mut().run_system_once(move |mut commands: Commands, mut bindings: Bindings| {
            bindings.refresh();
            bindings.adopt(&mut commands, actor, player, Some(plan.skeleton()));
        }).unwrap();
    };
    adopt(&mut app, plan.clone());
    let managed = app.world().get::<PoseRig>(actor).unwrap();
    assert_eq!(managed.managed, Some(player));
    assert_eq!(managed.inputs[0].weight, 0.6);
    adopt(&mut app, head());
    assert!(app.world().get::<PoseRig>(actor).is_none());
    let manual = PoseRig::bind(plan.clone(), root, [(0, player)]).unwrap();
    app.world_mut().entity_mut(actor).insert(manual);
    adopt(&mut app, plan);
    assert!(app.world().get::<PoseRig>(actor).unwrap().managed.is_none());
}

#[test]
fn runtime_match_uses_corrected_joint_and_rejects_asset_replacement_before_commit() {
    let mut app = app();
    let plan = head();
    let skin = plan.skeleton().clone();
    let next = head().skeleton().clone();
    assert_eq!(skin, next);
    assert!(!skin.same_asset(&next));
    let actor = app.world_mut().spawn(Transform::IDENTITY).id();
    let joint = app.world_mut().spawn((Transform::IDENTITY, ChildOf(actor), EmbeddedNodeIndex(0), skin)).id();
    let source = RigSource { plan, defaults: vec![Drive::default()].into() };
    let rig = PoseRig::from_source(&source, actor, [(0, joint)]).unwrap();
    app.world_mut().entity_mut(actor).insert(rig);
    app.add_systems(PostUpdate, (
        (move |mut work: WorkingPose| {
            assert!(work.stage(actor, joint, Transform::from_xyz(0., 2., 0.)));
        }).in_set(PoseStep::Ground),
        (move |mut work: WorkingPose, mut rigs: Query<&mut PoseRig>| {
            let mut rig = rigs.get_mut(actor).unwrap();
            let matched = rig.match_fk(actor, 0, &mut work).unwrap();
            let Some(PoseTarget::Model(point)) = matched.target else { panic!("未匹配模型坐标") };
            assert_eq!(point, Vec3::new(1., 2., 0.));
            rig.inputs[0] = matched;
        }).after(PoseStep::Ground).before(PoseStep::Primary),
        (move |mut commands: Commands| {
            commands.entity(joint).insert(next.clone());
        }).after(PoseStep::Secondary).before(PoseStep::Commit),
    ));
    app.update();
    assert!(!app.world().resource::<PoseWrites>().committed(actor));
    assert_eq!(*app.world().get::<Transform>(joint).unwrap(), Transform::IDENTITY);
}

#[test]
fn descendant_is_not_an_external_target_and_reparenting_invalidates_the_binding() {
    let mut app = app();
    let (actor, joint) = spawn(&mut app, head(), PoseTarget::Model(Vec3::Y));
    let child = app.world_mut().spawn((Transform::from_translation(Vec3::Y), ChildOf(joint))).id();
    app.world_mut().get_mut::<PoseRig>(actor).unwrap().inputs[0].target = Some(PoseTarget::Entity(child));
    app.update();
    look(&app, joint, Vec3::X);
    assert!(app.world().resource::<PoseWrites>().committed(actor));
    let new_root = app.world_mut().spawn(Transform::IDENTITY).id();
    app.world_mut().entity_mut(joint).insert(ChildOf(new_root));
    app.update();
    assert!(!app.world().resource::<PoseWrites>().committed(actor));
    assert!(app.world().get::<PoseRig>(actor).unwrap().error.is_some());
}

#[test]
fn restoration_needs_the_same_source_parent_and_node_even_for_identical_transforms() {
    for change in ["同一来源", "同内容新来源", "换父", "换节点号"] {
        let mut app = app();
        let plan = head();
        let (actor, joint) = spawn(&mut app, plan.clone(), PoseTarget::Model(Vec3::Y));
        app.world_mut().entity_mut(joint).insert((EmbeddedNodeIndex(0), plan.skeleton().clone()));
        app.update();
        look(&app, joint, Vec3::Y);
        app.world_mut().entity_mut(actor).remove::<PoseRig>();
        let parent = app.world_mut().spawn(Transform::IDENTITY).id();
        let mut node = app.world_mut().entity_mut(joint);
        match change {
            "同内容新来源" => { node.insert(head().skeleton().clone()); }
            "换父" => { node.insert(ChildOf(parent)); }
            "换节点号" => { node.insert(EmbeddedNodeIndex(1)); }
            _ => {}
        }
        app.update();
        look(&app, joint, if change == "同一来源" { Vec3::X } else { Vec3::Y });
    }
}

#[test]
fn a_local_only_write_on_an_attachment_tracks_its_ancestor_source_and_world_instance() {
    use bevy::world_serialization::{WorldAsset, WorldAssetRoot, WorldInstance, WorldSerializationPlugin};
    for change in ["原来源", "同源手调", "仅祖先来源", "仅祖先节点号", "仅祖先换父", "仅实例"] {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default(), WorldSerializationPlugin, TransformPlugin));
        install_pose(&mut app);
        let [first, second] = [(); 2].map(|_| {
            app.world_mut().resource_mut::<Assets<WorldAsset>>().add(WorldAsset::new(World::new()))
        });
        let owner = app.world_mut().spawn((WorldAssetRoot(first), Transform::IDENTITY)).id();
        let skin = head().skeleton().clone();
        let ancestor = app.world_mut().spawn((Transform::IDENTITY, ChildOf(owner), EmbeddedNodeIndex(0), skin.clone())).id();
        let parent = app.world_mut().spawn((Transform::IDENTITY, ChildOf(ancestor), EmbeddedNodeIndex(1))).id();
        let socket = app.world_mut().spawn((Transform::IDENTITY, ChildOf(parent), EmbeddedNodeIndex(2))).id();
        let shown = Transform::from_translation(Vec3::Y).with_rotation(Quat::from_xyzw(0., 0., 1., 0.));
        app.add_systems(PostUpdate, (move |mut work: WorkingPose, mut once: Local<bool>| {
            if !*once {
                *once = true;
                // 没有 PoseRig，也没有 work.world() 为挂点预读来源。
                assert!(work.stage(owner, socket, shown));
            }
        }).in_set(PoseStep::Grip));
        app.update();
        assert!(app.world().resource::<PoseWrites>().committed(owner));
        let instance = **app.world().get::<WorldInstance>(owner).unwrap();
        assert_eq!(*app.world().get::<Transform>(socket).unwrap(), shown);
        let mut expected = shown;
        match change {
            "原来源" => {
                app.world_mut().entity_mut(ancestor).insert(skin.clone());
                app.world_mut().get_mut::<Transform>(ancestor).unwrap().translation = Vec3::Z;
                expected = Transform::IDENTITY;
            }
            "同源手调" => {
                app.world_mut().get_mut::<Transform>(socket).unwrap().translation = Vec3::X;
                expected = Transform::from_translation(Vec3::X);
            }
            "仅祖先来源" => {
                let next = head().skeleton().clone();
                assert_eq!(skin, next);
                assert!(!skin.same_asset(&next));
                app.world_mut().entity_mut(ancestor).insert(next);
            }
            "仅祖先节点号" => { app.world_mut().entity_mut(ancestor).insert(EmbeddedNodeIndex(3)); }
            "仅祖先换父" => {
                let outer = app.world_mut().spawn((Transform::IDENTITY, ChildOf(owner))).id();
                app.world_mut().entity_mut(ancestor).insert(ChildOf(outer));
            }
            "仅实例" => { app.world_mut().entity_mut(owner).insert(WorldAssetRoot(second)); }
            _ => unreachable!(),
        }
        // 新来源有意沿用显示中的数值，不能因与旧写回相等就覆盖它。
        if matches!(change, "仅祖先来源" | "仅实例") { app.world_mut().entity_mut(socket).insert(shown); }
        app.update();
        assert_eq!(instance != **app.world().get::<WorldInstance>(owner).unwrap(), change == "仅实例");
        assert_eq!(app.world().get::<ChildOf>(socket).unwrap().parent(), parent);
        assert_eq!(*app.world().get::<Transform>(socket).unwrap(), expected, "{change}");
    }
}

#[test]
fn changed_ancestor_before_commit_rejects_the_whole_local_pose() {
    let mut app = app();
    let root = app.world_mut().spawn((Transform::IDENTITY, head().skeleton().clone())).id();
    let parent = app.world_mut().spawn((Transform::IDENTITY, ChildOf(root))).id();
    let socket = app.world_mut().spawn((Transform::IDENTITY, ChildOf(parent))).id();
    let other = app.world_mut().spawn(Transform::IDENTITY).id();
    app.add_systems(PostUpdate, (
        (move |mut work: WorkingPose| {
            assert!(work.stage(root, socket, Transform::from_translation(Vec3::Y)));
            assert!(work.stage(root, other, Transform::from_translation(Vec3::X)));
        }).in_set(PoseStep::Grip),
        (move |mut commands: Commands| {
            commands.entity(root).insert(head().skeleton().clone());
        }).after(PoseStep::Secondary).before(PoseStep::Commit),
    ));
    app.update();
    assert!(!app.world().resource::<PoseWrites>().committed(root));
    for node in [socket, other] { assert_eq!(*app.world().get::<Transform>(node).unwrap(), Transform::IDENTITY); }
}

#[test]
fn paused_spring_keeps_its_pose_only_while_the_ancestor_source_is_unchanged() {
    use crate::rig::Clock;
    for replace in [false, true] {
        let mut app = app();
        let mut time = Time::<()>::default();
        time.advance_by(std::time::Duration::from_millis(100));
        app.insert_resource(time);
        let skin = head().skeleton().clone();
        let ancestor = app.world_mut().spawn((Transform::IDENTITY, skin.clone())).id();
        let spring = Rule::point(0, RigKind::Spring { stiffness: 80., damping: 8. });
        let plan = Arc::new(Plan::new(skin.clone(), vec![spring], vec![None]).unwrap());
        let (actor, joint) = spawn(&mut app, plan, PoseTarget::Model(Vec3::ZERO));
        app.world_mut().entity_mut(actor).insert(ChildOf(ancestor));
        app.update();
        app.world_mut().get_mut::<PoseRig>(actor).unwrap().inputs[0].target = Some(PoseTarget::Model(Vec3::X));
        app.update();
        let moving = app.world().get::<Transform>(joint).unwrap().translation;
        assert!(moving.x > 0. && moving.x < 1.);
        // 二者都保持原实体、父级、计划与数值。只有同源暂停可以沿用上一次的弹簧位置和速度。
        let mut rig = app.world_mut().get_mut::<PoseRig>(actor).unwrap();
        rig.inputs[0].target = Some(PoseTarget::Model(Vec3::Y));
        rig.paused = true;
        let current = if replace { head().skeleton().clone() } else { skin };
        app.world_mut().entity_mut(ancestor).insert(current);
        app.update();
        assert!(app.world().resource::<PoseWrites>().committed(actor));
        let rig = app.world().get::<PoseRig>(actor).unwrap();
        assert_eq!(rig.clock, if replace { Clock::Reset } else { Clock::Paused });
        let position = app.world().get::<Transform>(joint).unwrap().translation;
        assert!(position.abs_diff_eq(if replace { Vec3::Y } else { moving }, 1e-5));
    }
}

#[test]
fn only_adopted_graphs_bind_the_target_and_same_instance_keeps_controls() {
    use crate::character_animation::{AnimationControllerPlugin, ControllerAction, ControllerAsset,
        ControllerBinding, ControllerDefinition, ControllerStatus};
    use bevy::{animation::{AnimationPlugin, AnimationTargetId},
        world_serialization::{WorldAsset, WorldAssetRoot, WorldInstance, WorldSerializationPlugin}};
    use std::time::{Duration, Instant};
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default(), WorldSerializationPlugin, TransformPlugin, AnimationPlugin, AnimationControllerPlugin))
        .init_asset::<Gltf>();
    let world = app.world_mut();
    let [outer, inner, replacement] = [(); 3].map(|_| {
        world.resource_mut::<Assets<WorldAsset>>().add(WorldAsset::new(World::new()))
    });
    let ancestor = world.spawn((WorldAssetRoot(outer), Transform::IDENTITY)).id();
    let root = world.spawn((WorldAssetRoot(inner), Transform::IDENTITY, ChildOf(ancestor))).id();
    let player = world.spawn((Name::new("头"), AnimationTargetId::from_name(&Name::new("头")),
        AnimationPlayer::default(), Transform::IDENTITY, EmbeddedNodeIndex(0), ChildOf(root))).id();
    let replace = |world: &mut World, weight| {
        let plan = head();
        world.entity_mut(player).insert(plan.skeleton().clone());
        world.entity_mut(root).insert(RigLayout {
            source: RigSource { plan, defaults: vec![Drive { weight, ..default() }].into() }, nodes: vec![player],
        });
    };
    replace(world, 0.6);
    let graph = |world: &mut World| world.resource_mut::<Assets<ControllerAsset>>()
        .add(ControllerAsset::new(ControllerDefinition::empty()).unwrap());
    let first = graph(world);
    let actor = world.spawn((ControllerBinding::new(first, player),
        ControllerAction { allow_adoption: false, ..default() })).id();
    let target = world.spawn(Transform::from_xyz(1., 0., 0.)).id();
    app.update();
    assert!(app.world().get::<PoseRig>(actor).is_none());
    let wait = |app: &mut App, old: Option<Handle<AnimationGraph>>| {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            app.update();
            if let Some(graph) = app.world().get::<AnimationGraphHandle>(player)
                && Some(&graph.0) != old.as_ref()
            {
                assert!(app.world().get::<ControllerStatus>(actor).unwrap().owns(player));
                return graph.0.clone();
            }
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
    };
    app.world_mut().get_mut::<ControllerAction>(actor).unwrap().allow_adoption = true;
    let first = wait(&mut app, None);
    // 不改图或播放器。删除本实例的布局、迟到重新挂入，以及挪出再挂回，均须跟随真实父链。
    let layout = app.world_mut().entity_mut(root).take::<RigLayout>().unwrap();
    let peer = app.world_mut().spawn((Transform::IDENTITY, layout.clone())).id();
    app.update();
    assert!(app.world().get::<PoseRig>(actor).is_none());
    app.world_mut().entity_mut(root).insert(layout);
    app.update();
    assert!(app.world().get::<PoseRig>(actor).is_some());
    app.world_mut().despawn(peer);
    app.world_mut().entity_mut(player).insert(ChildOf(ancestor));
    app.update();
    assert!(app.world().get::<PoseRig>(actor).is_none());
    app.world_mut().entity_mut(player).insert(ChildOf(root));
    app.update();
    assert_eq!(app.world().get::<AnimationGraphHandle>(player).unwrap().0, first);
    {
        let mut rig = app.world_mut().get_mut::<PoseRig>(actor).unwrap();
        assert_eq!(rig.inputs[0].weight, 0.6);
        rig.inputs[0].target = Some(PoseTarget::Entity(target));
        rig.paused = true;
    }
    let new = graph(app.world_mut());
    app.world_mut().get_mut::<ControllerBinding>(actor).unwrap().controller = new;
    let second = wait(&mut app, Some(first));
    let rig = app.world().get::<PoseRig>(actor).unwrap();
    assert!(rig.paused && matches!(rig.inputs[0].target, Some(PoseTarget::Entity(id)) if id == target));
    // 内层实例、播放器、骨架和图都不变，只有外层世界换代。必须重读此时的布局默认值。
    let before = **app.world().get::<WorldInstance>(ancestor).unwrap();
    let inner = **app.world().get::<WorldInstance>(root).unwrap();
    app.world_mut().get_mut::<RigLayout>(root).unwrap().source.defaults =
        vec![Drive { weight: 0.8, ..default() }].into();
    app.world_mut().entity_mut(ancestor).insert(WorldAssetRoot(replacement));
    app.update();
    assert_ne!(before, **app.world().get::<WorldInstance>(ancestor).unwrap());
    assert_eq!(inner, **app.world().get::<WorldInstance>(root).unwrap());
    assert_eq!(app.world().get::<AnimationGraphHandle>(player).unwrap().0, second);
    {
        let mut rig = app.world_mut().get_mut::<PoseRig>(actor).unwrap();
        assert!(!rig.paused && rig.inputs[0].target.is_none());
        assert_eq!(rig.inputs[0].weight, 0.8);
        rig.inputs[0].target = Some(PoseTarget::Entity(target));
        rig.paused = true;
    }
    // 实体、骨名和层级不变，换同内容的新来源仍须丢弃旧目标和历史。
    replace(app.world_mut(), 0.4);
    let _ = wait(&mut app, Some(second));
    let rig = app.world().get::<PoseRig>(actor).unwrap();
    assert!(!rig.paused && rig.inputs[0].target.is_none());
    assert_eq!(rig.inputs[0].weight, 0.4);
    assert_eq!(rig.managed, Some(player));

    // 停播时准备系统仍会服务其他角色。它读过的布局变化，恢复播放的角色也必须收到。
    crate::character_animation::stop_controller_playback(app.world_mut(), actor, player).unwrap();
    let skin = app.world().get::<Skeleton>(player).unwrap().clone();
    let joint = app.world_mut().spawn((skin, Transform::IDENTITY, EmbeddedNodeIndex(0), ChildOf(root))).id();
    app.world_mut().get_mut::<RigLayout>(root).unwrap().nodes[0] = joint;
    app.update();
    crate::character_animation::start_controller_playback(app.world_mut(), actor, player).unwrap();
    app.update();
    let rig = app.world().get::<PoseRig>(actor).unwrap();
    assert_eq!(rig.nodes[0].1, joint);
    assert!(rig.error.is_none(), "{:?}", rig.error);
    assert!(app.world().resource::<PoseWrites>().committed(actor));
}

#[test]
fn primary_only_commit_checks_live_inputs_and_ignores_disabled_rows() {
    let mut app = app();
    let row = Rule::point(0, RigKind::Aim { axis: Vec3::X });
    let plan = Plan::new(head().skeleton().clone(), vec![row, Rule { enabled: false, ..row }], vec![None]).unwrap();
    let (actor, joint) = spawn(&mut app, plan.into(), PoseTarget::Model(Vec3::Y));
    let mut first = true;
    app.add_systems(PostUpdate, (move |mut rigs: Query<&mut PoseRig>| {
        let row = if std::mem::take(&mut first) { 0 } else { 1 };
        rigs.get_mut(actor).unwrap().inputs[row].target = Some(PoseTarget::Model(Vec3::Z));
    }).after(PoseStep::Secondary).before(PoseStep::Commit));
    app.update();
    assert!(!app.world().resource::<PoseWrites>().committed(actor));
    look(&app, joint, Vec3::X);
    app.update();
    assert!(app.world().resource::<PoseWrites>().committed(actor));
    look(&app, joint, Vec3::Z);
}

#[test]
fn zero_weight_and_disabled_rows_do_not_read_another_actors_moving_joint() {
    let mut app = app();
    let mut time = Time::<()>::default();
    time.advance_by(std::time::Duration::from_millis(500));
    app.insert_resource(time);
    let (other, moving) = spawn(&mut app, head(), PoseTarget::Model(Vec3::Y));
    let row = Rule::point(0, RigKind::Aim { axis: Vec3::X });
    let plan = Arc::new(Plan::new(head().skeleton().clone(), vec![row, Rule { enabled: false, ..row }], vec![None]).unwrap());
    let (actor, joint) = spawn(&mut app, plan, PoseTarget::Model(Vec3::Y));
    let hand = app.world_mut().spawn((Transform::IDENTITY, ChildOf(actor))).id();
    app.add_systems(PostUpdate, (move |mut work: WorkingPose| {
        assert!(work.stage(actor, hand, Transform::from_translation(Vec3::Z)));
    }).in_set(PoseStep::Grip));
    app.world_mut().get_mut::<PoseRig>(actor).unwrap().inputs[0].blend_seconds = 1.;
    for _ in 0..3 { app.update(); }
    look(&app, joint, Vec3::Y);
    {
        let mut rig = app.world_mut().get_mut::<PoseRig>(actor).unwrap();
        for (i, input) in rig.inputs.iter_mut().enumerate() {
            input.weight = i as f32;
            input.target = Some(PoseTarget::Entity(moving));
            input.pole = Some(PoseTarget::Entity(moving));
        }
    }
    for axis in [Vec3::Y, (Vec3::X + Vec3::Y).normalize(), Vec3::X] {
        app.world_mut().get_mut::<PoseRig>(other).unwrap().inputs[0].target = Some(PoseTarget::Model(-axis));
        app.update();
        let writes = app.world().resource::<PoseWrites>();
        assert!(writes.committed(actor) && writes.committed(other));
        look(&app, joint, axis);
        look(&app, moving, -axis);
        assert_eq!(app.world().get::<Transform>(hand).unwrap().translation, Vec3::Z);
    }
}

#[test]
fn paused_preview_keeps_the_displayed_pose_until_the_new_draft_adopts() {
    paused_draft(false);
}

#[test]
fn frozen_baked_nodes_survive_an_outer_instance_swap_while_the_draft_is_pending() {
    paused_draft(true);
}

fn preview_player(plan: Arc<Plan>, drive: Drive) -> (App, Entity, Entity) {
    use crate::character_animation::AnimationControllerPlugin;
    use bevy::{animation::{AnimationPlugin, AnimationTargetId},
        world_serialization::{WorldAsset, WorldAssetRoot, WorldSerializationPlugin}};
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default(), WorldSerializationPlugin, TransformPlugin, AnimationPlugin, AnimationControllerPlugin))
        .init_asset::<Gltf>();
    let world = app.world_mut();
    let outer = world.resource_mut::<Assets<WorldAsset>>().add(WorldAsset::new(World::new()));
    let ancestor = world.spawn((Transform::IDENTITY, WorldAssetRoot(outer))).id();
    let root = world.spawn((Transform::IDENTITY, ChildOf(ancestor))).id();
    let player = world.spawn((Name::new("头"), AnimationTargetId::from_name(&Name::new("头")),
        AnimationPlayer::default(), Transform::IDENTITY, EmbeddedNodeIndex(0), ChildOf(root),
        plan.skeleton().clone())).id();
    world.entity_mut(root).insert(RigLayout {
        source: RigSource { plan, defaults: vec![drive].into() }, nodes: vec![player],
    });
    (app, ancestor, player)
}

#[test]
fn preview_stop_clears_spring_motion_but_pausing_or_stopping_one_layer_does_not() {
    use crate::character_animation::{ControllerAsset, ControllerBinding, ControllerDefinition, ControllerInputs, LayerKind};
    use std::time::{Duration, Instant};
    let spring = Rule::point(0, RigKind::Spring { stiffness: 80., damping: 8. });
    let plan = Arc::new(Plan::new(head().skeleton().clone(), vec![spring], vec![None]).unwrap());
    let (mut app, _, player) = preview_player(plan, Drive { weight: 1., target: Some(Vec3::Y), ..default() });
    let graph = app.world_mut().resource_mut::<Assets<ControllerAsset>>()
        .add(ControllerAsset::new(ControllerDefinition::empty()).unwrap());
    let mut inputs = ControllerInputs::default();
    inputs.set_preview_clock(true);
    inputs.set_paused(true);
    let actor = app.world_mut().spawn((ControllerBinding::new(graph, player), inputs)).id();
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.world().get::<PoseRig>(actor).is_none() {
        app.update();
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    let position = |app: &App| app.world().get::<Transform>(player).unwrap().translation;
    let first = position(&app);
    assert!(first.abs_diff_eq(Vec3::Y, 1e-5));
    app.world_mut().get_mut::<PoseRig>(actor).unwrap().inputs[0].target = Some(PoseTarget::Model(Vec3::X));
    app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().step(0.1);
    app.update();
    let moving = position(&app);
    assert!(moving.x > 0. && moving.x < 1.);
    app.update();
    assert!(position(&app).abs_diff_eq(moving, 1e-5));
    // 作者点播只启用一层。另一层停止时，即使空图没有动画节点也必须保留程序化姿势。
    app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().set_preview_layer_stopped(LayerKind::Action, true);
    app.update();
    assert!(position(&app).abs_diff_eq(moving, 1e-5));
    app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().set_preview_layer_stopped(LayerKind::Base, true);
    app.update();
    assert!(position(&app).abs_diff_eq(Vec3::ZERO, 1e-5), "全停后仍残留上帧的弹簧位移");
    app.world_mut().get_mut::<PoseRig>(actor).unwrap().inputs[0].target = Some(PoseTarget::Model(Vec3::Y));
    let mut inputs = app.world_mut().get_mut::<ControllerInputs>(actor).unwrap();
    inputs.set_preview_layer_stopped(LayerKind::Base, false);
    inputs.step(0.1);
    app.update();
    assert!(position(&app).abs_diff_eq(first, 1e-5), "重播首帧应与初次绑定一致");
}

fn paused_draft(baked: bool) {
    use crate::animation_retarget::BaseGraphClips;
    use crate::character_animation::{ActionWindow, ControllerAction, ControllerAsset,
        ControllerBinding, ControllerDefinition, ControllerInputs, ControllerRig, ControllerRigNode};
    use bevy::{ecs::system::RunSystemOnce, world_serialization::{WorldAsset, WorldAssetRoot, WorldInstance}};
    use std::time::{Duration, Instant};
    let drive = Drive { weight: 1., target: Some(Vec3::Y), blend_seconds: if baked { 0. } else { 1. }, ..default() };
    let (mut app, ancestor, player) = preview_player(head(), drive);
    let world = app.world_mut();
    let replacement = world.resource_mut::<Assets<WorldAsset>>().add(WorldAsset::new(World::new()));
    let draft = |world: &mut World| world.resource_mut::<Assets<ControllerAsset>>()
        .add(ControllerAsset::new(ControllerDefinition::empty()).unwrap());
    let first = draft(world);
    let mut inputs = ControllerInputs::default();
    inputs.set_preview_clock(true);
    inputs.set_paused(true);
    let mut binding = ControllerBinding::new(first, player);
    let mut action = ControllerAction { allow_adoption: true, ..default() };
    if baked {
        // 经真实技能基图发布烘焙标记，走正常的控制器取样和 Bevy 播放器，不能手写组件回执。
        let mut clip = AnimationClip::default();
        clip.set_duration(1.);
        let handle = world.resource_mut::<Assets<AnimationClip>>().add(clip);
        let mut graph = AnimationGraph::new();
        let node = graph.add_clip(handle.clone(), 1., graph.root);
        let base = world.resource_mut::<Assets<AnimationGraph>>().add(graph);
        let rig = world.run_system_once(move |nodes: Query<ControllerRigNode<'_>>|
            ControllerRig::capture(player, &nodes).unwrap()).unwrap();
        world.entity_mut(player).insert(BaseGraphClips {
            graph: base.clone(), rig: Arc::new(rig), clips: default(), driven: default(),
            baked: Arc::new([(node, handle.id())].into()),
        });
        binding = binding.with_base_graph(base);
        action.window = Some(ActionWindow { id: 1, node, seconds: 0.2, upper_body_only: false, blend_in: 0., blend_out: 0. });
        inputs.step(0.1);
    }
    let actor = world.spawn((binding, inputs, action)).id();
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.world().get::<PoseRig>(actor).is_none() {
        app.update();
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().step(0.5);
    app.update();
    let half = if baked { Vec3::X } else { (Vec3::X + Vec3::Y).normalize() };
    assert_eq!(app.world().get::<PoseRig>(actor).unwrap().baked, baked);
    let original = **app.world().get::<WorldInstance>(ancestor).unwrap();
    look(&app, player, half);
    let old = app.world().get::<AnimationGraphHandle>(player).unwrap().0.clone();
    let next = draft(app.world_mut());
    app.world_mut().get_mut::<ControllerBinding>(actor).unwrap().controller = next;
    // 同一技能基图保持绝对暂停，不能靠预排下一步重新灌入窗口来恢复烘焙标记。
    if !baked { app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().step(0.5); }
    // 人为延长等待，不改写播放器、时钟或姿势回执。新稿采用前必须始终停在过渡的中点。
    app.world_mut().get_mut::<ControllerAction>(actor).unwrap().allow_adoption = false;
    if baked {
        app.world_mut().get_mut::<PoseRig>(actor).unwrap().paused = true;
        app.world_mut().entity_mut(ancestor).insert(WorldAssetRoot(replacement));
    }
    for frame in 0.. {
        if frame == 3 { app.world_mut().get_mut::<ControllerAction>(actor).unwrap().allow_adoption = true; }
        app.update();
        let rig = app.world().get::<PoseRig>(actor).unwrap();
        assert_eq!(rig.baked, baked);
        if baked {
            assert_ne!(original, **app.world().get::<WorldInstance>(ancestor).unwrap());
            assert!(!rig.paused);
        } else {
            assert!(app.world().resource::<PoseWrites>().committed(actor));
        }
        if app.world().get::<AnimationGraphHandle>(player).unwrap().0 != old { break; }
        look(&app, player, half);
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    look(&app, player, if baked { Vec3::X } else { Vec3::Y });
}
