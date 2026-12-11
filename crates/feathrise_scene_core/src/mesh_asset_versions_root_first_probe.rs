// 尚未注册：使用一个真实 Gltf 根请求取得 Scene0，不依赖 loader 内握手。
#[test]
fn root_first_real_gltf_load_reuses_scene0_and_decodes_once() {
    IoTaskPool::get_or_init(|| TaskPoolBuilder::new().num_threads(1).build());
    assert_eq!(IoTaskPool::get().thread_num(), 1, "此专项必须在独立进程运行");
    for (name, bytes) in [
        ("普通图元", super::gltf_tests::glb_fixture_with_primitives(1)),
        ("空 Scene0", scene_first_empty_glb(true)),
    ] {
        let (mut app, count) = scene_first_fixture(bytes);
        let server = app.world().resource::<AssetServer>().clone();
        let completed = Arc::new(AtomicUsize::new(0));
        let root: Handle<Gltf> = server.load_builder().with_guard(LoadCompletion(completed.clone()))
            .load("embedded://handoff-proof/model.glb");
        let deadline = Instant::now() + Duration::from_secs(10);
        let scene = loop {
            app.update();
            if server.is_loaded(root.id()) && completed.load(Ordering::Acquire) != 0 {
                let scene = app.world().resource::<Assets<Gltf>>().get(&root)
                    .and_then(|gltf| gltf.scenes.first()).cloned().expect("必须有 Scene0");
                if server.is_loaded_with_dependencies(scene.id()) { break scene; }
            }
            if Instant::now() >= deadline {
                let scene = app.world().resource::<Assets<Gltf>>().get(&root)
                    .and_then(|gltf| gltf.scenes.first()).cloned();
                panic!("{name}：根或 Scene0 未完成原生加载；root={:?} root_states={:?} root_in_assets={} root_managed={} scene={:?} scene_states={:?} scene_in_assets={} scene_managed={} guard={} on_root={}",
                    root.id(), server.get_load_states(root.id()), app.world().resource::<Assets<Gltf>>().contains(root.id()),
                    server.is_managed(root.id()), scene.as_ref().map(Handle::id),
                    scene.as_ref().and_then(|scene| server.get_load_states(scene.id())),
                    scene.as_ref().is_some_and(|scene| app.world().resource::<Assets<WorldAsset>>().contains(scene.id())),
                    scene.as_ref().is_some_and(|scene| server.is_managed(scene.id())),
                    completed.load(Ordering::Acquire), count.load(Ordering::Acquire));
            }
            std::thread::yield_now();
        };
        assert_eq!(scene.path(), Some(&AssetPath::parse("embedded://handoff-proof/model.glb#Scene0")), "{name}");
        assert_eq!(count.load(Ordering::Acquire), 1, "{name}：不得二次解码 GLB");
        app.world_mut().resource_mut::<WorldAssetVersions>().watch(scene.id());
        let displayed = app.world_mut().spawn((bevy::world_serialization::WorldAssetRoot(scene.clone()), Visibility::Inherited)).id();
        loop {
            app.update();
            if app.world().get::<bevy::world_serialization::WorldInstance>(displayed).is_some()
                && app.world().resource::<WorldAssetVersions>().pair(scene.id(), scene.id()).is_some() { break; }
            assert!(Instant::now() < deadline, "{name}：Scene0 未真实实例化或监听未收口");
        }
        assert_eq!(count.load(Ordering::Acquire), 1, "{name}：实例化不能再发起一次加载");
    }
}

