//! 头发、披风、衣摆与剑穗各用两节弹簧。经真实 PostUpdate、统一提交和传播读取，不注入结果。
use super::*;
use crate::rig::BodyCollider;
use std::time::Duration;

mod crowd;

const PARTS: [&str; 4] = ["头发", "披风", "衣摆", "剑穗"];
const JOINTS: [usize; 4] = [7, 11, 15, 19];
const DT: f32 = 1. / 60.;
const EPS: f32 = 1e-4;

fn source(collide: bool) -> RigSource {
    let joint = |name: String, parent, at, skin| Joint {
        name, parent, rest: Transform::from_translation(at), skin, role: None, animated_rotation: false,
    };
    let mut nodes = vec![
        joint("根".into(), None, Vec3::ZERO, true),
        joint("头".into(), Some(0), 1.7 * Vec3::Y, true),
        joint("胸".into(), Some(0), 1.4 * Vec3::Y, true),
        joint("髋".into(), Some(0), 0.85 * Vec3::Y, true),
        joint("右手".into(), Some(0), Vec3::new(0.65, 0.9, 0.), true),
        // 该端点不在任一弹簧目标或受控链上，必须由碰撞依赖单独带入实例映射。
        joint("头部碰撞辅助点".into(), Some(1), Vec3::ZERO, false),
    ];
    let mut rules = Vec::new();
    for (i, part) in PARTS.into_iter().enumerate() {
        let tip = JOINTS[i];
        let goal = [0.17, 0.25, 0.25, 0.11][i] * Vec3::Z;
        nodes.push(joint(format!("{part}目标"), Some(i + 1), goal, false));
        nodes.push(joint(format!("{part}近端"), Some(i + 1), Vec3::ZERO, true));
        nodes.push(joint(format!("{part}末端目标"), Some(tip - 1), 0.15 * Vec3::Z, false));
        nodes.push(joint(format!("{part}末端"), Some(tip), 0.15 * Vec3::Z, true));
        for node in [tip, tip + 2] {
            rules.push(Rule { node, target: Some(node - 1), enabled: true,
                kind: RigKind::Spring { stiffness: 100., damping: 16. } });
        }
    }
    let bodies = if collide { vec![
        BodyCollider { start: 5, end: None, radius: 0.16 },
        BodyCollider { start: 2, end: Some(3), radius: 0.24 },
        BodyCollider { start: 4, end: None, radius: 0.10 },
    ] } else { vec![] };
    let limits = vec![None; nodes.len()];
    let skeleton = Skeleton::new(nodes, default()).unwrap();
    let plan = Arc::new(Plan::with_colliders(skeleton, rules, limits, bodies).unwrap());
    let defaults = vec![Drive { weight: 1., ..default() }; plan.rules().len()].into();
    RigSource { plan, defaults }
}

struct Actor {
    actor: Entity,
    placement: Entity,
    joints: Vec<Entity>,
}

impl Actor {
    fn spawn(app: &mut App, source: &RigSource, active: bool) -> Self {
        let world = app.world_mut();
        let actor = world.spawn(Transform::IDENTITY).id();
        let placement = world.spawn((Transform::IDENTITY, ChildOf(actor))).id();
        let mut joints = Vec::new();
        for (i, joint) in source.plan.skeleton().nodes().iter().enumerate() {
            let parent = joint.parent.map_or(placement, |p| joints[p]);
            let mut entity = world.spawn((joint.rest, EmbeddedNodeIndex(i), ChildOf(parent)));
            if joint.parent.is_none() { entity.insert(source.plan.skeleton().clone()); }
            joints.push(entity.id());
        }
        if active {
            let map = source.plan.required().map(|i| (i, joints[i]));
            let rig = PoseRig::from_source(source, placement, map).unwrap();
            world.entity_mut(actor).insert(rig);
        }
        Self { actor, placement, joints }
    }

    fn place(&self, app: &mut App, pose: Transform) {
        *app.world_mut().get_mut::<Transform>(self.actor).unwrap() = pose;
    }

    fn committed(&self, app: &App) -> bool {
        app.world().resource::<PoseWrites>().committed(self.actor)
    }

