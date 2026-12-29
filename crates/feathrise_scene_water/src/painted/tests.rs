//! 绘制水面 R8/R16 联合核心、有限岸带和自由波输入回归。

use std::sync::Arc; // 测试按正式接口提供不可变R16快照。

use bevy::prelude::{Vec2, Vec3}; // 查询可见水面足迹并模拟玩家脚底三维位置。

use super::*; // 直接检查后台连续网格数据，测试不启动Bevy App或RenderApp。
use feathrise_scene_model::water::painted_water_footprint_contains;

const BASE_HEIGHT: f32 = -10.0; // 测试R16零点。
const HEIGHT_SCALE: f32 = 20.0; // 测试R16完整米制跨度。

#[test]
fn independent_water_keeps_r8_footprint_and_free_waves_without_any_terrain() {
    for water_level in [-120., 0., 83.] {
        let mesh = PaintedWaterMeshData::from_independent_mask(
            &[255; 16],
            [4, 4],
            [-128., -64.],
            [128., 64.],
            water_level,
        )
        .unwrap();
        assert!(
            !mesh.is_empty(),
            "独立静水不能因没有河床或水位为零/负数而干涸"
        );
        assert!(mesh.positions.iter().all(|position| position[1] == 0.));
        assert!(
            mesh.uvs.iter().all(|uv| uv[1] == 0.5),
            "沿用原动态材质的完整自由波输入"
        );
        assert!(painted_water_footprint_contains(
            &mesh.footprint,
            Vec2::ZERO
        ));
        assert!(!painted_water_footprint_contains(
            &mesh.footprint,
            Vec2::new(129., 0.)
        ));
        let aabb = mesh.local_aabb.unwrap();
        assert_eq!(Vec3::from(aabb.half_extents), Vec3::new(128., 0., 64.));
    }
    assert!(
        PaintedWaterMeshData::from_independent_mask(&[0; 16], [4, 4], [-1.; 2], [1.; 2], 0.)
            .unwrap()
            .is_empty()
    );
    assert!(
        PaintedWaterMeshData::from_independent_mask(&[255; 15], [4, 4], [-1.; 2], [1.; 2], 0.)
            .is_err()
    );
    assert!(
        PaintedWaterMeshData::from_independent_mask(&[255; 16], [4, 4], [1.; 2], [-1.; 2], 0.)
            .is_err()
    );
    assert!(
        PaintedWaterMeshData::from_independent_mask(
            &[255; 16],
            [4, 4],
            [-f32::MAX, 0.],
            [f32::MAX, 1.],
            0.
        )
        .is_err()
    );
}

#[test] // 生产构建器与雨花查询必须引用完全相同的三角剖分。
fn splash_positions_follow_generated_render_triangles() {
    // 不使用手工网格假定生成器拓扑。
    let terrain = terrain_input([2, 2], vec![encode_height(-2.0); 4]); // 整块河床低于静水，形成完整水面核心。
    let mesh = build_painted_water_mesh(
        &[255; 256],
        [16, 16],
        [0.0, 0.0],
        [100.0, 100.0],
        &terrain,
        0.0,
    )
    .unwrap(); // 直接运行正式后台纯构建函数。
    let deform = |p: Vec3, alpha: f32| {
        p + Vec3::new(p.z.sin() * alpha, p.x.sin() * alpha, p.x.cos() * alpha)
    }; // 非线性变形区分顶点插值与错误的解析点采样。
    let mut checked = 0; // 确保至少检查一个真正可发射的片面。
    for triangle in mesh.indices.chunks_exact(3) {
        // 仅测试遍历实际渲染索引，运行时仍固定三点。
        let vertices: [Vec3; 3] = std::array::from_fn(|corner| {
            Vec3::from_array(mesh.positions[triangle[corner] as usize])
        }); // 读取生成器真正发布的位置。
        let point = (vertices[0] + vertices[1] + vertices[2]) / 3.0; // 使用实际片面的内部重心。
        let Some(sample) =
            mesh.footprint
                .sample_displaced_position(Vec2::new(point.x, point.z), 0.0, deform)
        else {
            continue;
        }; // 透明岸带本就不允许离水花。
        let expected = triangle
            .iter()
            .zip(vertices)
            .map(|(index, p)| deform(p, mesh.colors[*index as usize][3]))
            .sum::<Vec3>()
            / 3.0; // 直接从真实Mesh三角构造变形后重心作为独立证据。
        assert!((sample - expected).length() < 0.0001); // 同时验证位置、Alpha与两种对角半片的一致性。
        checked += 1; // 记录真实水面核心覆盖数量。
    } // 完成实际生成三角审计。
    assert!(checked > 2); // 空水面或全被过滤不能让测试空通过。
} // 结束生产几何链回归。

