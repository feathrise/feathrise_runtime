//! 常驻模式合同回归：暂停真实项目系统，来源读者持有完整版本，取消不会半读新旧资产。

use super::{
    EmbeddedProjectState, ProjectGameplay,
    asset_overlay::{AssetOverlay, Files, Publication, SourceEvidence, valid_path},
};
use bevy::{asset::io::Reader, prelude::*, tasks::futures_lite::future::block_on};
use feathrise_editor_protocol::Mode;
use std::{
    collections::BTreeMap,
    path::Path,
    sync::{Arc, atomic::Ordering},
};

#[derive(Component)]
struct ProjectCounter(u64);
fn advance(mut counters: Query<&mut ProjectCounter>) {
    for mut counter in &mut counters {
        counter.0 += 1;
    }
}

#[test]
fn editing_and_playing_keep_the_same_entity_and_only_advance_project_systems_in_play() {
    let mut app = App::new();
    app.insert_resource(EmbeddedProjectState {
        mode: Mode::Editing,
        world_id: 123,
        revision: 7,
        transitioning: false,
    })
    .add_systems(Update, advance.in_set(ProjectGameplay))
    .add_systems(FixedUpdate, advance.in_set(ProjectGameplay));
    super::install(&mut app);
    let entity = app.world_mut().spawn(ProjectCounter(9)).id();
    let world_id = app.world().id();
    app.update();
    app.world_mut().run_schedule(FixedUpdate);
    assert_eq!(app.world().get::<ProjectCounter>(entity).unwrap().0, 9);
    app.world_mut().resource_mut::<EmbeddedProjectState>().mode = Mode::Playing;
    app.update();
    app.update();
    app.world_mut().run_schedule(FixedUpdate);
    assert_eq!(app.world().get::<ProjectCounter>(entity).unwrap().0, 12);
    app.world_mut().resource_mut::<EmbeddedProjectState>().mode = Mode::Editing;
    app.update();
    app.world_mut().run_schedule(FixedUpdate);
    assert_eq!(app.world().id(), world_id);
    assert_eq!(app.world().get::<ProjectCounter>(entity).unwrap().0, 12);
    assert_eq!(app.world().resource::<EmbeddedProjectState>().revision, 7);
}

#[test]
fn normal_game_without_embedded_state_keeps_project_systems_enabled() {
    let mut app = App::new();
    app.add_systems(Update, advance.in_set(ProjectGameplay));
    super::install(&mut app);
    let entity = app.world_mut().spawn(ProjectCounter(0)).id();
    app.update();
    assert_eq!(app.world().get::<ProjectCounter>(entity).unwrap().0, 1);
}

fn stopping_app(runtime: super::resources::Runtime) -> App {
    let mut app = App::new();
    app.add_plugins(bevy::input::InputPlugin)
        .add_message::<bevy::window::WindowCloseRequested>()
        .insert_resource(EmbeddedProjectState { mode: Mode::Playing, world_id: 1, revision: 1, transitioning: false })
        .insert_non_send(runtime);
    app
}

#[test]
fn only_a_current_host_hello_can_start_the_embedded_channel() {
    use super::transport::{CAPABILITIES, read_hello};
    use feathrise_editor_protocol::{Envelope, Limits, Message, SessionGuard, SessionIdentity, write_frame};

    let identity = SessionIdentity { project_id: "fixture".into(), session: 7, generation: 2 };
    let capabilities = || CAPABILITIES.iter().map(|s| (*s).to_owned()).collect();
    let hello = || Message::Hello { build_identity: "test".into(), capabilities: capabilities() };
    let receive = |generation, message| {
        let sender = SessionIdentity { generation, ..identity.clone() };
        let mut bytes = Vec::new();
        write_frame(&mut bytes, &Envelope::new(sender, 1, message), &Limits::default()).unwrap();
        read_hello(&mut bytes.as_slice(), &mut SessionGuard::new(identity.clone()), "test")
    };
    assert!(matches!(receive(2, hello()), Ok(Message::Hello { .. })));
    assert!(receive(1, hello()).is_err());
    assert!(receive(3, hello()).is_err());
    assert!(receive(2, Message::Ready {
        pid: 1, hwnd: 2, world_id: 3, build_identity: "test".into(), capabilities: capabilities(),
    }).is_err());
}

#[test]
fn commands_before_window_ready_and_disconnects_revoke_gameplay_and_late_handoffs() {
    use super::transport::{Inbound, test_runtime};
    use feathrise_editor_protocol::Message;
    for ready in [false, true] {
        let (mut runtime, input, output) = test_runtime();
        runtime.hello = true;
        runtime.ready = ready;
        runtime.native_result = Some((7, Ok(())));
        let mut app = stopping_app(runtime);
        app.world_mut().resource_mut::<ButtonInput<KeyCode>>().press(KeyCode::KeyW);
        let late_mode = || Inbound::Control(Message::SetMode {
            request_id: 7, mode: Mode::Editing, required_revision: 1,
        });
        if ready {
            input.try_send(Inbound::Disconnected("断链".into())).unwrap();
        }
        input.try_send(late_mode()).unwrap();
        super::systems::drive(app.world_mut());
        assert_eq!(app.should_exit(), Some(AppExit::error()));
        let runtime = app.world().non_send::<super::resources::Runtime>();
        assert!(runtime.failed && runtime.stopping && runtime.input_suspended);
        assert!(runtime.pending_mode.is_none() && runtime.native_result.is_none());
        let state = app.world().resource::<EmbeddedProjectState>();
        assert!(state.transitioning && state.mode == Mode::Playing);
        assert!(!app.world().resource::<ButtonInput<KeyCode>>().pressed(KeyCode::KeyW));
        assert!(matches!(output.try_recv().unwrap().message, Message::Failure { .. }));
        super::systems::drive(app.world_mut());
        assert!(output.try_recv().is_err());
        assert_eq!(app.world().resource::<Messages<AppExit>>().len(), 1);
    }
}

