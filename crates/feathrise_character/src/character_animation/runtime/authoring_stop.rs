//! 作者停止的是当前绑定拥有的真实播放器。图、绑定和玩法输入保留供显式点播。

use bevy::{animation::transition::AnimationTransitions, prelude::*};
use feathrise_scene_core::cinematic::CinematicAnimationOwner;

use super::{ControllerBinding, PlaybackOwner};

#[derive(Component)]
pub(super) struct ControllerPlaybackStopped;

/// 停止指定实例的真实控制器。调用方应先核对摆放根及当前 World 实例的代次。
pub fn stop_controller_playback(world: &mut World, actor: Entity, rig: Entity) -> Result<(), &'static str> {
    verify_owner(world, actor, rig)?;
    let mut player = world.get_mut::<AnimationPlayer>(rig).expect("已核对真实播放器");
    player.stop_all();
    // 过渡的主节点和淡出状态独立于 AnimationPlayer，停播时一起归还。
    if let Some(mut transitions) = world.get_mut::<AnimationTransitions>(rig) {
        *transitions = AnimationTransitions::default();
    }
    world.entity_mut(actor).insert(ControllerPlaybackStopped);
    Ok(())
}

/// 在读姿态或放行建模前核对停播仍有效。真实原始姿态由来源消费者另行证明。
pub fn controller_playback_stopped(world: &World, actor: Entity, rig: Entity) -> bool {
    verify_owner(world, actor, rig).is_ok()
        && world.get::<ControllerPlaybackStopped>(actor).is_some()
        && world.get::<AnimationPlayer>(rig).is_some_and(|player| player.playing_animations().next().is_none())
}

/// 只有该实例明确收到新的播放操作时才解除停播。退出编辑模式无须调用。
pub fn start_controller_playback(world: &mut World, actor: Entity, rig: Entity) -> Result<(), &'static str> {
    verify_owner(world, actor, rig)?;
    world.entity_mut(actor).remove::<ControllerPlaybackStopped>();
    Ok(())
}

fn verify_owner(world: &World, actor: Entity, rig: Entity) -> Result<(), &'static str> {
    if world.get::<ControllerBinding>(actor).is_none_or(|binding| binding.player != rig) {
        return Err("场景控制器已换绑");
    }
    let player = world.get::<AnimationPlayer>(rig).ok_or("缺少控制器播放器")?;
    if world.get::<CinematicAnimationOwner>(actor).is_some()
        || match world.get::<PlaybackOwner>(rig) {
            Some(owner) => owner.entity != actor
                || world.get::<AnimationGraphHandle>(rig).is_none_or(|graph| graph.0 != owner.graph),
            None => player.playing_animations().next().is_some(),
        }
    {
        return Err("场景播放器已由其他动画所有者接管");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use bevy::{
        animation::{AnimatedBy, AnimationPlugin, AnimationTargetId, animated_field},
        time::TimeUpdateStrategy,
    };

    use super::*;
    use crate::character_animation::{
        ActionWindow, AnimationControllerPlugin, ControllerAction, ControllerAsset,
        ControllerDefinition, ControllerStatus,
    };

    #[test]
    fn stopped_scene_controller_stays_idle_until_explicit_play() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default(), AnimationPlugin, AnimationControllerPlugin))
            .init_asset::<Gltf>()
            .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(16)));
        let name: AnimationTargetId = ["Rig", "Bone"].into_iter().collect();
        let mut clip = AnimationClip::default();
        clip.add_curve_to_target(name, AnimatableCurve::new(
            animated_field!(Transform::translation),
            ConstantCurve::new(Interval::new(0.0, 1.0).unwrap(), Vec3::X),
        ));
        let world = app.world_mut();
        let clip = world.resource_mut::<Assets<AnimationClip>>().add(clip);
        let (legacy, action_node) = AnimationGraph::from_clip(clip);
        let legacy = world.resource_mut::<Assets<AnimationGraph>>().add(legacy);
        let mut player = AnimationPlayer::default();
        let mut transitions = AnimationTransitions::default();
        transitions.play(&mut player, action_node, Duration::ZERO);
        let rig = world.spawn((Name::new("Rig"), player, transitions, AnimationGraphHandle(legacy.clone()))).id();
        let bone = world.spawn((Name::new("Bone"), Transform::IDENTITY, AnimatedBy(rig), ChildOf(rig), name)).id();
        let definition = ControllerAsset::new(ControllerDefinition::humanoid_template()).unwrap();
        let handle = world.resource_mut::<Assets<ControllerAsset>>().add(definition);
        let binding = ControllerBinding::new(handle, rig).with_base_graph(legacy);
        let actor = world.spawn((binding.clone(), ControllerAction {
            window: Some(ActionWindow {
                id: 1, node: action_node, seconds: 0.25, upper_body_only: false,
                blend_in: 0.0, blend_out: 0.0,
            }),
            ..default()
        })).id();
        let limit = Instant::now() + Duration::from_secs(5);
        while !app.world().get::<ControllerStatus>(actor).unwrap().ready() {
            assert!(Instant::now() < limit, "实际控制器没有完成图采用");
            app.update();
            std::thread::yield_now();
        }
        app.update();
        assert_eq!(app.world().get::<Transform>(bone).unwrap().translation, Vec3::X);
        let graph = app.world().get::<AnimationGraphHandle>(rig).unwrap().0.clone();
        assert!(stop_controller_playback(app.world_mut(), actor, bone).is_err());
        stop_controller_playback(app.world_mut(), actor, rig).unwrap();

        // 模拟场景完整原始姿态已交接；保持 SDK 的采样调度照常运行。
        *app.world_mut().get_mut::<Transform>(bone).unwrap() = Transform::IDENTITY;
        app.world_mut().get_mut::<ControllerAction>(actor).unwrap().window.as_mut().unwrap().seconds = 0.75;
        let edited = ControllerAsset::new(ControllerDefinition::humanoid_template()).unwrap();
        app.world_mut().resource_mut::<Assets<ControllerAsset>>().insert(binding.controller.id(), edited).unwrap();
        for _ in 0..6 {
            app.update();
            assert!(controller_playback_stopped(app.world(), actor, rig));
            assert_eq!(*app.world().get::<Transform>(bone).unwrap(), Transform::IDENTITY);
            assert_eq!(*app.world().get::<ControllerBinding>(actor).unwrap(), binding);
            assert_eq!(app.world().get::<AnimationGraphHandle>(rig).unwrap().0, graph);
            assert!(app.world().get::<AnimationTransitions>(rig).unwrap().get_main_animation().is_none());
        }

        start_controller_playback(app.world_mut(), actor, rig).unwrap();
        while !app.world().get::<ControllerStatus>(actor).unwrap().uses_definition(
            app.world().resource::<Assets<ControllerAsset>>().get(&binding.controller).unwrap(),
        ) {
            assert!(Instant::now() < limit, "显式播放没有重新采用当前定义");
            app.update();
            std::thread::yield_now();
        }
        assert_eq!(app.world().get::<Transform>(bone).unwrap().translation, Vec3::X);
        assert_eq!(app.world().get::<AnimationPlayer>(rig).unwrap().animation(action_node).unwrap().seek_time(), 0.75);
    }
}