#[test] // 后台范围缓存必须覆盖全部三维顶点且不为零厚度轴伪造尺寸。
fn local_aabb_is_derived_once_from_completed_vertices() {
    let aabb = local_aabb_from_positions(&[
        [-4.0, 2.0, 8.0],   // 最小X与最大Z来自不同轴组合。
        [6.0, -2.0, -10.0], // 最大X、最小Y和最小Z来自第二点。
        [2.0, 4.0, 1.0],    // 最大Y来自第三点，锁定逐轴累计语义。
    ])
    .expect("非空顶点必须产生局部包围盒");
    assert_eq!(Vec3::from(aabb.center), Vec3::new(1.0, 1.0, -1.0)); // 中心取每轴极值中点。
    assert_eq!(Vec3::from(aabb.half_extents), Vec3::new(5.0, 3.0, 9.0)); // 半尺寸覆盖完整极值跨度。
    assert!(local_aabb_from_positions(&[]).is_none()); // 空水层继续明确不可定位。
}

/// 把测试世界高度编码为与正式资产相同的线性R16。
fn encode_height(height: f32) -> u16 {
    ((height - BASE_HEIGHT) / HEIGHT_SCALE * u16::MAX as f32)
        .round()
        .clamp(0.0, u16::MAX as f32) as u16
}

/// 建立覆盖零至一百米方形场景的受检地形输入。
fn terrain_input(resolution: [u32; 2], heights: Vec<u16>) -> PaintedWaterTerrainInput {
    PaintedWaterTerrainInput::new(
        Arc::<[u16]>::from(heights), // 测试与正式运行时共享同一种Arc切片接口。
        resolution,                  // R16顶点分辨率。
        [0.0, 0.0],                  // 测试场景世界最小X/Z。
        [100.0, 100.0],              // 测试场景世界最大X/Z。
        BASE_HEIGHT,                 // R16零值对应高度。
        HEIGHT_SCALE,                // R16完整米制跨度。
    )
    .expect("测试地形输入必须有效")
}

/// C类回归使用17²粗地形：整图平地，仅中央四乘四高度单元形成一米深河槽。
fn coarse_local_channel_terrain() -> PaintedWaterTerrainInput {
    let resolution = [17, 17]; // 一百米场景每格六点二五米，能锁定动态岸带宽度。
    let mut heights = vec![encode_height(0.0); 17 * 17]; // 远处平地与零水位共面。
    for z in 6..=10 {
        for x in 6..=10 {
            heights[z * 17 + x] = encode_height(-1.0); // 四角都低于水位的单元才成为稳定核心。
        }
    }
    terrain_input(resolution, heights)
}

