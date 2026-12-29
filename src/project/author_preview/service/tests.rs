//! 无GPU回归验证真实截图事件的所有权移动、迟到拒收、证据身份和非阻塞停止回执。
use super::*;

#[test]
fn preview_packets_keep_the_legacy_type_and_timeline() {
    use feathrise_editor_protocol::author_preview;
    use std::any::TypeId;
    assert_eq!(TypeId::of::<wire::Packet>(), TypeId::of::<author_preview::Packet>());
    let packet = wire::Packet {
        project: "sample".into(), session: 3, revision: 4, message: "timeline".into(),
        kind: "skill".into(), data: serde_json::json!({"sequence": 8, "cursor": 2.5, "playing": false}),
    };
    let mut bytes = Vec::new();
    wire::write(&mut bytes, &packet, &[]).unwrap();
    let (control, pixels) = author_preview::read(&mut bytes.as_slice()).unwrap().unwrap();
    assert_eq!(control.timeline(), Some((8, 2.5, false)));
    assert!(pixels.is_empty());
}

type Fixture = (
    App,
    async_channel::Sender<Packet>,
    mpsc::Receiver<Output>,
    async_channel::Sender<Result<(), String>>,
);

fn app() -> Fixture {
    let (input_tx, input) = async_channel::bounded(2);
    let (output, output_rx) = mpsc::sync_channel(2);
    let (writer_complete, writer_done) = async_channel::bounded(1);
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .init_resource::<AuthorRuntimePreviewStatus>()
        .init_resource::<AuthorRuntimePreviewEvidence>()
        .insert_resource(Target(Handle::default()))
        .insert_resource(Peer {
            input,
            output,
            writer_done,
            reader: None,
            writer: None,
            phase: Phase::Running,
            project: "fixture".into(),
            session: 7,
            revision: 1,
            kind: "fixture.preview".into(),
            timeline_sequence: 0,
            capture_floor: 0,
            error_sent: false,
            capture_pending: None,
            last_capture: Instant::now() - Duration::from_secs(1),
            camera: [0.67, 0.25, 6.5],
        })
        .add_systems(PreUpdate, receive)
        .add_systems(PostUpdate, capture);
    #[cfg(feature = "validation")]
    app.init_resource::<super::super::validation::Probe>();
    (app, input_tx, output_rx, writer_complete)
}

fn ready(app: &mut App) {
    let root = app.world_mut().spawn_empty().id();
    app.insert_resource(AuthorRuntimePreview {
        revision: 1,
        kind: "fixture.preview".into(),
        payload: serde_json::Value::Null,
    })
    .insert_resource(AuthorRuntimePreviewScene {
        revision: 1,
        kind: "fixture.preview".into(),
        root,
    })
    .insert_resource(AuthorRuntimePreviewStatus {
        revision: 1,
        kind: "fixture.preview".into(),
        ready: true,
        error: None,
    })
    .insert_resource(AuthorRuntimePreviewEvidence {
        revision: 1,
        kind: "fixture.preview".into(),
        data: serde_json::json!({"elapsed":0.5,"vfx_emitted":2}),
    });
}

fn screenshot(app: &mut App) -> (Entity, Image, usize) {
    let entity = app.world().resource::<Peer>().capture_pending.unwrap().0;
    let mut image = Image::new_target_texture(
        wire::WIDTH,
        wire::HEIGHT,
        TextureFormat::Rgba8UnormSrgb,
        None,
    );
    image.data = Some(vec![27; wire::MAX_PIXELS]);
    let address = image.data.as_ref().unwrap().as_ptr() as usize;
    (entity, image, address)
}

#[test]
fn completed_screenshot_moves_pixels_and_current_execution_evidence() {
    let (mut app, _input, output, _done) = app();
    ready(&mut app);
    app.update();
    let (entity, image, address) = screenshot(&mut app);
    app.world_mut()
        .trigger(ScreenshotCaptured { entity, image });
    let Output::Capture(packet, image) = output.try_recv().unwrap() else {
        panic!("必须是实际截图回传")
    };
    assert_eq!(
        image.data.as_ref().unwrap().as_ptr() as usize,
        address,
        "不得在主帧深拷贝像素"
    );
    assert_eq!(packet.data["vfx_emitted"], 2);
    assert!(app.world().resource::<Peer>().capture_pending.is_none());
}

