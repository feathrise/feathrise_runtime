//! 切回未保存场景时，每个直系地形读取同一摆放文档；编辑中的窗口控制仍归选中对象。

use super::*;
use crate::scenes::dynamic_scene::author_sources::{TerrainAuthorRes, TerrainAuthorResMut};
use crate::scenes::dynamic_scene::{
    DynamicScenePlugin, TerrainVolumeStreamStatus,
    instances::{
        TerrainObjectInstance,
        authoring_target::{rebind_volume_roots, transfer_volume_previews},
        test_apply_authoring_target,
    },
    resources::DynamicSceneRuntimeState,
    terrain_topology::{
        TerrainTopologyRuntime, collect_terrain_topology, publish_terrain_topology,
    },
    volume_stream,
};
use crate::shared::placement_data::terrain_topology_test_support::collision_fixture;
use crate::{
    ScenePlacementInstance, ScenePlacementRuntimePhase, ScenePlacementRuntimeStatus,
    StreamedVolumeResident, TerrainObjectAuthoringTarget, TerrainVolumeAuthorPreviewRoot,
    TerrainVolumePreviewRequest as Request, TerrainVolumePreviewTarget, TerrainVolumeStreamControl,
};
use feathrise_scene_content::{
    SceneAuthorPreview, SceneAuthorPreviewHandles, SceneInstanceId, ScenePlacementRecord,
};

fn installed() -> (App, SceneId) {
    installed_with(|_| {})
}

fn installed_with(configure: impl FnOnce(&mut App)) -> (App, SceneId) {
    // Avian 必须在首个批次刚体出现前注册必需组件。
    let (mut app, map) = fixture_with(configure);
    feathrise_scene_terrain::install(&mut app);
    app.init_asset::<Image>()
        .init_asset::<bevy::shader::Shader>()
        .init_instance_resource::<ScenePlacementRuntimeState>()
        .init_instance_resource::<ScenePlacementRuntimeStatus>()
        .add_plugins(DynamicScenePlugin)
        .insert_resource(ActiveDynamicScene {
            scene_id: Some(map.clone()),
        });
    (app, map)
}

fn focus(world: &mut World, scene: &SceneId, terrain: Option<&TerrainId>) {
    let mut target = world.resource_mut::<TerrainObjectAuthoringTarget>();
    target.scene_id = Some(scene.clone());
    target.terrain = terrain.cloned();
    test_apply_authoring_target(world);
}

fn sources(
    preview: TerrainAuthorRes<SceneAuthorPreview>,
    stream: TerrainAuthorResMut<TerrainVolumeStreamControl>,
) -> (bool, bool) {
    (preview.active.is_some(), stream.excluded.is_some())
}

#[test]
fn direct_terrain_reads_the_scene_document_even_when_unselected_but_nested_terrain_never_does() {
    let (mut app, map) = fixture();
    app.init_resource::<ActiveDynamicScene>()
        .init_instance_resource::<SceneAuthorPreview>()
        .init_instance_resource::<TerrainVolumeStreamControl>();
    let terrain = object("cave");
    let id = terrain.id.clone();
    create_candidate(&mut app, &map, Arc::from([terrain]), 2);
    let world = app.world_mut();
    let entity = world
        .resource::<SubsceneRuntime>()
        .candidate
        .as_ref()
        .unwrap()
        .contexts[0]
        .entity;
    world.resource_mut::<SceneRuntimeScope>().instance = Some(entity);
    world
        .resource_mut::<ActiveDynamicScene>()
        .select(map.clone());
    world.resource_mut::<SceneAuthorPreview>().active = Some(SceneAuthorPreviewHandles {
        scene_id: map.clone(),
        placements: default(),
        portals: default(),
        boundaries: None,
    });
    world.resource_mut::<TerrainVolumeStreamControl>().excluded = Some("draft".into());
    assert_eq!(world.run_system_cached(sources).unwrap(), (true, false));
    world.insert_resource(TerrainObjectAuthoringTarget::test_applied(map, id, entity));
    assert_eq!(world.run_system_cached(sources).unwrap(), (true, true));
    let other = SceneId::parse("MAP-other").unwrap();
    world
        .resource_mut::<ActiveDynamicScene>()
        .select(other.clone());
    assert_eq!(world.run_system_cached(sources).unwrap(), (false, false));
    // 同源嵌套实例也不能借用主图未保存的文档。
    let mut node = world.get_mut::<SubsceneInstance>(entity).unwrap();
    node.path = SceneInstancePath::root(other)
        .child(SceneInstanceId::parse("nested").unwrap())
        .terrain(node.path.terrain_id.clone().unwrap());
    let map = node.source_scene_id.clone();
    world.resource_mut::<ActiveDynamicScene>().select(map);
    assert_eq!(world.run_system_cached(sources).unwrap(), (false, false));
}