#[test]
fn full_mask_with_local_channel_only_builds_local_water_and_exact_footprint() {
    let mask = vec![255u8; 16 * 16]; // C类坏输入：整张R8都宣称允许水面。
    let mesh = build_painted_water_mesh(
        &mask,
        [16, 16],
        [0.0, 0.0],
        [100.0, 100.0],
        &coarse_local_channel_terrain(),
        0.0,
    )
    .expect("局部具备稳定河床时应只构建局部水面");
    assert!(!mesh.is_empty()); // 中央真实深槽仍应正常显示水面。
    let used_positions = mesh
        .indices
        .iter()
        .map(|index| mesh.positions[*index as usize])
        .collect::<Vec<_>>(); // 只审计实际被三角索引引用的顶点，忽略透明保护边。
    let used_bounds = used_positions.iter().fold(
        [
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::INFINITY,
            f32::NEG_INFINITY,
        ],
        |mut bounds, position| {
            bounds[0] = bounds[0].min(position[0]);
            bounds[1] = bounds[1].max(position[0]);
            bounds[2] = bounds[2].min(position[2]);
            bounds[3] = bounds[3].max(position[2]);
            bounds
        },
    );
    assert!(
        used_bounds[0] >= 20.0
            && used_bounds[1] <= 80.0
            && used_bounds[2] >= 20.0
            && used_bounds[3] <= 80.0,
        "整图R8不得把局部河槽扩成远处平地三角形，实际范围为{used_bounds:?}"
    );
    assert!(painted_water_footprint_contains(
        &mesh.footprint,
        Vec2::new(50.0, 50.0),
    )); // 中央稳定核心所在的可见水面允许玩家触水。
    assert!(!painted_water_footprint_contains(
        &mesh.footprint,
        Vec2::new(5.0, 5.0),
    )); // 实际活跃水面外的远处共面平地不属于玩法水域。
}

#[test]
fn full_mask_on_flat_ground_is_a_safe_dry_layer() {
    let terrain = terrain_input([3, 3], vec![encode_height(0.0); 9]); // 全部地面与静止水位共面。
    let mesh = build_painted_water_mesh(
        &[255; 16],
        [4, 4],
        [0.0, 0.0],
        [100.0, 100.0],
        &terrain,
        0.0,
    )
    .expect("非空R8没有稳定河床时应成为合法干涸层");
    assert!(mesh.is_empty()); // 不能退回整图透明水面，也不能让水位拖动永久标记预览失败。
}

#[test]
fn high_resolution_mask_uses_only_the_overlapped_coarse_terrain_surface() {
    let terrain = terrain_input(
        [2, 2], // 单个一百米地形格刻意远粗于R8水像素。
        vec![
            encode_height(-1.0), // 西北角已经形成一米深河床。
            encode_height(0.0),  // 东北远端平地不能否决西北角附近的小水像素。
            encode_height(0.0),  // 西南远端平地同样不在首个水像素覆盖范围内。
            encode_height(0.0),  // 东南远端平地保持零水位共面。
        ],
    );
    let mut mask = vec![0u8; 100 * 100]; // 一米R8像素模拟细水笔刷与粗R16组合。
    mask[0] = 255; // 只覆盖西北一平方米，实际三角地形在该范围内仍接近一米深。
    let mesh = build_painted_water_mesh(
        &mask,          // 使用仅一个有效像素的高分辨率遮罩。
        [100, 100],     // 一个水像素远小于一百米地形格。
        [0.0, 0.0],     // 与测试地形共享世界最小角。
        [100.0, 100.0], // 与测试地形共享世界最大角。
        &terrain,       // 使用正式NE-SW三角剖分的粗R16输入。
        0.0,            // 静止水位为零，首像素内深度远超0.20米。
    )
    .expect("细R8水像素应按实际覆盖范围采样粗地形，而不是读取整格远端高顶点");
    assert!(!mesh.is_empty()); // 修复前会误报“没有满足最低稳定水深的R16河床”。
}

#[test]
fn terrain_rectangle_maximum_includes_the_internal_triangle_diagonal() {
    let terrain = terrain_input(
        [2, 2], // 单格地形便于把正式NE-SW对角线单独构造成山脊。
        vec![
            encode_height(0.0), // 西北低点。
            encode_height(1.0), // 东北高点。
            encode_height(1.0), // 西南高点，与东北连成正式对角线山脊。
            encode_height(0.0), // 东南低点。
        ],
    );
    let maximum = terrain
        .maximum_surface_height(
            [20.0, 70.0], // 局部坐标u=0.2、v=0.7，矩形四角都避开山脊峰值。
            [40.0, 90.0], // 对角线从矩形西边和北边内部穿过，交点高度应为一米。
        )
        .expect("地形内有限矩形应返回正式三角曲面最大值");
    assert!((maximum - 1.0).abs() < 0.001); // 只采矩形四角会得到约0.9米，必须包含内部对角线交点。
}

