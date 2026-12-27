//! 真实 Bevy 剪辑、角色实例、父链、姿势提交与变换传播的 CPU 帧测量，不包含 GPU 或游戏逻辑。
use super::*;
use bevy::{
    animation::{AnimatedBy, AnimationPlugin, AnimationTargetId, animated_field},
    curve::UnevenSampleAutoCurve,
    time::TimeUpdateStrategy,
};
use std::time::Instant;

fn players(count: usize, springs: bool, collide: bool) -> (App, Vec<Actor>) {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default(), AnimationPlugin, TransformPlugin))
        .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f32(DT)));
    install_pose(&mut app);
    let bone = AnimationTargetId::from_name(&Name::new("根"));
    let mut clip = AnimationClip::default();
    clip.add_curve_to_target(bone, AnimatableCurve::new(animated_field!(Transform::translation),
        UnevenSampleAutoCurve::new([(0., Vec3::ZERO), (0.5, 0.04 * Vec3::Y), (1., Vec3::ZERO)]).unwrap()));
    let clip = app.world_mut().resource_mut::<Assets<AnimationClip>>().add(clip);
    let (graph, node) = AnimationGraph::from_clip(clip);
    let graph = app.world_mut().resource_mut::<Assets<AnimationGraph>>().add(graph);
    let shared = source(collide);
    let actors = (0..count).map(|_| {
        let a = Actor::spawn(&mut app, &shared, springs);
        let mut player = AnimationPlayer::default();
        player.play(node).repeat();
        app.world_mut().entity_mut(a.actor).insert((player, AnimationGraphHandle(graph.clone())));
        app.world_mut().entity_mut(a.joints[0]).insert((AnimatedBy(a.actor), bone));
        a
    }).collect();
    (app, actors)
}

fn run(count: usize, mode: &str, springs: bool, collide: bool, cycles: usize) {
    let (mut app, actors) = players(count, springs, collide);
    let mut samples = Vec::new();
    let mut travel = vec![0_f32; count];
    let mut lag = vec![0_f32; count];
    let mut contacts = vec![false; count];
    for cycle in 0..cycles {
        for frame in 0..120 {
            for (i, actor) in actors.iter().enumerate() {
                let mut pose = motion(frame);
                pose.translation.x += i as f32 * 1.5;
                actor.place(&mut app, pose);
                if frame == 0 && springs {
                    app.world_mut().get_mut::<PoseRig>(actor.actor).unwrap().reset();
                }
            }
            // 输入准备和观测在计时窗外。每种配置独立建世界，首轮预热。
            let start = Instant::now();
            app.update();
            let elapsed = start.elapsed().as_nanos();
            if cycle > 0 { samples.push(elapsed); }
            for (i, a) in actors.iter().enumerate() {
                assert_eq!(a.committed(&app), springs);
                let p = a.points(&app);
                travel[i] = travel[i].max(p[0].y);
                if !springs { continue; }
                for tip in JOINTS {
                    for node in [tip, tip + 2] {
                        lag[i] = lag[i].max(p[node].distance(p[node-1]));
                        let d = gap(&p, node);
                        contacts[i] |= if collide { d.abs() <= EPS } else { d < -EPS };
                        if collide { assert!(d >= -EPS, "第 {frame} 帧角色 {i} 的节点 {node} 穿入"); }
                    }
                }
            }
        }
    }
    assert!(travel.iter().all(|&y| y > 0.03), "某个角色未采样实际播放的曲线");
    if springs {
        assert!(lag.iter().all(|&d| d > 0.01) && contacts.iter().all(|&v| v), "存在未求解的角色");
    }
    if !samples.is_empty() {
        samples.sort_unstable();
        println!("P17_PLAYBACK {}", serde_json::json!({
            "scope":"Bevy App::update with AnimationPlayer and propagation, CPU only",
            "mode":mode, "actors":count, "chains_per_actor":4, "active_springs":if springs {8} else {0},
            "colliders":if collide {3} else {0}, "samples":samples.len(),
            "p50_ns":samples[samples.len()/2], "p95_ns":samples[samples.len()*95/100], "max_ns":samples.last()
        }));
    }
}

#[test]
fn actual_clip_animates_multiple_instances_before_secondary() {
    run(2, "smoke", true, true, 1);
}

#[test]
#[ignore = "独占时段记录同机同档位分布，不设固定耗时门槛"]
fn secondary_playback_cpu_aba() {
    for count in [1, 16, 64] {
        for (mode, springs, collide) in [
            ("fk", false, false), ("spring", true, false), ("body", true, true),
            ("spring_repeat", true, false), ("fk_repeat", false, false),
        ] {
            run(count, mode, springs, collide, 4);
        }
    }
}