#[test]
fn stopping_revokes_author_work_before_the_project_can_adopt_a_late_result() {
    use super::{AuthorDomainExtension, AuthorDomainExtensionStatus, transport::{Inbound, test_runtime_with_writer}};
    use feathrise_editor_protocol::{Message, PreviewKind};
    use feathrise_scene_content::{ActiveDynamicScene, SceneId, embedded_author_preview::{AUTHOR_PREVIEW_FORMAT, AuthorPreview, encode}};

    // 项目插件在玩法集合之后按请求身份轮询。启动帧有权处理，停止帧和等待刷写期间都不能再采用。
    fn project_poll(request: Option<Res<AuthorDomainExtension>>, mut counters: Query<&mut ProjectCounter>) {
        if request.is_some() { counters.single_mut().unwrap().0 += 1; }
    }
    for disconnect in [false, true] {
        let (mut runtime, input, output, _writer) = test_runtime_with_writer(4);
        runtime.ready = true;
        runtime.sources_ready = false;
        let map = SceneId::parse("MAP-stop").unwrap();
        let bytes = encode(&AuthorPreview::Extension {
            scene_id: map.clone(), revision: 9, domain: "test/content".into(), payload: Arc::new(vec![1]),
        }).unwrap();
        let preview = super::preview::prepare(PreviewKind::AuthorDomain, 7, 1, map.as_str(), AUTHOR_PREVIEW_FORMAT, &bytes).unwrap();
        let mut app = stopping_app(runtime);
        app.init_resource::<feathrise_scene_core::input::EditorInputState>()
            .insert_resource(ActiveDynamicScene { scene_id: Some(map.clone()) })
            .configure_sets(Update, ProjectGameplay.run_if(super::project_simulation_active))
            .add_systems(Update, (super::systems::drive.before(ProjectGameplay),
                advance.in_set(ProjectGameplay), project_poll.after(ProjectGameplay)));
        app.world_mut().resource_mut::<EmbeddedProjectState>().mode = Mode::Editing;
        let probe = app.world_mut().spawn(ProjectCounter(0)).id();
        input.try_send(Inbound::Preview(preview)).unwrap();
        app.update();
        assert_eq!(app.world().get::<ProjectCounter>(probe).unwrap().0, 1);

        app.insert_resource(AuthorDomainExtensionStatus {
            scene_id: map, revision: 9, domain: "test/content".into(), error: None,
        });
        input.try_send(if disconnect { Inbound::Disconnected("断链".into()) } else { Inbound::Stop(1) }).unwrap();
        app.update();
        assert!(!app.world().contains_resource::<AuthorDomainExtension>());
        assert!(!app.world().contains_resource::<AuthorDomainExtensionStatus>());
        assert_eq!(app.should_exit(), disconnect.then_some(AppExit::error()));
        app.update();
        assert_eq!(app.world().get::<ProjectCounter>(probe).unwrap().0, 1);
        let mut replies = output.try_iter().map(|frame| frame.message).filter(|m| !matches!(m, Message::Status { .. }));
        assert!(matches!((disconnect, replies.next()),
            (false, Some(Message::Stopped)) | (true, Some(Message::Failure { .. }))));
        assert!(replies.next().is_none(), "停止后不能回填 PreviewApplied");
    }
}

#[test]
fn stop_is_terminal_even_when_a_native_mode_result_is_ready_in_the_same_frame() {
    use super::{resources::PendingMode, transport::{Inbound, test_runtime_with_writer, write_outgoing}};
    use bevy::window::{CursorGrabMode, CursorOptions, PrimaryWindow, WindowCloseRequested};
    use feathrise_editor_protocol::{Limits, Message, read_frame};
    let (mut runtime, input, output, writer_done) = test_runtime_with_writer(1);
    runtime.pending_mode = Some(PendingMode { request_id: 7, mode: Mode::Playing, revision: 1,
        started: std::time::Instant::now(), native_started: true });
    runtime.native_result = Some((7, Ok(())));
    runtime.transport.send(Message::Status {
        world_id: 1, revision: 1, frame: 1, ticks: 0, mode: Mode::Playing,
    }).unwrap();
    input.try_send(Inbound::Stop(1)).unwrap();
    input.try_send(Inbound::Stop(1)).unwrap();
    let mut app = stopping_app(runtime);
    let primary = app.world_mut().spawn((Window::default(), PrimaryWindow,
        CursorOptions { grab_mode: CursorGrabMode::Locked, visible: false, ..default() })).id();
    let world_id = app.world().id();
    app.world_mut().resource_mut::<ButtonInput<KeyCode>>().press(KeyCode::KeyW);
    app.world_mut().write_message(WindowCloseRequested { window: primary });
    super::systems::drive(app.world_mut());
    assert!(app.should_exit().is_none(), "输出暂满时停止仍须等待后台");
    assert!(app.world().non_send::<super::resources::Runtime>().stopping);
    assert!(app.world().resource::<EmbeddedProjectState>().transitioning);
    assert_eq!(app.world().resource::<EmbeddedProjectState>().mode, Mode::Playing);
    assert_eq!(app.world().resource::<Messages<WindowCloseRequested>>().len(), 1);
    assert!(!app.world().resource::<ButtonInput<KeyCode>>().pressed(KeyCode::KeyW));
    assert_eq!(app.world().get::<CursorOptions>(primary).unwrap().grab_mode, CursorGrabMode::None);
    assert_eq!(app.world().id(), world_id);

    let previous = output.try_recv().unwrap();
    assert!(matches!(previous.message, Message::Status { .. }));
    super::systems::drive(app.world_mut());
    assert!(app.should_exit().is_none(), "入队不代表已写管道");
    let stopped = output.try_recv().unwrap();
    assert!(matches!(stopped.message, Message::Stopped));
    assert_eq!(stopped.sequence, previous.sequence + 1);
    let mut bytes = Vec::new();
    writer_done.try_send(write_outgoing(&mut bytes, [stopped])).unwrap();
    let written = read_frame(&mut bytes.as_slice(), &Limits::default()).unwrap().unwrap();
    assert!(matches!(written.message, Message::Stopped));
    super::systems::drive(app.world_mut());
    assert_eq!(app.should_exit(), Some(AppExit::Success));
    super::systems::drive(app.world_mut());
    assert!(output.try_recv().is_err(), "停止后不再发布旧结果、状态或重复停止回执");
    assert_eq!(app.world().resource::<Messages<AppExit>>().len(), 1);
}

