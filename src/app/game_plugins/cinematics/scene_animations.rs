//! 演出时间驱动已加载的主场景片段，游戏、试播与冻结导出共用变换和材质采样。

use super::{
    FrameIssue, bindings,
    poses::{self, Leases, Plan},
};
use bevy::{
    ecs::system::SystemState,
    prelude::*,
    tasks::{AsyncComputeTaskPool, Task, futures::check_ready},
};
use feathrise_cinematic::{Cinematic, FrameData, PreparedSceneAnimationTrack};
use feathrise_scene::{
    CinematicMotionMaterialOwner, SceneMotionMaterialOverrides, ScenePlacementMotionSample,
    sample_scene_placement_clip,
};
use feathrise_scene_content::SceneMotionMaterialSample;
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

pub(super) type SceneAnimationSamples = HashMap<Entity, (f32, ScenePlacementMotionSample)>;
type AnimationTiming = Vec<PreparedSceneAnimationTrack>;

enum Timing {
    Pending(Arc<Cinematic>, Task<AnimationTiming>),
    Ready(Arc<Cinematic>, AnimationTiming),
}

#[derive(Default)]
pub(super) struct SceneAnimations {
    timing: Option<Timing>,
    poses: Leases,
    materials: MaterialLeases,
}

impl SceneAnimations {
    pub fn prepare(
        &mut self,
        world: &World,
        frame: &FrameData,
    ) -> Result<SceneAnimationSamples, FrameIssue> {
        if frame.document.scene_animations.is_empty() {
            return Ok(HashMap::new());
        }
        let prepared = self.prepare_timing(&frame.document)?;
        let time = frame.time.max(0.0).min(frame.document.duration);
        let mut placements = SceneAnimationSamples::new();
        for (track, timing) in frame.document.scene_animations.iter().zip(prepared) {
            let Some(sample) = timing.sample(time) else {
                continue;
            };
            let scope = bindings::animation_scope(
                world,
                frame.instance.as_deref(),
                track.instance.as_deref(),
            )?;
            let clip = scope.motion_clip(world, &track.clip_id)?;
            for placement in clip.placements() {
                let entity = scope.target(world, placement, false)?;
                // 与场景播放器一致，重叠对象服从最近一次明确播放。同一时刻由演出轨道顺序决胜。
                if placements
                    .get(&entity)
                    .is_some_and(|(time, _)| *time > sample.activated_at)
                {
                    continue;
                }
                let value =
                    sample_scene_placement_clip(world, entity, &track.clip_id, sample.seconds)?;
                placements.insert(entity, (sample.activated_at, value));
            }
        }
        Ok(placements)
    }

    fn prepare_timing(
        &mut self,
        document: &Arc<Cinematic>,
    ) -> Result<&[PreparedSceneAnimationTrack], FrameIssue> {
        if let Some(Timing::Pending(source, task)) = &mut self.timing {
            let timing = check_ready(task).ok_or(FrameIssue::Waiting)?;
            self.timing =
                Arc::ptr_eq(source, document).then(|| Timing::Ready(source.clone(), timing));
        }
        // 上一个文档的任务完成后才腾出唯一槽位，取消和重开不会累积后台工作。
        if !matches!(&self.timing, Some(Timing::Ready(source, _)) if Arc::ptr_eq(source, document))
        {
            let source = document.clone();
            let task = AsyncComputeTaskPool::get().spawn(async move {
                source
                    .scene_animations
                    .iter()
                    .map(|track| track.prepare())
                    .collect()
            });
            self.timing = Some(Timing::Pending(document.clone(), task));
            return Err(FrameIssue::Waiting);
        }
        let Some(Timing::Ready(_, timing)) = &self.timing else {
            unreachable!();
        };
        Ok(timing)
    }

