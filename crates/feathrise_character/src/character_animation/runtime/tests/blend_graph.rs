//! 同一预备图分别走组 ID 点播和重开后的作者联播。只用现有角色夹具与 Bevy 真正写入的变换。
use super::*;
use crate::character_animation::{BlendBinding, BlendOp, blend_graph::tests::graph};

fn configure(doc: &mut ControllerDefinition, factor: f32) {
    let mut breath = doc.layers[0].states[0].clone();
    breath.id = "breath".into();
    breath.name = "呼吸增量".into();
    doc.layers[0].states.push(breath);
    let layer = LayerKind::Base;
    let member = |state: &str, mask, blend| GroupMember {
        layer, state: state.into(), mask, weight: 1., blend, looping: true,
    };
    doc.groups.push(StateGroup {
        layer, id: "ensemble".into(), name: "上下身叠加".into(), blend_space: None,
        members: vec![
            member("walk", GroupMask::LowerBody, GroupBlend::Blend),
            member("base-upper", GroupMask::UpperBody, GroupBlend::Blend),
            member("breath", GroupMask::UpperBody, GroupBlend::Add),
        ],
    });
    let leaf = |state: &str| BlendOp::Member { layer, state: state.into() };
    let body = graph("body", leaf("walk"), leaf("base-upper"));
    let mut root = graph("root", BlendOp::Subgraph { graph: "body".into() }, leaf("breath"));
    root.nodes[2].op = BlendOp::Mix { blend: GroupBlend::Add, factor };
    root.bindings.push(BlendBinding { layer, rule: "ensemble".into() });
    doc.blend_graphs = vec![root, body];
}

#[test]
fn paused_draft_maps_author_windows_by_state_instead_of_the_previous_node() {
    let (mut app, actor, _) = composition_fixture();
    let window = ActionStateWindow { id: 7, state: "upper".into(), seconds: 0.375,
        playback_rate: 1., blend_in: 0.2, blend_out: 0.2 };
    app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().set_action_window(Some(window));
    for _ in 0..2 { step_composition(&mut app, actor, None); }
    let old = app.world().get::<Active>(actor).unwrap();
    assert_eq!(old.action.status().unwrap().weight, 0.5);
    let (next, entity, _) = composition_fixture_with(|doc| doc.layers[1].states.swap(1, 2));
    let edited = next.world().get::<Active>(entity).unwrap();
    let adopted = Active::new(old.player, old.key.clone(), edited.prepared.clone(), Some(old));
    let node = adopted.prepared.states[1][2].normal.unwrap();
    assert_ne!(Some(node), old.prepared.states[1][1].normal);
    let sample = adopted.action.status().unwrap();
    assert_eq!((sample.seconds, sample.weight), (0.375, 0.5));
    assert_eq!(adopted.action.current.unwrap().1, node);
}

#[test]
fn first_binding_on_an_unused_group_preserves_the_unbound_groups_fade() {
    let fixture = |bind| composition_fixture_with(|doc| {
        directional_graph(doc, GroupBlend::Blend);
        let mut other = doc.groups[0].clone();
        other.id = "unused".into();
        other.members[0].state = "idle".into();
        doc.groups.push(other);
        let edge = &mut doc.layers[0].transitions[0];
        edge.exit_on_finish = false;
        edge.blend_seconds = 1.;
        if bind {
            doc.blend_graphs[0].bindings[0].rule = "unused".into();
            doc.blend_graphs[0].nodes[0].op = BlendOp::Member { layer: LayerKind::Base, state: "idle".into() };
        } else {
            doc.blend_graphs.clear();
        }
    });
    let (mut app, actor, _) = fixture(false);
    for target in ["move", "idle", "idle"] {
        let mut input = app.world_mut().get_mut::<ControllerInputs>(actor).unwrap();
        input.set_next(target);
        input.set_float("speed", 2.);
        input.step(0.25);
        app.update();
    }
    let old = app.world().get::<Active>(actor).unwrap();
    assert_eq!(old.clocks[0].weights.progress(), 0.25);
    let (next, entity, _) = fixture(true);
    let edited = next.world().get::<Active>(entity).unwrap();
    let adopted = Active::new(old.player, old.key.clone(), edited.prepared.clone(), Some(old));
    assert_eq!(adopted.clocks[0].weights.progress(), 0.25);
}

