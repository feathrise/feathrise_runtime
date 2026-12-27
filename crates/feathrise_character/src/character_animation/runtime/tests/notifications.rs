//! 从内存资产源真实解码 GLB，经过 SDK 图准备、动作播放、暂停和换绑后检查 Bevy 消息。

use super::*;
use crate::character_animation::{AnimationEventPhase::*, State};
use serde_json::json;

fn fixture(events: bool, blend_space: bool) -> (App, Entity, Entity) {
    fixture_with_markers(events, blend_space, &[], false)
}

fn fixture_with_markers(events: bool, blend_space: bool, extra: &[serde_json::Value], sync: bool) -> (App, Entity, Entity) {
    configured(events, blend_space, extra, sync, |_, _| {})
}

fn configured(events: bool, blend_space: bool, extra: &[serde_json::Value], sync: bool,
    configure: impl FnOnce(&mut ControllerDefinition, &mut Vec<(LayerKind, String)>)) -> (App, Entity, Entity) {
    let binary: Vec<u8> = [0.0_f32, 0.5, 0., 0., 0., 1., 0., 0.].into_iter().flat_map(f32::to_le_bytes).collect();
    let mut document = json!({
        "asset":{"version":"2.0"}, "scene":0, "scenes":[{"nodes":[0]}],
        "nodes":[{"name":"Rig","children":[1]},{"name":"Bone"}],
        "buffers":[{"byteLength":binary.len()}],
        "bufferViews":[{"buffer":0,"byteLength":8},{"buffer":0,"byteOffset":8,"byteLength":24}],
        "accessors":[{"bufferView":0,"componentType":5126,"count":2,"type":"SCALAR","min":[0],"max":[0.5]},
                     {"bufferView":1,"componentType":5126,"count":2,"type":"VEC3"}],
        "animations":[{"name":"motion", "samplers":[{"input":0,"output":1}],
            "channels":[{"sampler":0,"target":{"node":1,"path":"translation"}}],
            "extras":{"feathrise_duration":1.0, "feathriseEvents":[
                {"start":0.25,"name":"脚步","params":{"foot":"L"}},
                {"start":0.125,"end":0.5,"name":"拖尾"},
                {"start":0.0,"name":"起点"},{"start":1.0,"name":"末帧"}
            ]}}]
    });
    document["animations"][0]["extras"]["feathriseEvents"].as_array_mut().unwrap().extend_from_slice(extra);
    if !events {
        document["animations"][0]["extras"].as_object_mut().unwrap().remove("feathriseEvents");
    }
    let (mut app, model) = fixtures::load_glb(document, binary);
    let generation = app.world().resource::<Preparation>().source_revision(model.id());
    let mut definition = ControllerDefinition::empty();
    definition.layers.push(Layer { kind: LayerKind::Base, initial: "walk".into(), transitions: Vec::new(), states: vec![State {
        id: "walk".into(), name: "走".into(), clip: Some(ClipRef { path: "motion.glb".into(), name: "motion".into() }),
        mask: Mask::FullBody, looping: true, position: [0.; 2],
    }]});
    if blend_space {
        let mut run = definition.layers[0].states[0].clone();
        run.id = "run".into();
        run.name = "跑".into();
        run.mask = Mask::UpperBody; // 默认形成上下半身两个区域，但混合规则对两个区域都用同一组成员。
        definition.layers[0].states.push(run);
        definition.parameters.push(Parameter { id: "speed".into(), name: "速度".into(), default: Value::Float(0.) });
        definition.groups.push(StateGroup {
            id: "move".into(), name: "移动".into(), layer: LayerKind::Base,
            blend_space: Some(BlendSpace1D { parameter: "speed".into(), thresholds: vec![0., 1.], ..default() }),
            members: ["walk", "run"].map(|state| GroupMember {
                layer: LayerKind::Base, state: state.into(), mask: GroupMask::FullBody,
                weight: 1., blend: GroupBlend::Blend, looping: true,
            }).to_vec(),
        });
    }
    if sync {
        definition.parameters[0].default = Value::Float(2.);
        definition.parameters.push(Parameter { id: "heading".into(), name: "方向".into(), default: Value::Float(0.) });
        let axis = definition.groups[0].blend_space.as_mut().unwrap();
        axis.thresholds = vec![2., 6.];
        axis.direction = Some(DirectionAxis { parameter: "heading".into(), degrees: vec![0., 0.] });
        axis.sync = Some(FootSync { group: "gait".into(), markers: vec![
            Some(FootMarkers { left: 0.125, right: 0.625 }),
            Some(FootMarkers { left: 0.75, right: 0.25 }),
        ] });
    }
    let world = app.world_mut();
    let player = world.spawn((Name::new("Rig"), AnimationPlayer::default())).id();
    let target: AnimationTargetId = ["Rig", "Bone"].into_iter().collect();
    world.spawn((Name::new("Bone"), ChildOf(player), Transform::IDENTITY, AnimatedBy(player), target));
    let spine: AnimationTargetId = ["Rig", "Spine"].into_iter().collect();
    world.spawn((Name::new("Spine"), ChildOf(player), Transform::IDENTITY, AnimatedBy(player), spine));
    let mut overlays = if blend_space { vec![(LayerKind::Base, "run".into())] } else { Vec::new() };
    configure(&mut definition, &mut overlays);
    let actor = fixtures::bind(&mut app, player, definition, &overlays);
    assert_eq!(app.world().resource::<Preparation>().source_revision(model.id()), generation,
        "控制器绑定同一个已加载模型时意外触发了热更新");
    (app, actor, player)
}