#[test]
fn retirement_backpressure_can_wait_but_a_dead_worker_must_end_the_session() {
    use super::{resources::Runtime, transport::{Inbound, test_runtime}};
    use feathrise_editor_protocol::Message;
    let (mut runtime, input, output) = test_runtime();
    let (retire, receiver) = std::sync::mpsc::sync_channel::<Box<dyn Send>>(1);
    assert!(retire.try_send(Box::new(())).is_ok());
    runtime.transport.retire = retire;
    runtime.retired = Some(Box::new(()));
    input.try_send(Inbound::Stop(1)).unwrap();
    let mut app = stopping_app(runtime);
    app.init_resource::<feathrise_scene_core::input::EditorInputState>();
    super::systems::drive(app.world_mut());
    assert!(app.should_exit().is_none());
    let runtime = app.world().non_send::<Runtime>();
    assert!(!runtime.stopping && runtime.retired.is_some());

    drop(receiver);
    super::systems::drive(app.world_mut());
    let runtime = app.world().non_send::<Runtime>();
    assert!(runtime.failed && runtime.stopping && runtime.retired.is_some());
    assert_eq!(app.should_exit(), Some(AppExit::error()));
    assert!(matches!(output.try_recv().unwrap().message, Message::Failure { .. }));
    super::systems::drive(app.world_mut());
    assert!(output.try_recv().is_err());
    assert_eq!(app.world().resource::<Messages<AppExit>>().len(), 1);
}

#[test]
fn stop_write_failure_or_disconnection_exits_once_as_failure() {
    use super::transport::{Inbound, test_runtime_with_writer, write_outgoing};
    use std::io::{self, Write};

    struct FailedFlush;
    impl Write for FailedFlush {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Err(io::Error::other("停止回执未能刷入"))
        }
    }

    for writer_returns_error in [true, false] {
        let (runtime, input, output, writer_done) = test_runtime_with_writer(1);
        input.try_send(Inbound::Stop(1)).unwrap();
        let mut app = stopping_app(runtime);
        super::systems::drive(app.world_mut());
        assert!(app.should_exit().is_none());
        let stopped = output.try_recv().unwrap();
        if writer_returns_error {
            let result = write_outgoing(FailedFlush, [stopped]);
            assert!(result.is_err());
            writer_done.try_send(result).unwrap();
        }
        drop(writer_done);
        super::systems::drive(app.world_mut());
        assert_eq!(app.should_exit(), Some(AppExit::error()));
        super::systems::drive(app.world_mut());
        assert_eq!(app.world().resource::<Messages<AppExit>>().len(), 1);
    }
}

#[test]
fn direct_public_helper_pauses_a_handoff_without_changing_the_confirmed_mode() {
    let mut app = App::new();
    app.insert_resource(EmbeddedProjectState {
        mode: Mode::Playing, world_id: 123, revision: 7, transitioning: false,
    })
        // 不加入ProjectGameplay集合，证明合法的直接helper使用者同样受转场许可约束。
        .add_systems(Update, advance.run_if(super::project_simulation_active))
        .add_systems(FixedUpdate, advance.run_if(super::project_simulation_active));
    let entity = app.world_mut().spawn(ProjectCounter(0)).id();
    app.update();
    app.world_mut().resource_mut::<EmbeddedProjectState>().transitioning = true;
    app.update();
    app.world_mut().run_schedule(FixedUpdate);
    assert_eq!(app.world().get::<ProjectCounter>(entity).unwrap().0, 1);
    assert_eq!(app.world().resource::<EmbeddedProjectState>().mode, Mode::Playing);
    app.world_mut().resource_mut::<EmbeddedProjectState>().transitioning = false;
    app.update();
    assert_eq!(app.world().get::<ProjectCounter>(entity).unwrap().0, 2);
}

#[test]
fn only_a_genuinely_empty_initial_world_can_bypass_scene_readiness() {
    use feathrise_scene_content::ActiveDynamicScene;
    use feathrise_scene_core::state::{PendingSceneTransition, ScenePhase, SceneStartupGate};
    let mut world = World::new();
    world.insert_resource(EmbeddedProjectState {
        mode: Mode::Editing,
        world_id: 123,
        revision: 0,
        transitioning: false,
    });
    world.insert_resource(ActiveDynamicScene::default());
    world.insert_resource(State::new(ScenePhase::Idle));
    assert!(super::systems::scene_ready(&world));
    assert!(
        world.resource::<ActiveDynamicScene>().scene_id.is_none(),
        "不得为预览偷偷补默认场景"
    );
    world.insert_resource(PendingSceneTransition::named(
        ScenePhase::Active,
        "尚未采用场景",
    ));
    assert!(!super::systems::scene_ready(&world));
    world.remove_resource::<PendingSceneTransition>();
    world.insert_resource(SceneStartupGate::waiting_for_collision(ScenePhase::Active));
    assert!(!super::systems::scene_ready(&world));
    world.remove_resource::<SceneStartupGate>();
    world.insert_resource(State::new(ScenePhase::Loading));
    assert!(!super::systems::scene_ready(&world));
    world.insert_resource(State::new(ScenePhase::Idle));
    world.resource_mut::<EmbeddedProjectState>().revision = 1;
    assert!(
        !super::systems::scene_ready(&world),
        "非初始缺图不能当成空工程放行"
    );
}

