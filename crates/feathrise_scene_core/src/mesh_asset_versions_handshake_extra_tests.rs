// 在异步登记后的真实首个发布帧，插入 tracked 写入并记录原生事件顺序。
#[derive(Resource, Default)]
struct SameFrameMutation { target: Option<AssetId<Mesh>>, events: Vec<&'static str> }

fn mutate_after_registration_before_first_flush(driver: Res<Driver>, mut state: ResMut<SameFrameMutation>,
    mut meshes: ResMut<Assets<Mesh>>) {
    if state.target.is_some() { return; }
    let Some(handle) = driver.meshes.front() else { return; };
    if !meshes.contains(handle.id()) { return; }
    meshes.get_mut(handle.id()).unwrap().insert_attribute(Mesh::ATTRIBUTE_COLOR, vec![[0.2, 0.3, 0.4, 1.0]; 3]);
    state.target = Some(handle.id());
}

fn record_same_frame_events(mut state: ResMut<SameFrameMutation>, mut reader: MessageReader<AssetEvent<Mesh>>) {
    for event in reader.read() {
        let (id, kind) = match *event {
            AssetEvent::Added { id } => (id, "added"),
            AssetEvent::Modified { id } => (id, "modified"),
            _ => continue,
        };
        if state.target == Some(id) { state.events.push(kind); }
    }
}

#[test]
fn asynchronous_registration_observes_same_frame_added_then_modified() {
    IoTaskPool::get_or_init(|| TaskPoolBuilder::new().num_threads(1).build());
    assert_eq!(IoTaskPool::get().thread_num(), 1, "此专项必须在独立进程运行");
    let (mut app, _, root) = fixture(true, 1);
    app.init_resource::<SameFrameMutation>()
        .add_systems(PostUpdate, mutate_after_registration_before_first_flush.before(AssetEventSystems))
        .add_systems(PostUpdate, record_same_frame_events.after(AssetEventSystems));
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        app.update();
        let state = app.world().resource::<SameFrameMutation>();
        if state.events.contains(&"modified") && app.world().resource::<AssetServer>().is_loaded_with_dependencies(root.id()) { break; }
        assert!(Instant::now() < deadline, "未捕获首帧真实 AssetEvent");
        std::thread::yield_now();
    }
    let state = app.world().resource::<SameFrameMutation>();
    assert_eq!(state.events.first(), Some(&"added"));
    assert!(state.events.iter().position(|event| *event == "modified").is_some_and(|index| index > 0));
}

struct LoadCompletion(Arc<AtomicUsize>);

impl Drop for LoadCompletion {
    fn drop(&mut self) { self.0.fetch_add(1, Ordering::Release); }
}

#[derive(Clone)]
struct PauseAfterHandshake {
    reached: Arc<AtomicUsize>,
    resumed: Arc<AtomicUsize>,
    release: async_channel::Receiver<()>,
}

impl GltfExtensionHandler for PauseAfterHandshake {
    fn dyn_clone(&self) -> Box<dyn ErasedGltfExtensionHandler> { Box::new(self.clone()) }

    async fn on_gltf_primitive(&mut self, context: &mut LoadContext<'_>, _: &gltf::Gltf,
        _: &gltf::Mesh<'_>, _: &gltf::Primitive<'_>, _: &[Vec<u8>],
        _: &HashMap<Box<str>, MeshVertexAttribute>, _: bool, _: bool, _: &mut Option<Mesh>) {
        if context.path().without_label() != AssetPath::parse("embedded://handoff-proof/model.glb") { return; }
        self.reached.fetch_add(1, Ordering::Release);
        let _ = self.release.recv().await;
        self.resumed.fetch_add(1, Ordering::Release);
    }
}

#[test]
fn load_guard_waits_for_cancelled_handshake_loader_and_distinguishes_early_drops() {
    IoTaskPool::get_or_init(|| TaskPoolBuilder::new().num_threads(1).build());
    assert_eq!(IoTaskPool::get().thread_num(), 1, "此专项必须在独立进程运行");
    let (mut app, observed) = fixture_app(false, 1);
    let (release, wait) = async_channel::bounded(1);
    let reached = Arc::new(AtomicUsize::new(0));
    let resumed = Arc::new(AtomicUsize::new(0));
    app.world().resource::<GltfExtensionHandlers>().0.try_write().unwrap()
        .push(Box::new(PauseAfterHandshake { reached: reached.clone(), resumed: resumed.clone(), release: wait }));
    let server = app.world().resource::<AssetServer>().clone();
    let completed = Arc::new(AtomicUsize::new(0));
    let root: Handle<Gltf> = server.load_builder().with_guard(LoadCompletion(completed.clone()))
        .load("embedded://handoff-proof/model.glb");
    let deadline = Instant::now() + Duration::from_secs(10);
    while app.world().resource::<Driver>().requests.is_empty() {
        app.update();
        assert!(Instant::now() < deadline, "真实 GLB 未进入握手等待");
        std::thread::yield_now();
    }
    assert_eq!(completed.load(Ordering::Acquire), 0);
    assert_eq!(reached.load(Ordering::Acquire), 0);
    assert!(server.load_state(root.id()).is_loading());

    // 重复请求不会新建任务，无效路径也不会加载；两者的守卫同步释放。
    let duplicate_done = Arc::new(AtomicUsize::new(0));
    let duplicate: Handle<Gltf> = server.load_builder().with_guard(LoadCompletion(duplicate_done.clone()))
        .load("embedded://handoff-proof/model.glb");
    assert_eq!(duplicate.id(), root.id());
    assert_eq!(duplicate_done.load(Ordering::Acquire), 1);
    let invalid_done = Arc::new(AtomicUsize::new(0));
    let invalid: Handle<Gltf> = server.load_builder().with_guard(LoadCompletion(invalid_done.clone())).load("");
    assert_eq!(invalid, Handle::<Gltf>::default());
    assert_eq!(invalid_done.load(Ordering::Acquire), 1);
    assert_eq!(completed.load(Ordering::Acquire), 0, "其他守卫释放不能冒充本次任务结束");

    app.world_mut().resource_mut::<Driver>().cancel.close();
    while reached.load(Ordering::Acquire) == 0 {
        app.update();
        assert!(Instant::now() < deadline, "取消未唤醒真实加载器");
        std::thread::yield_now();
    }
    assert_eq!(observed.load(Ordering::Acquire), 1);
    assert_eq!(completed.load(Ordering::Acquire), 0, "握手取消后原生加载器仍在执行");
    assert!(server.load_state(root.id()).is_loading());

    // 保持根句柄，放行后等 Bevy 原生加载任务真正退出，而不是把取消回执当成完成。
    release.close();
    while completed.load(Ordering::Acquire) == 0 || !server.is_loaded(root.id()) {
        app.update();
        assert!(Instant::now() < deadline, "原生加载任务未结束或结果未发布");
        std::thread::yield_now();
    }
    assert_eq!(completed.load(Ordering::Acquire), 1);
    assert_eq!(resumed.load(Ordering::Acquire), 1);
}