    // 在传播后的模型空间按欧氏距离复测两个球和躯干线段，不复用接触求解结果。
    fn points(&self, app: &App) -> Vec<Vec3> {
        let world = app.world();
        let frame = world.get::<GlobalTransform>(self.placement).unwrap().affine().inverse();
        self.joints.iter().map(|&e| {
            let point = frame.transform_point3(world.get::<GlobalTransform>(e).unwrap().translation());
            assert!(point.is_finite());
            point
        }).collect()
    }
}

fn gap(p: &[Vec3], node: usize) -> f32 {
    let axis = p[3] - p[2];
    let t = ((p[node] - p[2]).dot(axis) / axis.length_squared()).clamp(0., 1.);
    (p[node].distance(p[2] + t * axis) - 0.24)
        .min(p[node].distance(p[5]) - 0.16).min(p[node].distance(p[4]) - 0.10)
}

fn timed() -> App {
    let mut app = app();
    let mut clock = Time::<()>::default();
    clock.advance_by(Duration::from_secs_f32(DT));
    app.insert_resource(clock);
    app
}

fn motion(frame: usize) -> Transform {
    let turn = (frame as f32 - 30.).clamp(0., 30.);
    Transform::from_xyz(turn * 0.02, 0., frame.min(30) as f32 * 0.02)
        .with_rotation(Quat::from_rotation_y(turn * std::f32::consts::FRAC_PI_2 / 30.))
}

#[test]
fn four_chains_collide_turn_stop_and_reset_only_the_teleported_instance() {
    let mut app = timed();
    let body = source(true);
    let a = Actor::spawn(&mut app, &body, true);
    let b = Actor::spawn(&mut app, &body, true);
    let free = Actor::spawn(&mut app, &source(false), true);
    assert!(body.plan.required().any(|node| node == 5));
    let mut hit = [false; 4];
    let mut lag = [false; 4];
    let mut previous = Vec::new();
    for frame in 0..=240 {
        let root = motion(frame).with_scale(Vec3::splat(1.25));
        a.place(&mut app, root);
        free.place(&mut app, root);
        let mut other = if frame == 47 { motion(46).with_scale(root.scale) } else { root };
        if frame >= 46 { other.translation += Vec3::new(32., 0., -24.); }
        if frame == 46 { app.world_mut().get_mut::<PoseRig>(b.actor).unwrap().reset(); }
        b.place(&mut app, other);
        app.update();
        assert!(a.committed(&app) && b.committed(&app) && free.committed(&app));
        let (one, two, off) = (a.points(&app), b.points(&app), free.points(&app));
        for (i, tip) in JOINTS.into_iter().enumerate() {
            hit[i] |= gap(&off, tip) < -EPS;
            for node in [tip, tip + 2] {
                assert!(gap(&one, node) >= -EPS && gap(&two, node) >= -EPS, "{} 第 {frame} 帧穿入", PARTS[i]);
                if frame < 46 { assert!(one[node].abs_diff_eq(two[node], EPS)); }
                if (31..=60).contains(&frame) { lag[i] |= one[node].distance(one[node-1]) > 0.01; }
                if frame == 46 || frame == 47 || frame > 210 {
                    assert!(two[node].abs_diff_eq(two[node-1], EPS), "{} 传送或急停后残留速度", PARTS[i]);
                }
                if frame > 210 {
                    assert!(one[node].abs_diff_eq(one[node-1], EPS) && one[node].abs_diff_eq(previous[node], EPS));
                }
            }
        }
        previous = one;
    }
    assert_eq!(hit, [true; 4], "关闭接触的对照组没有实际穿入");
    assert_eq!(lag, [true; 4], "缺少转身惯性");
}

#[test]
fn grip_corrects_current_body_before_contact_and_commit_is_the_only_writer() {
    let mut app = timed();
    let a = Actor::spawn(&mut app, &source(true), true);
    let (actor, hand, goal, tassel) = (a.actor, a.joints[4], a.joints[18], a.joints[19]);
    let corrected = Transform::from_xyz(1.6, 0.95, 0.);
    app.add_systems(PostUpdate, (
        (move |mut work: WorkingPose| {
            assert!(work.stage(actor, hand, corrected));
            assert!(work.stage(actor, goal, Transform::from_xyz(0., 0., 0.02)));
        }).in_set(PoseStep::Grip),
        (move |mut work: WorkingPose, locals: Query<&Transform>| {
            assert_ne!(*locals.get(hand).unwrap(), corrected);
            assert_eq!(locals.get(tassel).unwrap().translation, Vec3::ZERO);
            let point = work.world(actor, tassel).unwrap().translation();
            assert!(point.abs_diff_eq(corrected.translation + 0.10 * Vec3::Z, EPS));
        }).after(PoseStep::Secondary).before(PoseStep::Commit),
    ));
    app.update();
    let p = a.points(&app);
    assert!(a.committed(&app) && p[4] == corrected.translation && gap(&p, 19).abs() < EPS);
}