#[test]
fn timeline_keeps_the_root_rejects_old_samples_and_expires_with_the_document() {
    let (mut app, input, output, _done) = app();
    ready(&mut app);
    app.update();
    let root = app.world().resource::<AuthorRuntimePreviewScene>().root;
    let (entity, image, _) = screenshot(&mut app);
    let control = |sequence: u64, cursor: f32| Packet {
        project: "fixture".into(), session: 7, revision: 1, kind: "fixture.preview".into(),
        message: "timeline".into(),
        data: serde_json::json!({"sequence":sequence,"cursor":cursor,"playing":false}),
    };
    input.try_send(control(3, 0.375)).unwrap();
    input.try_send(control(2, 1.)).unwrap();
    app.update();
    let clock = app.world().resource::<AuthorRuntimePreviewClock>();
    assert_eq!((clock.sequence, clock.cursor, clock.playing), (3, 0.375, false));
    assert_eq!(app.world().resource::<AuthorRuntimePreviewScene>().root, root);
    app.world_mut().trigger(ScreenshotCaptured { entity, image });
    assert!(output.try_recv().is_err(), "倒拖前的异步截图不得覆盖定位后的姿势");

    input.try_send(Packet {kind: "foreign".into(), ..control(4, 1.)}).unwrap();
    app.world_mut().resource_mut::<Peer>().last_capture = Instant::now() - Duration::from_secs(1);
    app.update();
    let (entity, image, _) = screenshot(&mut app);
    app.world_mut().trigger(ScreenshotCaptured { entity, image });
    let Output::Capture(packet, _) = output.try_recv().unwrap() else { panic!("缺少定位截图") };
    assert_eq!(packet.data["timeline_sequence"], 3);
    input.try_send(Packet {revision: 2, message: "preview".into(), ..control(5, 0.)}).unwrap();
    input.try_send(control(6, 3.)).unwrap();
    app.update();
    assert!(!app.world().contains_resource::<AuthorRuntimePreviewClock>());
}

#[test]
fn timeline_playback_does_not_starve_a_slower_gpu_and_clear_releases_the_clock() {
    let (mut app, input, output, _done) = app();
    ready(&mut app);
    let tick = |sequence: u64| Packet {
        project: "fixture".into(), session: 7, revision: 1, kind: "fixture.preview".into(),
        message: "timeline".into(),
        data: serde_json::json!({"sequence":sequence,"cursor":sequence as f32 / 10., "playing":true}),
    };
    input.try_send(tick(1)).unwrap();
    app.update();
    let (entity, image, _) = screenshot(&mut app);
    input.try_send(tick(2)).unwrap();
    input.try_send(tick(3)).unwrap();
    app.update();
    app.world_mut().trigger(ScreenshotCaptured { entity, image });
    let Output::Capture(packet, _) = output.try_recv().unwrap() else { panic!("连续播放缺帧") };
    assert_eq!(packet.data["timeline_sequence"], 1, "回读采用采集时的序号");
    assert_eq!(app.world().resource::<AuthorRuntimePreviewClock>().sequence, 3);
    input.try_send(Packet { revision: 2, message: "clear".into(), kind: String::new(), ..tick(4) }).unwrap();
    app.update();
    assert!(!app.world().contains_resource::<AuthorRuntimePreviewClock>());
    assert!(!app.world().contains_resource::<AuthorRuntimePreviewScene>());
}

#[test]
fn rewind_and_same_frame_resume_expire_earlier_screenshots() {
    let (mut app, input, output, _done) = app();
    ready(&mut app);
    let tick = |sequence: u64, cursor: f32, playing: bool| Packet {
        project: "fixture".into(), session: 7, revision: 1, kind: "fixture.preview".into(),
        message: "timeline".into(),
        data: serde_json::json!({"sequence":sequence,"cursor":cursor,"playing":playing}),
    };
    input.try_send(tick(1, 0.7, true)).unwrap();
    for (first, second, floor) in [
        (tick(2, 0.2, true), tick(3, 0.3, true), 2),
        (tick(4, 0.4, false), tick(5, 0.4, true), 5),
    ] {
        app.world_mut().resource_mut::<Peer>().last_capture = Instant::now() - Duration::from_secs(1);
        app.update();
        let (entity, image, _) = screenshot(&mut app);
        input.try_send(first).unwrap();
        input.try_send(second).unwrap();
        app.update();
        assert_eq!(app.world().resource::<Peer>().capture_floor, floor);
        app.world_mut().trigger(ScreenshotCaptured { entity, image });
        assert!(output.try_recv().is_err());
    }
}

#[test]
fn only_the_sdk_can_stamp_a_timeline_sequence_on_a_capture() {
    let domain = serde_json::json!({"elapsed":0.4,"timeline_sequence":5});
    let unbound = capture_evidence(Some(&domain), None, 0).unwrap();
    assert_eq!(unbound, serde_json::json!({"elapsed":0.4}));
    let bound = capture_evidence(Some(&domain), None, 7).unwrap();
    assert_eq!(bound["timeline_sequence"], 7);
}