    pub fn apply(
        &mut self,
        world: &mut World,
        placements: &SceneAnimationSamples,
        explicit_poses: &HashSet<Entity>,
    ) {
        // 显式物件姿态拥有自己的接管和终态，场景片段仍可独立提供材质。
        let poses = placements
            .iter()
            .filter_map(|(&entity, (_, sample))| {
                sample
                    .pose
                    .filter(|_| !explicit_poses.contains(&entity))
                    .map(|_| entity)
            })
            .collect::<HashSet<_>>();
        self.poses.remove_missing(world, &poses, &HashSet::new());
        for entity in poses {
            let pose = placements[&entity].1.pose.unwrap();
            self.poses.apply(
                world,
                &Plan {
                    entity,
                    pose: Some(poses::local_to_world(world, entity, pose)),
                    clip: None,
                },
            );
        }
        self.materials.apply(world, placements);
    }

    pub fn release(&mut self, world: &mut World) {
        self.poses.release(world, false);
        self.materials.apply(world, &HashMap::new());
    }
}

type MaterialAccess = (
    SceneMotionMaterialOverrides<'static, 'static>,
    Commands<'static, 'static>,
);

#[derive(Default)]
struct MaterialLeases {
    access: Option<SystemState<MaterialAccess>>,
    original: HashMap<Entity, SceneMotionMaterialSample>,
}

impl MaterialLeases {
    fn apply(&mut self, world: &mut World, samples: &SceneAnimationSamples) {
        if self.original.is_empty()
            && !samples
                .values()
                .any(|(_, sample)| sample.material.is_some())
        {
            return;
        }
        let access = self.access.get_or_insert_with(|| SystemState::new(world));
        let (mut materials, mut commands) =
            access.get_mut(world).expect("材质取样只使用可选资产和查询");
        self.original.retain(|&entity, original| {
            if samples
                .get(&entity)
                .is_some_and(|(_, sample)| sample.material.is_some())
            {
                return true;
            }
            materials.apply(entity, *original);
            commands
                .entity(entity)
                .try_remove::<CinematicMotionMaterialOwner>();
            false
        });
        for (&entity, (_, sample)) in samples {
            let Some(material) = sample.material else {
                continue;
            };
            self.original.entry(entity).or_insert_with(|| {
                commands
                    .entity(entity)
                    .try_insert(CinematicMotionMaterialOwner);
                materials.current(entity)
            });
            materials.apply(entity, material);
        }
        // 在同一个呈现回执内更新材质和租约，下一次固定步不会抢写纯材质对象。
        access.apply(world);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use avian3d::prelude::{LinearVelocity, Position, RigidBody};
    use feathrise_scene_core::cinematic::CinematicPoseOwner;

    #[test]
    fn scene_pose_lease_yields_to_explicit_pose_and_restores_playfield() {
        let mut world = World::new();
        let origin = Transform::from_translation(Vec3::Y);
        let velocity = LinearVelocity(Vec3::Z);
        let entity = world
            .spawn((origin, RigidBody::Kinematic, Position(Vec3::Y), velocity))
            .id();
        let mut animation = SceneAnimations::default();
        let target = Transform::from_translation(Vec3::X * 3.0);
        let samples = SceneAnimationSamples::from([(
            entity,
            (
                0.0,
                ScenePlacementMotionSample {
                    pose: Some(target),
                    material: None,
                },
            ),
        )]);
        animation.apply(&mut world, &samples, &HashSet::new());
        assert_eq!(world.get::<Transform>(entity), Some(&target));
        assert_eq!(
            world.get::<Position>(entity),
            Some(&Position(target.translation))
        );
        assert_eq!(
            world.get::<LinearVelocity>(entity),
            Some(&LinearVelocity(Vec3::ZERO))
        );
        assert!(world.get::<CinematicPoseOwner>(entity).is_some());

        animation.apply(&mut world, &samples, &HashSet::from([entity]));
        assert_eq!(world.get::<Transform>(entity), Some(&origin));
        assert!(world.get::<CinematicPoseOwner>(entity).is_none());

        animation.apply(&mut world, &samples, &HashSet::new());
        animation.release(&mut world);
        assert_eq!(world.get::<Transform>(entity), Some(&origin));
        assert_eq!(
            world.get::<Position>(entity),
            Some(&Position(origin.translation))
        );
        assert_eq!(world.get::<LinearVelocity>(entity), Some(&velocity));
        assert!(world.get::<CinematicPoseOwner>(entity).is_none());
    }
}