fn take(app: &mut App) -> Vec<AnimationEventNotification> {
    app.world_mut().resource_mut::<Messages<AnimationEventNotification>>().drain().collect()
}

#[test]
fn blend_graph_default_and_shared_channels_tick_and_emit_once_per_state() {
    use crate::character_animation::{BlendBinding, BlendOp, blend_graph::tests::graph};
    for (shared, preview) in [(false, false), (false, true), (true, false)] {
        let (mut app, actor, player) = configured(true, true, &[], false, |doc, overlays| {
            let layer = LayerKind::Base;
            let leaf = |state: &str| BlendOp::Member { layer, state: state.into() };
            let mut root = graph("root", leaf(if shared { "run" } else { "walk" }), leaf("run"));
            root.bindings.push(BlendBinding { layer, rule: "move".into() });
            root.nodes[2].op = BlendOp::Mix { blend: GroupBlend::Add, factor: 0.25 };
            doc.blend_graphs.push(root);
            let rule = &mut doc.groups[0];
            rule.blend_space = None;
            rule.members.reverse();
            // 同一 GLB 的 run 只提供增量，后加入的 walk 静态权重为零，却负责默认底姿势。
            if shared { rule.members.truncate(1); } else { rule.members[1].weight = 0.; }
            doc.layers[0].states[1].mask = Mask::FullBody;
            doc.layers[0].initial = if preview { "run" } else { "move" }.into();
            if preview { overlays[0].1 = "walk".into(); } else { overlays.clear(); }
        });
        let mut steps = Vec::new();
        for _ in 0..4 {
            app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().step(0.125);
            app.update();
            for event in take(&mut app).into_iter().filter(|event| event.marker.name == "脚步") {
                steps.push(event.state.to_string());
            }
        }
        steps.sort();
        if shared { assert_eq!(steps, ["run"]); } else { assert_eq!(steps, ["run", "walk"]); }
        let active = app.world().get::<Active>(actor).unwrap();
        let player = app.world().get::<AnimationPlayer>(player).unwrap();
        let status = app.world().get::<ControllerStatus>(actor).unwrap();
        assert_eq!(status.active_mixing_rule_indices, [0]);
        assert_eq!(status.members.len(), steps.len());
        assert!(status.members.iter().all(|member| member.seconds >= 0.375));
        for part in active.prepared.mixing.rule_points() {
            assert_eq!(part.extra.is_some(), shared);
            for (node, weight, additive) in part.channels() {
                let event = &active.prepared.events[&node];
                assert_eq!(event.state.as_ref(), "run");
                assert_eq!(weight, if additive { 0.25 } else { 1. });
                assert_eq!(player.animation(node).unwrap().weight(), weight);
            }
        }
    }
}