#[test]
fn editing_an_inactive_graph_keeps_the_other_layers_crossfade() {
    let (mut app, actor, _) = composition_fixture_with(|doc| configure(doc, 0.25));
    for target in ["upper", "lower", "lower"] {
        step_composition(&mut app, actor, Some(target));
    }
    let old = app.world().get::<Active>(actor).unwrap();
    assert_eq!(old.clocks[1].weights.progress(), 0.5);
    let (next, entity, _) = composition_fixture_with(|doc| configure(doc, 0.5));
    let edited = next.world().get::<Active>(entity).unwrap();
    let mut key = old.key.clone();
    key.revision = edited.key.revision;
    let adopted = Active::new(old.player, key, edited.prepared.clone(), Some(old));
    assert_eq!(adopted.clocks[1].weights.progress(), 0.5);
    assert_eq!(adopted.clocks[1].weights.weights(), old.clocks[1].weights.weights());
}

#[test]
fn blend_graph_game_and_reopened_preview_apply_the_same_additive_factor() {
    for (preview, factor) in [(false, 1.), (true, 1.), (false, 0.25), (true, 0.25)] {
        let (mut app, actor, bones) = composition_fixture_with(|doc| {
            configure(doc, factor);
            if preview { *doc = serde_json::from_slice(&serde_json::to_vec(doc).unwrap()).unwrap(); }
        });
        let mut input = app.world_mut().get_mut::<ControllerInputs>(actor).unwrap();
        if preview {
            input.set_preview_clock(true);
            input.set_preview_layer_stopped(LayerKind::Action, true);
            input.set_next("walk");
            input.set_overlays(&[(LayerKind::Base, "base-upper".into()), (LayerKind::Base, "breath".into())]);
        } else {
            input.set_next("ensemble");
        }
        for frame in 0..3 {
            app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().step(0.125);
            app.update();
            let status = app.world().get::<ControllerStatus>(actor).unwrap();
            assert_eq!(status.active_mixing_rule_indices, [0]);
            let seconds = |id: &str| status.members.iter().find(|s| s.kind == LayerKind::Base && s.state == id).unwrap().seconds;
            let (walk, breath) = (seconds("walk"), seconds("breath"));
            // 新加入的成员首帧从零开始，下一步才根据已有时钟推进。
            if frame > 0 { assert!(walk > 0. && breath > 0.); }
            // 两个状态引用同一随时间变化的 Y 曲线。下身独占，脊柱必须随图系数变化，不能只读始终为 1 的成员权重。
            assert_composition_pose(&app, bones, [Vec3::X * 4. + Vec3::Y * (breath * factor), Vec3::Y * walk]);
        }
    }
}

#[test]
fn blend_graph_single_member_preview_keeps_the_lower_body_mask_without_overlays() {
    let (mut app, actor, bones) = composition_fixture_with(|doc| {
        configure(doc, 1.);
        doc.groups[0].members.truncate(1);
        let leaf = || BlendOp::Member { layer: LayerKind::Base, state: "walk".into() };
        let mut solo = graph("solo", leaf(), leaf());
        solo.bindings = std::mem::take(&mut doc.blend_graphs[0].bindings);
        doc.blend_graphs = vec![solo];
    });
    let mut input = app.world_mut().get_mut::<ControllerInputs>(actor).unwrap();
    input.set_preview_clock(true);
    input.set_preview_layer_stopped(LayerKind::Action, true);
    input.set_next("ensemble");
    for _ in 0..2 { step_composition(&mut app, actor, None); }
    let status = app.world().get::<ControllerStatus>(actor).unwrap();
    assert_eq!(status.active_mixing_rule_indices, [0]);
    let walk = status.members.iter().find(|m| m.state == "walk").unwrap().seconds;
    assert!(walk > 0.);
    // 普通 walk 会同时抬起两个关节。只应在规则遮罩包含的腿上看见曲线。
    assert_composition_pose(&app, bones, [Vec3::ZERO, Vec3::Y * walk]);
}

