//! 在真实异步捕获与结果登记之间修改基图或撤销播放器，检查旧结果不会成为可用资产。
use super::*;

fn in_flight() -> (App, Entity, Entity, Handle<AnimationGraph>, AnimationNodeIndex) {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default(), AnimationPlugin, AnimationControllerPlugin))
        .init_asset::<Gltf>();
    let world = app.world_mut();
    let mut graph = AnimationGraph::new();
    let node = graph.add_blend(0.25, graph.root);
    let base = world.resource_mut::<Assets<AnimationGraph>>().add(graph);
    let player = world.spawn((Name::new("Rig"), AnimationPlayer::default())).id();
    world.spawn((
        Name::new("Bone"), Transform::default(), AnimatedBy(player), ChildOf(player),
        ["Rig", "Bone"].into_iter().collect::<AnimationTargetId>(),
    ));
    let controller = world.resource_mut::<Assets<ControllerAsset>>()
        .add(ControllerAsset::new(ControllerDefinition::empty()).unwrap());
    let actor = world.spawn(ControllerBinding::new(controller, player).with_base_graph(base.clone())).id();
    // 只运行捕获步骤，即使后台已算完，结果也还没有机会登记。
    world.run_system_once(prepare_actors).unwrap();
    assert!(world.resource::<Preparation>().task.is_some());
    (app, actor, player, base, node)
}

#[test]
fn modified_base_rejects_in_flight_copy_and_rebuilds_only_its_own_graph() {
    let (mut app, actor, player, base, node) = in_flight();
    let mut previous = None;
    for weight in [0.5, 0.75] {
        let old_key = app.world().get::<Pending>(actor).unwrap().key.clone().unwrap();
        app.world_mut().resource_mut::<Assets<AnimationGraph>>()
            .get_mut(&base).unwrap().graph[node].weight = weight;
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            app.update();
            let world = app.world();
            let state = world.resource::<Preparation>();
            // 首轮被撤销的副本连临时图都不应发布。后续换版期间允许继续播放已采用图。
            if previous.is_none() {
                assert!(!state.cache.contains_key(&old_key));
                assert!(state.completed.as_ref().is_none_or(|(key, _)| key != &old_key));
            }
            if let Some(graph) = world.get::<AnimationGraphHandle>(player)
                && Some(graph.0.id()) != previous
            {
                assert!(world.get::<ControllerStatus>(actor).unwrap().owns(player));
                assert_eq!(world.resource::<Assets<AnimationGraph>>().get(&graph.0).unwrap().graph[node].weight, weight);
                previous = Some(graph.0.id());
                break;
            }
            assert!(Instant::now() < deadline, "基图换版后未采用最新副本");
            std::thread::yield_now();
        }
    }
    // 派生图和无关图的消息不能反过来触发自己的重建。
    let derived = previous.unwrap();
    let _other = {
        let mut graphs = app.world_mut().resource_mut::<Assets<AnimationGraph>>();
        graphs.get_mut(derived).unwrap().graph[node].weight = 0.4;
        let other = graphs.add(AnimationGraph::new());
        let mut unrelated = graphs.get_mut(&other).unwrap();
        let root = unrelated.root;
        unrelated.add_blend(0.3, root);
        other
    };
    for _ in 0..6 {
        app.update();
        assert_eq!(app.world().get::<AnimationGraphHandle>(player).unwrap().0.id(), derived);
        assert!(app.world().resource::<Preparation>().task.is_none());
    }
}

