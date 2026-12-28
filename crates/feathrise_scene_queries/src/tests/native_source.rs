//! 原生体素提取和公共组合射线的交叉回归。
use super::*;
use feathrise_scene_content::SceneVoxelTerrainSource;

fn verify_query(label: &str, source: &SceneVoxelTerrainSource, geometry: TerrainQueryGeometry) -> Vec<Vec3> {
    let query = TerrainObjectRaySnapshot::from(geometry);
    eprintln!("薄板{label} bounds={:?}", query.mesh_bounds());
    let mut hits = Vec::new();
    for (origin, direction, expected_y) in [
        // v7、v8失败时记录的是同一原相机射线；不能改到另一个容易命中的格点。
        (
            Vec3::new(47.500003814697266, 66.89998626708984, -47.99999237060547),
            Vec3::new(0., -1., -5.960465188081798e-8),
            0.,
        ),
        (
            Vec3::new(47.500003814697266, -66.89998626708984, -47.99999237060547),
            Vec3::new(0., 1., -5.960465188081798e-8),
            -0.05,
        ),
        (Vec3::new(47.5, 10., -48.), Vec3::NEG_Y, 0.),
        (Vec3::new(47.5, -10., -48.), Vec3::Y, -0.05),
    ] {
        let hit = query.ray(origin, direction);
        let normal = query.ray_surface(origin, direction, 1_000_000.);
        eprintln!(
            "薄板{label}射线：origin={origin:?},direction={direction:?},ray={hit:?},surface={normal:?}"
        );
        let hit = hit.expect("正式提取薄板必须接住原世界射线");
        assert!(query.ray_hit_is_three_dimensional(origin, direction, hit),
            "正式体素包装的上下真实表面都必须继续进入三维字段");
        assert!(
            (hit.y - expected_y).abs() < 0.005,
            "实际厚度偏差不能超过10%：{hit:?}"
        );
        let (surface, normal) = normal.expect("原射线还须能解析同一面的真实法线");
        assert_eq!(hit, surface, "只取位置与完整法线命中必须来自同一真实表面");
        assert!(
            normal.y * if expected_y == 0. { 1. } else { -1. } > 0.9,
            "上下两面的实际法线必须相反"
        );
        hits.push(hit);
    }
    let thickness = hits[0].y - hits[1].y;
    eprintln!(
        "薄板{label}原实窗上下命中：top={:?},bottom={:?},实际厚度={thickness}m，作者厚度={}m，作者格距={}m",
        hits[0],
        hits[1],
        source.max[1] - source.min[1],
        source.cell_size_meters
    );
    assert!(
        (hits[0].xz() - hits[1].xz()).length() < 0.001,
        "上下原射线必须瞄准同一处"
    );
    assert!(
        (thickness - 0.05).abs() < 0.005,
        "不得以零厚双面或加厚替代真实0.05m薄板"
    );
    hits
}

#[test]
fn native_thin_plate_mesh_accepts_actual_editor_camera_rays() {
    runtime_test_support::native_source_tests::native_thin_plate_mesh_accepts_actual_editor_camera_rays(verify_query);
}

#[test]
fn native_thin_plate_clearance_preserves_opposite_surface_samples_in_the_same_cell() {
    runtime_test_support::native_source_tests::native_thin_plate_clearance_preserves_opposite_surface_samples_in_the_same_cell(verify_query);
}

#[test]
#[ignore = "显式设置FEATHRISE_NATIVE_VOXEL_REPRO_SOURCE读取本轮自有实窗源"]
fn owned_native_voxel_source_replays_real_extracted_triangles_and_camera_rays() {
    runtime_test_support::native_source_tests::owned_native_voxel_source_replays_real_extracted_triangles_and_camera_rays(verify_query);
}

#[test]
#[ignore = "显式设置FEATHRISE_NATIVE_VOXEL_REPRO_SOURCE和FEATHRISE_NATIVE_VOXEL_REPRO_ROOT读取本轮自有实窗源"]
fn owned_native_voxel_fields_reach_complete_vegetation_source() {
    runtime_test_support::native_source_tests::owned_native_voxel_fields_reach_complete_vegetation_source(verify_query);
}