#[test]
fn stale_gpu_callback_cannot_replace_new_kind_or_revision() {
    let (mut app, _input, output, _done) = app();
    ready(&mut app);
    app.update();
    let (entity, image, _) = screenshot(&mut app);
    {
        let mut peer = app.world_mut().resource_mut::<Peer>();
        peer.revision = 2;
        peer.kind = "another.preview".into();
    }
    app.world_mut()
        .trigger(ScreenshotCaptured { entity, image });
    assert!(output.try_recv().is_err());
    assert!(app.world().resource::<Peer>().capture_pending.is_none());
}

#[test]
fn same_revision_gpu_callback_rejects_a_replaced_scene_root() {
    let (mut app, _input, output, _done) = app();
    ready(&mut app);
    app.update();
    let (entity, image, _) = screenshot(&mut app);
    let other = app.world_mut().spawn_empty().id();
    app.world_mut()
        .resource_mut::<AuthorRuntimePreviewScene>()
        .root = other;
    app.world_mut()
        .trigger(ScreenshotCaptured { entity, image });
    assert!(output.try_recv().is_err());
    assert!(app.world().resource::<Peer>().capture_pending.is_none());
}

#[test]
fn not_ready_or_foreign_status_never_starts_gpu_capture() {
    let (mut app, _input, _output, _done) = app();
    ready(&mut app);
    app.world_mut()
        .resource_mut::<AuthorRuntimePreviewStatus>()
        .kind = "foreign".into();
    app.update();
    assert!(app.world().resource::<Peer>().capture_pending.is_none());
    {
        let mut state = app.world_mut().resource_mut::<AuthorRuntimePreviewStatus>();
        state.kind = "fixture.preview".into();
        state.ready = false;
    }
    app.update();
    assert!(app.world().resource::<Peer>().capture_pending.is_none());
}

fn stop() -> Packet {
    Packet {
        project: "fixture".into(),
        session: 7,
        revision: 1,
        message: "stop".into(),
        kind: String::new(),
        data: serde_json::Value::Null,
    }
}

#[test]
fn another_project_or_session_cannot_stop_or_replace_the_current_preview() {
    let (mut app, input, output, _done) = app();
    ready(&mut app);
    input.try_send(Packet { project: "old-project".into(), ..stop() }).unwrap();
    input.try_send(Packet {
        session: 6, revision: 2, message: "clear".into(), ..stop()
    }).unwrap();
    app.update();
    let (entity, image, _) = screenshot(&mut app);
    app.world_mut().trigger(ScreenshotCaptured { entity, image });
    let Output::Capture(packet, _) = output.try_recv().unwrap() else { panic!("当前预览被中断") };
    assert_eq!(packet.revision, 1);
    assert_eq!(packet.project, "fixture");
    assert_eq!(packet.session, 7);
    assert!(app.should_exit().is_none());
}

#[test]
fn rejected_preview_cannot_publish_an_older_capture_or_restart_until_the_next_request() {
    let (mut app, input, output, _done) = app();
    ready(&mut app);
    app.update();
    let (entity, image, _) = screenshot(&mut app);
    app.world_mut().resource_mut::<AuthorRuntimePreviewStatus>().error = Some("领域失败".into());
    app.update();
    let Output::Control(error) = output.try_recv().unwrap() else { panic!("缺少领域失败回执") };
    assert_eq!(error.message, "error");
    app.world_mut().resource_mut::<AuthorRuntimePreviewStatus>().error = None;
    app.world_mut().trigger(ScreenshotCaptured { entity, image });
    app.world_mut().resource_mut::<Peer>().last_capture = Instant::now() - Duration::from_secs(1);
    app.update();
    assert!(output.try_recv().is_err());
    assert!(app.world().resource::<Peer>().capture_pending.is_none());

    input.try_send(Packet {
        message: "preview".into(), revision: 2, kind: "fixture.preview".into(), ..stop()
    }).unwrap();
    app.update();
    assert_eq!(app.world().resource::<AuthorRuntimePreview>().revision, 2);
    assert!(!app.world().resource::<Peer>().error_sent);
}

#[test]
fn stopped_or_disconnected_writer_rejects_late_gpu_callbacks_on_the_exit_frame() {
    for flushed in [true, false] {
        let (mut app, input, output, done) = app();
        ready(&mut app);
        app.update();
        let (entity, image, _) = screenshot(&mut app);
        input.try_send(stop()).unwrap();
        app.update();
        let Output::Control(reply) = output.try_recv().unwrap() else { panic!("缺少停止回执") };
        assert_eq!(reply.message, "stopped");
        if flushed {
            done.try_send(Ok(())).unwrap();
        }
        drop(done);
        app.update();
        assert_eq!(app.should_exit(), Some(if flushed { AppExit::Success } else { AppExit::error() }));
        app.world_mut().trigger(ScreenshotCaptured { entity, image });
        assert!(output.try_recv().is_err());
        assert!(app.world().resource::<Peer>().capture_pending.is_none());
    }
}