#[test]
fn despawned_player_rejects_in_flight_graph_even_if_binding_survives() {
    let (mut app, actor, player, _base, _) = in_flight();
    app.world_mut().despawn(player);
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.world().resource::<Preparation>().task.is_some() {
        app.update();
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    let world = app.world();
    assert!(world.get::<ControllerBinding>(actor).is_some());
    assert!(!world.get::<ControllerStatus>(actor).unwrap().ready());
    assert!(world.get::<Active>(actor).is_none());
    let state = world.resource::<Preparation>();
    assert!(state.completed.is_none() && state.cache.is_empty() && state.unthreaded.is_empty());
    assert_eq!(world.resource::<Assets<AnimationGraph>>().len(), 1);
}

#[test]
fn negative_add_counts_as_baked_only_while_the_node_contributes() {
    let mut graph = AnimationGraph::new();
    let node = graph.add_clip(Handle::default(), 1., graph.root);
    let baked = HashSet::from([node]);
    let mut output = NodeOutput::default();
    output.add(Some(node), NodeTime::Window(0.), 0.);
    assert!(!output.has_baked(&baked));
    let mut player = AnimationPlayer::default();
    let (mut app, actor, _) = composition_fixture();
    let mut active = app.world_mut().get_mut::<Active>(actor).unwrap();
    let Active { prepared, members, .. } = &mut *active;
    for weight in [-0.35, 0.8] {
        output.add(Some(node), NodeTime::Window(0.3), weight);
        assert!(output.has_baked(&baked));
        output.apply(&mut player, prepared, members);
        assert!(!output.has_baked(&baked));
        assert_eq!(player.animation(node).unwrap().weight(), weight);
    }
}

#[test]
fn published_skill_table_replacing_a_pending_graph_rejects_the_late_result() {
    let (mut app, actor, player, base, _) = in_flight();
    let old = app.world().get::<Pending>(actor).unwrap().key.clone().unwrap();
    let replacement = app.world_mut().resource_mut::<Assets<AnimationGraph>>().add(AnimationGraph::new());
    let slots = BaseGraphClips {
        graph: replacement, rig: old.rig.clone(), clips: default(), driven: default(), baked: default(),
    };
    app.world_mut().entity_mut(player).insert(slots);
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.world().resource::<Preparation>().task.is_some() {
        app.update();
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    let state = app.world().resource::<Preparation>();
    assert!(state.cache.is_empty() && state.completed.is_none());
    assert!(app.world().get::<Active>(actor).is_none());
    app.world_mut().get_mut::<BaseGraphClips>(player).unwrap().graph = base.clone();
    while app.world().get::<Active>(actor).is_none() {
        app.update();
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    assert!(app.world().get::<ControllerStatus>(actor).unwrap().uses_base_graph(&base));
    assert!(app.world().get::<Active>(actor).unwrap().key.published_base);
}

#[test]
fn incompatible_published_paths_or_roles_wait_for_a_new_publication() {
    use crate::humanoid::{JointRole, retarget::{Joint, Skeleton}};
    for rename in [true, false] {
        let (mut app, actor, player, base, _) = in_flight();
        let deadline = Instant::now() + Duration::from_secs(5);
        while app.world().resource::<Preparation>().task.is_some() {
            app.update();
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        let joints = ["Rig", "Bone"].into_iter().enumerate().map(|(i, name)| Joint {
            name: name.into(), parent: i.checked_sub(1), rest: Transform::IDENTITY, skin: i > 0,
            role: None, animated_rotation: true,
        }).collect();
        let source = Skeleton::new(joints, default()).unwrap();
        app.world_mut().entity_mut(player).insert(source.clone());
        let capture = move |nodes: Query<RigNode<'_>>| Arc::new(Rig::capture(player, &nodes).unwrap());
        let old = app.world_mut().run_system_once(capture).unwrap();
        let child = app.world().get::<Children>(player).unwrap()[0];
        app.world_mut().entity_mut(player).insert(BaseGraphClips {
            graph: base.clone(), rig: old, clips: default(), driven: default(), baked: default(),
        });
        if rename {
            app.world_mut().entity_mut(child).insert(Name::new("新路径"));
        } else {
            app.world_mut().entity_mut(child).insert(JointRole("Spine".into()));
        }
        let next = app.world_mut().resource_mut::<Assets<ControllerAsset>>()
            .add(ControllerAsset::new(ControllerDefinition::empty()).unwrap());
        app.world_mut().get_mut::<ControllerBinding>(actor).unwrap().controller = next;
        app.update();
        assert!(app.world().get::<Pending>(actor).unwrap().rejected_rig.is_some());
        let tick = |app: &App| app.world().entity(actor).get_ref::<Pending>().unwrap().last_changed();
        let failed = tick(&app);
        for _ in 0..4 {
            app.update();
            assert_eq!(tick(&app), failed);
            assert!(app.world().resource::<Preparation>().task.is_none());
        }
        // 宿主以同一图句柄重发真实目标映射，不能因上次失败而永远停在旧控制器。
        let actual = app.world_mut().run_system_once(capture).unwrap();
        assert!(actual.skeleton().unwrap().same_asset(&source));
        app.world_mut().get_mut::<BaseGraphClips>(player).unwrap().rig = actual;
        loop {
            app.update();
            if app.world().get::<Active>(actor).is_some_and(|a| a.key.published_base) { break; }
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        assert!(app.world().get::<Pending>(actor).unwrap().rejected_rig.is_none());
        assert!(app.world().get::<ControllerStatus>(actor).unwrap().uses_base_graph(&base));
    }
}
