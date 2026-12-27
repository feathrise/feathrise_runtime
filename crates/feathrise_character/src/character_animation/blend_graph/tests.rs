//! 通过正式解析器和控制器校验入口检查共享图、错误路径与旧资产往返。
use super::*;
use crate::character_animation::{BlendSpace, DirectionAxis, FootMarkers, FootSync, GroupMask, GroupMember, Parameter, Value};

fn node(id: &str, op: BlendOp) -> BlendNode {
    BlendNode { id: id.into(), position: [24., 48.], op }
}
fn member(id: &str) -> BlendOp {
    BlendOp::Member { layer: LayerKind::Movement, state: id.into() }
}
fn sub(id: &str) -> BlendOp { BlendOp::Subgraph { graph: id.into() } }
fn link(from: &str, to: &str, port: BlendPort) -> BlendLink {
    BlendLink { from: from.into(), to: to.into(), port }
}
pub(in crate::character_animation) fn graph(id: &str, a: BlendOp, b: BlendOp) -> BlendGraph {
    BlendGraph {
        id: id.into(), name: id.into(), bindings: vec![],
        nodes: vec![node("a", a), node("b", b),
            node("mix", BlendOp::Mix { blend: GroupBlend::Blend, factor: 0.4 }),
            node("out", BlendOp::Output)],
        links: vec![link("a", "mix", BlendPort::A), link("b", "mix", BlendPort::B),
            link("mix", "out", BlendPort::Pose)],
    }
}

fn fixture() -> ControllerDefinition {
    // 模板含 walk ⇄ run 等合法往返边。两支共享同一移动图，不复制状态和时钟。
    let mut doc = ControllerDefinition::humanoid_template();
    doc.groups.push(StateGroup {
        id: "stride".into(), name: "移动".into(), layer: LayerKind::Movement,
        members: ["walk", "run"].map(|state| GroupMember {
            layer: LayerKind::Movement, state: state.into(), weight: 1., looping: true,
            mask: GroupMask::FullBody, blend: GroupBlend::Blend,
        }).into(),
        blend_space: None,
    });
    doc.blend_graphs = vec![
        graph("root", sub("left"), sub("right")),
        graph("left", sub("common"), member("walk")),
        graph("right", member("run"), sub("common")),
        graph("common", member("walk"), member("run")),
    ];
    doc.blend_graphs[0].bindings.push(BlendBinding { layer: LayerKind::Movement, rule: "stride".into() });
    doc
}

#[test]
fn diamond_keeps_layer_identity_reordering_and_bidirectional_transitions() {
    let mut doc = fixture();
    doc.validate().unwrap();
    doc.blend_graphs.reverse();
    doc.blend_graphs[0].nodes.reverse();
    doc.blend_graphs[0].name = "共享步态".into();
    doc.groups[0].members.reverse();
    let reopened: ControllerDefinition = serde_json::from_slice(&serde_json::to_vec(&doc).unwrap()).unwrap();
    reopened.validate().unwrap();
    assert_eq!(reopened, doc);
    assert_eq!(reopened.blend_graph(&reopened.groups[0]).unwrap().id, "root");
    assert!(reopened.can_play_members(&reopened.groups[0]));
}

#[test]
fn cycles_report_the_full_closed_path_even_outside_a_bound_root() {
    let mut doc = fixture();
    doc.blend_graphs[3].nodes[0].op = sub("root");
    assert!(doc.validate().unwrap_err().contains("root → left → common → root"));
    doc.blend_graphs = vec![graph("orphan", sub("orphan"), member("run"))];
    assert!(doc.validate().unwrap_err().contains("orphan → orphan"));
    let mut local = graph("local", member("run"), member("walk"));
    local.nodes[0].op = BlendOp::Mix { blend: GroupBlend::Add, factor: -0.2 };
    local.links.extend([link("mix", "a", BlendPort::A), link("b", "a", BlendPort::B)]);
    doc.blend_graphs = vec![local];
    doc.blend_graphs[0].name = "挥剑".into();
    assert!(doc.validate().unwrap_err().contains("图「挥剑」循环引用 叠加 1 → 混合 3 → 叠加 1"));
}