#[test]
fn paused_host_window_follows_its_base_graph_revision_only() {
    let (mut app, actor, player) = fixture(true, false);
    let mut clip = AnimationClip::default();
    clip.set_duration(1.);
    let clip = app.world_mut().resource_mut::<Assets<AnimationClip>>().add(clip);
    let mut graph = AnimationGraph::new();
    let node = graph.add_clip(clip, 1., graph.root);
    let base = app.world_mut().resource_mut::<Assets<AnimationGraph>>().add(graph);
    let rebuild = |app: &mut App| {
        let old = app.world().get::<AnimationGraphHandle>(player).unwrap().0.id();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
        while app.world().get::<AnimationGraphHandle>(player).is_none_or(|g| g.0.id() == old) {
            app.update();
            assert!(std::time::Instant::now() < deadline);
            std::thread::yield_now();
        }
    };
    app.world_mut().get_mut::<ControllerBinding>(actor).unwrap().base_graph = Some(base.clone());
    rebuild(&mut app);
    app.world_mut().entity_mut(actor).insert(ControllerAction {
        window: Some(ActionWindow { id: 3, node, seconds: 0.375, upper_body_only: false, blend_in: 0., blend_out: 0. }),
        allow_adoption: true,
    });
    app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().step(0.125);
    app.update();
    let seek = |app: &App| app.world().get::<AnimationPlayer>(player).unwrap().animation(node).map(|a| a.seek_time());
    assert_eq!(seek(&app), Some(0.375));
    // 只更换主体动作来源，暂停中的技能没有新一步来重发条块。
    let source = app.world().get::<Active>(actor).unwrap().key.sources[0].0;
    app.world_mut().write_message(AssetEvent::<Gltf>::Modified { id: source });
    rebuild(&mut app);
    assert_eq!(seek(&app), Some(0.375));
    app.world_mut().write_message(AssetEvent::<AnimationGraph>::Modified { id: base.id() });
    rebuild(&mut app);
    assert_eq!(seek(&app), None, "基图自身换代后不能沿用旧技能节点");
}

#[test]
fn paused_draft_reopens_only_live_intervals_on_the_same_action_window() {
    let (mut app, actor, _) = configured(true, false, &[], false, |doc, _| {
        let mut upper = doc.layers[0].states[0].clone();
        upper.id = "upper".into();
        doc.layers.push(Layer { kind: LayerKind::Action, initial: "upper".into(),
            states: vec![upper], transitions: Vec::new() });
    });
    let sample = |app: &mut App, id, seconds| {
        let mut inputs = app.world_mut().get_mut::<ControllerInputs>(actor).unwrap();
        inputs.set_action_window(Some(ActionStateWindow { id, state: "upper".into(), seconds,
            playback_rate: 1., blend_in: 0., blend_out: 0. }));
        inputs.step(0.0625);
        app.update();
        take(app).into_iter().filter(|e| e.window_id == Some(id))
            .map(|e| (e.phase, e.marker_index)).collect::<Vec<_>>()
    };
    let opening = [(Point, 2), (Begin, 1), (Point, 0)];
    assert_eq!(sample(&mut app, 7, 0.375), opening);
    let active = app.world().get::<Active>(actor).unwrap();
    let before = active.prepared.graph.clone();
    let doc = (*active.prepared.compiled.authored).clone();
    let replacement = app.world_mut().resource_mut::<Assets<ControllerAsset>>().add(ControllerAsset::new(doc).unwrap());
    app.world_mut().get_mut::<ControllerBinding>(actor).unwrap().controller = replacement;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    while app.world().get::<Active>(actor).unwrap().prepared.graph == before {
        app.update();
        assert!(std::time::Instant::now() < deadline);
        std::thread::yield_now();
    }
    assert_eq!(take(&mut app).iter().filter(|e| e.window_id == Some(7)).map(|e| e.phase).collect::<Vec<_>>(), [Interrupted]);
    assert_eq!(sample(&mut app, 7, 0.4375), [(Begin, 1)]);
    assert_eq!(sample(&mut app, 8, 0.375), opening);
}

