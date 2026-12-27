//! 真实 Bevy 骨骼取样验证成员独立计时、组合切换及技能条块，不借用 RPG 源码。

use super::*;

fn groups(doc: &mut ControllerDefinition) {
    let member = |state: &str, mask| GroupMember { layer: LayerKind::Base, state: state.into(),
        mask, weight: 1., blend: GroupBlend::Blend, looping: true };
    doc.groups = vec![
        StateGroup { id: "split".into(), name: "上下身".into(), layer: LayerKind::Base, blend_space: None,
            members: vec![member("walk", GroupMask::LowerBody), member("base-upper", GroupMask::UpperBody)] },
        StateGroup { id: "custom".into(), name: "另一种组合".into(), layer: LayerKind::Base, blend_space: None,
            members: vec![member("walk", GroupMask::Custom { bones: vec!["Leg".into()], descendants: true, invert: false }),
                member("base-upper", GroupMask::UpperBody)] },
    ];
    doc.layers[0].transitions.push(Transition { id: "group-fade".into(), from: "split".into(),
        targets: vec!["custom".into()], conditions: Vec::new(), blend_seconds: 0.2, exit_on_finish: false });
}

fn select(app: &mut App, actor: Entity, target: &str) {
    app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().set_next(target);
    step_composition(app, actor, None);
}

fn movement_space(doc: &mut ControllerDefinition) {
    doc.parameters.push(Parameter { id: "speed".into(), name: "速度".into(), default: Value::Float(1.) });
    // 刻意按跑、停、走保存，确保二分选点不会把作者列表位置误当阈值顺序。
    doc.groups.push(StateGroup {
        id: "motion".into(), name: "移动空间".into(), layer: LayerKind::Base,
        members: ["base-upper", "base-lower", "walk"].map(|id| GroupMember {
            layer: LayerKind::Base, state: id.into(), mask: GroupMask::FullBody, looping: true,
            blend: GroupBlend::Blend, weight: 1.,
        }).to_vec(),
        blend_space: Some(BlendSpace1D { parameter: "speed".into(), thresholds: vec![6., 0., 2.], ..default() }),
    });
}

#[test]
fn blend_space_rejects_ambiguous_axes_and_round_trips_old_rules() {
    let mut doc = ControllerDefinition::empty();
    doc.layers.push(Layer { kind: LayerKind::Base, initial: String::new(), transitions: vec![],
        states: ["base-upper", "base-lower", "walk"].map(|id| crate::character_animation::State {
            id: id.into(), name: id.into(), clip: None, looping: true, mask: Mask::FullBody, position: [0.; 2],
        }).to_vec() });
    movement_space(&mut doc);
    let axis = doc.groups[0].blend_space.take();
    doc.validate().unwrap();
    let stored = serde_json::to_string(&doc).unwrap();
    assert!(!stored.contains("blend_space"));
    assert_eq!(doc, serde_json::from_str(&stored).unwrap());
    doc.groups[0].blend_space = axis;
    doc.validate().unwrap();
    assert_eq!(doc, serde_json::from_str(&serde_json::to_string(&doc).unwrap()).unwrap());
    for thresholds in [vec![0., -0., 2.], vec![1., 2.], vec![1., f32::NAN, 3.]] {
        doc.groups[0].blend_space.as_mut().unwrap().thresholds = thresholds;
        assert!(doc.validate().unwrap_err().contains("阈值"));
    }
    doc.parameters[0].default = Value::Bool(false);
    assert!(doc.validate().unwrap_err().contains("浮点参数"));
}

