//! 同步采样场景 GLB 的材质与变换，变换轨道由 Avian 驱动碰撞和承托速度。

use avian3d::prelude::{
    AngularVelocity, Collider, ColliderOf, ComputedCenterOfMass, LinearVelocity, Physics,
    PhysicsTime, Position, RigidBody, RigidBodyDisabled, Rotation,
};
use bevy::{ecs::system::EntityCommands, prelude::*};
use bevy_tnua::TnuaNotPlatform;
use feathrise_scene_content::{SceneMotionMaterialSample, SceneMotionPlacementTrack, SceneMotionTrack, ScenePlacementRecord};
use feathrise_scene_core::{cinematic::CinematicPoseOwner, input::EditorInputState, residency::SceneInstanceOwner};
use std::sync::Arc;

use super::ScenePlacementInstance;

mod playback;
mod material;
use playback::MotionOwners;
pub use material::{CinematicMotionMaterialOwner, SceneMotionMaterialOverrides};
pub use playback::{SceneMotionAction, SceneMotionCommand, SceneMotionDirection, SceneMotionFinished, SceneMotionTriggerHit, SceneMotionTriggerTrace};
pub use playback::{ScenePlacementMotionSample, active_scene_motion_clips, sample_placement_clip, sample_scene_placement_clip};
pub(super) use playback::{MotionController, advance as advance_playback, apply_commands, carry as carry_playback};

#[derive(Clone, Debug)]
pub(crate) enum PlacementMotion {
    Legacy(Arc<SceneMotionTrack>),
    Glb(Arc<[SceneMotionPlacementTrack]>),
}

impl PlacementMotion {
    pub(super) fn transform_track(&self) -> Option<&SceneMotionTrack> {
        match self {
            Self::Legacy(track) => Some(track),
            Self::Glb(tracks) => tracks.iter().find(|binding| binding.track.has_transform()).map(|binding| binding.track.as_ref()),
        }
    }

    fn has_material(&self) -> bool {
        matches!(self, Self::Glb(tracks) if tracks.iter().any(|binding| binding.track.has_material()))
    }

    pub(super) fn shares_definition(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Legacy(left), Self::Legacy(right)) => Arc::ptr_eq(left, right),
            (Self::Glb(left), Self::Glb(right)) => Arc::ptr_eq(left, right),
            _ => false,
        }
    }
}

impl From<Arc<SceneMotionTrack>> for PlacementMotion {
    fn from(track: Arc<SceneMotionTrack>) -> Self { Self::Legacy(track) }
}

#[derive(Component)]
pub(super) struct MotionPlatform {
    pub(super) motion: PlacementMotion,
    collider: Option<Entity>,
    pub(super) kinematic: bool,
    animates_material: bool,
    origin: Transform,
    elapsed: Option<f64>,
    binding: Option<usize>,
    routing: Option<(Entity, u64)>,
    enabled: bool,
}

impl MotionPlatform {
    pub(super) fn collider_ready(&self, world: &World, root: Entity) -> bool {
        world.get::<RigidBody>(root) == Some(&RigidBody::Kinematic)
            && self.collider.is_none_or(|collider| world.get::<Collider>(collider).is_some()
                && world.get::<ChildOf>(collider).is_some_and(|parent| parent.parent() == root)
                && world.get::<ColliderOf>(collider).is_some_and(|owner| owner.body == root))
    }
}

pub(super) fn spawn(
    root: &mut EntityCommands,
    transform: Transform,
    record: &ScenePlacementRecord,
    motion: impl Into<PlacementMotion>,
) {
    let motion = motion.into();
    let body = root.id();
    let transform_track = motion.transform_track();
    let kinematic = transform_track.is_some();
    if kinematic {
        // 仅材质动画的对象仍使用原有静态碰撞，不把三角网换成承托盒。
        root.insert((RigidBody::Kinematic, RigidBodyDisabled, TnuaNotPlatform));
    }
    // 作者盒已经包含初始缩放。子盒抵消初值，之后随根的比例变化同步形状和偏心位置。
    let collider = transform_track.and_then(|track| track.collider_for(record)).map(|shape| {
        let size = shape.half_extents * 2.0;
        root.commands().spawn((
            Name::new("场景动画碰撞"), record.collision_layer,
            Collider::cuboid(size.x, size.y, size.z),
            Transform::from_translation(shape.center / transform.scale).with_scale(transform.scale.recip()),
            ChildOf(body),
        )).id()
    });
    let animates_material = record.asset_target.is_builtin_mesh() && motion.has_material();
    root.insert(MotionPlatform {
        motion, collider, kinematic, animates_material, origin: transform,
        elapsed: None, binding: None, routing: None, enabled: false,
    });
}