#[test]
fn animation_events_real_glb_skip_wrap_pause_and_stop() {
    let (mut app, actor, player) = fixture(true, false);
    assert!(take(&mut app).is_empty());
    app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().step(0.375);
    app.update();
    let first = take(&mut app);
    assert_eq!(first.iter().map(|e| (e.phase, e.marker_index)).collect::<Vec<_>>(), [(Point, 2), (Begin, 1), (Point, 0)]);
    assert!(first.iter().all(|e| e.actor == actor && e.player == player && &*e.state == "walk" && !e.reverse));
    assert_eq!(first[2].marker.params["foot"], "L");
    app.update();
    assert!(take(&mut app).is_empty());
    app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().step(3.);
    app.update();
    let events = take(&mut app);
    assert_eq!(events.len(), 10);
    assert_eq!((events[0].phase, events[1].marker_index), (End, 3));
    assert!(events[2..7].iter().all(|e| e.cycle == 1 && e.repetitions == 2));
    assert_eq!(events[7].cycle, 3);
    stop_controller_playback(app.world_mut(), actor, player).unwrap();
    let stopped = take(&mut app);
    assert_eq!(stopped.len(), 1);
    assert_eq!(stopped[0].phase, Interrupted);
    app.update();
    assert!(take(&mut app).is_empty());
}

#[test]
fn animation_events_close_once_when_cinematic_takes_over_or_actor_despawns() {
    for takeover in [false, true] {
        let (mut app, actor, player) = fixture(true, false);
        app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().step(0.375);
        app.update();
        assert!(take(&mut app).iter().any(|event| event.phase == Begin));

        // 演出接管和对象销毁都能结束动作，同一条拖尾区间只能收到一次中断。
        if takeover {
            app.world_mut().entity_mut(actor).insert(CinematicAnimationOwner);
        } else {
            app.world_mut().entity_mut(actor).despawn();
        }
        let closed = take(&mut app);
        assert_eq!(closed.len(), 1);
        assert_eq!((closed[0].actor, closed[0].player, closed[0].phase), (actor, player, Interrupted));
        if takeover {
            app.world_mut().entity_mut(actor).despawn();
        }
        app.update();
        assert!(take(&mut app).is_empty());
    }
}

#[test]
fn animation_events_reverse_restart_and_remove() {
    let (mut app, actor, _) = fixture(true, false);
    let step = |app: &mut App, id, seconds| {
        let mut inputs = app.world_mut().get_mut::<ControllerInputs>(actor).unwrap();
        inputs.set_member_windows(&[(LayerKind::Base, ActionStateWindow {
            id, state: "walk".into(), seconds, playback_rate: 1., blend_in: 0., blend_out: 0.,
        })]);
        inputs.step(0.1);
        app.update();
        take(app)
    };
    let forward = step(&mut app, 7, 0.75);
    assert_eq!(forward.iter().map(|e| e.phase).collect::<Vec<_>>(), [Point, Begin, Point, End]);
    let reverse = step(&mut app, 7, 0.125);
    assert!(reverse.iter().all(|e| e.reverse && e.window_id == Some(7)));
    assert_eq!(reverse.iter().map(|e| e.phase).collect::<Vec<_>>(), [Begin, Point]);
    let replay = step(&mut app, 8, 0.375);
    assert_eq!(replay.iter().map(|e| e.phase).collect::<Vec<_>>(), [Interrupted, Point, Begin, Point]);
    app.world_mut().entity_mut(actor).remove::<ControllerBinding>();
    app.update();
    let removed = take(&mut app);
    assert_eq!(removed.len(), 1);
    assert_eq!((removed[0].phase, removed[0].window_id), (Interrupted, Some(8)));
}