#[test]
fn warm_terrain_reselection_keeps_the_original_volume_control_with_its_owner() {
    use feathrise_scene_core::residency::{restore_resident_resources, take_resident_resources};
    use feathrise_terrain::volume::sparse::paged::VolumeDisplayLod;

    let (mut app, map) = installed();
    let terrain = object("warm-cave");
    let id = terrain.id.clone();
    create_candidate(&mut app, &map, Arc::from([terrain]), 2);
    let world = app.world_mut();
    let mut runtime = world.resource_mut::<SubsceneRuntime>();
    runtime.active = runtime.candidate.take();
    let entity = runtime.active.as_ref().unwrap().contexts[0].entity;
    focus(world, &map, Some(&id));
    let lods = Arc::<[_]>::from([VolumeDisplayLod {
        outer_half_extent_meters: 128.,
        spacing_meters: 2.,
    }]);
    world
        .resource_mut::<TerrainVolumeStreamControl>()
        .display_lods = lods.clone();

    // 新图默认无选中对象。暖切回旧图时 UI 同样先清空选择，此时应把原窗口交还它的实例。
    let mut parked = take_resident_resources(world);
    focus(world, &SceneId::parse("MAP-other").unwrap(), None);
    assert!(
        world
            .resource::<TerrainVolumeStreamControl>()
            .display_lods
            .is_empty()
    );
    let _other = take_resident_resources(world);
    restore_resident_resources(world, &mut parked);
    focus(world, &map, None);
    assert!(
        world
            .resource::<TerrainVolumeStreamControl>()
            .display_lods
            .is_empty()
    );
    assert!(Arc::ptr_eq(
        &world
            .resource::<InstanceResourceTable<TerrainVolumeStreamControl>>()
            .values[&entity]
            .display_lods,
        &lods,
    ));
    focus(world, &map, Some(&id));
    assert!(Arc::ptr_eq(
        &world.resource::<TerrainVolumeStreamControl>().display_lods,
        &lods
    ));
}

fn generation(
    world: &mut World,
    source: &SceneId,
    path: &SceneInstancePath,
    revision: u64,
) -> Entity {
    // 复用正式创建流程和上一代索引，子图场景及其地形占两个独立上下文。
    let terrain = object(path.terrain_id.as_ref().unwrap().as_str());
    let mut nodes = graph(source, Arc::from([terrain]), revision).to_vec();
    if !path.instances.is_empty() {
        nodes[1].path = path.clone();
        nodes[0].path =
            SceneInstancePath::root(path.root_scene_id.clone()).child(path.instances[0].clone());
        let mut parent = nodes[0].clone();
        parent.source_scene_id = path.root_scene_id.clone();
        parent.path = SceneInstancePath::root(path.root_scene_id.clone());
        nodes.insert(0, parent);
    }
    candidate(world, path, revision, nodes)
}

fn candidate(
    world: &mut World,
    path: &SceneInstancePath,
    revision: u64,
    nodes: Vec<ExpandedSceneInstance>,
) -> Entity {
    world.resource_mut::<SceneRuntimeScope>().instance = None;
    world.resource_scope(|world, mut runtime: Mut<SubsceneRuntime>| {
        runtime.root_scene_id = Some(path.root_scene_id.clone());
        let mut batch = begin_batch(world, &mut runtime, revision, nodes.into());
        create_contexts(
            world,
            runtime.generation,
            &mut batch,
            runtime.active.as_ref(),
        );
        let entity = batch.index[path];
        runtime.candidate = Some(batch);
        entity
    })
}

