// 测试专用。单独请求 Scene0，核对原生加载器在加载期间交出的同次根资产。
#[derive(Clone)]
struct SceneFirstLoadCounter(Arc<AtomicUsize>);

impl GltfExtensionHandler for SceneFirstLoadCounter {
    fn dyn_clone(&self) -> Box<dyn ErasedGltfExtensionHandler> { Box::new(self.clone()) }

    fn on_root(&mut self, context: &mut LoadContext<'_>, _: &gltf::Gltf, _: &GltfLoaderSettings) {
        if context.path().without_label() == AssetPath::parse("embedded://handoff-proof/model.glb") {
            self.0.fetch_add(1, Ordering::Release);
        }
    }
}

fn scene_first_fixture(bytes: Vec<u8>) -> (App, Arc<AtomicUsize>) {
    let (app, _) = fixture_app(false, 1);
    let count = Arc::new(AtomicUsize::new(0));
    let handlers = app.world().resource::<GltfExtensionHandlers>();
    let mut handlers = handlers.0.try_write().unwrap();
    handlers.clear();
    handlers.push(Box::new(SceneFirstLoadCounter(count.clone())));
    drop(handlers);
    let path = std::path::PathBuf::from("handoff-proof/model.glb");
    app.world().resource::<EmbeddedAssetRegistry>().insert_asset(path.clone(), &path, bytes);
    (app, count)
}

fn scene_first_empty_glb(has_scene: bool) -> Vec<u8> {
    let source = if has_scene {
        r#"{"asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[]}]}"#
    } else {
        r#"{"asset":{"version":"2.0"}}"#
    };
    let mut json = source.as_bytes().to_vec();
    json.resize(json.len().next_multiple_of(4), b' ');
    let mut bytes = b"glTF".to_vec();
    bytes.extend(2_u32.to_le_bytes());
    bytes.extend((20_u32 + json.len() as u32).to_le_bytes());
    bytes.extend((json.len() as u32).to_le_bytes());
    bytes.extend(b"JSON");
    bytes.extend(json);
    bytes
}

/// 标签请求只在解码期间持有根。回调把当次真实句柄交给测试，不能再发起一次 load。
/// 处理器随加载器保留，使用弱引用避免它反过来持有资产服务器。
#[derive(Clone)]
struct CaptureLoadingRoot {
    server: std::sync::Weak<AssetServer>,
    sender: async_channel::Sender<Handle<Gltf>>,
}

impl GltfExtensionHandler for CaptureLoadingRoot {
    fn dyn_clone(&self) -> Box<dyn ErasedGltfExtensionHandler> { Box::new(self.clone()) }

    fn on_root(&mut self, context: &mut LoadContext<'_>, _: &gltf::Gltf, _: &GltfLoaderSettings) {
        let path = context.path().without_label();
        if path == AssetPath::parse("embedded://handoff-proof/model.glb")
            && let Some(server) = self.server.upgrade()
            && let Some(root) = server.get_handle(path)
        {
            let _ = self.sender.try_send(root);
        }
    }
}

#[test]
fn scene_first_real_gltf_load_finds_the_same_root_without_a_second_load() {
    IoTaskPool::get_or_init(|| TaskPoolBuilder::new().num_threads(1).build());
    assert_eq!(IoTaskPool::get().thread_num(), 1, "此专项必须在独立进程运行");
    for (name, bytes) in [
        ("普通图元", super::gltf_tests::glb_fixture_with_primitives(1)),
        ("空 Scene0", scene_first_empty_glb(true)),
    ] {
        let (mut app, count) = scene_first_fixture(bytes);
        let server = Arc::new(app.world().resource::<AssetServer>().clone());
        let (sender, captured) = async_channel::bounded(1);
        app.world().resource::<GltfExtensionHandlers>().0.try_write().unwrap()
            .push(Box::new(CaptureLoadingRoot { server: Arc::downgrade(&server), sender }));
        let completed = Arc::new(AtomicUsize::new(0));
        let scene: Handle<WorldAsset> = server.load_builder().with_guard(LoadCompletion(completed.clone()))
            .load("embedded://handoff-proof/model.glb#Scene0");
        // 不调用根 load；同一业务系统立即登记从 label load 得到的真实 Scene0。
        assert!(!app.world().resource::<Assets<WorldAsset>>().contains(scene.id()));
        app.world_mut().resource_mut::<WorldAssetVersions>().watch(scene.id());
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut root: Option<Handle<Gltf>> = None;
        loop {
            app.update();
            if root.is_none() { root = captured.try_recv().ok(); }
            if root.as_ref().is_some_and(|root| server.is_loaded(root.id()))
                && server.is_loaded_with_dependencies(scene.id()) && completed.load(Ordering::Acquire) != 0 { break; }
            if Instant::now() >= deadline {
                panic!("{name}：Scene0 单请求未完成；root={:?} root_states={:?} root_in_assets={} root_managed={} scene={:?} scene_states={:?} scene_in_assets={} scene_managed={} guard={} on_root={}",
                    root.as_ref().map(Handle::id), root.as_ref().and_then(|root| server.get_load_states(root.id())),
                    root.as_ref().is_some_and(|root| app.world().resource::<Assets<Gltf>>().contains(root.id())),
                    root.as_ref().is_some_and(|root| server.is_managed(root.id())), scene.id(),
                    server.get_load_states(scene.id()), app.world().resource::<Assets<WorldAsset>>().contains(scene.id()),
                    server.is_managed(scene.id()), completed.load(Ordering::Acquire), count.load(Ordering::Acquire));
            }
            std::thread::yield_now();
        }
        let root = root.unwrap();
        {
            let gltfs = app.world().resource::<Assets<Gltf>>();
            let loaded = gltfs.get(&root).expect("同一根句柄必须有真实 Gltf");
            assert_eq!(loaded.scenes.first().map(Handle::id), Some(scene.id()), "{name}");
        }
        assert_eq!(count.load(Ordering::Acquire), 1, "{name}：不能二次解码 GLB");
        let displayed = app.world_mut().spawn((bevy::world_serialization::WorldAssetRoot(scene.clone()), Visibility::Inherited)).id();
        loop {
            app.update();
            if app.world().get::<bevy::world_serialization::WorldInstance>(displayed).is_some()
                && app.world().resource::<WorldAssetVersions>().pair(scene.id(), scene.id()).is_some() { break; }
            assert!(Instant::now() < deadline, "{name}：Scene0 未真实实例化或资产事件未收口");
        }
        // 场景仍在显示也不能依靠它保活根模型。核对最后一个根句柄释放后的真实回收。
        let root_id = root.id();
        drop(root);
        while server.is_managed(root_id) {
            app.update();
            assert!(Instant::now() < deadline, "{name}：加载期间交出的根未释放");
        }
        assert!(server.get_handle::<Gltf>("embedded://handoff-proof/model.glb").is_none());
        assert!(server.is_loaded_with_dependencies(scene.id()));
        assert_eq!(count.load(Ordering::Acquire), 1);
    }
}