#[test]
fn same_scene_drafts_do_not_restart_loading_or_reset_a_live_view() {
    use feathrise_scene_content::{ActiveDynamicScene, SceneId};
    use feathrise_scene_core::state::{PendingSceneTransition, ScenePhase};
    for (phase, exit) in [(ScenePhase::Loading, false), (ScenePhase::Active, false), (ScenePhase::Active, true)] {
        let mut world = World::new();
        let id = SceneId("MAP-DRAFT".into());
        world.insert_resource(State::new(phase));
        world.insert_resource(ActiveDynamicScene { scene_id: Some(id.clone()) });
        world.insert_resource(crate::project::ProjectViewOrigin(Vec3::X));
        world.init_resource::<NextState<ScenePhase>>();
        if exit {
            world.resource_mut::<NextState<ScenePhase>>().set(ScenePhase::Idle);
        }
        let original = PendingSceneTransition::named(ScenePhase::Active, "加载中");
        if phase == ScenePhase::Loading {
            world.insert_resource(original.clone());
        }
        super::systems::select_snapshot_scene(&mut world, id, "新草稿".into());
        let pending = world.get_resource::<PendingSceneTransition>().map(PendingSceneTransition::transaction);
        assert_eq!(pending, (phase == ScenePhase::Loading).then_some(original.transaction()));
        let next = world.resource::<NextState<ScenePhase>>();
        if exit {
            assert!(matches!(next, NextState::Pending(ScenePhase::Idle)));
        } else {
            assert!(matches!(next, NextState::Unchanged));
        }
        assert_eq!(world.resource::<crate::project::ProjectViewOrigin>().0, Vec3::X);
    }
}

fn tree_snapshot(id: &feathrise_scene_content::SceneId) -> super::snapshot::PreparedSnapshot {
    super::snapshot::PreparedSnapshot {
        transaction: 2,
        revision: 2,
        generation: 2,
        scene_id: id.clone(),
        name: "新场景".into(),
        files: default(),
        paths: default(),
        reload_paths: default(),
        reads: default(),
        heights: default(),
        height_overrides: default(),
        height_bindings: super::tool_brush::HeightSourceBindings::new(id.clone(), 2),
        placements: None,
        scene_motion: feathrise_scene_content::SceneMotionPreviewSource::from_glb(id.clone(), "scenes/TREE-NEW/scene.glb"),
        clear_vegetation: false,
        clear_water: false,
    }
}

#[test]
fn stop_before_snapshot_publication_uses_the_hosts_generation_and_waits_for_flush() {
    check_snapshot_stop(SnapshotStop::Flushed);
}

#[test]
fn stopping_an_unapplied_scene_handles_rejection_and_broken_pipes() {
    for outcome in [SnapshotStop::Rejected, SnapshotStop::WriteFailed, SnapshotStop::WriterClosed] {
        check_snapshot_stop(outcome);
    }
}

enum SnapshotStop { Flushed, Rejected, WriteFailed, WriterClosed }

fn check_snapshot_stop(outcome: SnapshotStop) {
    use super::{resources::Runtime, systems::drive, transport::{Inbound, test_runtime_with_writer, write_outgoing}};
    use feathrise_editor_protocol::{Disposition, Limits, Message, SessionGuard, read_frame};
    use feathrise_scene_content::{ActiveDynamicScene, SceneId};
    use feathrise_scene_core::{input::EditorInputState, state::PendingSceneTransition};

    // 宿主先推进会话代次再发完整快照。来源尚未发布时旧图仍可发心跳，停止回执必须属于新代。
    let (mut runtime, input, output, done) = test_runtime_with_writer(1);
    let mut host = SessionGuard::new(runtime.transport.identity.clone());
    host.advance_generation(2).unwrap();
    runtime.hello = true;
    runtime.ready = true;
    runtime.last_status = std::time::Instant::now() - std::time::Duration::from_secs(1);
    let mut app = stopping_app(runtime);
    let old = SceneId("TREE-OLD".into());
    app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin { watch_for_changes_override: Some(false), ..default() }))
        .init_resource::<EditorInputState>()
        .insert_resource(ActiveDynamicScene { scene_id: Some(old.clone()) });
    app.world_mut().resource_mut::<EmbeddedProjectState>().mode = Mode::Editing;
    if matches!(outcome, SnapshotStop::Rejected) {
        input.try_send(Inbound::Rejected { transaction: 2, generation: 2, reason: "无效快照".into() }).unwrap();
    } else {
        input.try_send(Inbound::Snapshot(tree_snapshot(&SceneId("TREE-NEW".into())))).unwrap();
        drive(app.world_mut());
        let runtime = app.world().non_send::<Runtime>();
        assert!(runtime.pending.as_ref().is_some_and(|p| !p.published && p.quiescent_frame.is_some()));
    }
    input.try_send(Inbound::Stop(2)).unwrap();
    drive(app.world_mut());
    assert!(app.should_exit().is_none());

    // 一个槽已由旧图心跳或新图拒绝占据，腾出后只能补发一次 Stopped。
    let preceding = output.try_recv().unwrap();
    if matches!(outcome, SnapshotStop::Rejected) {
        assert!(matches!(preceding.message, Message::Failure { request_id: 2, .. }));
        assert_eq!(host.accept(&preceding).unwrap(), Disposition::Current);
    } else {
        assert!(matches!(preceding.message, Message::Status { revision: 1, .. }));
        assert_eq!(host.accept(&preceding).unwrap(), Disposition::StaleGeneration);
    }
    drive(app.world_mut());
    let stopped = output.try_recv().unwrap();
    assert!(matches!(stopped.message, Message::Stopped));
    assert_eq!(stopped.sequence, preceding.sequence + 1);
    assert_eq!(stopped.identity.generation, 2);
    if !matches!(outcome, SnapshotStop::Rejected) {
        assert_eq!(app.world().non_send::<Runtime>().transport.identity.generation, 1,
            "只有停止回执切代，不能提前采用旧世界仍在等待的新快照");
    }
    drive(app.world_mut());
    assert!(app.should_exit().is_none(), "停止回执入队后还要等待写线程确认");
    let expected = match outcome {
        SnapshotStop::Flushed | SnapshotStop::Rejected => {
            let mut bytes = Vec::new();
            done.try_send(write_outgoing(&mut bytes, [stopped])).unwrap();
            let written = read_frame(&mut bytes.as_slice(), &Limits::default()).unwrap().unwrap();
            assert_eq!(host.accept(&written).unwrap(), Disposition::Current, "宿主不能丢弃换图期间的停止应答");
            AppExit::Success
        }
        SnapshotStop::WriteFailed => {
            let result = write_outgoing(&mut [0u8; 0][..], [stopped]);
            assert!(result.is_err());
            done.try_send(result).unwrap();
            AppExit::error()
        }
        SnapshotStop::WriterClosed => AppExit::error(),
    };
    drop(done);
    drive(app.world_mut());
    assert_eq!(app.should_exit(), Some(expected));
    drive(app.world_mut());
    assert_eq!(app.world().resource::<Messages<AppExit>>().len(), 1);
    assert_eq!(app.world().resource::<EmbeddedProjectState>().revision, 1);
    assert_eq!(app.world().resource::<ActiveDynamicScene>().scene_id.as_ref(), Some(&old));
    assert!(!app.world().contains_resource::<PendingSceneTransition>());
    assert!(output.try_recv().is_err(), "已停止的快照不得回填 SnapshotApplied");
}