#[test]
fn changing_a_collider_ancestor_or_target_during_commit_rejects_all_staged_channels() {
    for change_target in [false, true] {
        let mut app = timed();
        let s = source(true);
        let a = Actor::spawn(&mut app, &s, true);
        let other = Actor::spawn(&mut app, &s, true);
        app.update();
        let (actor, anchor, hand) = (a.actor, a.joints[1], a.joints[4]);
        let replacement = app.world_mut().spawn(Transform::from_xyz(6., 0., 0.)).id();
        let mut first = true;
        app.add_systems(PostUpdate, (
            (move |mut work: WorkingPose| {
                assert!(work.stage(actor, hand, Transform::from_xyz(0.95, 0.9, 0.)));
            }).in_set(PoseStep::Grip),
            (move |mut rigs: Query<&mut PoseRig>, mut nodes: Query<&mut Transform>| {
                if !std::mem::take(&mut first) { return; }
                if change_target {
                    rigs.get_mut(actor).unwrap().inputs[0].target = Some(PoseTarget::Entity(replacement));
                } else {
                    nodes.get_mut(anchor).unwrap().translation.x += 0.1;
                }
            }).after(PoseStep::Secondary).before(PoseStep::Commit),
        ));
        a.place(&mut app, Transform::from_xyz(0., 0., 0.2));
        app.update();
        assert!(!a.committed(&app) && other.committed(&app));
        assert_eq!(app.world().get::<Transform>(hand).unwrap().translation.x, 0.65);
        assert_eq!(app.world().get::<Transform>(a.joints[7]).unwrap().translation, Vec3::ZERO);
        // 回到上一次已提交的输入。失败帧不应留下接触速度、目标身份或模型放置。
        a.place(&mut app, Transform::IDENTITY);
        app.world_mut().get_mut::<Transform>(anchor).unwrap().translation.x = 0.;
        app.world_mut().get_mut::<PoseRig>(actor).unwrap().inputs[0].target = None;
        app.update();
        assert!(a.committed(&app));
        assert!(a.points(&app)[7].abs_diff_eq(other.points(&app)[7], EPS));
    }
}

