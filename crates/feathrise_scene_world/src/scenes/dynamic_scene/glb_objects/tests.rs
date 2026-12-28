//! 多primitive完整碰撞和固定捕获额度回归，不依赖窗口或GPU。
use super::{capture::Capture, resources::{CaptureBudget, Identity}};
use bevy::{prelude::*, mesh::{Indices, PrimitiveTopology}, asset::RenderAssetUsages};

#[derive(Resource)]
struct TestCapture { capture: Option<Capture>, result: Option<avian3d::prelude::Collider>, frames: usize }
fn capture(mut state: ResMut<TestCapture>, meshes: Res<Assets<Mesh>>, children: Query<&Children>, visuals: Query<(&Mesh3d, &GlobalTransform, Option<&crate::StaticMeshLodOriginal>)>, names: Query<&Name>) {
    let mut budget = CaptureBudget::default(); budget.bytes = 24; budget.nodes = 2;
    let complete = state.capture.as_mut().unwrap().step(&meshes, &children, &visuals, &names, &mut budget).unwrap();
    assert!(budget.bytes <= 24);
    state.frames += 1;
    if complete { state.result = Some(state.capture.take().unwrap().build().unwrap()); }
}
fn plane() -> Mesh {
    let mut mesh = Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::MAIN_WORLD);
    mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, vec![[0.,0.,0.],[1.,0.,0.],[1.,0.,1.],[0.,0.,1.]]);
    mesh.insert_indices(Indices::U32(vec![0,2,1,0,3,2])); mesh
}
#[test]
fn full_scene_triangle_shape_keeps_each_node_transform_and_all_primitives() {
    let mut app = App::new(); app.init_resource::<Assets<Mesh>>().add_systems(Update, capture);
    let root = app.world_mut().spawn(GlobalTransform::from_translation(Vec3::new(20.,0.,0.))).id();
    let mesh = app.world_mut().resource_mut::<Assets<Mesh>>().add(plane());
    let a = app.world_mut().spawn((Mesh3d(mesh.clone()), GlobalTransform::from_translation(Vec3::new(20.,3.,0.)), ChildOf(root))).id();
    let b = app.world_mut().spawn((Mesh3d(mesh.clone()), GlobalTransform::from_translation(Vec3::new(24.,7.,0.)), ChildOf(root))).id();
    app.world_mut().spawn((Name::new("规划_文字_标记"), Mesh3d(mesh.clone()), GlobalTransform::from_translation(Vec3::new(20.,15.,0.)), ChildOf(root)));
    app.insert_resource(TestCapture { capture: Some(Capture::new(Identity { root, asset: default(), epoch: 1, revision: 0, scale: [1f32.to_bits();3] },
        Mat4::from_translation(Vec3::new(-20.,0.,0.)))), result: None, frames: 0 });
    for _ in 0..100 { if app.world().resource::<TestCapture>().result.is_some() { break; } app.update(); }
    let state = app.world().resource::<TestCapture>(); assert!(state.frames > 1);
    let collider = state.result.as_ref().expect("全部primitive应完成捕获");
    for (x, y) in [(0.5,3.0),(4.5,7.0)] {
        let ray = avian3d::parry::query::Ray::new(Vec3::new(x,20.,0.5), Vec3::NEG_Y);
        let distance = collider.shape().cast_local_ray(&ray, 100., false).unwrap();
        assert!((20. - distance - y).abs() < 0.001);
    }
    assert_eq!(app.world().get::<Mesh3d>(a).unwrap().id(), mesh.id());
    assert_eq!(app.world().get::<Mesh3d>(b).unwrap().id(), mesh.id());
}

#[test]
fn first_capture_restarts_when_the_same_mesh_moves_between_slices() {
    for child in [false, true] {
        capture_changed_mesh(child);
    }
}