fn activate(world: &mut World) {
    world.resource_mut::<SceneRuntimeScope>().instance = None;
    world.resource_scope(|world, mut runtime: Mut<SubsceneRuntime>| {
        let next = runtime.candidate.take().unwrap();
        transfer_volume_previews(world, &next.index);
        if let Some(old) = runtime.active.take() {
            hide(world, &old);
            runtime.retired.push_back(old);
        }
        world
            .entity_mut(next.root)
            .insert((Visibility::Inherited, SubsceneActive))
            .remove::<(RigidBodyDisabled, TnuaNotPlatform)>();
        sync_placement_collisions(world, &next);
        runtime.active = Some(next);
    });
    test_apply_authoring_target(world);
}

fn submit(
    In(target): In<Option<TerrainVolumePreviewTarget>>,
    mut request: TerrainAuthorResMut<Request>,
) {
    request.target = target;
}

fn receipt(world: &mut World, instance: Entity) -> (Option<Entity>, Option<Entity>) {
    fn read(request: TerrainAuthorRes<Request>) -> (Option<Entity>, Option<Entity>) {
        (
            request.target.as_ref().map(|t| t.entity),
            request.adopted_root(),
        )
    }
    world.resource_mut::<SceneRuntimeScope>().instance = Some(instance);
    world.run_system_cached(read).unwrap()
}

fn adopt(world: &mut World, instance: Entity, author: bool) -> Entity {
    let root = queue_window(world, instance, author);
    publish_window(world, instance, root);
    root
}

fn queue_window(world: &mut World, instance: Entity, author: bool) -> Entity {
    let node = world.get::<SubsceneInstance>(instance).unwrap().clone();
    world.resource_mut::<SceneRuntimeScope>().instance = Some(instance);
    let record: ScenePlacementRecord = serde_json::from_value(serde_json::json!({
        "id":"volume", "asset_path":"scenes/STREAM/volume_sculpt/v-test.glb",
        "translation":[0,0,0], "yaw_degrees":0, "scale":[1,1,1],
        "terrain_patch":{"terrain_id":node.path.terrain_id, "sculpted_volume":true,
            "streamed_volume":true, "volume_cell_size":0.25, "cutouts":[{"min":[0,0],"max":[2,2]}]}
    }))
    .unwrap();
    let root = world
        .spawn((
            Transform::IDENTITY,
            ChildOf(instance),
            Visibility::Hidden,
            StreamedVolumeResident::default(),
            ScenePlacementInstance::new(&node.source_scene_id, &record),
        ))
        .id();
    world.entity_mut(root).insert(collision_fixture(
        1,
        avian3d::prelude::Collider::trimesh(
            vec![Vec3::ZERO, Vec3::Z * 2., Vec3::X * 2.],
            vec![[0, 1, 2]],
        ),
        Arc::from([(root, Handle::default())]),
    ));
    if author {
        world
            .entity_mut(root)
            .insert(TerrainVolumeAuthorPreviewRoot(node.path));
    }
    let target = TerrainVolumePreviewTarget {
        scene_id: node.source_scene_id,
        entity: root,
        world_cutout: record
            .terrain_cutout(Rect::new(-4., -4., 4., 4.))
            .unwrap()
            .unwrap(),
        record,
        removal: false,
    };
    world.run_system_cached_with(submit, Some(target)).unwrap();
    root
}

fn publish_window(world: &mut World, instance: Entity, root: Entity) {
    prepare_window(world, instance);
    assert_eq!(publish_topology(world, instance), 1);
    assert_eq!(receipt(world, instance), (Some(root), Some(root)));
    assert_eq!(world.get::<Visibility>(root), Some(&Visibility::Inherited));
}

fn prepare_window(world: &mut World, instance: Entity) {
    world.resource_mut::<SceneRuntimeScope>().instance = Some(instance);
    let scene = world
        .get::<SubsceneInstance>(instance)
        .unwrap()
        .source_scene_id
        .clone();
    let mut map = table_mut::<DynamicSceneRuntimeState>(world, instance);
    map.root = Some(instance);
    map.active_scene_id = Some(scene);
    map.sparse_height_path = Some("height".into());
}

fn publish_topology(world: &mut World, instance: Entity) -> usize {
    // 真实收集与发布确认新窗口；只代入本轮高度面联合采用和碰撞夹具。
    world.resource_mut::<SceneRuntimeScope>().instance = Some(instance);
    world.run_system_cached(collect_terrain_topology).unwrap();
    let mut topology = table_mut::<TerrainTopologyRuntime>(world, instance);
    let holes = topology.desired.clone();
    let count = holes.len();
    topology.adopt(holes);
    world.run_system_cached(publish_terrain_topology).unwrap();
    count
}

