//! 真实 Bevy 骨骼取样验证成员独立计时、组合切换及技能条块，不借用 RPG 源码。

use super::*;

fn groups(doc: &mut ControllerDefinition) {
    let member = |state: &str, mask| GroupMember { layer: LayerKind::Base, state: state.into(),
        mask, weight: 1., blend: GroupBlend::Blend, looping: true };
    doc.groups = vec![
        StateGroup { id: "split".into(), name: "上下身".into(), layer: LayerKind::Base,
            members: vec![member("walk", GroupMask::LowerBody), member("base-upper", GroupMask::UpperBody)] },
        StateGroup { id: "custom".into(), name: "另一种组合".into(), layer: LayerKind::Base,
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

fn member(app: &App, actor: Entity, state: &str) -> MemberStatus {
    app.world().get::<ControllerStatus>(actor).unwrap().members.iter().find(|item| item.state == state).unwrap().clone()
}

fn assert_seconds(app: &App, actor: Entity, state: &str, seconds: f32) {
    let actual = member(app, actor, state).seconds;
    assert!((actual - seconds).abs() < 1e-5, "{state} 应为 {seconds}，实际 {actual}");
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
    let node = active.prepared.states[0][target].group.iter().find(|sample| sample.source == (0, 1)).unwrap().node;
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
