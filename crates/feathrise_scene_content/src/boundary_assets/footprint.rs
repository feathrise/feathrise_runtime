//! 旧折线空气墙的贴地辅助显示。
use bevy::prelude::Vec3; // 只计算作者辅助线，不读取ECS或修改地形。

/// 游戏与编辑器使用相同的端点贴地规则；越界或无高度时回退场景基准面。
pub fn boundary_display_point(
    heights: Option<&[u16]>,            // 当前场景或草稿的共享高度数据。
    manifest: &crate::SceneManifestAsset, // 高度编码与世界坐标范围。
    point: [f32; 2],                    // 作者轮廓端点。
) -> Vec3 {
    let height = heights
        .and_then(|heights| {
            crate::sample_heightfield_world(
                heights,                       // 不复制整张高度图。
                manifest.terrain.resolution,   // 顶点分辨率。
                point,                         // 世界X/Z。
                manifest.world_min,            // 世界最小角。
                manifest.world_max,            // 世界最大角。
                manifest.terrain.base_height,  // 高度零点。
                manifest.terrain.height_scale, // 编码跨度。
            )
        })
        .unwrap_or(manifest.terrain.base_height); // 与原编辑器回退规则一致。
    Vec3::new(point[0], height + 0.35, point[1]) // 避免轮廓与地表深度重合。
}


#[cfg(test)]
mod tests {
    use super::*; // 用相同纯函数验证游戏与编辑器的轮廓来源。
    #[test]
    fn air_wall_display_point_follows_ground_instead_of_wall_height() {
        let manifest = serde_json::from_str(
            r#"{
            "schema_version":2,"id":"MAP-footprint","display_name":"轮廓测试",
            "runtime_scene":"data_driven","world_min":[0,0],"world_max":[10,10],
            "default_spawn":[0,0,0],"asset_roots":[],
            "terrain":{"kind":"gltf","glb_path":"terrain.glb","height_path":"height.r16",
                "resolution":[2,2],"base_height":20,"height_scale":100}
        }"#,
        )
        .unwrap(); // 固定小高度场，不需要Bevy运行时。
        let flat_top = [u16::MAX; 4]; // 编码对应120米地表。
        let point = boundary_display_point(Some(&flat_top), &manifest, [5.0, 5.0]); // 走正式共用采样。
        assert!((point.y - 120.35).abs() < 0.001); // 轮廓仅抬高0.35米。
        assert_eq!([point.x, point.z], [5.0, 5.0]); // 水平端点保持原位。
        let fallback = boundary_display_point(None, &manifest, [5.0, 5.0]); // 未就绪时沿用编辑器回退。
        assert!((fallback.y - 20.35).abs() < 0.001); // 不读墙底/墙顶高度。
    }
}