pub(super) fn drive(
    mut commands: Commands,
    time: Res<Time<Fixed>>,
    physics: Option<Res<Time<Physics>>>,
    editor: Option<Res<EditorInputState>>,
    parents: Query<(&GlobalTransform, &InheritedVisibility)>,
    owners: MotionOwners,
    controllers: Query<&MotionController>,
    mut materials: SceneMotionMaterialOverrides,
    mut platforms: Query<(
        Entity, &ScenePlacementInstance, &ChildOf, &mut MotionPlatform, Option<&SceneInstanceOwner>,
        Has<CinematicPoseOwner>, Has<CinematicMotionMaterialOwner>,
        Option<(&mut Position, &mut Rotation, &mut LinearVelocity, &mut AngularVelocity,
            &ComputedCenterOfMass, &mut Transform, Has<RigidBodyDisabled>)>,
    )>,
) {
    let Some(physics) = physics else { return; };
    let delta = time.delta_secs_f64() * physics.relative_speed_f64();
    // 独立作者宿主继续跑碰撞调试，但作者预览拥有变换，游戏轨迹既不写入也不计时。
    let paused = physics.is_paused() || editor.is_some_and(|input| input.scene_editor_open);
    for (entity, placement, parent, mut platform, owner, cinematic_pose, cinematic_material, body) in &mut platforms {
        let Ok((frame, visibility)) = parents.get(parent.parent()) else { continue; };
        // 子场景候选可能已采用内部摆放，祖先可见性仍挡住尚未发布的整图及已停放的副本。
        let enabled = placement.is_active() && visibility.get();
        // 纯材质动画不接管外部挂在同一实体上的静态刚体。
        let body = body.filter(|_| platform.kinematic);
        if platform.kinematic && enabled != platform.enabled {
            if enabled {
                commands.entity(entity).remove::<(RigidBodyDisabled, TnuaNotPlatform)>();
            } else {
                commands.entity(entity).insert((RigidBodyDisabled, TnuaNotPlatform));
            }
            platform.enabled = enabled;
        } else if body.as_ref().is_some_and(|body| body.6) {
            continue; // 不解除外部物理停用，也不推进该平台的相位。
        }
        if cinematic_pose { continue; } // 演出持有姿态时，碰撞仍服从同一批次的启停门。
        let advancing = enabled && !paused && delta > 0.0;
        let sample = advancing.then(|| sample(&mut platform, &owners, owner, placement, &controllers, delta)).flatten();
        if platform.animates_material && advancing && !cinematic_material {
            materials.apply(entity, sample.as_ref().map_or_else(SceneMotionMaterialSample::default, |sample| sample.2));
        }
        let Some((mut position, mut rotation, mut linear, mut angular, center, mut transform, _)) = body else { continue; };
        let Some((local, reset, _)) = sample else {
            // 手动片段仍在初始姿势，相同承托刚体保持静止并继续提供碰撞。
            linear.set_if_neq(LinearVelocity(Vec3::ZERO));
            angular.set_if_neq(AngularVelocity(Vec3::ZERO));
            continue;
        };
        let target = frame.transform_point(local.translation);
        let target_rotation = frame.rotation() * local.rotation;
        let valid = target.is_finite() && target_rotation.is_finite();
        let mut center = center.0;
        if valid && transform.scale != local.scale {
            // Prepare 会在本步按新比例更新子盒及其质心，角速度补偿也应使用该质心。
            center *= local.scale / transform.scale;
            transform.scale = local.scale;
        }
        if !valid || reset {
            // 第零帧和循环断点采用整套姿态，避免把不相邻的首尾姿态差转成承托冲量。
            if valid {
                position.set_if_neq(Position(target));
                rotation.set_if_neq(Rotation(target_rotation));
            }
            linear.set_if_neq(LinearVelocity(Vec3::ZERO));
            angular.set_if_neq(AngularVelocity(Vec3::ZERO));
            continue;
        }
        let difference = (target_rotation * rotation.0.inverse()).normalize();
        let shortest = if difference.w < 0.0 { -difference } else { difference };
        let spin = shortest.to_scaled_axis() / delta as f32;
        // Avian 积分质心速度；偏心碰撞盒旋转时仍需让模型原点命中作者的下一姿态。
        let displacement = target - position.0 + (target_rotation * center - rotation.0 * center);
        let velocity = displacement / delta as f32;
        linear.set_if_neq(LinearVelocity(if velocity.is_finite() { velocity } else { Vec3::ZERO }));
        angular.set_if_neq(AngularVelocity(if spin.is_finite() { spin } else { Vec3::ZERO }));
    }
}

fn sample(
    platform: &mut MotionPlatform,
    owners: &MotionOwners,
    owner: Option<&SceneInstanceOwner>,
    placement: &ScenePlacementInstance,
    controllers: &Query<&MotionController>,
    delta: f64,
) -> Option<(Transform, bool, SceneMotionMaterialSample)> {
    let MotionPlatform { motion, origin, elapsed, binding, routing, .. } = platform;
    match motion {
        PlacementMotion::Legacy(track) => {
            let (seconds, reset) = elapsed.map_or((0.0, true), |time| track.advance(time, delta));
            *elapsed = Some(seconds);
            Some((track.sample_transform(seconds, *origin), reset, SceneMotionMaterialSample::default()))
        }
        PlacementMotion::Glb(tracks) => {
            let root = owners.active_batch(owner.map(|owner| owner.0), placement.scene_id())?;
            let controller = controllers.get(root).ok()?;
            let revision = (root, controller.routing_revision());
            let mut switched = false;
            if *routing != Some(revision) {
                let next = controller.selected_binding(tracks);
                switched = *binding != next;
                *routing = Some(revision);
                *binding = next;
            }
            let track = &tracks[(*binding)?];
            let (seconds, discontinuity) = controller.sample(track.clip_index)?;
            Some((track.track.sample_transform(seconds, *origin), switched || discontinuity, track.track.sample_material(seconds)))
        }
    }
}

#[cfg(test)]
mod tests;
