//! 共用实际控制器夹具核对二维采样、同步组及游戏点播与作者联播的一致性。

use super::*;

fn ring_space() -> BlendSpace {
    let speeds = [2., 6.].into_iter().flat_map(|speed| [speed; 8]).chain([0.]).collect();
    let degrees = (0..16).map(|i| (i % 8 * 45) as f32).chain([137.]).collect();
    let markers = (0..16).map(|i| {
        let left = i as f32 / 16.;
        Some(FootMarkers { left, right: (left + if i < 8 { 0.5 } else { 0.375 }).fract() })
    }).chain([None]).collect();
    BlendSpace { parameter: "speed".into(), thresholds: speeds,
        direction: Some(DirectionAxis { parameter: "heading".into(), degrees }),
        sync: Some(FootSync { group: "gait".into(), markers }) }
}

fn configure(doc: &mut ControllerDefinition) {
    for id in ["speed", "heading"] {
        doc.parameters.push(Parameter { id: id.into(), name: id.into(), default: Value::Float(0.) });
    }
    let states = &mut doc.layers[0].states;
    let mut members = Vec::new();
    for i in 0..17 {
        let id = if i == 0 { "walk".to_owned() } else { format!("dir-{i}") };
        if i != 0 {
            let mut state = states[usize::from(i >= 8)].clone();
            state.id = id.clone();
            state.name = id.clone();
            state.mask = Mask::FullBody;
            states.push(state);
        }
        members.push(GroupMember { layer: LayerKind::Base, state: id, mask: GroupMask::FullBody,
            weight: 0., blend: GroupBlend::Blend, looping: true });
    }
    doc.groups.push(StateGroup { id: "move".into(), name: "移动".into(), layer: LayerKind::Base,
        members, blend_space: Some(ring_space()) });
}

#[test]
fn directional_axes_reject_aliases_invalid_markers_and_wrong_types() {
    let mut doc = ControllerDefinition::empty();
    doc.layers.push(Layer { kind: LayerKind::Base, initial: "walk".into(), transitions: vec![],
        states: ["walk", "other"].map(|id| crate::character_animation::State {
            id: id.into(), name: id.into(), clip: None, looping: true, mask: Mask::FullBody, position: [0.; 2],
        }).to_vec() });
    configure(&mut doc);
    doc.validate().unwrap();
    let text = serde_json::to_string(&doc).unwrap();
    assert_eq!(doc, serde_json::from_str::<ControllerDefinition>(&text).unwrap());
    let invalid = |edit: fn(&mut BlendSpace)| {
        let mut bad = doc.clone();
        edit(bad.groups[0].blend_space.as_mut().unwrap());
        assert!(bad.validate().is_err());
    };
    invalid(|a| a.thresholds[1] = -0.);
    invalid(|a| a.thresholds[0] = -1.);
    invalid(|a| a.direction.as_mut().unwrap().degrees[1] = 360.);
    invalid(|a| a.direction.as_mut().unwrap().degrees[2] = -180.);
    invalid(|a| a.direction.as_mut().unwrap().degrees[0] = f32::INFINITY);
    invalid(|a| a.direction.as_mut().unwrap().degrees.clear());
    invalid(|a| a.direction.as_mut().unwrap().parameter = "speed".into());
    invalid(|a| a.sync.as_mut().unwrap().group = " ".into());
    invalid(|a| a.sync.as_mut().unwrap().markers.clear());
    invalid(|a| a.sync.as_mut().unwrap().markers.fill(None));
    for right in [0., -0.1, 1., f32::NAN] {
        let mut bad = doc.clone();
        bad.groups[0].blend_space.as_mut().unwrap().sync.as_mut().unwrap().markers[0].as_mut().unwrap().right = right;
        assert!(bad.validate().is_err());
    }
    doc.groups[0].members[1].looping = false;
    assert!(doc.validate().is_err());
    doc.groups[0].members[1].looping = true;
    doc.parameters[1].default = Value::Bool(false);
    assert!(doc.validate().unwrap_err().contains("浮点参数"));
}

