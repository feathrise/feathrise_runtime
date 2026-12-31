//! 正式规划和候选夹具共用的摆放复用判定，只读当前条目，沿用规划的分帧预算。

use feathrise_scene_content::{ScenePlacementAssetTarget as Target, ScenePlacementRecord};
use feathrise_scene_model::planning::{PlacementReuse, PlacementRoute, PlacementSource};

/// 只有变换轨道接管碰撞。纯材质动画沿用原有的静态网格碰撞。
pub fn reuse_placement(record: &ScenePlacementRecord, has_transform: bool) -> PlacementRoute {
    let source = match &record.asset_target {
        Target::Scene { .. } => PlacementSource::Scene,
        Target::Mesh { .. } | Target::Primitive { .. } => PlacementSource::DirectMesh,
        Target::Cuboid { .. } | Target::EditableCuboid { .. } | Target::EditableMesh { .. } => {
            PlacementSource::BuiltinMesh
        }
        Target::Light { .. } | Target::WindZone { .. } => PlacementSource::LightOrWind,
    };
    // 地形根、地面绑定和静态 GLB 碰撞依赖本次重建的洞口、地形姿态或网格。
    let static_gltf_collision = !has_transform && record.asset_target.has_gltf_collision();
    let reuse = if record.terrain_patch.is_some()
        || static_gltf_collision
        || record.terrain_binding.is_some()
    {
        PlacementReuse::Rebuild
    } else if record.building_preset_id.is_some() {
        PlacementReuse::SameBuildingRevision
    } else {
        PlacementReuse::Allowed
    };
    PlacementRoute {
        source,
        reuse,
        static_gltf_collision,
    }
}
