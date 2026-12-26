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