#[test]
fn directional_sparse_masks_wrap_and_clamp_without_duplicates() {
    let axis = ring_space();
    let sorted: Vec<_> = [16].into_iter().chain(0..16).collect();
    let sample = |points: &[usize], speed, heading| {
        let mut weights = [0.; 17];
        mixing::sample_space(&axis, points, |i| *i, speed, Some(heading), |&i, w| {
            assert!(w > 0. && w.is_finite() && weights[i] == 0.);
            weights[i] = w;
        });
        weights
    };
    assert_eq!(sample(&[], 2., 180.), [0.; 17]);
    assert_eq!(sample(&[7], 0., 89.)[7], 1.);
    assert_eq!(sample(&sorted, -1., -180.)[16], 1.);
    assert_eq!(sample(&sorted, 0., f32::MAX)[16], 1.);
    assert_eq!(sample(&sorted, f32::MAX, -90.)[14], 1.);
    let sparse = sample(&[0, 4, 8], 3., -90.);
    assert_eq!([sparse[0], sparse[4], sparse[8]], [0.375, 0.375, 0.25]);
    let seam = sample(&sorted, 3., -22.5);
    assert_eq!([seam[0], seam[7], seam[8], seam[15]], [0.375, 0.375, 0.125, 0.125]);
    for speed in [0., 1., 2., 3., 6., 7.] {
        let mut previous = sample(&sorted, speed, -181.);
        for heading in -180..=180 {
            let current = sample(&sorted, speed, heading as f32);
            assert_eq!(current, sample(&sorted, speed, heading as f32 + 360.));
            assert!((current.iter().sum::<f32>() - 1.).abs() < 1e-6);
            assert!(current.iter().zip(previous).all(|(a, b)| (a - b).abs() < 0.023));
            previous = current;
        }
    }
}

fn tick(app: &mut App, actor: Entity, speed: f32, heading: f32, dt: f32) {
    let mut input = app.world_mut().get_mut::<ControllerInputs>(actor).unwrap();
    input.set_float("speed", speed);
    input.set_float("heading", heading);
    input.step(dt);
    app.update();
}

fn pair(doc: &mut ControllerDefinition) {
    *doc = serde_json::from_str(include_str!("directional.animation_controller.json")).unwrap();
}

#[test]
fn directional_primary_and_preview_fill_uncovered_legs_from_the_same_defaults() {
    for directional in [true, false] {
        for preview in [true, false] {
            let (mut app, actor, bones) = composition_fixture_with(|doc| {
                pair(doc);
                for member in &mut doc.groups[0].members { member.mask = GroupMask::UpperBody; }
                if !directional {
                    doc.groups[0].blend_space.as_mut().unwrap().direction = None;
                    doc.layers[0].states[1].mask = Mask::FullBodyBlend { action_percent: 25 };
                }
            });
            let mut inputs = app.world_mut().get_mut::<ControllerInputs>(actor).unwrap();
            if preview {
                inputs.set_preview_clock(true);
                inputs.set_overlays(&[(LayerKind::Base, "run".into())]);
            } else { inputs.set_next("move"); }
            tick(&mut app, actor, 2., 0., 0.0625);
            // 速度 2 只让行走接管上身。腿部依次读后加入的奔跑和行走的默认覆盖比例。
            let spine = Vec3::Y * 0.9375;
            let leg = if directional { Vec3::X * 4. } else { Vec3::X + spine * 0.75 };
            assert_composition_pose(&app, bones, [spine, leg]);
            let samples = &app.world().get::<ControllerStatus>(actor).unwrap().blend_samples;
            assert_eq!(samples.len(), 1);
            assert_eq!(samples[0].member, 0);
        }
    }
}

#[test]
fn directional_crossfade_accumulates_a_shared_default_only_once_per_region() {
    let (mut app, actor, bones) = composition_fixture_with(|doc| {
        pair(doc);
        for member in &mut doc.groups[0].members { member.mask = GroupMask::UpperBody; }
        doc.layers[0].states[1].mask = Mask::FullBodyBlend { action_percent: 25 };
        let mut other = doc.groups[0].clone();
        other.id = "other".into();
        other.name = "换步".into();
        other.members[0].state = "idle".into();
        doc.groups.push(other);
        doc.layers[0].transitions.push(Transition { id: "swap".into(), from: "move".into(),
            targets: vec!["other".into()], conditions: vec![], blend_seconds: 1., exit_on_finish: false });
    });
    app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().set_next("move");
    tick(&mut app, actor, 2., 0., 0.125);
    app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().set_next("other");
    // 两组各自的后备成员不同，但都让奔跑占腿部的 25%。同一节点的两份淡化权重应相加。
    for dt in [0.125, 0.5, 0.25, 0.25] {
        tick(&mut app, actor, 2., 0., dt);
        let active = app.world().get::<Active>(actor).unwrap();
        let mixing = &active.prepared.mixing;
        let leg = mixing.regions.iter().position(|mask| *mask == Mask::LowerBody).unwrap();
        let node = mixing.defaults[&mixing.rules[0].members[1]][leg][0].sample.node;
        let player = app.world().get::<AnimationPlayer>(active.player).unwrap();
        // 淡化中点的 0.125 + 0.125 在实际播放器里也必须是 0.25。
        assert_eq!(player.animation(node).unwrap().weight(), 0.25);
        let x = app.world().get::<Transform>(bones[1]).unwrap().translation.x;
        assert!((x - 1.).abs() < 1e-5, "腿部 X 应为 1，实际为 {x}");
    }
}