#[test]
fn blend_space_uses_neighbours_clamps_and_preserves_clocks_in_both_paths() {
    for direct in [false, true] {
        let (mut app, actor, bones) = composition_fixture_with(movement_space);
        let mut inputs = app.world_mut().get_mut::<ControllerInputs>(actor).unwrap();
        if direct { inputs.set_next("motion"); }
        else { inputs.set_overlays(&[(LayerKind::Base, "base-upper".into()), (LayerKind::Base, "base-lower".into())]); }
        let mut last = None;
        for (speed, expected) in [
            (None, [0., 0.5, 0.5]), (Some(3.), [0.25, 0., 0.75]), (Some(2.), [0., 0., 1.]),
            (Some(-1.), [0., 1., 0.]), (Some(9.), [1., 0., 0.]), (Some(4.), [0.5, 0., 0.5]),
        ] {
            if let Some(x) = speed { app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().set_float("speed", x); }
            step_composition(&mut app, actor, None);
            let status = app.world().get::<ControllerStatus>(actor).unwrap();
            assert_eq!(status.active_mixing_rules, ["motion"]);
            assert_eq!(status.active_mixing_rule_indices, [0]);
            let mut weights = [0.; 3];
            for sample in status.blend_samples.iter().filter(|s| s.region == 0) {
                assert_eq!(sample.value, speed.unwrap_or(1.));
                weights[sample.member] += sample.weight;
            }
            assert_eq!(weights, expected);
            let seconds = member(&app, actor, "walk").seconds;
            if let Some(previous) = last { assert!(seconds > previous); }
            last = Some(seconds);
            let pose = Vec3::X * (4. * (1. - expected[2])) + Vec3::Y * seconds * expected[2];
            assert_composition_pose(&app, bones, [pose; 2]);
        }
    }
}

fn member(app: &App, actor: Entity, state: &str) -> MemberStatus {
    app.world().get::<ControllerStatus>(actor).unwrap().members.iter().find(|item| item.state == state).unwrap().clone()
}

fn assert_seconds(app: &App, actor: Entity, state: &str, seconds: f32) {
    let actual = member(app, actor, state).seconds;
    assert!((actual - seconds).abs() < 1e-5, "{state} 应为 {seconds}，实际 {actual}");
}

#[test]
fn blend_space_obeys_region_priority_and_keeps_unrelated_states_alive() {
    let (mut app, actor, bones) = composition_fixture_with(|doc| {
        movement_space(doc);
        // 一条高优先级上身规则只覆盖自己的骨骼，不改变下身一维插值。
        let mut upper = doc.groups[0].clone();
        upper.id = "arms".into();
        upper.name = "持剑".into();
        upper.blend_space = None;
        upper.members.truncate(1);
        upper.members[0].state = "base-partial-weighted".into();
        upper.members[0].mask = GroupMask::UpperBody;
        doc.groups.insert(0, upper);
    });
    let extra = ["base-upper", "base-lower", "base-partial-weighted"].map(|id| (LayerKind::Base, id.to_owned()));
    let mut inputs = app.world_mut().get_mut::<ControllerInputs>(actor).unwrap();
    inputs.set_overlays(&extra);
    inputs.set_bool("speed", true); // 类型不匹配和未提供时同样回退到作者默认值 1。
    step_composition(&mut app, actor, None);
    let status = app.world().get::<ControllerStatus>(actor).unwrap();
    assert_eq!(status.active_mixing_rules, ["arms", "motion"]);
    assert_eq!(status.blend_samples.len(), 2);
    assert!(status.blend_samples.iter().all(|s| s.value == 1. && s.weight == 0.5));
    assert_composition_pose(&app, bones, [Vec3::X * 4., Vec3::X * 2. + Vec3::Y * 0.05]);
    let mut inputs = app.world_mut().get_mut::<ControllerInputs>(actor).unwrap();
    inputs.set_float("speed", 3.);
    inputs.set_float("speed", f32::NAN);
    step_composition(&mut app, actor, None);
    assert_seconds(&app, actor, "base-partial-weighted", 0.1);
    assert_composition_pose(&app, bones, [Vec3::X * 4., Vec3::X + Vec3::Y * 0.15]);
    app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().set_overlays(&extra[1..]);
    step_composition(&mut app, actor, None);
    let status = app.world().get::<ControllerStatus>(actor).unwrap();
    assert_eq!(status.active_mixing_rules, ["arms"]);
    assert!(status.blend_samples.is_empty(), "撤掉采样成员后不能保留旧权重回执");
}