fn assert_owner(world: &World, root: Entity, owner: Entity) {
    assert_eq!(world.get::<ChildOf>(root).unwrap().parent(), owner);
    assert_eq!(world.get::<SceneInstanceOwner>(root).unwrap().0, owner);
}

fn ordinary_and_cave() -> (App, SceneId, TerrainId, Entity, Entity) {
    let (app, map) = installed();
    ordinary_and_cave_in(app, map)
}

fn ordinary_and_cave_in(mut app: App, map: SceneId) -> (App, SceneId, TerrainId, Entity, Entity) {
    let world = app.world_mut();
    let id = TerrainId::parse("cave").unwrap();
    let child = SceneId::parse("MAP-child").unwrap();
    let mut handles = world
        .resource::<SceneContentRegistry>()
        .handles(&map)
        .unwrap()
        .clone();
    let mut manifests = world.resource_mut::<Assets<SceneManifestAsset>>();
    let mut manifest = manifests.get(&handles.manifest).unwrap().clone();
    manifest.id = child.clone();
    manifest.terrains = None;
    handles.manifest = manifests.add(manifest);
    world
        .resource_mut::<SceneContentRegistry>()
        .scenes
        .insert(child.clone(), handles);
    let parent = SceneInstancePath::root(map.clone());
    let nested = parent.child(SceneInstanceId::parse("child").unwrap());
    let mut nodes = graph(&map, Arc::from([object(id.as_str())]), 2).to_vec();
    let mut subscene = graph(&child, Arc::from([]), 2)[0].clone();
    subscene.path = nested.clone();
    // 普通子图排在所选地形之前，活跃编辑不能默认领取下标 0。
    nodes.insert(1, subscene);
    let cave = candidate(world, &parent.terrain(id.clone()), 2, nodes);
    activate(world);
    let ordinary = world
        .resource::<SubsceneRuntime>()
        .active_entity(&nested)
        .unwrap();
    assert!(world.get::<TerrainObjectInstance>(ordinary).is_none());
    focus(world, &map, Some(&id));
    (app, map, id, cave, ordinary)
}

#[test]
fn reselecting_a_direct_terrain_preserves_the_ordinary_subscenes_native_window() {
    let (mut app, map, id, cave, ordinary) = ordinary_and_cave();
    let world = app.world_mut();
    let author = adopt(world, cave, true);
    let native = adopt(world, ordinary, false);
    // 普通子图没有 TerrainObjectInstance。重选主图对象时也不能让它读到根请求。
    for selected in [None, Some(&id)] {
        focus(world, &map, selected);
        assert_eq!(receipt(world, ordinary), (Some(native), Some(native)));
        assert_eq!(receipt(world, cave), (Some(author), Some(author)));
        assert_eq!(
            world.resource::<Request>().adopted_root(),
            selected.map(|_| author)
        );
        assert_owner(world, native, ordinary);
        assert_owner(world, author, cave);
    }
}

#[test]
fn native_windows_and_receipts_belong_only_to_their_own_generation() {
    let cave = TerrainId::parse("cave").unwrap();
    for (id, selected, nested) in [
        (&cave, true, false),
        (&cave, false, false),
        (&TerrainId::legacy(), false, false),
        (&cave, false, true),
    ] {
        let (mut app, map) = installed();
        let world = app.world_mut();
        let scene = if nested {
            SceneId::parse("MAP-parent").unwrap()
        } else {
            map.clone()
        };
        world
            .resource_mut::<ActiveDynamicScene>()
            .select(scene.clone());
        let mut path = SceneInstancePath::root(scene.clone());
        if nested {
            path = path.child(SceneInstanceId::parse("nested").unwrap());
        }
        let path = path.terrain(id.clone());
        let old = generation(world, &map, &path, 2);
        activate(world);
        focus(world, &scene, selected.then_some(id));
        let root = adopt(world, old, false);
        let next = generation(world, &map, &path, 3);
        assert_eq!(receipt(world, next), (None, None), "{path}");
        // 隐藏候选撤回和重新发布时，不得清除仍在工作的上一代请求与联合回执。
        world.run_system_cached_with(submit, None).unwrap();
        world.run_system_cached(publish_terrain_topology).unwrap();
        assert_eq!(receipt(world, old), (Some(root), Some(root)));
        let replacement = adopt(world, next, false);
        assert_eq!(receipt(world, old), (Some(root), Some(root)));
        assert_eq!(world.get::<Visibility>(root), Some(&Visibility::Inherited));
        if selected {
            // 模拟晚到的同路径请求。原生实体只认创建它的批次，补挂逻辑不能抢走它。
            world
                .resource_mut::<Request>()
                .target
                .as_mut()
                .unwrap()
                .entity = replacement;
            world.run_system_cached(rebind_volume_roots).unwrap();
            world
                .resource_mut::<Request>()
                .target
                .as_mut()
                .unwrap()
                .entity = root;
            assert_owner(world, replacement, next);
        }
        activate(world);
        assert_eq!(receipt(world, next), (Some(replacement), Some(replacement)));
        assert_owner(world, root, old);
        assert_owner(world, replacement, next);
        world.resource_mut::<SceneRuntimeScope>().instance = Some(old);
        world.run_system_cached_with(submit, None).unwrap();
        assert_eq!(receipt(world, next), (Some(replacement), Some(replacement)));
    }
}

