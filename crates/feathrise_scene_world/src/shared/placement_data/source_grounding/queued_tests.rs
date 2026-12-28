//! 同实体先排队，换入另一同代资产后再应用旧命令。真实请求和换单均由 SpawnScene 发出。
use super::super::{
    components::PlacementInstanceGate,
    source_mesh_properties::grounding_tests::{grounding_receipt, source_asset},
};
use super::*;
use bevy::{app::SpawnScene, ecs::world::CommandQueue};

#[test]
fn queued_writes_and_receipt_reject_same_epoch_rebinding_without_losing_the_new_request() {
    let ready = grounding_receipt(PlacementInstanceGate::new(false), |world, root| {
        let ticket =
            |world: &World| world.resource::<SourceGroundingWork>().requests[&root].clone();
        let old = ticket(world);
        let child = world.spawn((Transform::IDENTITY, ChildOf(root))).id();
        let mut queue = CommandQueue::default();
        let mut commands = Commands::new(&mut queue, world);
        queue_writes(
            &mut commands,
            old.clone(),
            Arc::new(vec![(child, Vec3::Y)]),
            0..1,
        );
        queue_ready(&mut commands, old.clone());

        let next = source_asset(world);
        world.entity_mut(root).insert(WorldAssetRoot(next));
        world.run_schedule(SpawnScene);
        world.flush();
        let new = ticket(world);
        assert_eq!(new.epoch, old.epoch);
        assert_ne!(new.asset, old.asset);
        assert_ne!(new.instance, old.instance);
        queue.apply(world);
        assert_eq!(
            world.get::<Transform>(child).unwrap().translation,
            Vec3::ZERO
        );
        assert!(world.get::<SourceGroundingReady>(root).is_none());
        assert_eq!(ticket(world), new);
        world.run_schedule(Update);
    });
    assert!(ready, "旧命令失效，新请求必须仍能沿正式路径完成定位");
}