#[test]
fn blend_space_direct_target_composes_with_action_layers_and_extra_states() {
    let (mut app, actor, bones) = composition_fixture_with(movement_space);
    let mut inputs = app.world_mut().get_mut::<ControllerInputs>(actor).unwrap();
    inputs.set_next("motion");
    inputs.set_float("speed", 2.);
    step_composition(&mut app, actor, Some("upper"));
    assert_composition_pose(&app, bones, [Vec3::X * 4., Vec3::Y * 0.1]);
    assert_eq!(app.world().get::<ControllerStatus>(actor).unwrap().blend_samples.len(), 1);
    let mut inputs = app.world_mut().get_mut::<ControllerInputs>(actor).unwrap();
    inputs.set_overlays(&[(LayerKind::Base, "base-weighted".into())]);
    inputs.set_float("speed", 3.);
    step_composition(&mut app, actor, Some("none"));
    assert_composition_pose(&app, bones, [Vec3::X + Vec3::Y * 0.15; 2]);
    assert_eq!(app.world().get::<ControllerStatus>(actor).unwrap().active_mixing_rules, ["motion"]);
}

#[test]
fn same_rule_id_across_layers_reports_only_contributing_definition_indices() {
    let (mut app, actor, bones) = composition_fixture_with(|doc| {
        movement_space(doc);
        let mut lower = doc.groups[0].clone();
        lower.layer = LayerKind::Action;
        lower.members.remove(0);
        lower.blend_space.as_mut().unwrap().thresholds.remove(0);
        for member in &mut lower.members { member.mask = GroupMask::LowerBody; }
        let upper = &mut doc.groups[0];
        upper.blend_space = None;
        upper.members.truncate(1);
        upper.members[0].mask = GroupMask::UpperBody;
        doc.groups.push(lower);
    });
    let overlays = ["base-lower", "base-upper"].map(|id| (LayerKind::Base, id.into()));
    let step = |app: &mut App, count| {
        app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().set_overlays(&overlays[..count]);
        step_composition(app, actor, None);
    };
    // 第二条规则先单独生效，同名的第一条不能冒充当前回执。
    step(&mut app, 1);
    let status = app.world().get::<ControllerStatus>(actor).unwrap();
    assert_eq!(status.active_mixing_rules, ["motion"]);
    assert_eq!(status.active_mixing_rule_indices, [1]);
    assert_eq!(status.blend_samples.len(), 2);
    assert!(status.blend_samples.iter().all(|sample| sample.rule == 1));
    assert_composition_pose(&app, bones, [Vec3::Y * 0.1, Vec3::X * 2. + Vec3::Y * 0.05]);
    step(&mut app, 2);
    let status = app.world().get::<ControllerStatus>(actor).unwrap();
    assert_eq!(status.active_mixing_rules, ["motion", "motion"]);
    assert_eq!(status.active_mixing_rule_indices, [0, 1]);
    assert_composition_pose(&app, bones, [Vec3::X * 4., Vec3::X * 2. + Vec3::Y * 0.1]);
    step(&mut app, 0);
    let status = app.world().get::<ControllerStatus>(actor).unwrap();
    assert!(status.active_mixing_rule_indices.is_empty() && status.active_mixing_rules.is_empty());
    assert!(status.blend_samples.is_empty());
    assert_composition_pose(&app, bones, [Vec3::Y * 0.3; 2]);
}

#[test]
fn cross_layer_space_matches_independent_requests_and_exits_cleanly() {
    let (mut app, actor, bones) = composition_fixture_with(|doc| {
        movement_space(doc);
        // 文件内先列动作层，实际播放器先遍历主体层，规则身份仍按层和状态匹配。
        let rule = &mut doc.groups[0];
        rule.members.remove(1);
        rule.members[0].layer = LayerKind::Action;
        rule.members[0].state = "upper".into();
        rule.blend_space.as_mut().unwrap().thresholds = vec![f32::MAX, -f32::MAX];
    });
    step_composition(&mut app, actor, Some("upper"));
    assert_composition_pose(&app, bones, [Vec3::X * 2. + Vec3::Y * 0.05; 2]);
    let status = app.world().get::<ControllerStatus>(actor).unwrap();
    assert_eq!(status.active_mixing_rules, ["motion"]);
    assert_eq!(status.blend_samples.len(), 4);
    assert!(status.blend_samples.iter().all(|s| s.weight == 0.5));
    step_composition(&mut app, actor, Some("none"));
    assert_composition_pose(&app, bones, [Vec3::Y * 0.2; 2]);
    let status = app.world().get::<ControllerStatus>(actor).unwrap();
    assert!(status.blend_samples.is_empty() && status.active_mixing_rules.is_empty());
}