#[test]
fn invalid_drafts_never_reach_controller_assets() {
    let invalid = |change: fn(&mut BlendGraph), expected: &str| {
        let mut doc = fixture();
        change(&mut doc.blend_graphs[0]);
        let error = doc.validate().unwrap_err();
        assert!(error.contains(expected), "{error}");
        assert!(crate::character_animation::ControllerAsset::new_for_preview(doc).is_err());
    };
    invalid(|g| g.nodes[0].id = "b".into(), "重复");
    invalid(|g| g.links[0].from = "gone".into(), "gone");
    invalid(|g| g.nodes[1].op = sub("gone"), "子图 gone");
    invalid(|g| g.nodes[1].op = member("gone"), "状态 Movement/gone");
    invalid(|g| g.links[0].port = BlendPort::Pose, "端口");
    invalid(|g| g.links[1].port = BlendPort::A, "重复接线");
    invalid(|g| { g.links.pop(); }, "缺少输入");
    invalid(|g| g.nodes.push(node("extra", BlendOp::Output)), "唯一输出");
    invalid(|g| { g.nodes.pop(); }, "唯一输出");
    invalid(|g| g.nodes.push(node("loose", member("run"))), "未接入输出");
    invalid(|g| g.nodes[0].position[1] = f32::INFINITY, "位置");
    invalid(|g| g.nodes[2].op = BlendOp::Mix { blend: GroupBlend::Blend, factor: -0.1 }, "系数");
    invalid(|g| g.bindings.push(g.bindings[0].clone()), "重复绑定");
    invalid(|g| g.bindings[0].layer = LayerKind::Action, "不存在");
    invalid(|g| g.nodes[0].op = member("jump"), "成员不一致");
}

#[test]
fn legacy_groups_round_trip_without_graph_fields_or_sample_permutation() {
    let mut doc = fixture();
    doc.blend_graphs.clear();
    doc.parameters.push(Parameter { id: "heading".into(), name: "朝向".into(), default: Value::Float(-90.) });
    doc.groups[0].members[0].weight = 0.;
    doc.groups[0].blend_space = Some(BlendSpace {
        parameter: "speed".into(), thresholds: vec![6., 2.],
        direction: Some(DirectionAxis { parameter: "heading".into(), degrees: vec![170., -170.] }),
        sync: Some(FootSync { group: "gait".into(), markers: vec![None, Some(FootMarkers { left: 0.85, right: 0.33 })] }),
    });
    let original = serde_json::to_value(&doc).unwrap();
    assert!(original.get("blend_graphs").is_none());
    let reopened: ControllerDefinition = serde_json::from_value(original.clone()).unwrap();
    reopened.validate().unwrap();
    assert_eq!(serde_json::to_value(&reopened).unwrap(), original);
    doc.blend_graphs = fixture().blend_graphs;
    doc.validate().unwrap();
    assert_eq!(doc.groups, reopened.groups);
}

#[test]
fn deep_shared_chain_uses_no_recursion_or_path_expansion() {
    let mut doc = fixture();
    let end = 4096;
    for n in 0..end {
        let child = if n + 1 == end { "common".into() } else { format!("level-{}", n + 1) };
        doc.blend_graphs.push(graph(&format!("level-{n}"), sub(&child), sub(&child)));
    }
    doc.blend_graphs[1].nodes[0].op = sub("level-0");
    doc.validate().unwrap();
}

#[test]
fn graph_plan_shares_diamonds_ignores_layout_and_keeps_signed_additive_paths() {
    let mut doc = fixture();
    doc.validate().unwrap();
    let first = plan::plans(&doc);
    let root = first[0].as_ref().unwrap();
    let normal = root.weights(&[true, true]);
    // common = 0.6 walk + 0.4 run，left = 0.76 walk，right = 0.24 walk。
    assert!((normal[0][0] - 0.552).abs() < 1e-6 && (normal[1][0] - 0.448).abs() < 1e-6);
    assert_eq!(root.weights(&[false, true]), [[0., 0.], [1., 0.]]);
    doc.blend_graphs[0].name = "新名字".into();
    doc.blend_graphs[1].nodes.reverse();
    doc.blend_graphs[2].nodes[0].position[0] += 70.;
    assert!(first == plan::plans(&doc));
    doc.blend_graphs[0].nodes[2].op = BlendOp::Mix { blend: GroupBlend::Add, factor: -0.25 };
    doc.validate().unwrap();
    let revised = plan::plans(&doc);
    assert!(first != revised);
    let mixed = revised[0].as_ref().unwrap().weights(&[true, true]);
    assert!((mixed[0][0] - 0.76).abs() < 1e-6 && (mixed[0][1] + 0.06).abs() < 1e-6);
    assert!((mixed[1][0] - 0.24).abs() < 1e-6 && (mixed[1][1] + 0.19).abs() < 1e-6);
    doc.blend_graphs[0].bindings.clear();
    assert!(plan::plans(&doc).is_empty());
}
