//! 按作者网格边或旧折线生成固定批次辅助线。
use bevy::prelude::*;
use feathrise_scene_content::{
    SceneBoundariesAsset, SceneManifestAsset, boundary_display_point,
};
const PARTS_PER_BATCH: usize = 256; // 每批最多512顶点；隐藏路径也占预算。
#[derive(Clone, Copy, Default)]
pub(super) struct Cursor {
    path: usize,
    segment: usize,
}
pub(super) struct Batch {
    pub asset: GizmoAsset,
    pub next: Option<Cursor>,
}
pub(super) fn build(
    document: &SceneBoundariesAsset,
    manifest: &SceneManifestAsset,
    heights: &[u16],
    mut cursor: Cursor,
) -> Batch {
    let mut asset = GizmoAsset::default();
    let mut budget = PARTS_PER_BATCH;
    while cursor.path < document.paths.len() && budget > 0 {
        let path = &document.paths[cursor.path];
        let len = path.points.len();
        let count = path.surface.as_ref().map_or_else(
            || len.saturating_sub(1) + usize::from(path.closed && len >= 3),
            |surface| surface.geometry.edges().len(),
        );
        if !path.visible || cursor.segment >= count {
            cursor.path += 1;
            cursor.segment = 0;
            budget -= 1; // 空/隐藏路径同样消耗预算，不能绕过上限扫描百万条。
            continue;
        }
        let (start, end) = if let Some(surface) = &path.surface {
            let [a, b] = surface.geometry.edges()[cursor.segment];
            (surface.world_point(a), surface.world_point(b))
        } else {
            // 旧折线仍沿用贴地中心辅助线；网格使用实际拓扑边。
            let display = |point| boundary_display_point(Some(heights), manifest, point);
            (display(path.points[cursor.segment]), display(path.points[(cursor.segment + 1) % len]))
        };
        asset.line(start, end, Color::srgba(0.45, 0.68, 0.67, 0.55));
        cursor.segment += 1;
        budget -= 1;
    }
    let next = (cursor.path < document.paths.len()).then_some(cursor);
    Batch { asset, next }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn editor_outline_uses_original_endpoints_and_heightfield_even_for_disabled_walls() {
        let manifest: SceneManifestAsset = serde_json::from_str(r#"{
            "schema_version":2,"id":"MAP-outline","display_name":"轮廓","runtime_scene":"data_driven",
            "world_min":[0,0],"world_max":[1000,1000],"default_spawn":[0,0,0],
            "terrain":{"kind":"gltf","glb_path":"scenes/MAP-outline/terrain/terrain.glb","height_path":"scenes/MAP-outline/terrain/height.r16","resolution":[2,2],"base_height":0,"height_scale":10},"asset_roots":[]
        }"#).unwrap();
        let mut document = SceneBoundariesAsset::rectangular_default(
            &manifest.id,
            manifest.world_min,
            manifest.world_max,
            -100.0,
            1000.0,
        )
        .unwrap();
        document.paths[0].points = vec![[10.0, 10.0], [900.0, 10.0]];
        document.paths[0].closed = false;
        document.paths[0].enabled = false; // 编辑器允许显示停用碰撞的作者墙。
        let heights = [u16::MAX; 4];
        let first = build(&document, &manifest, &heights, Cursor::default());
        let vertices = &first.asset.buffer().list_positions;
        assert_eq!(vertices.len(), 2); // 890m原始段保持一条中心线，不显示物理分块接缝。
        assert!(vertices.iter().all(|p| (p.y - 10.35).abs() < 0.0001));
        assert_eq!(vertices[0], Vec3::new(10.0, 10.35, 10.0));
        assert_eq!(vertices[1], Vec3::new(900.0, 10.35, 10.0));
        document.paths[0].bottom_y = 1_000_000.0;
        document.paths[0].top_y = 2_000_000.0;
        let tall = build(&document, &manifest, &heights, Cursor::default());
        assert_eq!(vertices, &tall.asset.buffer().list_positions); // 地表轮廓不受物理墙高影响。
        document.paths[0].visible = false;
        assert!(
            build(&document, &manifest, &heights, Cursor::default())
                .asset
                .buffer()
                .list_positions
                .is_empty()
        );
    }
}