#[test]
fn fixed_action_groups_charge_only_non_additive_regions() {
    for additive in [false, true] {
        let (mut app, actor, bones) = composition_fixture_with(|doc| {
            movement_space(doc);
            let action = &mut doc.groups[0];
            action.layer = LayerKind::Action;
            action.blend_space = None;
            action.members.truncate(1);
            let member = &mut action.members[0];
            member.mask = GroupMask::UpperBody;
            if additive { member.blend = GroupBlend::Add; member.weight = 0.25; }
        });
        step_composition(&mut app, actor, Some("motion"));
        let base = Vec3::Y * 0.1;
        let upper = if additive { base + Vec3::X } else { Vec3::X * 4. };
        assert_composition_pose(&app, bones, [upper, base]);
    }
}

#[test]
fn fixed_primary_group_respects_action_and_keeps_members_with_overlays() {
    let (mut app, actor, bones) = composition_fixture_with(|doc| {
        movement_space(doc);
        let group = &mut doc.groups[0];
        group.blend_space = None;
        group.members.remove(1);
        for member in &mut group.members { member.weight = f32::MAX; }
    });
    app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().set_next("motion");
    step_composition(&mut app, actor, Some("upper"));
    assert_composition_pose(&app, bones, [Vec3::X * 4., Vec3::X * 2. + Vec3::Y * 0.05]);
    app.world_mut().get_mut::<ControllerInputs>(actor).unwrap()
        .set_overlays(&[(LayerKind::Base, "base-weighted".into())]);
    step_composition(&mut app, actor, Some("none"));
    assert_composition_pose(&app, bones, [Vec3::X * 2. + Vec3::Y * 0.1; 2]);
    assert_eq!(app.world().get::<ControllerStatus>(actor).unwrap().active_mixing_rules, ["motion"]);
}

#[test]
fn blend_space_action_preserves_uncovered_primary_bones() {
    let (mut app, actor, bones) = composition_fixture_with(|doc| {
        movement_space(doc);
        let action = &mut doc.groups[0];
        action.layer = LayerKind::Action;
        for member in &mut action.members {
            member.mask = GroupMask::Custom { bones: vec!["Spine".into()], descendants: false, invert: false };
        }
    });
    // 一维动作仅驱动脊柱，未覆盖的大腿继续读原主体时钟。
    step_composition(&mut app, actor, Some("motion"));
    assert_composition_pose(&app, bones, [Vec3::X * 2. + Vec3::Y * 0.05, Vec3::Y * 0.1]);
    app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().set_float("speed", 6.);
    step_composition(&mut app, actor, None);
    assert_composition_pose(&app, bones, [Vec3::X * 4., Vec3::Y * 0.2]);
}

#[test]
fn blend_space_finds_neighbours_per_mask_and_ignores_zero_static_weights() {
    let (mut app, actor, bones) = composition_fixture_with(|doc| {
        movement_space(doc);
        let points = &mut doc.groups[0].members;
        points[0].mask = GroupMask::UpperBody;
        points[1].mask = GroupMask::LowerBody;
        points[2].weight = 0.;
    });
    // 速度为 1，上身只覆盖阈值 2、6，下身只覆盖 0、2。
    select(&mut app, actor, "motion");
    assert_composition_pose(&app, bones, [Vec3::Y * 0.1, Vec3::X * 2. + Vec3::Y * 0.05]);
    app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().set_float("speed", 5.);
    step_composition(&mut app, actor, None);
    assert_composition_pose(&app, bones, [Vec3::X * 3. + Vec3::Y * 0.05, Vec3::Y * 0.2]);
}