#[test]
fn scene_first_missing_scene_reports_real_load_failure() {
    IoTaskPool::get_or_init(|| TaskPoolBuilder::new().num_threads(1).build());
    assert_eq!(IoTaskPool::get().thread_num(), 1, "此专项必须在独立进程运行");
    let (mut app, count) = scene_first_fixture(scene_first_empty_glb(false));
    let server = app.world().resource::<AssetServer>().clone();
    let completed = Arc::new(AtomicUsize::new(0));
    let scene: Handle<WorldAsset> = server.load_builder().with_guard(LoadCompletion(completed.clone()))
        .load("embedded://handoff-proof/model.glb#Scene0");
    app.world_mut().resource_mut::<WorldAssetVersions>().watch(scene.id());
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        app.update();
        if server.load_state(scene.id()).is_failed() && completed.load(Ordering::Acquire) != 0 { break; }
        assert!(Instant::now() < deadline, "不存在的 Scene0 未报告真实加载失败");
        std::thread::yield_now();
    }
    assert_eq!(count.load(Ordering::Acquire), 1);
    assert!(!app.world().resource::<Assets<WorldAsset>>().contains(scene.id()));
    app.world_mut().resource_mut::<WorldAssetVersions>().unwatch(scene.id());
}

#[test]
fn scene_first_cancel_drops_the_label_task_and_its_root() {
    IoTaskPool::get_or_init(|| TaskPoolBuilder::new().num_threads(1).build());
    assert_eq!(IoTaskPool::get().thread_num(), 1, "此专项必须在独立进程运行");
    // 现有测试钩子只用于受控暂停真实原生加载器；场景优先方案不依赖该钩子。
    let (mut app, _) = fixture_app(false, 1);
    let (release, wait) = async_channel::bounded(1);
    let reached = Arc::new(AtomicUsize::new(0));
    let resumed = Arc::new(AtomicUsize::new(0));
    app.world().resource::<GltfExtensionHandlers>().0.try_write().unwrap()
        .push(Box::new(PauseAfterHandshake { reached: reached.clone(), resumed: resumed.clone(), release: wait }));
    let (completed, done) = async_channel::bounded(1);
    let server = app.world().resource::<AssetServer>().clone();
    let scene: Handle<WorldAsset> = server.load_builder().with_guard(CompletionThread(completed))
        .load("embedded://handoff-proof/model.glb#Scene0");
    let scene_id = scene.id();
    app.world_mut().resource_mut::<WorldAssetVersions>().watch(scene_id);
    let deadline = Instant::now() + Duration::from_secs(10);
    while app.world().resource::<Driver>().requests.is_empty() {
        app.update();
        assert!(Instant::now() < deadline, "真实 Scene0 标签加载未进入受控暂停");
        std::thread::yield_now();
    }
    let root: Handle<Gltf> = server.get_handle("embedded://handoff-proof/model.glb")
        .expect("标签加载期间应存在真实根句柄");
    let root_id = root.id();
    let frame_thread = std::thread::current().id();
    app.world_mut().resource_mut::<Driver>().cancel.close();
    while reached.load(Ordering::Acquire) == 0 {
        app.update();
        assert!(Instant::now() < deadline, "标签加载器未进入后续受控暂停");
        std::thread::yield_now();
    }
    {
        let mut driver = app.world_mut().resource_mut::<Driver>();
        driver.retiring = true;
    }
    app.world_mut().resource_mut::<WorldAssetVersions>().unwatch(scene_id);
    drop(root);
    drop(scene);
    let mut completed_on = None;
    loop {
        app.update();
        if completed_on.is_none() { completed_on = done.try_recv().ok(); }
        let driver = app.world().resource::<Driver>();
        if completed_on.is_some() && !server.is_managed(scene_id) && !server.is_managed(root_id)
            && driver.requests.is_empty() && driver.current.is_none() { break; }
        assert!(Instant::now() < deadline, "标签和根释放后，加载任务或资源没有退休");
        std::thread::yield_now();
    }
    assert_ne!(completed_on.unwrap(), frame_thread);
    assert_eq!(resumed.load(Ordering::Acquire), 0);
    assert!(!app.world().resource::<Assets<WorldAsset>>().contains(scene_id));
    assert!(!app.world().resource::<Assets<Gltf>>().contains(root_id));
    drop(release);
}
