//! 验证地形种植查询在子场景实例中保留真实法线与局部坐标。
use super::*;

#[test]
fn clipmap_height_surface_returns_actual_face_normal_and_instance_local_coordinates() {
    let ground = crate::scenes::dynamic_scene::test_ground_snapshot();
    let owner = ground.scene_id.clone();
    let id = feathrise_scene_content::TerrainId::parse("small-height").unwrap();
    let local_origin = Vec3::new(47.25, 50., 31.25);
    let local = ground.ray_surface(local_origin, Vec3::NEG_Y, 100.).unwrap();
    assert!(local.1.y > 0.5 && local.1.is_normalized());
    assert!(ground.three_dimensional_hit(local_origin, Vec3::NEG_Y, 100.).is_none(),
        "夹具没有体积网格；命中必须来自二维高度面");
    let transform = Transform { translation: Vec3::new(5., 3., 7.),
        rotation: Quat::from_rotation_z(0.2), scale: Vec3::new(2., 3., 0.5) };
    let frame = feathrise_scene_core::residency::SceneSourceFrame::from_transform(transform);
    let path = SceneInstancePath::root(owner).child(feathrise_scene_content::SceneInstanceId::parse("left-bridge").unwrap()).terrain(id.clone());
    let snapshot = PaintSurfaceSnapshot {
        instance_path: path.clone(), geometry_revision: [9; 32],
        geometry: TerrainObjectRaySnapshot::Clipmap(ground, frame) };
    let hit = snapshot.ray_surface(frame.to_world(local_origin),
        frame.source_to_world.transform_vector3(Vec3::NEG_Y).normalize(), 300.).unwrap();
    assert!(hit.local_position.distance(local.0) < 0.0001);
    assert!(hit.local_normal.distance(local.1) < 0.0001);
    assert_eq!(hit.instance_path, path);
    assert_eq!(hit.geometry_revision, [9; 32]);
}
