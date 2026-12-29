//! 源 GLB 的节点策略在资产加载时解码，实例只读取相同资产代次的小型策略。

use bevy::{
    asset::LoadContext,
    ecs::world::EntityWorldMut,
    gltf::{
        extensions::{ErasedGltfExtensionHandler, GltfExtensionHandler, GltfExtensionHandlers},
        gltf,
    },
    prelude::*,
    world_serialization::WorldAsset,
};
pub use feathrise_scene_model::source_mesh_properties::SourceMeshHeight;
pub(crate) use feathrise_scene_model::source_mesh_properties::SourceMeshProperties;
use feathrise_scene_model::source_mesh_properties::{
    SourceMeshCollisionSummary, SourceMeshSummary as SceneSummary,
};

// 解析器由场景入口传入。只在载入带 extras 的网格节点时解码，实例化和热重载沿用同一组件。
type Decode = fn(&str, &mut SceneSummary) -> Result<Option<SourceMeshProperties>, serde_json::Error>;

fn summary(asset: &WorldAsset) -> Option<&SceneSummary> {
    let world = &asset.world;
    let component = world.component_id::<SceneSummary>()?;
    let archetypes = world.archetypes();
    let entity = archetypes
        .component_index()
        .get(&component)?
        .keys()
        .find_map(|id| {
            // 后续载入钩子也可能修改根，跳过已空的旧 archetype。
            archetypes
                .get(*id)?
                .entities()
                .first()
                .map(|entry| entry.id())
        })?;
    world.get::<SceneSummary>(entity)
}

pub(crate) fn requires_source_grounding(asset: &WorldAsset) -> bool {
    summary(asset).is_some_and(|summary| summary.ground)
}

pub(crate) fn collision_summary(asset: &WorldAsset) -> SourceMeshCollisionSummary {
    summary(asset).map_or_else(SourceMeshCollisionSummary::default, |summary| {
        summary.collision
    })
}

pub fn install(app: &mut App, decode: Decode) {
    app.init_resource::<GltfExtensionHandlers>()
        .register_type::<SourceMeshProperties>();
    app.world()
        .resource::<GltfExtensionHandlers>()
        .0
        .try_write()
        .expect("GLB 载入器启动前登记源网格属性")
        .push(Box::new(ReadSourceMeshProperties { decode, summary: default() }));
}

struct ReadSourceMeshProperties {
    decode: Decode,
    summary: SceneSummary,
}

impl GltfExtensionHandler for ReadSourceMeshProperties {
    fn dyn_clone(&self) -> Box<dyn ErasedGltfExtensionHandler> {
        // 每份载入请求都从空摘要起步，不能把上一份 GLB 的策略带到另一个资产。
        Box::new(Self { decode: self.decode, summary: default() })
    }

    fn on_gltf_node(
        &mut self,
        context: &mut LoadContext<'_>,
        node: &gltf::Node,
        entity: &mut EntityWorldMut,
    ) {
        let Some(raw) = node.extras().as_ref().filter(|_| node.mesh().is_some()) else {
            return;
        };
        match (self.decode)(raw.get(), &mut self.summary) {
            Ok(Some(properties)) => {
                entity.insert(properties);
            }
            Ok(None) => {}
            Err(error) => warn!(
                "GLB {} 节点 {} 网格属性无法读取：{error}",
                context.path(),
                node.index()
            ),
        }
    }

    fn on_scene_completed(
        &mut self,
        _: &mut LoadContext<'_>,
        _: &gltf::Scene,
        root: Entity,
        world: &mut World,
    ) {
        let summary = std::mem::take(&mut self.summary);
        if summary.ground || summary.collision.has_overrides {
            world.entity_mut(root).insert(summary);
        }
    }
}

/// 模拟重新载入的 GLB 已在节点上启用碰撞，摘要留在资产端，由正式实例化回执读取。
#[cfg(test)]
pub(super) fn scene_with_collision_override() -> WorldAsset {
    let mut world = World::new();
    world.spawn(SceneSummary {
        collision: SourceMeshCollisionSummary { has_overrides: true, any_enabled: true },
        ..default()
    });
    WorldAsset::new(world)
}

#[cfg(test)]
pub(super) mod grounding_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::ecs::reflect::AppTypeRegistry;
    use feathrise_scene_content::MeshLodMode;
    use feathrise_scene_placement::source_mesh_properties::from_extras;

    #[test]
    fn source_node_policy_survives_world_instantiation_and_asset_summary_stays_local() {
        // 值与作者端保存的标准节点 extras 一致。保留未启用碰撞与继承碰撞 LOD 的区别。
        let mut summary = SceneSummary::default();
        let properties = from_extras(
            r#"{"other":42,"feathrise_mesh_properties":{
            "height":{"mode":"follow_terrain","offset":2.5},"collision":false,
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
        assert_eq!(properties.collision, Some(false));
        assert_eq!(properties.display_lod, Some(MeshLodMode::Disabled));
        assert_eq!(properties.collision_lod, Some(MeshLodMode::Inherit));
        assert_eq!(
            from_extras(r#"{"other":42}"#, &mut summary).unwrap(),
            None
        );

        let mut world = World::new();
        world.spawn(summary);
        world.spawn(properties);
        let asset = WorldAsset::new(world);
        assert!(requires_source_grounding(&asset));
        let collision = collision_summary(&asset);
        assert!(collision.has_overrides && !collision.any_enabled);

        let mut app = App::new();
        install(&mut app, from_extras);
        let registry = app.world().resource::<AppTypeRegistry>();
        let registry = registry.read();
        let old_name = "feathrise_scene::shared::placement_data::source_mesh_properties::SourceMeshProperties";
        assert_eq!(registry.get_with_type_path(old_name).unwrap().type_id(), std::any::TypeId::of::<SourceMeshProperties>());
        drop(registry);
        let instance = asset
            .clone_with(app.world().resource::<AppTypeRegistry>())
            .unwrap();
        assert!(!requires_source_grounding(&instance));
        let mut query = instance.world.try_query::<&SourceMeshProperties>().unwrap();
        assert_eq!(query.single(&instance.world).unwrap(), &properties);
    }
}