#[test]
fn missing_catalog_entry_waits_for_adoption_but_failure_and_stop_are_terminal() {
    use super::{resources::{ApplyingSnapshot, Runtime}, systems::drive, transport::{Inbound, test_runtime_with_writer}};
    use bevy::asset::AssetPlugin;
    use feathrise_editor_protocol::Message;
    use feathrise_scene::{DynamicSceneRuntimePhase, DynamicSceneRuntimeStatus};
    use feathrise_scene_content::{ActiveDynamicScene, SceneContentHandles, SceneContentPlugin, SceneContentRegistry, SceneId, SCENE_CATALOG_ASSET_PATH};
    use feathrise_scene_core::{input::EditorInputState, state::{PendingSceneTransition, ScenePhase}};

    enum Outcome { Adopt, RecoveredBeforeDrive, Fail, Stop }
    for outcome in [Outcome::Adopt, Outcome::RecoveredBeforeDrive, Outcome::Fail, Outcome::Stop] {
        let id = SceneId("TREE-NEW".into());
        let (mut runtime, input, output, writer) = test_runtime_with_writer(4);
        let (retire, _retired) = std::sync::mpsc::sync_channel(1);
        runtime.transport.retire = retire;
        let mut value = tree_snapshot(&id);
        value.paths.push(SCENE_CATALOG_ASSET_PATH.into());
        value.reads = Arc::new(BTreeMap::from([(SCENE_CATALOG_ASSET_PATH.into(), SourceEvidence::default())]));
        let reads = value.reads.clone();
        let source = &reads[SCENE_CATALOG_ASSET_PATH];
        source.read.store(true, Ordering::Release);
        // 模拟来源表已经发布，生产 loader 读到新目录，尚未发出该版本的资产事件。
        runtime.transport.identity.generation = value.generation;
        runtime.source_reads = reads.clone();
        runtime.paths = std::mem::take(&mut value.paths);
        runtime.sources_settled = false;
        runtime.sources_ready = false;
        runtime.pending = Some(ApplyingSnapshot { value, published: true, cursor: 0, quiescent_frame: None });
        let mut app = stopping_app(runtime);
        app.add_plugins((MinimalPlugins, AssetPlugin {
            file_path: format!("{}/examples/support/assets", env!("CARGO_MANIFEST_DIR")),
            watch_for_changes_override: Some(false), ..default()
        }, SceneContentPlugin))
            .init_resource::<EditorInputState>()
            .init_resource::<feathrise_portal::PortalDestination>()
            .init_resource::<NextState<ScenePhase>>()
            .insert_resource(State::new(ScenePhase::Active))
            .insert_resource(ActiveDynamicScene { scene_id: Some(id.clone()) })
            .insert_resource(crate::project::ProjectViewOrigin(Vec3::X));
        let catalog = app.world().resource::<AssetServer>().load(SCENE_CATALOG_ASSET_PATH);
        app.insert_resource(SceneContentRegistry { catalog, revision: 1, scenes: default(), last_error: None });
        drive(app.world_mut());
        assert!(output.try_recv().is_err());
        assert!(!app.world().contains_resource::<PendingSceneTransition>());
        assert_eq!(app.world().resource::<EmbeddedProjectState>().revision, 1);

        match outcome {
            Outcome::Adopt => super::source_readiness::record_applied(source),
            Outcome::RecoveredBeforeDrive => {
                // 旧图检查排入 Idle，接着生产目录已补回同 ID，最后才执行快照采用。
                app.world_mut().resource_mut::<NextState<ScenePhase>>().set_if_different(ScenePhase::Idle);
                app.insert_resource(DynamicSceneRuntimeStatus {
                    phase: DynamicSceneRuntimePhase::Failed, scene_id: Some(id.clone()), ..default()
                });
                let mut registry = app.world_mut().resource_mut::<SceneContentRegistry>();
                registry.revision += 1;
                registry.scenes.insert(id, SceneContentHandles {
                    manifest: default(), placements: default(), portals: default(), characters_path: None,
                    surface: None, vegetation: None, water: None, boundaries: None,
                });
                super::source_readiness::record_applied(source);
            }
            Outcome::Fail => source.failed.store(true, Ordering::Release),
            Outcome::Stop => {
                input.try_send(Inbound::Stop(2)).unwrap();
                drive(app.world_mut());
                let stopped = output.try_recv().unwrap();
                assert!(matches!(stopped.message, Message::Stopped));
                assert_eq!(stopped.identity.generation, 2);
                writer.try_send(Ok(())).unwrap();
                drive(app.world_mut());
                assert_eq!(app.should_exit(), Some(AppExit::Success));
                assert!(!app.world().contains_resource::<PendingSceneTransition>());
                assert_eq!(app.world().resource::<EmbeddedProjectState>().revision, 1);
                continue;
            }
        }
        drive(app.world_mut());
        assert!(matches!(output.try_recv().unwrap().message, Message::SnapshotApplied { revision: 2, .. }));
        assert!(app.world().resource::<PendingSceneTransition>().fresh_world);
        assert!(matches!(app.world().resource::<NextState<ScenePhase>>(), NextState::Pending(ScenePhase::Loading)));
        if matches!(outcome, Outcome::Fail) {
            drive(app.world_mut());
            let runtime = app.world().non_send::<Runtime>();
            assert!(runtime.sources_settled && runtime.source_failed && !runtime.sources_ready);
        }
    }
}