#[test]
fn subset_rules_cover_regions_by_priority_and_keep_hidden_members_running() {
    let (mut app, actor, bones) = composition_fixture_with(|doc| {
        groups(doc);
        doc.groups.truncate(1);
        let mut hurt = doc.layers[0].states[0].clone();
        hurt.id = "hurt".into(); hurt.name = "受击".into(); hurt.mask = Mask::UpperBody;
        doc.layers[0].states.push(hurt);
        let mut priority = doc.groups[0].clone();
        priority.id = "hurt-rule".into(); priority.name = "受击优先".into();
        priority.members[1].state = "hurt".into();
        doc.groups.insert(0, priority);
        doc.layers[0].transitions.clear();
    });
    for _ in 0..3 { step_composition(&mut app, actor, None); }
    let set = |app: &mut App, names: &[&str]| {
        app.world_mut().get_mut::<ControllerInputs>(actor).unwrap()
            .set_overlays(&names.iter().map(|id| (LayerKind::Base, (*id).into())).collect::<Vec<_>>());
        step_composition(app, actor, None);
    };
    set(&mut app, &["base-upper"]);
    assert_eq!(app.world().get::<ControllerStatus>(actor).unwrap().active_mixing_rules, ["split"]);
    assert_seconds(&app, actor, "walk", 0.4);
    assert_seconds(&app, actor, "base-upper", 0.);
    assert_composition_pose(&app, bones, [Vec3::X * 4., Vec3::Y * 0.4]);
    set(&mut app, &["base-upper", "hurt"]);
    assert_eq!(app.world().get::<ControllerStatus>(actor).unwrap().active_mixing_rules, ["hurt-rule"], "被完全覆盖的规则不能显示为激活");
    assert_composition_pose(&app, bones, [Vec3::ZERO, Vec3::Y * 0.5]);
    for _ in 0..2 { step_composition(&mut app, actor, None); }
    assert_seconds(&app, actor, "base-upper", 0.3);
    assert_seconds(&app, actor, "hurt", 0.2);
    assert_composition_pose(&app, bones, [Vec3::Y * 0.2, Vec3::Y * 0.7]);
    set(&mut app, &["base-upper"]);
    assert_eq!(app.world().get::<ControllerStatus>(actor).unwrap().active_mixing_rules, ["split"]);
    assert_seconds(&app, actor, "base-upper", 0.4);
    assert_composition_pose(&app, bones, [Vec3::X * 4., Vec3::Y * 0.8]);
    // 停止主体而保留攻击：它从组合成员提升为主体，但仍从自己的 .4 秒继续。
    {
        let mut inputs = app.world_mut().get_mut::<ControllerInputs>(actor).unwrap();
        inputs.set_preview_clock(true); inputs.reset_preview_layers(1);
        inputs.set_overlays(&[]); inputs.set_next("base-upper");
    }
    step_composition(&mut app, actor, None);
    assert_seconds(&app, actor, "base-upper", 0.5);
    assert!(!app.world().get::<ControllerStatus>(actor).unwrap().members.iter().any(|member| member.state == "walk"));
    assert!(app.world().get::<ControllerStatus>(actor).unwrap().active_mixing_rules.is_empty());
    assert_composition_pose(&app, bones, [Vec3::X * 4.; 2]);
}

#[test]
fn rule_members_blend_add_and_custom_regions_without_owning_playback() {
    for mode in 0..3 {
        let (mut app, actor, bones) = composition_fixture_with(|doc| {
            groups(doc); doc.groups.truncate(1); doc.layers[0].transitions.clear();
            let members = &mut doc.groups[0].members;
            if mode == 0 {
                members[0].mask = GroupMask::FullBody; members[0].weight = 0.75;
                members[1].mask = GroupMask::FullBody; members[1].weight = 0.25;
            } else if mode == 1 {
                members[0].mask = GroupMask::FullBody;
                members[1].blend = GroupBlend::Add; members[1].weight = 0.25;
            } else {
                members[0].mask = GroupMask::Custom { bones: vec!["Leg".into()], descendants: true, invert: false };
                members[1].mask = GroupMask::Custom { bones: vec!["Leg".into()], descendants: true, invert: true };
            }
        });
        for _ in 0..3 { step_composition(&mut app, actor, None); }
        app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().set_overlays(&[(LayerKind::Base, "base-upper".into())]);
        step_composition(&mut app, actor, None);
        let expected = match mode {
            0 => [Vec3::X + Vec3::Y * 0.3; 2],
            1 => [Vec3::X + Vec3::Y * 0.4, Vec3::Y * 0.4],
            _ => [Vec3::X * 4., Vec3::Y * 0.4],
        };
        assert_composition_pose(&app, bones, expected);
        assert_seconds(&app, actor, "walk", 0.4);
        assert_seconds(&app, actor, "base-upper", 0.);
    }
}