#[test]
fn directional_fade_seeds_the_group_on_first_contribution_and_after_reentry() {
    let (mut app, actor, _) = composition_fixture_with(|doc| {
        pair(doc);
        let layer = &mut doc.layers[0];
        layer.initial = "idle".into();
        layer.transitions[0].from = "move".into();
        layer.transitions.push(Transition { id: "start".into(), from: "idle".into(),
            targets: vec!["move".into()], conditions: vec![], blend_seconds: 1., exit_on_finish: false });
    });
    for _ in 0..2 {
        app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().set_next("move");
        tick(&mut app, actor, 0., 0., 0.125);
        let status = app.world().get::<ControllerStatus>(actor).unwrap();
        assert_eq!(status.layers[0].blend_progress, 0.);
        assert!(status.blend_samples.is_empty());
        // 淡入首帧成员已经在后台计时，组仍需从首次真正取样的落脚点开始。
        tick(&mut app, actor, 0., 0., 0.125);
        assert_eq!(app.world().get::<ControllerStatus>(actor).unwrap().layers[0].progress, 0.875);
        app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().set_next("idle");
        tick(&mut app, actor, 2., 0., 0.125);
        let status = app.world().get::<ControllerStatus>(actor).unwrap();
        assert_eq!(status.members.iter().find(|m| m.state == "walk").unwrap().seconds, 1.);
        assert!(status.layers[0].finished);
        tick(&mut app, actor, 2., 0., 0.125);
        assert_eq!(app.world().get::<ControllerStatus>(actor).unwrap().layers[0].state, "idle");
    }
}

#[test]
fn directional_zero_speed_waits_for_the_sampled_cycle_before_exiting() {
    let (mut app, actor, bones) = composition_fixture_with(pair);
    let mut input = app.world_mut().get_mut::<ControllerInputs>(actor).unwrap();
    input.set_preview_clock(true);
    input.set_overlays(&[(LayerKind::Base, "run".into())]);
    app.update(); // 没有待机采样点，零速应保持在最慢一圈的左脚。
    assert_composition_pose(&app, bones, [Vec3::Y * 0.875; 2]);
    let mut input = app.world_mut().get_mut::<ControllerInputs>(actor).unwrap();
    input.set_next("idle");
    input.set_preview_layer_paused(LayerKind::Base, true);
    tick(&mut app, actor, 0., 180., 0.25);
    app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().set_preview_layer_paused(LayerKind::Base, false);
    tick(&mut app, actor, 0., 180., 0.25);
    let status = app.world().get::<ControllerStatus>(actor).unwrap();
    assert_eq!(status.layers[0].state, "walk");
    assert!(!status.layers[0].finished && status.request_blocker.is_some());
    assert_eq!(status.blend_samples[0].support_phase, Some(0.));
    tick(&mut app, actor, 2., 0., 0.125);
    let status = app.world().get::<ControllerStatus>(actor).unwrap();
    assert!(status.layers[0].finished);
    assert_eq!(status.layers[0].state, "walk");
    tick(&mut app, actor, 2., 0., 0.125);
    assert_eq!(app.world().get::<ControllerStatus>(actor).unwrap().layers[0].state, "idle");
}