fn author_candidate() -> (App, Entity, Entity, Entity) {
    let (mut app, map) = installed();
    let world = app.world_mut();
    let id = TerrainId::parse("cave").unwrap();
    let path = SceneInstancePath::root(map.clone()).terrain(id.clone());
    let old = generation(world, &map, &path, 2);
    activate(world);
    focus(world, &map, Some(&id));
    let root = adopt(world, old, true);
    let next = generation(world, &map, &path, 3);
    assert_eq!(receipt(world, next), (Some(root), None));
    assert_eq!(receipt(world, old), (Some(root), Some(root)));
    (app, old, next, root)
}

fn author_replacement() -> (App, Entity, Entity, Entity) {
    let (mut app, old, next, root) = author_candidate();
    let world = app.world_mut();
    publish_window(world, next, root);
    assert_owner(world, root, old);
    (app, old, next, root)
}

#[test]
fn author_window_moves_by_path_only_after_the_candidate_earns_its_own_receipt() {
    let (mut app, _, next, root) = author_replacement();
    let world = app.world_mut();
    activate(world);
    assert_owner(world, root, next);
    assert_eq!(receipt(world, next), (Some(root), Some(root)));
    assert!(world.resource::<Request>().is_adopted(root, false));
    // 交接后新批次才有权在闭洞完成时真正退役原作者实体。
    world.run_system_cached_with(submit, None).unwrap();
    publish_topology(world, next);
    assert!(world.get_entity(root).is_err());
    assert_eq!(receipt(world, next), (None, None));
}

#[test]
fn hidden_candidate_dropping_its_request_does_not_despawn_the_active_author_window() {
    let (mut app, old, next, root) = author_replacement();
    let world = app.world_mut();
    world.run_system_cached_with(submit, None).unwrap();
    publish_topology(world, next);
    assert_eq!(world.get::<Visibility>(root), Some(&Visibility::Inherited));
    assert_owner(world, root, old);
    assert_eq!(receipt(world, old), (Some(root), Some(root)));
    // 新批次已经闭洞，不能仅因路径相同就把旧窗口挂回来。
    let old_batch = world.get::<SubsceneInstance>(old).unwrap().batch;
    activate(world);
    assert_owner(world, root, old);
    assert_eq!(
        world.get::<Visibility>(old_batch),
        Some(&Visibility::Hidden)
    );
    assert_eq!(receipt(world, next), (None, None));
    cleanup_entities(world, &mut vec![old_batch], CLEANUP_BUDGET);
    assert!(world.get_entity(root).is_err());
}

#[test]
fn hidden_candidate_removal_does_not_hide_the_active_author_window() {
    let (mut app, old, next, root) = author_replacement();
    let world = app.world_mut();
    let mut target = world.resource::<Request>().target.clone().unwrap();
    target.removal = true;
    world.run_system_cached_with(submit, Some(target)).unwrap();
    publish_topology(world, next);
    assert_eq!(world.get::<Visibility>(root), Some(&Visibility::Inherited));
    assert_owner(world, root, old);
    assert!(world.resource::<Request>().is_adopted(root, false));
    // 显式移除仍用同一作者实体作回执，只能在新批次真正采用后隐藏它。
    activate(world);
    assert_owner(world, root, next);
    assert_eq!(world.get::<Visibility>(root), Some(&Visibility::Hidden));
    assert!(world.resource::<Request>().is_adopted(root, true));
}

