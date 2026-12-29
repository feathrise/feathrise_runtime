//! 在 GLB 资产加载时解码源网格节点策略，逐节点汇总本场景的贴地与碰撞需求。

use feathrise_scene_content::MeshLodMode;
use feathrise_scene_model::source_mesh_properties::{
    SourceMeshHeight, SourceMeshProperties, SourceMeshSummary,
};
use serde::Deserialize;

/// 缺省通道留给各摆放实例解析。整项为空时无需给源节点挂组件。
pub fn from_extras(
    raw: &str,
    summary: &mut SourceMeshSummary,
) -> Result<Option<SourceMeshProperties>, serde_json::Error> {
    #[derive(Deserialize)]
    struct NodeExtras {
        #[serde(default)]
        feathrise_mesh_properties: SourceMeshProperties,
    }

    // glTF 允许其他工具将任意 JSON 放入 extras，非对象无本项目属性。
    if !raw.trim_start().starts_with('{') {
        return Ok(None);
    }
    let mut properties = serde_json::from_str::<NodeExtras>(raw)?.feathrise_mesh_properties;
    // 结构错误由资产钩子报告。数值越界只撤销该通道，避免影响同节点的其他有效覆盖。
    if matches!(properties.height, Some(SourceMeshHeight::FollowTerrain { offset }) if !offset.is_finite())
    {
        properties.height = None;
    }
    if matches!(properties.display_lod, Some(MeshLodMode::Override(settings)) if settings.validate().is_err())
    {
        properties.display_lod = None;
    }
    if matches!(properties.collision_lod, Some(MeshLodMode::Override(settings)) if settings.validate().is_err())
    {
        properties.collision_lod = None;
    }
    if properties == SourceMeshProperties::default() {
        return Ok(None);
    }

    summary.ground |= matches!(
        properties.height,
        Some(SourceMeshHeight::FollowTerrain { .. } | SourceMeshHeight::SnapToGround)
    );
    // 显式继承全局碰撞 LOD 也会覆盖摆放策略，但只有碰撞开关能启用原本关闭的网格。
    summary.collision.has_overrides |=
        properties.collision.is_some() || properties.collision_lod.is_some();
    summary.collision.any_enabled |= properties.collision == Some(true);
    Ok(Some(properties))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_or_foreign_extras_leave_all_channels_to_the_placement() {
        let mut summary = SourceMeshSummary::default();
        for raw in [
            "null",
            "[42]",
            r#"{"other":42}"#,
            r#"{"feathrise_mesh_properties":{"future":true,"height":null}}"#,
        ] {
            assert_eq!(from_extras(raw, &mut summary).unwrap(), None);
        }
        assert_eq!(summary, SourceMeshSummary::default());
    }

    #[test]
    fn explicit_inherit_overrides_placement_without_enabling_collision() {
        let mut summary = SourceMeshSummary::default();
        let properties = from_extras(
            r#"{"other":42,"feathrise_mesh_properties":{
                "height":{"mode":"follow_terrain","offset":2.5},
                "display_lod":{"mode":"disabled"},"collision_lod":{"mode":"inherit"}
            }}"#,
            &mut summary,
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            properties.height,
            Some(SourceMeshHeight::FollowTerrain { offset: 2.5 })
        );
        assert_eq!(properties.display_lod, Some(MeshLodMode::Disabled));
        assert_eq!(properties.collision_lod, Some(MeshLodMode::Inherit));
        assert_eq!(properties.collision, None);
        assert!(summary.ground && summary.collision.has_overrides);
        assert!(!summary.collision.any_enabled);
    }

    #[test]
    fn invalid_settings_fall_back_independently_before_summarizing() {
        let mut summary = SourceMeshSummary::default();
        let properties = from_extras(
            r#"{"feathrise_mesh_properties":{
                "height":{"mode":"follow_terrain","offset":1e39},
                "display_lod":{"mode":"inherit"},
                "collision_lod":{"mode":"override","settings":{"safe_near_meters":0,"max_error_meters":0.02}}
            }}"#,
            &mut summary,
        )
        .unwrap()
        .unwrap();
        assert_eq!(properties.height, None);
        assert_eq!(properties.display_lod, Some(MeshLodMode::Inherit));
        assert_eq!(properties.collision_lod, None);
        assert_eq!(
            from_extras(
                r#"{"feathrise_mesh_properties":{
                    "display_lod":{"mode":"override","settings":{"max_error_pixels":-1,"hysteresis_ratio":0.1}}
                }}"#,
                &mut summary,
            )
            .unwrap(),
            None
        );
        assert_eq!(summary, SourceMeshSummary::default());
    }

    #[test]
    fn only_valid_nodes_contribute_to_scene_requirements() {
        let mut summary = SourceMeshSummary::default();
        let malformed =
            r#"{"feathrise_mesh_properties":{"collision":true,"height":{"mode":"unknown"}}}"#;
        assert!(from_extras(malformed, &mut summary).is_err());
        assert_eq!(summary, SourceMeshSummary::default());

        for (mode, enabled) in [("snap_to_ground", true), ("fixed_height", false)] {
            let raw = serde_json::json!({
                "feathrise_mesh_properties":{"collision":enabled,"height":{"mode":mode}}
            });
            let properties = from_extras(&raw.to_string(), &mut summary)
                .unwrap()
                .unwrap();
            assert_eq!(properties.collision, Some(enabled));
        }
        assert!(summary.ground && summary.collision.has_overrides && summary.collision.any_enabled);
    }
}