#[test]
fn directional_group_target_cannot_exit_on_wall_time_at_zero_speed() {
    let (mut app, actor, _) = composition_fixture_with(|doc| {
        pair(doc);
        doc.layers[0].transitions[0].from = "move".into();
    });
    app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().set_next("move");
    tick(&mut app, actor, 0., 0., 0.125);
    app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().set_next("idle");
    for _ in 0..12 {
        tick(&mut app, actor, 0., 180., 0.25);
        let status = app.world().get::<ControllerStatus>(actor).unwrap();
        assert_eq!(status.layers[0].state, "move");
        assert!(!status.layers[0].finished && status.request_blocker.is_some());
        assert_eq!(status.blend_samples[0].support_phase, Some(0.));
    }
    tick(&mut app, actor, 2., 0., 0.125);
    assert!(app.world().get::<ControllerStatus>(actor).unwrap().layers[0].finished);
    tick(&mut app, actor, 2., 0., 0.125);
    assert_eq!(app.world().get::<ControllerStatus>(actor).unwrap().layers[0].state, "idle");
}

#[test]
fn directional_zero_speed_turn_does_not_inherit_hidden_cycles_or_finish_the_group() {
    let (mut app, actor, _) = composition_fixture_with(|doc| {
        pair(doc);
        doc.layers[0].transitions[0].from = "move".into();
        let axis = doc.groups[0].blend_space.as_mut().unwrap();
        axis.thresholds = vec![2., 2.];
        axis.direction.as_mut().unwrap().degrees = vec![0., 180.];
    });
    app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().set_next("move");
    tick(&mut app, actor, 0., 0., 0.125);
    app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().set_next("idle");
    for _ in 0..12 { tick(&mut app, actor, 0., 0., 0.25); }
    let status = app.world().get::<ControllerStatus>(actor).unwrap();
    let before = status.layers[0].progress;
    assert_eq!(before, 0.875);
    // 规则里的隐藏成员按旧约定继续独立计时，但这三秒不能用于判断组已播完。
    assert_eq!(status.members.iter().find(|m| m.state == "run").unwrap().seconds, 3.);
    for heading in [180., 180., 0., 180.] {
        tick(&mut app, actor, 0., heading, 0.25);
        let status = app.world().get::<ControllerStatus>(actor).unwrap();
        let layer = &status.layers[0];
        assert_eq!(layer.state, "move");
        assert_eq!(layer.progress, before);
        assert!(!layer.finished && status.request_blocker.is_some());
        let (state, index, left) = if heading == 180. { ("run", 1, 0.25) } else { ("walk", 0, 0.875) };
        assert!(status.blend_samples.iter().all(|s| s.member == index && s.support_phase == Some(0.)));
        assert_eq!(status.members.iter().find(|m| m.state == state).unwrap().seconds, left);
    }
    tick(&mut app, actor, 2., 0., 0.125);
    assert!(app.world().get::<ControllerStatus>(actor).unwrap().layers[0].finished);
    tick(&mut app, actor, 2., 0., 0.125);
    assert_eq!(app.world().get::<ControllerStatus>(actor).unwrap().layers[0].state, "idle");
}

#[test]
fn directional_reverse_fade_uses_the_outgoing_groups_sampled_interval() {
    for (speed, moved) in [(0., 0.), (2., 0.0625)] {
        let (mut app, actor, _) = composition_fixture_with(|doc| {
            pair(doc);
            let edge = |from: &str, to: &str, exit_on_finish| Transition {
                id: format!("{from}-{to}"), from: from.into(), targets: vec![to.into()], conditions: vec![],
                blend_seconds: if exit_on_finish { 0. } else { 1. }, exit_on_finish,
            };
            doc.layers[0].transitions = vec![edge("move", "idle", false), edge("idle", "move", false),
                edge("move", "walk", true)];
        });
        let request = |app: &mut App, target: &str| {
            app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().set_next(target);
        };
        request(&mut app, "move");
        tick(&mut app, actor, 0., 0., 0.125);
        request(&mut app, "idle");
        tick(&mut app, actor, 0., 0., 0.125);
        tick(&mut app, actor, speed, 0., 0.0625);
        let layer = &app.world().get::<ControllerStatus>(actor).unwrap().layers[0];
        assert_eq!(layer.state, "idle");
        assert_eq!(layer.blend_progress, 0.0625);
        // 淡出期间停步应保持左脚，走一步只累加实走的区间。切回这一帧的墙钟也不能算进去。
        request(&mut app, "move");
        tick(&mut app, actor, 0., 0., 0.25);
        let layer = &app.world().get::<ControllerStatus>(actor).unwrap().layers[0];
        assert_eq!(layer.state, "move");
        assert_eq!(layer.progress, 0.875 + moved);
        assert!(!layer.finished);
        request(&mut app, "walk");
        tick(&mut app, actor, 0., 0., 0.25);
        assert!(app.world().get::<ControllerStatus>(actor).unwrap().request_blocker.is_some());
        tick(&mut app, actor, 2., 0., 0.125 - moved);
        assert!(app.world().get::<ControllerStatus>(actor).unwrap().layers[0].finished);
        tick(&mut app, actor, 2., 0., 0.125);
        assert_eq!(app.world().get::<ControllerStatus>(actor).unwrap().layers[0].state, "walk");
    }
}