fn edit_schedule(world: &mut World, next: Entity) -> Schedule {
    prepare_window(world, next);
    let target = world.resource::<Request>().target.clone().unwrap();
    let scene = target.scene_id;
    let mut control = world.resource_mut::<TerrainVolumeStreamControl>();
    control.draft = Some((scene.clone(), target.record));
    control.editing = true;
    let mut placements = table_mut::<ScenePlacementRuntimeState>(world, next);
    placements.active_scene_id = Some(scene.clone());
    placements.dirty = false;
    let mut status = table_mut::<ScenePlacementRuntimeStatus>(world, next);
    status.scene_id = Some(scene);
    status.phase = ScenePlacementRuntimePhase::Ready;
    status.revision = 17;
    let mut drive = Schedule::default();
    volume_stream::add_instance_systems(&mut drive);
    drive
}

fn drive_edit(world: &mut World, drive: &mut Schedule, next: Entity) -> bool {
    world.resource_mut::<SceneRuntimeScope>().instance = Some(next);
    drive.run(world);
    readiness::get::<TerrainVolumeStreamStatus>(world, next).ready_for(
        readiness::get::<DynamicSceneRuntimeState>(world, next),
        readiness::get::<ScenePlacementRuntimeStatus>(world, next),
    )
}

#[test]
fn editing_requires_this_candidates_joint_receipt_before_releasing_its_window() {
    let (mut app, old, next, root) = author_candidate();
    let world = app.world_mut();
    let mut drive = edit_schedule(world, next);
    // 旧批次已有同一作者实体的回执。编辑暂停的是原生计算，不能跳过本批次的联合发布。
    assert!(!drive_edit(world, &mut drive, next));
    assert_eq!(receipt(world, next), (Some(root), None));
    publish_window(world, next, root);
    assert!(drive_edit(world, &mut drive, next));
    assert_owner(world, root, old);
    world.run_system_cached_with(submit, None).unwrap();
    assert!(!drive_edit(world, &mut drive, next));
    assert_eq!(receipt(world, old), (Some(root), Some(root)));
}

fn pending_owner(world: &mut World) -> Option<Entity> {
    // 正式驱动期间协调器临时移出 World，不能借候选的同路径实例代替活动席位。
    world.resource_scope(|world, runtime: Mut<SubsceneRuntime>| {
        let batch = runtime.active.as_ref().unwrap();
        pending_volume_owner(world, batch).map(|index| batch.contexts[index].entity)
    })
}

fn submit_removal(world: &mut World, old: Entity) {
    let mut target = world.resource::<Request>().target.clone().unwrap();
    target.removal = true;
    world.resource_mut::<SceneRuntimeScope>().instance = Some(old);
    world.run_system_cached_with(submit, Some(target)).unwrap();
}

#[test]
fn first_candidate_drive_forgets_an_author_withdrawn_before_its_first_slot() {
    let (mut app, old, next, root) = author_candidate();
    let world = app.world_mut();
    let mut drive = edit_schedule(world, next);
    // 创建候选已借入 E1，但两个席位可能仍忙。活动实例在首次调度前就已完成闭洞和退役。
    world.resource_mut::<SceneRuntimeScope>().instance = Some(old);
    world.run_system_cached_with(submit, None).unwrap();
    assert_eq!(publish_topology(world, old), 0);
    assert!(world.get_entity(root).is_err());
    assert_eq!(receipt(world, next), (Some(root), None));
    world.resource_mut::<TerrainVolumeStreamControl>().draft = None;
    drive_edit(world, &mut drive, next);
    assert_eq!(receipt(world, next), (None, None));
}