#[test]
fn stop_retries_full_queue_and_exits_only_after_background_flush() {
    let (mut app, input, output, done) = app();
    ready(&mut app);
    let packet = stop();
    for _ in 0..2 {
        app.world()
            .resource::<Peer>()
            .output
            .try_send(Output::Control(packet.clone()))
            .unwrap();
    }
    input.try_send(packet).unwrap();
    input.close();
    app.update();
    assert!(
        app.should_exit().is_none(),
        "队列满时不能阻塞或丢停止回执后直接退出"
    );
    output.try_recv().unwrap();
    output.try_recv().unwrap();
    app.update();
    let Output::Control(stopped) = output.try_recv().unwrap() else {
        panic!("必须回复停止")
    };
    assert_eq!(stopped.message, "stopped");
    assert!(app.should_exit().is_none(), "入队不等于已写管道");
    done.try_send(Ok(())).unwrap();
    app.update();
    assert_eq!(app.should_exit(), Some(AppExit::Success));
    assert!(app.world().resource::<Peer>().capture_pending.is_none(), "退出帧不得再申请截图");
}

#[test]
fn finite_f64_camera_yaw_is_normalized_before_narrowing_to_f32() {
    let (mut app, input, _output, _done) = app();
    input
        .try_send(Packet {
            project: "fixture".into(),
            session: 7,
            revision: 1,
            message: "camera".into(),
            kind: String::new(),
            data: serde_json::json!({"yaw":1e300,"pitch":0.3,"distance":4.0}),
        })
        .unwrap();
    app.update();
    assert!(
        app.world()
            .resource::<Peer>()
            .camera
            .iter()
            .all(|value| value.is_finite())
    );
}

#[test]
fn animation_and_skill_render_evidence_share_the_wire_budget() {
    // 真实失败来自两份各自合规的证据合并；UUID与数字均取本协议的最大编码预算。
    let animation = serde_json::json!({
        "capture_frame":u32::MAX,"clip":"ffffffff-ffff-ffff-ffff-ffffffffffff",
        "current_pose_delta":1.0,"derived_clip":true,
        "graph":"ffffffff-ffff-ffff-ffff-ffffffffffff","kind":"rpg.skill.v1",
        "matched_targets":16,"maximum_pose_delta":1.0,"player":u64::MAX,"player_name":"Player",
        "pose_sample":{"baseline_rotation":[0.0,0.0,0.0,1.0],"baseline_translation":[0.0,0.0,0.0],
            "entity":u64::MAX,"rotation":[0.0,0.0,1.0,0.0],
            "target":"ffffffff-ffff-ffff-ffff-ffffffffffff","translation":[0.0,0.0,0.0]},
        "revision":u64::MAX,"root":u64::MAX,"samples":u64::MAX,"scan_complete":true,"seek":1.0,
        "source":"real-animation-player-graph-and-animated-targets"
    });
    let domain = serde_json::json!({"initialized":true,"elapsed":999.5,"completed":false,
        "root":u64::MAX,"playing":false,"animation_block":u64::MAX,"local_time":999.5,
        "hit_active":true,"tip_samples":u64::MAX,"weapon_mount":"Socket_RightHand",
        "weapon_request":"Socket_RightHand","trail_active":true,
        "vfx_emitted":u64::MAX,"vfx_render":{"root":u64::MAX,"ticket":u64::MAX,
            "frame":u32::MAX,"meshes":16}});
    let combined = capture_evidence(Some(&domain), Some(animation), u64::MAX).unwrap();
    assert_eq!(combined["timeline_sequence"], u64::MAX);
    assert!(wire::evidence_within_budget(&combined));
    assert_eq!(combined["vfx_render"]["meshes"], 16);
    assert_eq!(combined["animation_probe"]["matched_targets"], 16);
    let packet = Packet {
        project: "fixture".into(),
        session: 7,
        revision: 1,
        message: "frame".into(),
        kind: "rpg.skill.v1".into(),
        data: combined,
    };
    assert!(wire::write(&mut Vec::new(), &packet, &vec![0; wire::MAX_PIXELS]).is_ok());
}

#[test]
fn oversized_evidence_reports_current_request_error_without_terminating_preview() {
    let (mut app, _input, output, _done) = app();
    ready(&mut app);
    app.world_mut()
        .resource_mut::<AuthorRuntimePreviewEvidence>()
        .data = serde_json::json!({"too_large":"x".repeat(wire::MAX_EVIDENCE)});
    app.update();
    let Output::Control(packet) = output.try_recv().unwrap() else {
        panic!("超预算应回传请求错误")
    };
    assert_eq!(packet.message, "error");
    assert_eq!(packet.revision, 1);
    assert!(
        packet.data["message"]
            .as_str()
            .unwrap()
            .contains("证据超过")
    );
    assert!(app.should_exit().is_none());
    assert!(app.world().resource::<Peer>().capture_pending.is_none());
}