#[test]
fn scene_tree_queries_wait_for_the_new_scene_to_be_active() {
    use super::{
        scene_tree,
        systems::{HeightSources, drive},
        transport::Inbound,
    };
    use bevy::{asset::AssetPlugin, state::state::StateTransition};
    use feathrise_editor_protocol::{Message, PreviewKind};
    use feathrise_scene::{
        DynamicSceneRuntimePhase, DynamicSceneRuntimeStatus, ScenePlacementRuntimePhase,
        ScenePlacementRuntimeStatus,
    };
    use feathrise_scene_content::{ActiveDynamicScene, SceneId, SceneMotionPreviewSource};
    use feathrise_scene_core::{input::EditorInputState, state::ScenePhase};
    use std::time::{Duration, Instant};

    let (mut runtime, input, output) = super::transport::test_runtime();
    runtime.ready = true;
    // 保留真实发布的退役通道，允许下次查询继续消费。
    let (retire, _retired) = std::sync::mpsc::sync_channel(1);
    runtime.transport.retire = retire;
    let mut app = App::new();
    app.add_plugins((
        MinimalPlugins,
        bevy::state::app::StatesPlugin,
        AssetPlugin {
            watch_for_changes_override: Some(false),
            ..default()
        },
    ))
    .init_state::<ScenePhase>()
    .init_resource::<ActiveDynamicScene>()
    .init_resource::<AssetOverlay>()
    .init_resource::<EditorInputState>()
    .init_resource::<HeightSources>()
    .init_resource::<feathrise_portal::PortalDestination>()
    .insert_resource(crate::project::ProjectViewOrigin(Vec3::ZERO))
    .insert_resource(EmbeddedProjectState {
        mode: Mode::Editing,
        world_id: 123,
        revision: 0,
        transitioning: false,
    })
    .insert_non_send(runtime);
    let world = app.world_mut();
    let old_camera = world.spawn(Camera3d::default()).id();

    let query = |id, generation, scene_id: &str, revision| {
        input
            .try_send(Inbound::SceneTree(scene_tree::Request {
                id,
                generation,
                scene_id: scene_id.into(),
                query: serde_json::from_value(serde_json::json!({"revision": revision})).unwrap(),
            }))
            .unwrap();
    };
    let reply = |world: &mut World, id, generation, revision| {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            // 分开推进控制帧与 Bevy StateTransition，复现回执已到但状态尚未切换的窗口。
            drive(world);
            for frame in output.try_iter() {
                if let Message::Preview { kind, sequence, .. } = frame.message {
                    assert_eq!(kind, PreviewKind::AuthorDomain);
                    assert_eq!(sequence, id);
                    assert_eq!(frame.identity.generation, generation);
                    let payload: serde_json::Value =
                        serde_json::from_slice(frame.payload.as_deref().unwrap()).unwrap();
                    assert_eq!(payload["world_id"], 123);
                    assert_eq!(payload["revision"], revision);
                    return payload;
                }
            }
            std::thread::yield_now();
        }
        panic!("场景树查询 {id} 未结清");
    };
    let complete_scene = |world: &mut World, scene_id: &SceneId| {
        world.insert_resource(DynamicSceneRuntimeStatus {
            scene_id: Some(scene_id.clone()),
            phase: DynamicSceneRuntimePhase::Ready,
            ..default()
        });
        world.insert_resource(ScenePlacementRuntimeStatus {
            scene_id: Some(scene_id.clone()),
            phase: ScenePlacementRuntimePhase::Ready,
            ..default()
        });
        world.resource_mut::<HeightSources>().ready = true;
        world.resource_mut::<NextState<ScenePhase>>().set(ScenePhase::Active);
        world.run_schedule(StateTransition);
    };

    query(1, 1, scene_tree::EMPTY_SCENE, 0);
    let empty_world = reply(world, 1, 1, 0);
    assert_eq!(empty_world["rows"][0]["index"], old_camera.index_u32());

    // 旧查询已经进入采样，换代后只能由当前代次响应。
    let old = SceneId("TREE-OLD".into());
    world.resource_mut::<ActiveDynamicScene>().select(old.clone());
    world.resource_mut::<EmbeddedProjectState>().revision = 1;
    complete_scene(world, &old);
    query(2, 1, old.as_str(), 1);
    drive(world);

    let next = SceneId("TREE-NEW".into());
    input.try_send(Inbound::Snapshot(tree_snapshot(&next))).unwrap();
    drive(world);
    drive(world);
    let applied = output
        .try_iter()
        .find(|frame| !matches!(frame.message, Message::Status { .. }))
        .unwrap();
    assert_eq!(applied.identity.generation, 2);
    assert!(matches!(applied.message, Message::SnapshotApplied { transaction: 2, revision: 2 }));
    assert_eq!(*world.resource::<State<ScenePhase>>().get(), ScenePhase::Active);
    assert_eq!(world.resource::<ActiveDynamicScene>().scene_id.as_ref(), Some(&next));
    let destination = world.resource::<feathrise_portal::PortalDestination>();
    assert_eq!(destination.dynamic_scene_id.as_deref(), Some(next.as_str()));
    assert_eq!(destination.spawn_pos, Some(Vec3::ZERO));
    let transition = world.resource::<feathrise_scene_core::state::PendingSceneTransition>();
    assert!(transition.fresh_world);
    assert_eq!(transition.display_name(), "新场景");
    let motion = world.resource::<SceneMotionPreviewSource>();
    assert_eq!(motion.scene_id, next);
    assert_eq!(motion.path.to_string(), "scenes/TREE-NEW/scene.glb#SceneMotion");
    query(3, 2, next.as_str(), 2);
    let queued = reply(world, 3, 2, 2);
    assert!(queued["version"].is_null() && queued["rows"].is_null());

    world.run_schedule(StateTransition);
    assert_eq!(*world.resource::<State<ScenePhase>>().get(), ScenePhase::Loading);
    query(4, 2, next.as_str(), 2);
    let loading = reply(world, 4, 2, 2);
    assert!(loading["version"].is_null() && loading["rows"].is_null());

    world.despawn(old_camera);
    let camera = world.spawn((Name::new("新场景相机"), Camera3d::default())).id();
    complete_scene(world, &next);
    query(5, 2, next.as_str(), 2);
    let active = reply(world, 5, 2, 2);
    assert!(active["version"].is_u64());
    assert_eq!(active["rows"][0]["index"], camera.index_u32());
    assert_eq!(active["rows"][0]["name"], "新场景相机");
}