fn directional_graph(doc: &mut ControllerDefinition, blend: GroupBlend) {
    *doc = serde_json::from_str(include_str!("directional.animation_controller.json")).unwrap();
    let layer = LayerKind::Base;
    let member = |state: &str| BlendOp::Member { layer, state: state.into() };
    let mut root = graph("stride", member("walk"), member("run"));
    root.bindings.push(BlendBinding { layer, rule: "move".into() });
    root.nodes[2].op = BlendOp::Mix { blend, factor: 0.25 };
    doc.blend_graphs.push(root);
    doc.layers[0].transitions[0].from = "move".into();
}

#[test]
fn blend_graph_scales_directional_neighbours_before_publishing_their_weights() {
    let (mut app, actor, _) = composition_fixture_with(|doc| directional_graph(doc, GroupBlend::Blend));
    let mut inputs = app.world_mut().get_mut::<ControllerInputs>(actor).unwrap();
    inputs.set_next("move");
    inputs.set_float("speed", 4.);
    step_composition(&mut app, actor, None);
    let samples = &app.world().get::<ControllerStatus>(actor).unwrap().blend_samples;
    assert!(!samples.is_empty());
    assert!(samples.iter().all(|s| !s.additive && s.weight == [0.75, 0.25][s.member]));
    assert!(samples.iter().any(|s| s.member == 0) && samples.iter().any(|s| s.member == 1));
}

#[test]
fn blend_graph_additive_idle_keeps_the_previous_support_phase() {
    let (mut app, actor, _) = composition_fixture_with(|doc| {
        directional_graph(doc, GroupBlend::Add);
        let axis = doc.groups[0].blend_space.as_mut().unwrap();
        axis.thresholds[1] = 0.;
        axis.sync.as_mut().unwrap().markers[1] = None;
    });
    app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().set_next("move");
    // 零速只采到增量端点。增量有自己的时钟，不能抹掉或推进走路的左右脚相位。
    for (speed, dt, phase) in [(2., 0.25, Some(0.25)), (0., 0.125, None), (2., 0.125, Some(0.375))] {
        let mut inputs = app.world_mut().get_mut::<ControllerInputs>(actor).unwrap();
        inputs.set_float("speed", speed);
        inputs.step(dt);
        app.update();
        let samples = &app.world().get::<ControllerStatus>(actor).unwrap().blend_samples;
        assert!(!samples.is_empty());
        for sample in samples {
            assert_eq!(sample.additive, speed == 0.);
            assert_eq!(sample.support_phase, phase);
        }
    }
}