#[test]
fn spring_target_identity_pause_fk_and_baked_clips_are_independent() {
    let mut app = timed();
    let s = source(false);
    let a = Actor::spawn(&mut app, &s, true);
    let actor = a.actor;
    let origin = app.world_mut().spawn(Transform::from_xyz(1., 0., 0.)).id();
    let goal = app.world_mut().spawn((Transform::from_xyz(1., 0., 0.), ChildOf(origin),
        EmbeddedNodeIndex(0), s.plan.skeleton().clone())).id();
    let next = app.world_mut().spawn(Transform::from_xyz(6., 0., 0.)).id();
    let set = |app: &mut App, point| {
        app.world_mut().get_mut::<PoseRig>(actor).unwrap().inputs[0].target = point;
    };
    let read = |app: &App| {
        assert!(a.committed(app));
        a.points(app)[7].x
    };
    set(&mut app, Some(PoseTarget::Entity(goal)));
    app.update();
    assert_eq!(read(&app), 2.);
    app.world_mut().get_mut::<Transform>(origin).unwrap().translation.x = 2.;
    app.update();
    let lag = read(&app);
    assert!(lag > 2. && lag < 3.);
    app.world_mut().get_mut::<PoseRig>(actor).unwrap().paused = true;
    app.update();
    assert_eq!(read(&app), lag);
    // 暂停期间只换外部目标的来源。当前行必须立即重置，恢复播放后也不能带入旧速度。
    let fresh = source(false);
    assert!(!s.plan.skeleton().same_asset(fresh.plan.skeleton()));
    app.world_mut().entity_mut(goal).insert(fresh.plan.skeleton().clone());
    app.update();
    assert_eq!(read(&app), 3.);
    app.world_mut().get_mut::<PoseRig>(actor).unwrap().paused = false;
    app.update();
    assert_eq!(read(&app), 3.);
    // 同一实体改挂新父级，随后改用另一个实体，都不能把旧速度带进来。
    app.world_mut().entity_mut(goal).insert(ChildOf(next));
    app.update();
    assert_eq!(read(&app), 7.);
    set(&mut app, Some(PoseTarget::Entity(next)));
    app.update();
    assert_eq!(read(&app), 6.);
    app.world_mut().despawn(next);
    app.update();
    assert_eq!(read(&app), 0.);
    set(&mut app, Some(PoseTarget::Model(Vec3::X * 4.)));
    app.update();
    assert_eq!(read(&app), 4.);
    set(&mut app, Some(PoseTarget::Model(Vec3::X * 5.)));
    app.update();
    assert!(read(&app) > 4. && read(&app) < 5.);
    set(&mut app, Some(PoseTarget::World(Vec3::X * 9.)));
    app.update();
    assert_eq!(read(&app), 9.);
    app.world_mut().get_mut::<PoseRig>(actor).unwrap().inputs[0].weight = 0.;
    app.update();
    assert_eq!(read(&app), 0.);
    set(&mut app, Some(PoseTarget::World(Vec3::X * 3.)));
    app.world_mut().get_mut::<PoseRig>(actor).unwrap().inputs[0].weight = 1.;
    app.update();
    assert_eq!(read(&app), 3.);
    app.world_mut().get_mut::<PoseRig>(actor).unwrap().baked = true;
    app.update();
    assert!(!a.committed(&app));
    assert_eq!(a.points(&app)[7].x, 0.);
    set(&mut app, Some(PoseTarget::World(Vec3::X * 8.)));
    app.world_mut().get_mut::<PoseRig>(actor).unwrap().baked = false;
    app.update();
    assert_eq!(read(&app), 8.);
}

#[test]
fn zero_weight_spring_ignores_foreign_writes_and_only_forgets_after_commit() {
    let mut app = timed();
    let a = Actor::spawn(&mut app, &source(false), true);
    let actor = a.actor;
    let (other, moving) = spawn(&mut app, head(), PoseTarget::Model(Vec3::Y));
    let goal = app.world_mut().spawn(Transform::from_translation(Vec3::X)).id();
    let active = PoseInput { weight: 1., target: Some(PoseTarget::Entity(goal)), ..default() };
    let off = PoseInput { target: Some(PoseTarget::Entity(moving)), pole: Some(PoseTarget::Entity(moving)), ..default() };
    let set = |app: &mut App, input| app.world_mut().get_mut::<PoseRig>(actor).unwrap().inputs[0] = input;
    set(&mut app, active);
    app.update();
    app.world_mut().get_mut::<Transform>(goal).unwrap().translation.x = 2.;
    app.update();
    let lag = a.points(&app)[JOINTS[0]].x;
    assert!(lag > 1. && lag < 2.);

    // 退出在提交前被撤回。全身应拒绝这次候选，下一帧仍沿用原目标的运动。
    set(&mut app, off);
    let mut first = true;
    app.add_systems(PostUpdate, (move |mut rigs: Query<&mut PoseRig>| {
        if std::mem::take(&mut first) { rigs.get_mut(actor).unwrap().inputs[0] = active; }
    }).after(PoseStep::Secondary).before(PoseStep::Commit));
    app.update();
    assert!(!a.committed(&app));
    app.update();
    let continued = a.points(&app)[JOINTS[0]].x;
    assert!(a.committed(&app) && continued > lag && continued < 2.);

    // 零权重行即使指向另一名角色正在写的关节，也不应占用它或拒绝本帧提交。
    set(&mut app, off);
    app.update();
    assert!(a.committed(&app) && app.world().resource::<PoseWrites>().committed(other));
    assert_eq!(a.points(&app)[JOINTS[0]].x, 0.);
    set(&mut app, active);
    for _ in 0..2 {
        app.update();
        assert!(a.committed(&app));
        assert_eq!(a.points(&app)[JOINTS[0]].x, 2.);
    }
}