#[test]
fn root_first_missing_scene_is_reported_without_a_second_load() {
    IoTaskPool::get_or_init(|| TaskPoolBuilder::new().num_threads(1).build());
    assert_eq!(IoTaskPool::get().thread_num(), 1, "此专项必须在独立进程运行");
    let (mut app, count) = scene_first_fixture(scene_first_empty_glb(false));
    let server = app.world().resource::<AssetServer>().clone();
    let completed = Arc::new(AtomicUsize::new(0));
    let root: Handle<Gltf> = server.load_builder().with_guard(LoadCompletion(completed.clone()))
        .load("embedded://handoff-proof/model.glb");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        app.update();
        if server.is_loaded(root.id()) && completed.load(Ordering::Acquire) != 0 { break; }
        assert!(Instant::now() < deadline, "无 Scene0 文档未完成根加载");
        std::thread::yield_now();
    }
    let gltfs = app.world().resource::<Assets<Gltf>>();
    assert!(gltfs.get(&root).unwrap().scenes.first().is_none(), "候选必须明确报告缺少 Scene0");
    assert_eq!(count.load(Ordering::Acquire), 1);
}

#[derive(Resource)]
struct RootFirstMutation {
    root: Handle<Gltf>,
    scene: Option<AssetId<WorldAsset>>,
    witness: Option<Entity>,
    events: Vec<&'static str>,
}

fn root_first_modify_before_asset_flush(mut state: ResMut<RootFirstMutation>, gltfs: Res<Assets<Gltf>>,
    mut worlds: ResMut<Assets<WorldAsset>>) {
    if state.scene.is_some() { return; }
    let Some(scene) = gltfs.get(&state.root).and_then(|gltf| gltf.scenes.first()) else { return; };
    let Some(mut world) = worlds.get_mut(scene) else { return; };
    // 实际实体可能复用已有槽，不能用 allocator 的槽总数冒充实体数量。
    state.witness = Some(world.world.spawn(Name::new("晚登记前的真实修改")).id());
    state.scene = Some(scene.id());
}

fn root_first_record_world_events(mut state: ResMut<RootFirstMutation>, mut events: MessageReader<AssetEvent<WorldAsset>>) {
    for event in events.read() {
        let (id, name) = match *event {
            AssetEvent::Added { id } => (id, "added"),
            AssetEvent::Modified { id } => (id, "modified"),
            _ => continue,
        };
        if state.scene == Some(id) { state.events.push(name); }
    }
}

#[test]
fn root_first_same_frame_world_write_exposes_late_registration_gap() {
    IoTaskPool::get_or_init(|| TaskPoolBuilder::new().num_threads(1).build());
    assert_eq!(IoTaskPool::get().thread_num(), 1, "此专项必须在独立进程运行");
    let (mut app, count) = scene_first_fixture(scene_first_empty_glb(true));
    let server = app.world().resource::<AssetServer>().clone();
    let root: Handle<Gltf> = server.load("embedded://handoff-proof/model.glb");
    app.insert_resource(RootFirstMutation { root, scene: None, witness: None, events: Vec::new() })
        .add_systems(PostUpdate, root_first_modify_before_asset_flush.before(AssetEventSystems))
        .add_systems(PostUpdate, root_first_record_world_events.after(AssetEventSystems));
    let deadline = Instant::now() + Duration::from_secs(10);
    let scene = loop {
        app.update();
        let state = app.world().resource::<RootFirstMutation>();
        if state.events.contains(&"modified") { break state.scene.unwrap(); }
        assert!(Instant::now() < deadline, "未捕获根加载后的同帧真实世界资产写入");
        std::thread::yield_now();
    };
    let state = app.world().resource::<RootFirstMutation>();
    assert_eq!(state.events, ["added", "modified"]);
    let witness = state.witness.expect("必须记录实际创建的实体");
    assert_eq!(app.world().resource::<Assets<WorldAsset>>().get(scene)
        .and_then(|world| world.world.get::<Name>(witness)).map(Name::as_str),
        Some("晚登记前的真实修改"), "实际世界资产必须包含新实体和组件");
    assert_eq!(count.load(Ordering::Acquire), 1);
    app.world_mut().resource_mut::<WorldAssetVersions>().watch(scene);
    app.update();
    assert!(app.world().resource::<WorldAssetVersions>().pair(scene, scene).is_some(),
        "对照：现有晚登记只给当前代次，不能证明登记前无修改");
}