#[test]
fn blend_graph_additive_endpoint_shares_default_pose_and_finishes_from_member_time() {
    for preview in [false, true] {
        let (mut app, actor, bones) = composition_fixture_with(|doc| directional_graph(doc, GroupBlend::Add));
        let mut inputs = app.world_mut().get_mut::<ControllerInputs>(actor).unwrap();
        if preview {
            inputs.set_preview_clock(true);
            inputs.set_next("walk");
            inputs.set_overlays(&[(LayerKind::Base, "run".into())]);
        } else {
            inputs.set_next("move");
        }
        inputs.set_float("speed", 6.);
        for frame in 0..=4 {
            let mut inputs = app.world_mut().get_mut::<ControllerInputs>(actor).unwrap();
            if !preview && frame == 1 { inputs.set_next("idle"); }
            inputs.step(0.25);
            app.update();
            let status = app.world().get::<ControllerStatus>(actor).unwrap();
            assert_eq!(status.active_mixing_rule_indices, [0]);
            assert!(!status.blend_samples.is_empty());
            assert!(status.blend_samples.iter().all(|s| s.additive && s.member == 1
                && s.weight == 0.25 && s.support_phase.is_none()));
            // 区域只有增量，后加入的 run 按原默认规则提供 4，再按图叠加 4 × 0.25。
            assert_composition_pose(&app, bones, [Vec3::X * 5.; 2]);
            let run = status.members.iter().find(|m| m.state == "run").unwrap();
            assert_eq!(run.seconds, frame as f32 * 0.25);
            if !preview {
                assert_eq!(status.layers[0].state, "move");
                assert_eq!(status.layers[0].finished, frame == 4);
                if frame > 0 { assert!(status.request_blocker.is_some()); }
            }
        }
        if !preview {
            step_composition(&mut app, actor, None);
            assert_eq!(app.world().get::<ControllerStatus>(actor).unwrap().layers[0].state, "idle");
        }
    }
}

#[test]
fn blend_graph_crossfade_merges_shared_default_node_weights() {
    let (mut app, actor, _) = composition_fixture_with(|doc| {
        directional_graph(doc, GroupBlend::Add);
        doc.layers[0].states[1].mask = Mask::FullBodyBlend { action_percent: 50 };
        let mut second = doc.groups[0].clone();
        second.id = "alternate".into();
        second.members[0].state = "idle".into();
        doc.groups.push(second);
        let mut graph = doc.blend_graphs[0].clone();
        graph.id = "alternate-graph".into();
        graph.bindings[0].rule = "alternate".into();
        graph.nodes[0].op = BlendOp::Member { layer: LayerKind::Base, state: "idle".into() };
        doc.blend_graphs.push(graph);
        let edge = &mut doc.layers[0].transitions[0];
        edge.targets = vec!["alternate".into()];
        edge.exit_on_finish = false;
        edge.blend_seconds = 1.;
    });
    for (target, dt) in [("move", 0.125), ("alternate", 0.125), ("alternate", 0.25)] {
        let mut input = app.world_mut().get_mut::<ControllerInputs>(actor).unwrap();
        input.set_next(target);
        input.set_float("speed", 6.);
        input.step(dt);
        app.update();
    }
    let status = app.world().get::<ControllerStatus>(actor).unwrap();
    assert_eq!(status.layers[0].blend_progress, 0.25);
    // 首次有贡献时接续共享成员的 0.125 秒，再走 0.25 秒。淡化比例与组播放进度独立。
    assert_eq!(status.layers[0].progress, 0.375);
    assert_eq!(status.active_mixing_rule_indices, [0, 1]);
    assert!(status.blend_samples.iter().all(|s| s.additive && s.member == 1
        && s.weight == [0.1875, 0.0625][s.rule] && s.support_phase.is_none()));
    assert_eq!(status.members.iter().find(|m| m.state == "run").unwrap().seconds, 0.375);
    let active = app.world().get::<Active>(actor).unwrap();
    let outgoing = active.prepared.compiled.layers[0].state_index("move").unwrap();
    assert_eq!(active.clocks[0].times[outgoing], 0.375);
    let player = app.world().get::<AnimationPlayer>(active.player).unwrap();
    let defaults = &active.prepared.mixing.defaults[&(0, 1)];
    assert!(!defaults.is_empty());
    // 两个纯增量端点共用 run 的默认姿势。每个区域应只提交一次 0.75 × 0.5 + 0.25 × 0.5。
    for points in defaults {
        let node = points[0].sample.node;
        assert_eq!(player.animation(node).unwrap().weight(), 0.5);
        assert_eq!(active.output.previous.iter().filter(|&&n| n == node).count(), 1);
    }
}