#[test]
fn changing_only_the_socket_ancestor_source_restarts_just_that_spring() {
    let mut app = timed();
    let a = Actor::spawn(&mut app, &source(false), true);
    // 模拟加载器。只有根可承载播放器，辅助父级和挂点仅有源节点号。
    let skeleton = || Skeleton::new((0usize..3).map(|i| Joint {
        name: format!("挂点链{i}"), rest: Transform::IDENTITY, parent: i.checked_sub(1),
        skin: i == 0, role: None, animated_rotation: false,
    }).collect(), default()).unwrap();
    let original = skeleton();
    let fresh = skeleton();
    assert_eq!(original, fresh);
    assert!(!original.same_asset(&fresh));
    // 两个外部实例共用同一来源，节点号相同。换代不能按资产或外部目标类型整体清速。
    let roots = [0, 2].map(|row| {
        let world = app.world_mut();
        let root = world.spawn((Transform::from_translation(Vec3::X), EmbeddedNodeIndex(0), original.clone())).id();
        let parent = world.spawn((Transform::IDENTITY, EmbeddedNodeIndex(1), ChildOf(root))).id();
        let socket = world.spawn((Transform::IDENTITY, EmbeddedNodeIndex(2), ChildOf(parent))).id();
        world.get_mut::<PoseRig>(a.actor).unwrap().inputs[row].target = Some(PoseTarget::Entity(socket));
        root
    });
    app.update();
    assert!(a.committed(&app));
    for root in roots { app.world_mut().get_mut::<Transform>(root).unwrap().translation.x = 2.; }
    app.update();
    let p = a.points(&app);
    let lag = p[JOINTS[0]].x;
    assert!(lag > 1. && lag < 2. && (lag - p[JOINTS[1]].x).abs() < EPS);

    // 不更换实体、父子边、局部位置或输入。唯一变化是祖先的等内容新来源。
    app.world_mut().entity_mut(roots[0]).insert(fresh);
    for _ in 0..2 {
        app.update();
        assert!(a.committed(&app));
        let p = a.points(&app);
        assert!((p[JOINTS[0]].x - 2.).abs() < EPS, "祖先换代后仍带入旧位移或速度");
        assert!(p[JOINTS[1]].x > lag && p[JOINTS[1]].x < 2., "未换源的弹簧也被重置");
    }
}

#[test]
fn external_socket_can_follow_primary_but_never_its_own_spring() {
    let mut app = timed();
    let body = source(true);
    let mut rows = body.plan.rules().to_vec();
    rows.push(Rule::point(4, RigKind::Aim { axis: Vec3::Z }));
    let skeleton = body.plan.skeleton().clone();
    let plan = Arc::new(Plan::new(skeleton, rows, vec![None; body.plan.skeleton().nodes().len()]).unwrap());
    let defaults = vec![Drive { weight: 1., ..default() }; plan.rules().len()].into();
    let source = RigSource { plan, defaults };
    let [(a, socket), (reference, _)] = [(); 2].map(|_| {
        let a = Actor::spawn(&mut app, &source, true);
        let socket = app.world_mut().spawn((Transform::from_xyz(0., 0., 0.5), ChildOf(a.joints[4]))).id();
        let mut rig = app.world_mut().get_mut::<PoseRig>(a.actor).unwrap();
        rig.inputs[8].target = Some(PoseTarget::Model(Vec3::new(2., 0.9, 0.)));
        rig.inputs[6].target = Some(PoseTarget::Entity(socket));
        (a, socket)
    });
    app.update();
    assert!(a.committed(&app) && reference.committed(&app));
    assert!(a.points(&app)[19].abs_diff_eq(Vec3::new(1.15, 0.9, 0.), EPS));

    // 剑穗仍指向原挂点，仅主手在次级求解后改向。整名角色回退，不能发布那一帧的速度。
    let actor = a.actor;
    let next = Some(PoseTarget::Model(Vec3::new(0.65, 0.9, 1.)));
    app.world_mut().get_mut::<PoseRig>(actor).unwrap().inputs[8].target = Some(PoseTarget::Model(Vec3::Y));
    let mut change = true;
    app.add_systems(PostUpdate, (move |mut rigs: Query<&mut PoseRig>| {
        if std::mem::take(&mut change) { rigs.get_mut(actor).unwrap().inputs[8].target = next; }
    }).after(PoseStep::Secondary).before(PoseStep::Commit));
    app.update();
    assert!(!a.committed(&app) && reference.committed(&app));
    assert_eq!(app.world().get::<Transform>(a.joints[4]).unwrap().rotation, Quat::IDENTITY);
    assert_eq!(app.world().get::<Transform>(a.joints[19]).unwrap().translation, Vec3::ZERO);
    app.world_mut().get_mut::<PoseRig>(reference.actor).unwrap().inputs[8].target = next;
    for _ in 0..2 {
        app.update();
        assert!(a.committed(&app) && reference.committed(&app));
        assert!(a.points(&app)[19].abs_diff_eq(reference.points(&app)[19], EPS));
    }
    app.world_mut().entity_mut(socket).insert(ChildOf(a.joints[19]));
    app.update();
    assert!(a.committed(&app));
    assert_eq!(app.world().get::<Transform>(a.joints[19]).unwrap().translation, Vec3::ZERO);
}