#[test]
fn a_new_author_window_supersedes_the_borrowed_target_but_not_the_candidates_receipt() {
    for active_first in [false, true] {
        let (mut app, old, next, first) = author_replacement();
        let world = app.world_mut();
        let mut drive = edit_schedule(world, next);
        assert!(drive_edit(world, &mut drive, next));
        assert_eq!(pending_owner(world), None);
        // 同一记录和位置重新雕刻，仅作者实体换代。两种发布顺序都不能复用另一批的信用。
        let second = queue_window(world, old, true);
        assert_eq!(pending_owner(world), Some(old));
        assert!(!handoff_ready(world));
        if active_first {
            publish_window(world, old, second);
        }
        assert!(!drive_edit(world, &mut drive, next));
        let (target, adopted) = receipt(world, next);
        assert_eq!(target, Some(second));
        assert_ne!(adopted, Some(second));
        assert_eq!(publish_topology(world, next), 1);
        assert_eq!(receipt(world, next), (Some(second), Some(second)));
        if !active_first {
            assert_eq!(receipt(world, old), (Some(second), Some(first)));
            assert_eq!(pending_owner(world), Some(old));
            assert_eq!(world.get::<Visibility>(first), Some(&Visibility::Inherited));
            assert_eq!(world.get::<Visibility>(second), Some(&Visibility::Hidden));
            publish_window(world, old, second);
        }
        assert!(drive_edit(world, &mut drive, next));
        assert_eq!(pending_owner(world), None);
        assert!(handoff_ready(world));
        assert_owner(world, second, old);
        assert_eq!(receipt(world, old), (Some(second), Some(second)));
        activate(world);
        assert_owner(world, second, next);
        assert_eq!(receipt(world, next), (Some(second), Some(second)));
    }
}

#[test]
fn a_removal_of_the_same_author_entity_needs_a_fresh_candidate_receipt() {
    let (mut app, old, next, root) = author_replacement();
    let world = app.world_mut();
    let mut drive = edit_schedule(world, next);
    assert!(drive_edit(world, &mut drive, next));
    submit_removal(world, old);
    assert_eq!(pending_owner(world), Some(old));
    assert_eq!(publish_topology(world, old), 0);
    assert!(world.resource::<Request>().is_adopted(root, true));
    assert!(!drive_edit(world, &mut drive, next));
    let local = readiness::get::<Request>(world, next);
    assert!(
        local
            .target
            .as_ref()
            .is_some_and(|t| t.entity == root && t.removal)
    );
    assert!(!local.is_adopted(root, true));
    assert_eq!(publish_topology(world, next), 0);
    assert!(drive_edit(world, &mut drive, next));
    assert!(readiness::get::<Request>(world, next).is_adopted(root, true));
    assert_owner(world, root, old);
    activate(world);
    assert_owner(world, root, next);
    assert_eq!(world.get::<Visibility>(root), Some(&Visibility::Hidden));
}

#[test]
fn only_the_selected_active_owner_can_settle_removal_of_a_native_window() {
    let (mut app, map, id, old, ordinary) = ordinary_and_cave();
    let world = app.world_mut();
    let child_window = adopt(world, ordinary, false);
    let native = adopt(world, old, false);
    let path = SceneInstancePath::root(map.clone()).terrain(id);
    let next = generation(world, &map, &path, 3);
    let mut drive = edit_schedule(world, next);
    let mut control = world.resource_mut::<TerrainVolumeStreamControl>();
    control.draft = None;
    control.excluded = Some("volume".into());
    control.editing = false;
    submit_removal(world, old);
    assert_eq!(pending_owner(world), None);
    world.resource_mut::<TerrainVolumeStreamControl>().editing = true;
    assert_eq!(pending_owner(world), Some(old));
    // 即使根请求中仍写着当前记录，也不能把另一子图持有的实体算到所选地形。
    world
        .resource_mut::<Request>()
        .target
        .as_mut()
        .unwrap()
        .entity = child_window;
    assert_eq!(pending_owner(world), None);
    world
        .resource_mut::<Request>()
        .target
        .as_mut()
        .unwrap()
        .entity = native;
    drive_edit(world, &mut drive, next);
    assert_eq!(receipt(world, next), (None, None));
    assert_eq!(pending_owner(world), Some(old));
    assert_eq!(publish_topology(world, old), 0);
    assert!(world.resource::<Request>().is_adopted(native, true));
    assert_eq!(pending_owner(world), None);
    drive_edit(world, &mut drive, next);
    assert_eq!(receipt(world, next), (None, None));
    // 活动根的移除回执尚待编辑器消费；不能用空批次提前覆盖它。
    assert!(!handoff_ready(world));
    world.resource_mut::<TerrainVolumeStreamControl>().editing = false;
    drive_edit(world, &mut drive, next);
    assert!(handoff_ready(world));
    assert_owner(world, native, old);
    assert_eq!(
        receipt(world, ordinary),
        (Some(child_window), Some(child_window))
    );
}