#[test]
fn additive_groups_keep_legacy_blend_root_and_add_outside_it() {
    // 旧角色图的根下只有一个权重为 1 的 Blend，技能片段都挂在该子节点。
    let mut graph = AnimationGraph::new();
    let old = graph.root;
    let skills = graph.add_blend(1., old);
    let (mut app, actor, bones) = composition_fixture_on(Some(graph), &[], |doc| {
        groups(doc);
        let members = &mut doc.groups[0].members;
        members[0].mask = GroupMask::FullBody;
        members[1].blend = GroupBlend::Add;
        members[1].weight = 0.25;
    });
    select(&mut app, actor, "split");
    assert_composition_pose(&app, bones, [Vec3::X + Vec3::Y * 0.1, Vec3::Y * 0.1]);
    let prepared = &app.world().get::<Active>(actor).unwrap().prepared;
    let graph = app.world().resource::<Assets<AnimationGraph>>().get(&prepared.graph).unwrap();
    assert!(graph.graph.contains_edge(old, skills) && graph.graph.contains_edge(graph.root, old));
}

#[test]
fn joining_and_leaving_a_group_only_starts_or_stops_the_changed_members() {
    let (mut app, actor, bones) = composition_fixture_with(groups);
    for _ in 0..3 { step_composition(&mut app, actor, None); }
    select(&mut app, actor, "split");
    assert_seconds(&app, actor, "walk", 0.4);
    assert_seconds(&app, actor, "base-upper", 0.);
    assert_composition_pose(&app, bones, [Vec3::X * 4., Vec3::Y * 0.4]);
    let active = app.world().get::<Active>(actor).unwrap();
    let player = active.player;
    let target = active.prepared.compiled.layers[0].state_index("split").unwrap();
    let rule = active.prepared.states[0][target].blend_rule.unwrap();
    let node = active.prepared.mixing.rules[rule].regions.iter().flat_map(|points| points.iter())
        .find(|point| point.sample.source == (0, 1)).unwrap().sample.node;
    assert_eq!(app.world().get::<AnimationPlayer>(player).unwrap().animation(node).unwrap().seek_time(), 0.);

    step_composition(&mut app, actor, None);
    select(&mut app, actor, "custom");
    step_composition(&mut app, actor, None);
    step_composition(&mut app, actor, None);
    assert_seconds(&app, actor, "walk", 0.8);
    assert_seconds(&app, actor, "base-upper", 0.4);
    assert_composition_pose(&app, bones, [Vec3::X * 4., Vec3::Y * 0.8]);
    select(&mut app, actor, "walk");
    assert_composition_pose(&app, bones, [Vec3::Y * 0.9; 2]);
    assert!(!app.world().get::<ControllerStatus>(actor).unwrap().members.iter().any(|item| item.state == "base-upper"));
    select(&mut app, actor, "split");
    assert_seconds(&app, actor, "base-upper", 0.);
    assert_seconds(&app, actor, "walk", 1.);
    {
        let mut inputs = app.world_mut().get_mut::<ControllerInputs>(actor).unwrap();
        inputs.set_preview_clock(true);
        inputs.set_preview_layer_stopped(LayerKind::Base, true);
    }
    app.update();
    assert!(app.world().get::<ControllerStatus>(actor).unwrap().members.is_empty());
    assert_eq!(app.world().get::<AnimationPlayer>(player).unwrap().playing_animations().count(), 0);
    app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().set_preview_layer_stopped(LayerKind::Base, false);
    select(&mut app, actor, "split");
    assert_seconds(&app, actor, "walk", 0.);
    assert_seconds(&app, actor, "base-upper", 0.);
}

