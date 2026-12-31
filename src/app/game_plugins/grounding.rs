//! 所有使用 SceneRuntimePlugin 的宿主共用碰撞资格。角色就绪可能依赖贴地，不能等待整场启动结束。

use bevy::prelude::*;
use feathrise_grounding::{GroundSnap, GroundingSet};
use feathrise_portal::{Portal, PortalLabel};
use feathrise_scene::{
    DynamicSceneRuntimeStatus, DynamicTerrainHeightStatus, SceneApplicationSet, ScenePlacementRuntimeStatus,
    SubsceneActive, TerrainGroundEpoch, TerrainObjectQueries,
};
use feathrise_scene_content::{ActiveDynamicScene, SceneId};
use feathrise_scene_core::{
    input::{GamePauseSystemSet, WorldPauseBlockers},
    residency::{ResidentSceneToken, SceneResidencyActivity},
    state::{in_active_scene, scene_collision_ready},
};

#[derive(Default, Resource)]
struct GroundingScene(Option<CollisionVersion>);

struct CollisionVersion {
    scene: Option<SceneId>,
    resident: Option<ResidentSceneToken>,
    dynamic: u64,
    placements: u64,
    subscenes: Option<(Entity, u32)>,
    height: u64,
    terrain: Option<TerrainGroundEpoch>,
}

pub(super) fn install(app: &mut App) {
    app.init_resource::<GroundingScene>()
        .add_systems(
            Update,
            in_active_scene()
                .and_then(scene_collision_ready)
                .pipe(prepare)
                .after(SceneApplicationSet::PublishSource)
                .after(GamePauseSystemSet::CollectBlockers)
                .in_set(GroundingSet::Prepare),
        )
        .configure_sets(
            Update,
            GroundingSet::Snap.run_if(|scene: Res<GroundingScene>| scene.0.is_some()),
        );
}