#[test]
fn empty_mask_is_a_valid_zero_water_layer() {
    let terrain = terrain_input([3, 3], vec![encode_height(0.0); 9]); // 空层不要求预先存在河床。
    let mesh =
        build_painted_water_mesh(&[0; 16], [4, 4], [0.0, 0.0], [100.0, 100.0], &terrain, 0.0)
            .expect("全零水层是合法作者输入");
    assert!(mesh.is_empty()); // 不创建顶点、索引、实体或GPU材质。
}

#[test]
fn painted_deep_water_keeps_free_wave_uv_and_zero_rest_y() {
    let terrain = terrain_input([3, 3], vec![encode_height(-1.0); 9]); // 整图都满足稳定最低水深。
    let mesh = build_painted_water_mesh(
        &[255; 16],
        [4, 4],
        [0.0, 0.0],
        [100.0, 100.0],
        &terrain,
        0.0,
    )
    .expect("完整深水河床应正常构建");
    assert!(mesh.positions.iter().all(|position| position[1] == 0.0)); // 水位仍只由实体Transform提供。
    assert!(mesh.uvs.iter().all(|uv| uv[1] == 0.5)); // 绘制水全部顶点都获得完整背景波与互动波振幅。
}

#[test]
fn coarse_terrain_shore_band_spans_two_height_cells() {
    let mask = vec![255u8; 16 * 16]; // 整图R8让测试只观察R16核心与派生岸带。
    let mesh = build_painted_water_mesh(
        &mask,
        [16, 16],
        [0.0, 0.0],
        [100.0, 100.0],
        &coarse_local_channel_terrain(),
        0.0,
    )
    .expect("粗地形局部河槽应构建完整作者岸坡宽度");
    let max_core_x = 62.5; // 深槽核心最东侧高度顶点是第十格。
    let farthest_used_x = mesh
        .indices
        .iter()
        .map(|index| mesh.positions[*index as usize][0])
        .fold(f32::NEG_INFINITY, f32::max);
    assert!(farthest_used_x >= max_core_x + 12.5 - 0.001); // 两个6.25米地形格内都保留视觉三角，alpha不在岸坡中途截断。
    assert!(farthest_used_x <= max_core_x + 12.5 + 0.001); // 有限岸带外绝不继续向远处平地扩张。
}

/// 转交上传队列时移动原数组。预算、足迹、三角数与 GPU 实际使用的数组同源。
#[test]
fn encoded_upload_owns_the_original_geometry_and_keeps_its_footprint() {
    use bevy::mesh::VertexAttributeValues;
    let raw = PaintedWaterMeshData::from_independent_mask(&[255; 4], [2, 2], [-4.; 2], [4.; 2], 0.)
        .unwrap();
    assert!(!raw.is_empty());
    let positions = raw.positions.as_ptr();
    let triangles = raw.triangle_count();
    let bytes = raw.estimated_gpu_bytes();
    let encoded = PreparedWaterMesh::from(raw);
    let Some(VertexAttributeValues::Float32x3(values)) =
        encoded.mesh.attribute(Mesh::ATTRIBUTE_POSITION)
    else {
        panic!("静水顶点必须继续使用 Float32x3");
    };
    assert_eq!(positions, values.as_ptr());
    assert_eq!(encoded.triangle_count, triangles);
    assert_eq!(encoded.estimated_gpu_bytes(), bytes);
    assert!(painted_water_footprint_contains(
        &encoded.footprint,
        Vec2::ZERO
    ));
}