#[test]
fn animation_events_reverse_exact_wrap_keeps_author_order_and_fires_end_once() {
    let (mut app, actor, _) = fixture_with_markers(true, false, &[
        json!({"start":0.25,"name":"脚步二"}), json!({"start":-0.0,"name":"起点二"}),
    ], false);
    let mut step = |seconds| {
        let mut inputs = app.world_mut().get_mut::<ControllerInputs>(actor).unwrap();
        inputs.set_member_windows(&[(LayerKind::Base, ActionStateWindow {
            id: 9, state: "walk".into(), seconds, playback_rate: 1., blend_in: 0., blend_out: 0.,
        })]);
        inputs.step(0.1);
        app.update();
        take(&mut app).into_iter().filter(|event| event.phase == Point)
            .map(|event| (event.cycle, event.marker_index, event.repetitions)).collect::<Vec<_>>()
    };
    assert_eq!(&step(4.375)[..2], &[(0, 2, 1), (0, 5, 1)]);
    // 从第 4 轮倒退，精确抵达第 1 轮起点。第 2、3 轮合并，作者同秒次序不变。
    assert_eq!(step(1.), [
        (4, 0, 1), (4, 4, 1), (4, 2, 1), (4, 5, 1), (3, 3, 1),
        (3, 0, 2), (3, 4, 2), (3, 2, 2), (3, 5, 2), (2, 3, 2),
        (1, 0, 1), (1, 4, 1), (1, 2, 1), (1, 5, 1), (0, 3, 1),
    ]);
    assert!(step(0.875).is_empty());
    assert_eq!(step(1.), [(0, 3, 1), (1, 2, 1), (1, 5, 1)]);
}

#[test]
fn animation_events_member_fade_retains_window_until_interval_ends() {
    let (mut app, actor, _) = fixture(true, false);
    let mut input = app.world_mut().get_mut::<ControllerInputs>(actor).unwrap();
    input.set_member_windows(&[(LayerKind::Base, ActionStateWindow {
        id: 7, state: "walk".into(), seconds: 0.375, playback_rate: 1., blend_in: 0., blend_out: 0.5,
    })]);
    input.step(0.1);
    app.update();
    assert!(take(&mut app).iter().any(|e| e.phase == Begin && e.window_id == Some(7)));
    let mut input = app.world_mut().get_mut::<ControllerInputs>(actor).unwrap();
    input.set_member_windows(&[]);
    input.step(0.0625);
    app.update();
    assert!(take(&mut app).is_empty());
    app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().step(0.0625);
    app.update();
    let events = take(&mut app);
    assert_eq!(events.len(), 1);
    assert_eq!((events[0].phase, events[0].window_id), (End, Some(7)));
}

#[test]
fn animation_events_unmask_during_pause_does_not_replay_hidden_points() {
    let (mut app, actor, _) = fixture(true, true);
    app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().step(0.3125);
    app.update();
    assert!(take(&mut app).iter().all(|e| &*e.state == "walk"));
    // 速度变化只重绘姿势。恢复时跑步已在区间中，不能再听见遮罩期间的脚步与零秒点。
    app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().set_float("speed", 0.5);
    app.update();
    assert!(take(&mut app).is_empty());
    app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().step(0.0625);
    app.update();
    let events = take(&mut app);
    assert_eq!(events.len(), 1);
    assert_eq!((&*events[0].state, events[0].phase, events[0].marker_index), ("run", Begin, 1));
}

#[test]
fn animation_events_legacy_clip_keeps_original_clock_and_sends_nothing() {
    let (mut app, actor, player) = fixture(false, false);
    app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().step(0.625);
    app.update();
    assert!(take(&mut app).is_empty());
    let animation = app.world().get::<AnimationPlayer>(player).unwrap().playing_animations().next().unwrap().1;
    assert_eq!(animation.seek_time(), 0.125);
}