fn handoff_ready(world: &World) -> bool {
    let batch = world
        .resource::<SubsceneRuntime>()
        .candidate
        .as_ref()
        .unwrap();
    crate::scenes::dynamic_scene::instances::authoring_target::volume_handoff_ready(
        world,
        &batch.index,
    )
}

#[test]
fn a_candidate_cannot_handoff_an_author_withdrawn_while_it_waited_for_a_slot() {
    let (mut app, old, next, root) = author_replacement();
    let world = app.world_mut();
    let mut drive = edit_schedule(world, next);
    // 旧式雕刻可以长时间停在编辑态，没有分页草稿。此处只改变目标，不借控制字段的变化挡住交接。
    world.resource_mut::<TerrainVolumeStreamControl>().draft = None;
    assert!(drive_edit(world, &mut drive, next));
    assert!(handoff_ready(world));
    world.resource_mut::<SceneRuntimeScope>().instance = Some(old);
    world.run_system_cached_with(submit, None).unwrap();
    assert_eq!(publish_topology(world, old), 0);
    assert!(world.get_entity(root).is_err());
    assert_eq!(receipt(world, next), (Some(root), Some(root)));
    assert!(!handoff_ready(world));
    assert!(!drive_edit(world, &mut drive, next));
    assert_eq!(receipt(world, next), (None, Some(root)));
    assert!(!handoff_ready(world));
    assert_eq!(publish_topology(world, next), 0);
    assert!(drive_edit(world, &mut drive, next));
    assert!(handoff_ready(world));
    activate(world);
    assert_eq!(receipt(world, next), (None, None));
}

#[test]
fn pending_edit_uses_only_an_idle_preparation_slot_without_evicting_inflight_work() {
    for (hold_next, hold_child) in [(false, false), (true, false), (true, true)] {
        let (mut app, map, id, old, child) = ordinary_and_cave();
        let world = app.world_mut();
        adopt(world, old, false);
        let next = generation(
            world,
            &map,
            &SceneInstancePath::root(map.clone()).terrain(id),
            3,
        );
        let mut drive = edit_schedule(world, next);
        // 仅挂起测试宿主的计算，是否占用席位仍由实际流送任务和 readiness::busy 决定。
        world.resource_mut::<volume_stream::Jobs>().start =
            |pool, _, _, _| pool.spawn(std::future::pending());
        world.resource_mut::<TerrainVolumeStreamControl>().editing = false;
        if hold_next {
            drive_edit(world, &mut drive, next);
        }
        if hold_child {
            prepare_window(world, child);
            let scene = world
                .get::<SubsceneInstance>(child)
                .unwrap()
                .source_scene_id
                .clone();
            let record = world
                .resource::<Request>()
                .target
                .as_ref()
                .unwrap()
                .record
                .clone();
            table_mut::<TerrainVolumeStreamControl>(world, child).draft = Some((scene, record));
            drive_edit(world, &mut drive, child);
        }
        assert_eq!(readiness::busy(world, child), hold_child);
        assert_eq!(readiness::busy(world, next), hold_next);
        world.resource_mut::<TerrainVolumeStreamControl>().editing = true;
        submit_removal(world, old);
        world.resource_scope(|world, mut runtime: Mut<SubsceneRuntime>| {
            runtime.active.as_mut().unwrap().leases.push(0);
            runtime.candidate.as_mut().unwrap().leases.push(0);
            // 连续两次处理同一笔，不能重复登记、挤掉在途任务或借用第三席。
            for _ in 0..2 {
                assert!(settle_volume_owner(world, &mut runtime));
                let active = runtime.active.as_ref().unwrap();
                let hidden = runtime.candidate.as_ref().unwrap();
                assert_eq!(active.leases.len() + hidden.leases.len(), PREPARATION_SLOTS);
                assert_eq!(hidden.leases.contains(&0), hold_next);
                assert_eq!(active.leases.contains(&0), !hold_next || hold_child);
                assert_eq!(active.leases.contains(&1), !hold_child);
            }
        });
    }
}

#[path = "volume_collision.rs"]
mod volume_collision;