#[test]
fn directional_shared_groups_keep_phase_and_leave_skill_members_on_their_own_clock() {
    for (group, expected) in [("gait", 0.3125), ("other", 0.125)] {
        let (mut app, actor, _) = composition_fixture_with(|doc| {
            pair(doc);
            let mut second = doc.groups[0].clone();
            second.id = "alternate".into();
            second.name = "换步".into();
            second.members[0].state = "idle".into();
            second.blend_space.as_mut().unwrap().sync.as_mut().unwrap().group = group.into();
            doc.groups.push(second);
        });
        app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().set_next("move");
        tick(&mut app, actor, 2., 0., 0.1875);
        app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().set_next("alternate");
        tick(&mut app, actor, 2., 0., 0.125);
        let status = app.world().get::<ControllerStatus>(actor).unwrap();
        assert_eq!(status.blend_samples[0].support_phase, Some(expected));
        // 同一条规则中改由技能驱动一个成员，另一成员仍按所在同步组推进。
        app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().set_member_windows(&[(LayerKind::Base,
            ActionStateWindow { id: 7, state: "idle".into(), seconds: 0.0625, playback_rate: 1., blend_in: 0., blend_out: 0.5 })]);
        tick(&mut app, actor, 4., 0., 0.125);
        let status = app.world().get::<ControllerStatus>(actor).unwrap();
        let skill = status.members.iter().find(|m| m.state == "idle").unwrap();
        assert_eq!((skill.window_id, skill.seconds), (Some(7), 0.0625));
        assert_eq!(status.blend_samples[0].support_phase, None);
        assert_eq!(status.blend_samples[1].support_phase, Some(expected + 0.125));
        app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().set_member_windows(&[]);
        tick(&mut app, actor, 4., 0., 0.125);
        let status = app.world().get::<ControllerStatus>(actor).unwrap();
        assert_eq!(status.blend_samples[0].support_phase, None);
        assert_eq!(status.members.iter().find(|m| m.state == "idle").unwrap().seconds, 0.1875);
    }
}

#[test]
fn directional_reload_does_not_recover_phase_from_a_hidden_neighbour() {
    let (mut old, actor, _) = composition_fixture_with(pair);
    old.world_mut().get_mut::<ControllerInputs>(actor).unwrap().set_next("move");
    tick(&mut old, actor, 2., 0., 0.25);
    let old = old.world().get::<Active>(actor).unwrap();
    for (replace, expected) in [(false, 0.375), (true, 0.125)] {
        let (mut app, actor, _) = composition_fixture_with(|doc| {
            pair(doc);
            if replace { doc.layers[0].states[0].clip.as_mut().unwrap().name = "skill".into(); }
        });
        // 重用生产换图时钟迁移入口，新图的 run 未改名也未换片，但旧图中它没有实际权重。
        let mut next = app.world_mut().get_mut::<Active>(actor).unwrap();
        next.members = old.members.preserve(&old.prepared, &next.prepared);
        app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().set_next("move");
        tick(&mut app, actor, 6., 0., 0.125);
        assert_eq!(app.world().get::<ControllerStatus>(actor).unwrap().blend_samples[0].support_phase, Some(expected));
    }
}

// 夹具固定为两个等角八边形。用输入直接算扇区和档位，避免把播放器自己的回执当作预期值。
fn ring_weights(speed: f32, heading: f32) -> [f32; 17] {
    let mut weights = [0.; 17];
    if speed == 0. {
        weights[16] = 1.;
    } else {
        let sector = heading.rem_euclid(360.) / 45.;
        let i = sector.floor() as usize;
        let run = (speed - 2.) / 4.;
        for (base, part) in [(0, 1. - run), (8, run)] {
            weights[base + i] = part * (1. - sector.fract());
            weights[base + (i + 1) % 8] = part * sector.fract();
        }
    }
    weights
}