struct CompletionThread(async_channel::Sender<std::thread::ThreadId>);

impl Drop for CompletionThread {
    fn drop(&mut self) { let _ = self.0.try_send(std::thread::current().id()); }
}

#[test]
fn dropping_last_root_cancels_guarded_gltf_and_retires_labels_by_budget() {
    IoTaskPool::get_or_init(|| TaskPoolBuilder::new().num_threads(1).build());
    assert_eq!(IoTaskPool::get().thread_num(), 1, "此专项必须在独立进程运行");
    const COUNT: usize = 1_025;
    let (mut app, observed) = fixture_app(false, COUNT);
    let (release, wait) = async_channel::bounded(1);
    let reached = Arc::new(AtomicUsize::new(0));
    let resumed = Arc::new(AtomicUsize::new(0));
    app.world().resource::<GltfExtensionHandlers>().0.try_write().unwrap()
        .push(Box::new(PauseAfterHandshake { reached: reached.clone(), resumed: resumed.clone(), release: wait }));
    let (completed, done) = async_channel::bounded(1);
    let server = app.world().resource::<AssetServer>().clone();
    let root: Handle<Gltf> = server.load_builder().with_guard(CompletionThread(completed))
        .load("embedded://handoff-proof/model.glb");
    let root_id = root.id();
    let deadline = Instant::now() + Duration::from_secs(15);
    while app.world().resource::<Driver>().requests.is_empty() {
        app.update();
        assert!(Instant::now() < deadline, "真实大批 GLB 未进入握手等待");
        std::thread::yield_now();
    }
    app.world_mut().resource_mut::<Driver>().cancel.close();
    while reached.load(Ordering::Acquire) == 0 {
        app.update();
        assert!(Instant::now() < deadline, "取消未唤醒加载器");
        std::thread::yield_now();
    }
    assert_eq!(observed.load(Ordering::Acquire), 1);
    assert!(done.is_empty() && server.load_state(root_id).is_loading());

    // 记录真实待退休句柄，随后只交给原退休系统按预算释放。
    let (mesh_ids, scene_id, mut previous) = {
        let mut driver = app.world_mut().resource_mut::<Driver>();
        driver.current = driver.requests.try_recv().ok();
        let items = &driver.current.as_ref().expect("必须收到本次真实回执").items;
        let meshes = items.iter().filter_map(|item| match item { Receipt::Mesh(handle) => Some(handle.id()), _ => None }).collect::<Vec<_>>();
        let scene = items.iter().find_map(|item| match item { Receipt::Scene(handle) => Some(handle.id()), _ => None }).unwrap();
        let remaining = items.len();
        driver.retiring = true;
        (meshes, scene, remaining)
    };
    assert_eq!(mesh_ids.len(), COUNT);
    assert_eq!(previous, COUNT + 1);
    let frame_thread = std::thread::current().id();
    drop(root); // 不保留第二个强 root 句柄，让 Bevy 真实取消自己的在途任务。
    let mut completion_thread = None;
    loop {
        app.update();
        if completion_thread.is_none() { completion_thread = done.try_recv().ok(); }
        let driver = app.world().resource::<Driver>();
        let remaining = driver.current.as_ref().map_or(0, |request| request.items.len()) + driver.meshes.len();
        assert!(previous - remaining <= 128, "取消后仍须按预算退休标签");
        previous = remaining;
        if completion_thread.is_some() && !server.is_managed(root_id) && remaining == 0
            && !server.is_managed(scene_id) && mesh_ids.iter().all(|id| !server.is_managed(*id)) { break; }
        assert!(Instant::now() < deadline, "最后 root 释放后任务或标签尚未退休");
        std::thread::yield_now();
    }
    assert_ne!(completion_thread.unwrap(), frame_thread, "在途 loader 的清理不得由帧线程承担");
    assert_eq!(resumed.load(Ordering::Acquire), 0, "等待中的 loader 应被取消而非继续运行");
    assert!(!app.world().resource::<Assets<Gltf>>().contains(root_id));
    assert!(!app.world().resource::<Assets<WorldAsset>>().contains(scene_id));
    assert!(mesh_ids.iter().all(|id| !app.world().resource::<Assets<Mesh>>().contains(*id)));
    drop(release);
}
