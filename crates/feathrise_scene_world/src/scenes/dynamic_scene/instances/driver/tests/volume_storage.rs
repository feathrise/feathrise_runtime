//! 真正创建实例并切换作者归属，设备能力共享，作者控制状态按对象隔离。

use super::*;
use crate::{
    TerrainObjectAuthoringTarget, TerrainVolumeStreamControl as Control, VolumeSurfaceFields,
    scenes::dynamic_scene::instances::{terrain_sources, test_apply_authoring_target},
};
use feathrise_scene_content::SceneInstanceId;

type Controls = InstanceResourceTable<Control>;

#[test]
fn volume_storage_limit_reaches_unselected_terrain_and_subscene_without_author_input() {
    let (mut app, map) = fixture();
    app.init_instance_resource::<Control>();
    let buffer = bevy::render::storage::ShaderBuffer::from(vec![UVec4::ZERO; 16]);
    let limit = buffer.cast_slice::<u8>().unwrap().len() as u64 - 1;
    let fields = VolumeSurfaceFields(default(), Arc::new(std::sync::Mutex::new(Some(buffer))));
    let mut root = app.world_mut().resource_mut::<Control>();
    root.gpu_storage_limit = Some(limit);
    root.excluded = Some("root".into());
    root.physics_focus = Some(Vec3::X);
    create_candidate(&mut app, &map, Arc::from([object("independent")]), 2);
    let world = app.world_mut();
    let mut node = graph(&map, Arc::from([]), 2)[0].clone();
    node.path = SceneInstancePath::root(SceneId::parse("MAP-parent").unwrap())
        .child(SceneInstanceId::parse("child").unwrap());
    let child = world.spawn_empty().id();
    initialize_instance_context(world, child);
    terrain_sources::initialize(world, child, &node, None);
    let table = world.resource::<Controls>();
    assert_eq!(table.values.len(), 2);
    for stream in table.values.values() {
        assert_eq!(stream.gpu_storage_limit, Some(limit));
        assert!(
            fields
                .validate_storage_limit(stream.gpu_storage_limit)
                .is_err()
        );
        assert!(stream.excluded.is_none() && stream.physics_focus.is_none());
    }
}

#[test]
fn volume_storage_limit_survives_preview_swaps_with_missing_owners() {
    let (mut app, map) = fixture();
    app.init_instance_resource::<Control>();
    app.world_mut().resource_mut::<Control>().gpu_storage_limit = Some(2048);
    let terrain = object("swap");
    let id = terrain.id.clone();
    create_candidate(&mut app, &map, Arc::from([terrain]), 2);
    let world = app.world_mut();
    let mut runtime = world.resource_mut::<SubsceneRuntime>();
    runtime.active = runtime.candidate.take();
    let entity = runtime.active.as_ref().unwrap().contexts[0].entity;
    table_mut::<Control>(world, entity).excluded = Some("private".into());
    world
        .resource_mut::<TerrainObjectAuthoringTarget>()
        .scene_id = Some(map);
    for selected in [true, false, true] {
        world.resource_mut::<TerrainObjectAuthoringTarget>().terrain = selected.then(|| id.clone());
        test_apply_authoring_target(world);
        let root = world.resource::<Control>();
        let parked = &world.resource::<Controls>().values[&entity];
        assert_eq!(root.gpu_storage_limit, Some(2048));
        assert_eq!(parked.gpu_storage_limit, Some(2048));
        assert_eq!(root.excluded.as_deref(), selected.then_some("private"));
        assert_eq!(parked.excluded.as_deref(), (!selected).then_some("private"));
    }
}