fn prepare(
    In(allowed): In<bool>,
    blockers: Option<Res<WorldPauseBlockers>>,
    activity: Option<Res<SceneResidencyActivity>>,
    active: Option<Res<ActiveDynamicScene>>,
    dynamic: Option<Res<DynamicSceneRuntimeStatus>>,
    placements: Option<Res<ScenePlacementRuntimeStatus>>,
    subscenes: Query<(Entity, Ref<SubsceneActive>)>,
    height: Option<Res<DynamicTerrainHeightStatus>>,
    surfaces: TerrainObjectQueries,
    mut scene: ResMut<GroundingScene>,
    mut anchors: Query<&mut GroundSnap, Or<(With<Portal>, With<PortalLabel>)>>,
) {
    if !allowed || blockers.is_some_and(|blockers| blockers.scene_collision_reload) {
        // 重新开放时即使仍是同一张图，也不能复用旧空间索引的命中高度。
        if scene.0.is_some() {
            scene.0 = None;
        }
        return;
    }
    let id = active.as_deref().and_then(|active| active.scene_id.as_ref());
    let resident = activity.and_then(|activity| activity.active);
    let dynamic = dynamic.map_or(0, |status| status.revision);
    let placements = placements.map_or(0, |status| status.revision);
    // 通知重放也会推进场景图修订。只有活动批次切换或实际移动才改变这份标记。
    let subscenes = subscenes
        .single()
        .ok()
        .map(|(entity, active)| (entity, active.last_changed().get()));
    // 主图地表可在同一 GLB 路径原位替换。独立地形只取已采用批次，不跟随玩家的分页窗口。
    let height = height.map_or(0, |status| status.applied_generation);
    let terrain = id.and_then(|id| surfaces.ground_epoch(id));
    // 只比较已采用的碰撞来源。候选进度、失败尝试及诊断文字变化不重新吸附。
    if scene.0.as_ref().is_some_and(|old| {
        old.scene.as_ref() == id
            && old.resident == resident
            && old.dynamic == dynamic
            && old.placements == placements
            && old.subscenes == subscenes
            && old.height == height
            && old.terrain == terrain
    }) {
        return;
    }
    scene.0 = Some(CollisionVersion {
        scene: id.cloned(),
        resident,
        dynamic,
        placements,
        subscenes,
        height,
        terrain,
    });
    for mut anchor in &mut anchors {
        anchor.request();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use feathrise_scene_core::state::{ScenePhase, SceneStartupGate};

    #[derive(Resource, Default)]
    struct Probes(usize);

    fn app() -> App {
        let mut app = App::new();
        app.insert_resource(State::new(ScenePhase::Active))
            .init_resource::<Probes>()
            .init_resource::<WorldPauseBlockers>()
            .init_resource::<SceneResidencyActivity>()
            .init_resource::<ScenePlacementRuntimeStatus>()
            .configure_sets(Update, (GroundingSet::Prepare, GroundingSet::Snap).chain())
            .add_systems(Update, (|mut p: ResMut<Probes>| p.0 += 1).in_set(GroundingSet::Snap));
        install(&mut app);
        app
    }

    #[test]
    fn scene_collision_gate_does_not_wait_for_application_startup() {
        let mut app = app();
        app.insert_resource(SceneStartupGate::waiting_for_collision(ScenePhase::Active));
        app.update();
        assert_eq!(app.world().resource::<Probes>().0, 0);
        app.world_mut().resource_mut::<SceneStartupGate>().collision_ready = true;
        app.update();
        assert_eq!(app.world().resource::<Probes>().0, 1);
        app.world_mut().remove_resource::<SceneStartupGate>();
        app.world_mut().resource_mut::<SceneResidencyActivity>().switching = true;
        app.update();
        assert_eq!(app.world().resource::<Probes>().0, 1);
        app.world_mut().resource_mut::<SceneResidencyActivity>().switching = false;
        app.update();
        assert_eq!(app.world().resource::<Probes>().0, 2);
        app.insert_resource(State::new(ScenePhase::Loading));
        app.update();
        assert_eq!(app.world().resource::<Probes>().0, 2);
    }

    #[test]
    fn recheck_only_static_portals_on_collision_adoption_or_reload() {
        let mut app = app();
        let anchor = app
            .world_mut()
            .spawn((
                Portal {
                    target_scene: ScenePhase::Active,
                    target_scene_id: None,
                    target_display_name: String::new(),
                    spawn_position: Vec3::ZERO,
                    label: String::new(),
                },
                GroundSnap::after_physics_step(0.04),
            ))
            .id();
        let mut settled = GroundSnap::new(1.0);
        settled.resolve(5.0);
        let actor = app.world_mut().spawn(settled).id();
        let pending = |app: &App| app.world().get::<GroundSnap>(anchor).unwrap().is_pending();
        app.update();
        app.world_mut().get_mut::<GroundSnap>(anchor).unwrap().resolve(2.04);
        app.init_resource::<DynamicTerrainHeightStatus>()
            .init_resource::<feathrise_scene::SubsceneRuntimeStatus>();
        app.world_mut()
            .resource_mut::<feathrise_scene::SubsceneRuntimeStatus>()
            .applied_revision += 1;
        app.world_mut()
            .resource_mut::<DynamicTerrainHeightStatus>()
            .desired_generation += 1;
        app.world_mut()
            .resource_mut::<ScenePlacementRuntimeStatus>()
            .attempt_revision += 1;
        app.update();
        assert!(!pending(&app));
        app.world_mut().resource_mut::<ScenePlacementRuntimeStatus>().revision += 1;
        app.update();
        assert!(pending(&app));
        app.world_mut().get_mut::<GroundSnap>(anchor).unwrap().resolve(4.04);
        app.world_mut()
            .resource_mut::<WorldPauseBlockers>()
            .scene_collision_reload = true;
        app.update();
        assert_eq!(app.world().resource::<Probes>().0, 3);
        app.world_mut()
            .resource_mut::<WorldPauseBlockers>()
            .scene_collision_reload = false;
        app.update();
        assert!(pending(&app));
        app.world_mut().get_mut::<GroundSnap>(anchor).unwrap().resolve(6.04);
        app.world_mut()
            .resource_mut::<DynamicTerrainHeightStatus>()
            .applied_generation += 1;
        app.update();
        assert!(pending(&app));
        app.world_mut().get_mut::<GroundSnap>(anchor).unwrap().resolve(8.04);
        let batch = app.world_mut().spawn(SubsceneActive).id();
        app.update();
        assert!(pending(&app));
        app.world_mut().get_mut::<GroundSnap>(anchor).unwrap().resolve(8.04);
        app.update();
        assert!(!pending(&app));
        app.world_mut().get_mut::<SubsceneActive>(batch).unwrap().set_changed();
        app.update();
        assert!(pending(&app));
        assert_eq!(app.world().get::<GroundSnap>(actor).unwrap().snapped_y(), Some(5.0));
    }
}