#[test]
fn animation_events_follow_real_blend_weight_per_state_not_per_region_or_clip() {
    let (mut app, actor, _) = fixture(true, true);
    let tick = |app: &mut App, speed, step| {
        let mut inputs = app.world_mut().get_mut::<ControllerInputs>(actor).unwrap();
        inputs.set_float("speed", speed);
        inputs.step(step);
        app.update();
        take(app).into_iter().map(|event| (event.state.to_string(), event.phase, event.marker_index)).collect::<Vec<_>>()
    };
    // 同一 GLB、同一片段、同一帧由两个状态各自上报一次，而不是按两个骨骼区域重复触发。
    assert_eq!(tick(&mut app, 0.5, 0.1875), [
        ("walk".into(), Point, 2), ("walk".into(), Begin, 1),
        ("run".into(), Point, 2), ("run".into(), Begin, 1),
    ]);
    assert_eq!(app.world().get::<ControllerStatus>(actor).unwrap().blend_samples.len(), 4);
    // 走的时钟经过 0.25 时权重为零，只收尾。恢复时没有补发离场期间的脚步。
    assert_eq!(tick(&mut app, 1., 0.125), [("walk".into(), Interrupted, 1), ("run".into(), Point, 0)]);
    assert_eq!(tick(&mut app, 0.5, 0.125), [("walk".into(), Begin, 1)]);
    assert_eq!(tick(&mut app, 0.5, 0.125), [("walk".into(), End, 1), ("run".into(), End, 1)]);
}

#[test]
fn directional_contacts_do_not_replay_offsets_or_duplicate_wraps_and_interruptions() {
    let (mut app, actor, player) = fixture_with_markers(true, true, &[json!({"start":0.125,"name":"左脚"})], true);
    app.update();
    assert!(take(&mut app).is_empty());
    let tick = |app: &mut App, speed, dt| {
        let mut inputs = app.world_mut().get_mut::<ControllerInputs>(actor).unwrap();
        inputs.set_float("speed", speed);
        inputs.step(dt);
        app.update();
        take(app)
    };
    // 暂停准备已对齐到 0.125。首次真实推进交付同刻的左脚和随后 0.25 的脚步，不补发起点。
    let first = tick(&mut app, 2., 0.1875);
    assert_eq!(first.iter().map(|e| (e.phase, e.marker_index)).collect::<Vec<_>>(), [(Begin, 1), (Point, 4), (Point, 0)]);
    app.update();
    assert!(take(&mut app).is_empty());
    // 跑步从 0.9375 跨过零点。两个骨骼区域共用一个游标，离场区间也只结清一次。
    let switched = tick(&mut app, 6., 0.125);
    assert_eq!(switched.iter().map(|e| (&*e.state, e.phase, e.marker_index)).collect::<Vec<_>>(),
        [("walk", Interrupted, 1), ("run", Point, 3), ("run", Point, 2)]);
    let jumped = tick(&mut app, 6., 3.25);
    assert!(jumped.iter().all(|e| !e.reverse && &*e.state == "run"));
    assert_eq!(jumped.iter().filter(|e| e.marker_index == 0).map(|e| e.repetitions).sum::<u64>(), 4);
    assert!(jumped.iter().any(|e| e.repetitions == 2));
    // 走路重入只消费本帧 0.6875 → 1.25。跑步区间中断一次，不补发走路失去权重期间的轮次。
    let resumed = tick(&mut app, 2., 0.5625);
    assert_eq!(resumed.iter().map(|e| (&*e.state, e.phase, e.marker_index)).collect::<Vec<_>>(), [
        ("run", Interrupted, 1), ("walk", Point, 3), ("walk", Point, 2),
        ("walk", Begin, 1), ("walk", Point, 4), ("walk", Point, 0),
    ]);
    stop_controller_playback(app.world_mut(), actor, player).unwrap();
    let stopped = take(&mut app);
    assert_eq!(stopped.iter().map(|e| (e.phase, e.marker_index)).collect::<Vec<_>>(), [(Interrupted, 1)]);
    app.update();
    assert!(take(&mut app).is_empty());
}