#[test]
fn returning_to_edit_releases_the_game_cursor_and_clears_pressed_inputs() {
    use bevy::window::{CursorGrabMode, CursorOptions, PrimaryWindow};
    let mut world = World::new();
    let mut keys = ButtonInput::<KeyCode>::default();
    keys.press(KeyCode::KeyW);
    let mut buttons = ButtonInput::<MouseButton>::default();
    buttons.press(MouseButton::Left);
    world.insert_resource(keys);
    world.insert_resource(buttons);
    let cursor = world
        .spawn((
            PrimaryWindow,
            CursorOptions {
                grab_mode: CursorGrabMode::Locked,
                visible: false,
                ..default()
            },
        ))
        .id();
    super::systems::reset_mode_input(&mut world, Mode::Editing);
    let cursor = world.get::<CursorOptions>(cursor).unwrap();
    assert_eq!(cursor.grab_mode, CursorGrabMode::None);
    assert!(cursor.visible);
    assert!(
        !world
            .resource::<ButtonInput<KeyCode>>()
            .pressed(KeyCode::KeyW)
    );
    assert!(
        !world
            .resource::<ButtonInput<MouseButton>>()
            .pressed(MouseButton::Left)
    );
}

#[test]
fn the_first_gameplay_update_observes_the_restored_game_camera() {
    use feathrise_scene_core::view::PrimarySceneView;
    #[derive(Resource)]
    struct SavedCamera(Entity, Transform, Projection);
    fn resume(world: &mut World) {
        let saved = world.remove_resource::<SavedCamera>().unwrap();
        super::systems::restore_game_camera(world, Some(&(saved.0, saved.1, saved.2)));
        world.resource_mut::<EmbeddedProjectState>().mode = Mode::Playing;
    }
    fn gameplay(mut cameras: Query<(&mut Transform, &mut Projection), With<PrimarySceneView>>) {
        let (mut transform, mut projection) = cameras.single_mut().unwrap();
        assert_eq!(transform.translation, Vec3::new(4., 5., 6.));
        let Projection::Perspective(perspective) = &mut *projection else {
            panic!("首帧玩法不能继续使用作者正交投影");
        };
        assert_eq!(perspective.fov, 0.8);
        transform.translation.x += 2.;
        perspective.fov = 1.1;
    }
    let mut app = App::new();
    app.insert_resource(EmbeddedProjectState { mode: Mode::Editing, world_id: 7, revision: 3, transitioning: false });
    let entity = app.world_mut().spawn((PrimarySceneView,
        Transform::from_xyz(-10., 20., 30.),
        Projection::Orthographic(OrthographicProjection::default_3d()),
    )).id();
    app.insert_resource(SavedCamera(entity, Transform::from_xyz(4., 5., 6.),
        Projection::Perspective(PerspectiveProjection { fov: 0.8, ..default() })))
        .add_systems(Update, resume.before(ProjectGameplay))
        .add_systems(Update, gameplay.in_set(ProjectGameplay));
    super::install(&mut app);
    app.update();
    assert_eq!(app.world().get::<Transform>(entity).unwrap().translation.x, 6.);
    let Projection::Perspective(projection) = app.world().get::<Projection>(entity).unwrap() else {
        panic!("玩法投影必须保留");
    };
    assert_eq!(projection.fov, 1.1);
}

#[test]
fn restoring_a_removed_game_camera_does_not_overwrite_the_new_scene_camera() {
    use feathrise_scene_core::view::PrimarySceneView;
    let mut world = World::new();
    let old = world.spawn((PrimarySceneView, Transform::IDENTITY,
        Projection::Perspective(PerspectiveProjection::default()))).id();
    let saved = (old, Transform::from_xyz(5., 6., 7.),
        Projection::Perspective(PerspectiveProjection::default()));
    world.despawn(old);
    let current = world.spawn((PrimarySceneView, Transform::from_xyz(10., 20., 30.),
        Projection::Orthographic(OrthographicProjection::default_3d()))).id();
    super::systems::restore_game_camera(&mut world, Some(&saved));
    assert_eq!(world.get::<Transform>(current).unwrap().translation, Vec3::new(10., 20., 30.));
    assert!(matches!(world.get::<Projection>(current), Some(Projection::Orthographic(_))));
}

#[test]
fn live_height_handback_preserves_shared_pages_and_rejects_old_scene_results() {
    use feathrise_scene_content::{ActiveDynamicScene, SceneId, SparseHeightLiveOverride,
        SparseHeightSpec, SparseHeightTile, SparseHeightTileKey};
    let map = SceneId::parse("MAP-height-source").unwrap();
    let other = SceneId::parse("MAP-height-next").unwrap();
    let mut world = World::new();
    let mut active = ActiveDynamicScene::default(); active.select(map.clone());
    world.insert_resource(active);
    let spec = SparseHeightSpec::new([-512.0;2], [512.0;2], 0.125, -8.0, 16.0).unwrap();
    let key = SparseHeightTileKey { x:3, z:5 };
    let tile = Arc::new(SparseHeightTile::blank(&spec, key).unwrap());
    let initial = super::systems::next_height_source_revision().unwrap();
    let mut source = SparseHeightLiveOverride::default(); source.retarget(Some(map.clone()),initial);
    source.publish_tiles(&map,initial,[tile.clone()]).unwrap();
    world.insert_resource(source);
    let mut prepared = super::systems::height_preview_source(&world,&map,None).unwrap();
    let live = super::systems::next_height_source_revision().unwrap();
    prepared.retarget(Some(map.clone()), live);
    let previous = super::systems::publish_height_preview(&mut world,&map,None,prepared.clone()).unwrap().unwrap();
    assert_eq!(previous.revision(),initial);
    assert!(Arc::ptr_eq(world.resource::<SparseHeightLiveOverride>().tile(key).unwrap(), &tile));
    assert!(super::systems::publish_height_preview(&mut world,&map,None,previous).is_err());
    let complete = super::systems::next_height_source_revision().unwrap();
    assert!(complete > live, "完整来源不能与上一个实时页版本碰撞");
    prepared.retarget(Some(map.clone()), complete);
    world.resource_mut::<ActiveDynamicScene>().select(other);
    assert!(super::systems::publish_height_preview(&mut world,&map,None,prepared).is_err());
    assert_eq!(world.resource::<SparseHeightLiveOverride>().revision(),live);
}