#[test]
fn an_active_state_follows_skill_time_without_resetting_other_members() {
    let (mut app, actor, bones) = composition_fixture_with(groups);
    for _ in 0..3 { step_composition(&mut app, actor, None); }
    app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().set_overlays(&[(LayerKind::Base, "base-upper".into())]);
    step_composition(&mut app, actor, None);
    let mut window = ActionStateWindow { id: 20, state: "base-upper".into(), seconds: 0.2,
        playback_rate: 2., blend_in: 0., blend_out: 0.2 };
    let apply = |app: &mut App, window: Option<ActionStateWindow>| {
        let windows: Vec<_> = window.into_iter().map(|window| (LayerKind::Base, window)).collect();
        app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().set_member_windows(&windows);
        step_composition(app, actor, None);
    };
    apply(&mut app, Some(window.clone()));
    assert_seconds(&app, actor, "walk", 0.5);
    assert_seconds(&app, actor, "base-upper", 0.2);
    assert_eq!(member(&app, actor, "base-upper").window_id, Some(20));
    // 同一条块持续提交宿主局部时间，混合规则不拥有或重置时间。
    window.seconds = 0.37;
    apply(&mut app, Some(window.clone()));
    assert_seconds(&app, actor, "walk", 0.6);
    assert_seconds(&app, actor, "base-upper", 0.37);
    let held = member(&app, actor, "base-upper");
    window.seconds = 0.8;
    app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().set_member_windows(&[(LayerKind::Base, window.clone())]);
    app.update();
    assert_eq!(member(&app, actor, "base-upper"), held, "整体暂停时不能采用新的技能采样时间");
    window.id += 1;
    window.seconds = 0.02;
    apply(&mut app, Some(window));
    assert_seconds(&app, actor, "walk", 0.7);
    assert_seconds(&app, actor, "base-upper", 0.02);
    assert_eq!(member(&app, actor, "base-upper").window_id, Some(21));
    apply(&mut app, None);
    assert_seconds(&app, actor, "base-upper", 0.22);
    step_composition(&mut app, actor, None);
    assert_seconds(&app, actor, "base-upper", 0.42);
    assert!((member(&app, actor, "base-upper").timeline_weight - 0.5).abs() < 1e-5);
    step_composition(&mut app, actor, None);
    assert_eq!(member(&app, actor, "base-upper").timeline_weight, 0.);
    assert_seconds(&app, actor, "walk", 1.);
    // 技能退出后只停止该成员；回到普通行走仍接着原来的步伐。
    app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().set_overlays(&[]);
    step_composition(&mut app, actor, None);
    assert_composition_pose(&app, bones, [Vec3::Y * 0.1; 2]);
    assert!(app.world().get::<ControllerStatus>(actor).unwrap().member_window_error.is_none());
}

#[test]
fn member_windows_report_invalid_or_inactive_input_and_recover() {
    let (mut app, actor, _) = composition_fixture_with(groups);
    let mut window = ActionStateWindow { id: 1, state: "base-upper".into(), seconds: 0.2,
        playback_rate: 2., blend_in: 0., blend_out: 0.2 };
    app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().set_member_windows(&[(LayerKind::Base, window.clone())]);
    step_composition(&mut app, actor, None);
    assert!(app.world().get::<ControllerStatus>(actor).unwrap().member_window_error.as_deref().unwrap().contains("未在当前组合"));
    select(&mut app, actor, "split");
    assert!(app.world().get::<ControllerStatus>(actor).unwrap().member_window_error.is_none());
    window.seconds = f32::NAN;
    app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().set_member_windows(&[(LayerKind::Base, window.clone())]);
    step_composition(&mut app, actor, None);
    assert!(app.world().get::<ControllerStatus>(actor).unwrap().member_window_error.as_deref().unwrap().contains("必须有效"));
    assert!(member(&app, actor, "base-upper").seconds.is_finite());
    window.seconds = 0.4;
    app.world_mut().get_mut::<ControllerInputs>(actor).unwrap().set_member_windows(&[(LayerKind::Base, window)]);
    step_composition(&mut app, actor, None);
    assert_seconds(&app, actor, "base-upper", 0.4);
    assert!(app.world().get::<ControllerStatus>(actor).unwrap().member_window_error.is_none());
}