fn capture_changed_mesh(child: bool) {
    use super::GlbObjectRuntime;
    use super::super::{DynamicSceneTerrainRoot, resources::{DynamicSceneRuntimeState, DynamicSceneRuntimeStatus}};
    use crate::shared::world_asset_lifecycle::install_world_asset_lifecycle;
    use avian3d::prelude::Collider;
    use bevy::world_serialization::{WorldAsset, WorldSerializationPlugin};
    use feathrise_scene_core::residency::{
        SceneInstanceContextAppExt, SceneRuntimeScope, initialize_instance_context,
        install_instance_asset_journal, instance_resource, instance_resource_mut,
    };
    use std::time::{Duration, Instant};

    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default(), WorldSerializationPlugin))
        .insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(Duration::from_millis(17)))
        .init_asset::<Mesh>()
        .init_instance_resource::<DynamicSceneRuntimeState>()
        .init_instance_resource::<DynamicSceneRuntimeStatus>();
    install_world_asset_lifecycle(&mut app);
    super::install(&mut app);
    install_instance_asset_journal::<Mesh>(&mut app);
    let world = app.world_mut();
    if child {
        let instance = world.spawn_empty().id();
        initialize_instance_context(world, instance);
        world.resource_mut::<SceneRuntimeScope>().instance = Some(instance);
    }
    // 由 SpawnScene 为正式地形根发出真实就绪事件。后续只有网格换代，位置数组本身超过每帧 128 KiB。
    let asset = world.resource_mut::<Assets<WorldAsset>>().add(WorldAsset::new(World::new()));
    let root = world.spawn((DynamicSceneTerrainRoot, WorldAssetRoot(asset), GlobalTransform::IDENTITY)).id();
    let mut map = instance_resource_mut::<DynamicSceneRuntimeState>(world);
    map.root = Some(root);
    map.glb_path = Some("terrain.glb".into());
    let plane = Plane3d::default().mesh().size(1., 1.).subdivisions(112).build();
    let mesh = world.resource_mut::<Assets<Mesh>>().add(plane);
    world.spawn((Mesh3d(mesh.clone()), GlobalTransform::IDENTITY, ChildOf(root)));
    let mut schedule = Schedule::default();
    schedule.add_systems(super::systems::drive);
    app.update();
    app.update();
    schedule.run(app.world_mut());
    let state = instance_resource::<GlbObjectRuntime>(app.world());
    assert!(state.sources.is_empty());
    assert!(state.capture.as_ref().unwrap().sources.contains(&mesh.id()));
    assert!(app.world().resource::<CaptureBudget>().bytes < 12);

    app.world_mut().resource_mut::<Assets<Mesh>>().get_mut(&mesh).unwrap().translate_by(Vec3::Y * 4.);
    // 主场景逐帧驱动。子图晚几帧才轮转，此时原生 Modified 已过保留期。
    let delay = if child { 4 } else { 1 };
    for _ in 0..delay { app.update(); }
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        schedule.run(app.world_mut());
        if let Some(collider) = app.world().get::<Collider>(root) {
            // 首片与末片的射线必须同时命中新高度，不能将前半张旧平面拼进新碰撞。
            for z in [-0.4, 0.4] {
                let ray = avian3d::parry::query::Ray::new(Vec3::new(0.1, 10., z), Vec3::NEG_Y);
                let distance = collider.shape().cast_local_ray(&ray, 20., false).unwrap();
                assert!((distance - 6.).abs() < 0.001, "z={z}, distance={distance}");
            }
            break;
        }
        assert!(Instant::now() < deadline, "网格换代后碰撞未完成");
        std::thread::yield_now();
        app.update();
    }

    // 同一实体换绑另一份初次加载的 GLB，即使两份资产的代次和缩放相同，也必须重新取样。
    let replacement = app.world_mut().resource_mut::<Assets<WorldAsset>>().add(WorldAsset::new(World::new()));
    app.world_mut().entity_mut(root).insert(WorldAssetRoot(replacement.clone()));
    app.update();
    schedule.run(app.world_mut());
    let state = instance_resource::<GlbObjectRuntime>(app.world());
    assert_eq!(state.desired.unwrap().asset, replacement.id());
    assert!(state.capture.is_some());
    assert!(!instance_resource::<DynamicSceneRuntimeState>(app.world()).collision_ready);
}