#[test]
fn directional_game_and_preview_share_weights_support_and_real_pose() {
    // 数值片段用 X 标识方向、Z 标识速度档、Y 记录局部秒数。16 个成员在任意取样时刻都能区分。
    let clips: Vec<_> = (0..16).map(|i| (format!("step-{i}"),
        Vec3::new((i % 8 + 1) as f32, 0., (i / 8 + 1) as f32))).collect();
    let mut reference: Vec<[Vec3; 2]> = Vec::new();
    for preview in [false, true] {
        let (mut app, actor, bones) = composition_fixture_on(None, &clips, |doc| {
            configure(doc);
            for (member, (name, _)) in doc.groups[0].members.iter().zip(&clips) {
                let state = doc.layers[0].states.iter_mut().find(|s| s.id == member.state).unwrap();
                state.clip.as_mut().unwrap().name.clone_from(name);
            }
            if preview { *doc = serde_json::from_slice(&serde_json::to_vec(doc).unwrap()).unwrap(); }
        });
        let mut inputs = app.world_mut().get_mut::<ControllerInputs>(actor).unwrap();
        if preview {
            inputs.set_preview_clock(true);
            inputs.set_preview_layer_stopped(LayerKind::Action, true);
            let rest: Vec<_> = (1..17).map(|i| (LayerKind::Base, format!("dir-{i}"))).collect();
            inputs.set_overlays(&rest);
            inputs.set_next("walk");
        } else { inputs.set_next("move"); }
        let cases = [(0., 150.), (2., 0.), (3., -22.5), (4., 179.), (6., -179.),
            (6., 180.), (2., -180.), (3., 337.5), (0., 0.), (2., 0.)];
        // 行走、混合、奔跑各扫一圈，每 45° 恰逢左脚或右脚支撑。最后逐度跨零并切回行走。
        let sweep = (0_usize..96).map(|i| ([2., 4., 6.][i / 32], (i as f32 - 3.) * 11.25));
        let seam = (0..=4).map(|i| (6. - i as f32, i as f32 - 2.));
        let mut cycle = 0_f32;
        for (frame, (speed, heading)) in cases.into_iter().chain(sweep).chain(seam).enumerate() {
            tick(&mut app, actor, speed, heading, 0.125);
            let status = app.world().get::<ControllerStatus>(actor).unwrap();
            assert_eq!(status.active_mixing_rule_indices, [0]);
            let phase = (speed > 0.).then(|| { cycle = (cycle + 0.125).fract(); cycle });
            let mut actual = [0.; 17];
            for sample in &status.blend_samples {
                assert_eq!(sample.direction_degrees, Some(heading));
                assert_eq!(sample.support_phase, phase);
                if sample.region == 0 { actual[sample.member] += sample.weight; }
            }
            let mut expected = Vec3::ZERO;
            for (i, weight) in ring_weights(speed, heading).into_iter().enumerate() {
                assert!((actual[i] - weight).abs() < 1e-6, "帧 {frame} 成员 {i} 权重错误");
                if weight == 0. { continue; }
                if i == 16 { expected = Vec3::X * 4.; continue; }
                let span = if i < 8 { 0.5 } else { 0.375 };
                let offset = if cycle < 0.5 { cycle * 2. * span } else { span + (cycle * 2. - 1.) * (1. - span) };
                let local = (offset + i as f32 / 16.).fract();
                let id = if i == 0 { "walk".to_owned() } else { format!("dir-{i}") };
                let seconds = status.members.iter().find(|m| m.state == id).unwrap().seconds;
                assert!((seconds.fract() - local).abs() < 1e-5);
                expected += (clips[i].1 + Vec3::Y * local) * weight;
            }
            let pose = assert_composition_pose(&app, bones, [expected; 2]);
            if preview {
                for (joint, game) in pose.into_iter().zip(reference[frame]) {
                    assert!(joint.abs_diff_eq(game, 1e-5), "预览与游戏在第 {frame} 帧不一致");
                }
            } else { reference.push(pose); }
            app.update();
            assert_eq!(app.world().get::<ControllerStatus>(actor).unwrap().blend_samples[0].support_phase, phase);
        }
    }
}