#[test]
fn an_asset_reader_never_combines_bytes_from_two_publications() {
    let store = AssetOverlay::default();
    let path = "scenes/TEST/map.json".to_owned();
    let publish = |bytes: &[u8]| Publication {
        files: Arc::new(Files::from([(path.clone(), Arc::new(bytes.to_vec()))])),
        reads: Arc::new(BTreeMap::from([(path.clone(), SourceEvidence::default())])),
    };
    let first = publish(b"first-complete");
    let evidence = first.reads.clone();
    assert!(store.publish(first).is_ok());
    assert!(!evidence[&path].read.load(Ordering::Acquire));
    let mut reader = store.read(Path::new(&path)).unwrap();
    assert!(evidence[&path].read.load(Ordering::Acquire));
    assert!(store.publish(publish(b"second-complete")).is_ok());
    block_on(async {
        let mut old = Vec::new();
        reader.read_to_end(&mut old).await.unwrap();
        assert_eq!(old, b"first-complete");
        let mut new = Vec::new();
        store
            .read(Path::new(&path))
            .unwrap()
            .read_to_end(&mut new)
            .await
            .unwrap();
        assert_eq!(new, b"second-complete");
    });
}

#[test]
fn reading_a_new_source_does_not_mean_production_assets_adopted_it() {
    let source = SourceEvidence::default();
    super::source_readiness::record_applied(&source);
    assert!(
        !super::source_readiness::adopted(&source),
        "旧资产事件不能采用未读取的新正文"
    );
    source.read.store(true, Ordering::Release);
    assert!(
        !super::source_readiness::adopted(&source),
        "打开新正文不能复用旧 Loaded 状态"
    );
    super::source_readiness::record_applied(&source);
    assert!(super::source_readiness::adopted(&source));
    assert!(
        !super::source_readiness::adopted(&SourceEvidence::default()),
        "下一版本必须重新取证"
    );
}

#[test]
fn utf8_bom_catalog_is_merged_into_an_embedded_snapshot_without_writing_to_disk() {
    use crate::project::startup::tests::Fixture;
    use feathrise_scene_content::{
        SCENE_CATALOG_ASSET_PATH, SceneCatalogAsset, SceneManifestAsset, ScenePlacementsAsset,
        ScenePortalsAsset,
        authoring_io::read_json_file,
    };
    use std::fs;

    let fixture = Fixture::new();
    let project = &fixture.0;
    let root = project.asset_root();
    let path = root.join(SCENE_CATALOG_ASSET_PATH);
    let mut catalog: SceneCatalogAsset = read_json_file(&path).unwrap();
    catalog.scenes[0].placements_glb = true;
    let mut saved_bytes = b"\xEF\xBB\xBF".to_vec();
    serde_json::to_writer(&mut saved_bytes, &catalog).unwrap();
    fs::write(&path, &saved_bytes).unwrap();

    let mut entry = catalog.scenes[0].clone();
    let scene_glb = entry.placements_path();
    let mut manifest: SceneManifestAsset = read_json_file(&root.join(entry.manifest_path())).unwrap();
    // 工程 3D 覆盖当前草稿的摆放，动画仍来自磁盘目录登记的主 GLB。
    entry.placements_glb = false;
    entry.display_name = "未保存场景名".into();
    manifest.display_name = entry.display_name.clone();
    let payload = serde_json::to_vec(&serde_json::json!({
        "entry": entry,
        "manifest": manifest,
        "placements": ScenePlacementsAsset { scene_id: entry.id.clone(), ..Default::default() },
        "portals": ScenePortalsAsset { scene_id: entry.id.clone(), ..Default::default() },
    }))
    .unwrap();

    let prepared =
        super::snapshot::prepare(&payload, entry.id.as_str(), 1, 1, project, &Files::new(), 1)
            .unwrap();
    let adopted: SceneCatalogAsset =
        serde_json::from_slice(&prepared.files[SCENE_CATALOG_ASSET_PATH]).unwrap();
    assert_eq!(adopted.scenes.len(), catalog.scenes.len());
    assert_eq!(adopted.scenes[0].display_name, entry.display_name);
    assert_eq!(adopted.scenes[1].id, catalog.scenes[1].id);
    let motion = prepared.scene_motion.unwrap();
    assert_eq!(motion.scene_id, entry.id);
    assert_eq!(motion.path.path(), Path::new(&scene_glb));
    assert_eq!(fs::read(&path).unwrap(), saved_bytes);
}

#[test]
fn removed_draft_assets_reload_but_cannot_block_the_new_scene_forever() {
    let unchanged = Arc::new(vec![1]);
    let previous = Files::from([
        ("same.json".into(), unchanged.clone()),
        ("old-unsaved.glb".into(), Arc::new(vec![2])),
    ]);
    let current = Files::from([
        ("same.json".into(), unchanged),
        ("new.glb".into(), Arc::new(vec![3])),
    ]);
    let (ready, reload) = super::snapshot::changed_paths(&current, &previous);
    assert_eq!(ready, vec!["new.glb"]);
    assert_eq!(reload, vec!["new.glb", "old-unsaved.glb"]);
}

#[test]
fn asset_publication_yields_to_a_reader_and_rejects_path_escapes() {
    let store = AssetOverlay::default();
    let lock = store.0.lock().unwrap();
    assert!(store.publish(Publication::default()).is_err());
    drop(lock);
    assert!(store.publish(Publication::default()).is_ok());
    for path in [
        "../other/map.json",
        "C:/other/a.glb",
        "scenes/./x",
        "scenes//x",
        "root1://x",
        "scenes/x.glb#Scene0",
        "scenes\\x",
    ] {
        assert!(!valid_path(path), "{path}");
    }
    assert!(valid_path("scenes/当前图/terrain.glb"));
    assert!(valid_path("scenes/当前#图/terrain#青.glb"));
    assert!(!valid_path("scenes/当前#图/terrain#青.glb#Scene0"));
}