#[test]
fn moving_a_body_while_paused_projects_the_display_without_changing_motion() {
    let mut app = timed();
    let s = source(true);
    let held = Actor::spawn(&mut app, &s, true);
    let live = Actor::spawn(&mut app, &s, true);
    app.update();
    let tip = JOINTS[0];
    for actor in [&held, &live] {
        app.world_mut().get_mut::<Transform>(actor.joints[tip - 1]).unwrap().translation.z = 0.30;
    }
    app.update();
    let frozen = held.points(&app)[tip];
    assert!(frozen.z > 0.17 && frozen.z < 0.30);
    app.world_mut().get_mut::<PoseRig>(held.actor).unwrap().paused = true;
    let mut reference = Vec::new();
    for z in [0.16, 0.] {
        app.world_mut().get_mut::<Transform>(held.joints[5]).unwrap().translation.z = z;
        app.update();
        assert!(held.committed(&app) && live.committed(&app));
        reference.push(live.points(&app)[tip]);
        let p = held.points(&app);
        assert!(gap(&p, tip) >= -EPS);
        if z > 0. { assert!((p[tip].z - 0.32).abs() < EPS); }
        else { assert!(p[tip].abs_diff_eq(frozen, EPS)); }
    }
    app.world_mut().get_mut::<PoseRig>(held.actor).unwrap().paused = false;
    for expected in reference {
        app.update();
        assert!(held.committed(&app) && held.points(&app)[tip].abs_diff_eq(expected, EPS));
    }
}

#[test]
fn stop_pause_twice_and_resume_matches_uninterrupted_motion_but_seek_drops_speed() {
    let mut app = timed();
    let s = source(true);
    let live = Actor::spawn(&mut app, &s, true);
    let held = Actor::spawn(&mut app, &s, true);
    let seek = Actor::spawn(&mut app, &s, true);
    for frame in 0..=60 {
        for actor in [&live, &held, &seek] { actor.place(&mut app, motion(frame)); }
        app.update();
    }
    // 先停一帧再暂停，仍须存在未收敛的运动，静态姿势无法鉴别是否丢速。
    app.update();
    let frozen = held.points(&app);
    assert!(JOINTS.iter().any(|&i| frozen[i].distance(frozen[i-1]) > 0.01));
    app.world_mut().get_mut::<PoseRig>(held.actor).unwrap().paused = true;
    app.world_mut().get_mut::<PoseRig>(seek.actor).unwrap().reset();
    let mut reference = Vec::new();
    for step in 0..14 {
        if step == 2 { app.world_mut().get_mut::<PoseRig>(held.actor).unwrap().paused = false; }
        app.update();
        assert!(held.committed(&app) && live.committed(&app) && seek.committed(&app));
        reference.push(live.points(&app));
        let expected = if step < 2 { &frozen } else { &reference[step - 2] };
        let (paused, jumped) = (held.points(&app), seek.points(&app));
        for tip in JOINTS {
            for node in [tip, tip + 2] {
                assert!(paused[node].abs_diff_eq(expected[node], EPS), "暂停后第 {step} 帧节点 {node} 失去连续性");
                assert!(jumped[node].abs_diff_eq(jumped[node-1], EPS), "显式跳帧仍继承历史速度");
            }
        }
    }
    assert!(JOINTS.iter().any(|&i| frozen[i].distance(reference[0][i]) > EPS));
}
