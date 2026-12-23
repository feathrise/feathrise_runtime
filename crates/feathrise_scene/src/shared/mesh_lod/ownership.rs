//! 只认领明确场景静态来源；骨骼、形变、水体与已有专用LOD从祖先链排除。
use super::{components::MeshLodAuxiliary, resources::MeshLodRuntime, types::Owner};
use crate::shared::placement_data::source_mesh_properties::SourceMeshProperties;
use bevy::{mesh::skinning::SkinnedMesh, prelude::*};
use feathrise_environment::vegetation::{VegetationMeshBatchNode, VegetationMeshLodNode};
use feathrise_scene_content::SceneTerrainKind;

impl MeshLodRuntime {
    /// 登记、显示切换和摆放换源必须认同一套原件、分块组合和减面网格。
    pub(super) fn owns_display(&self, target: &super::types::VisualTarget, mesh: &Handle<Mesh>) -> bool {
        *mesh == target.original || super::chunks::is_current(target, mesh)
            || self.cache.get(&target.key).is_some_and(|cache| cache.levels.iter().any(|level| level.mesh == *mesh))
    }
}

/// 只读核对真实显示归属。外部换柄后，原件组件可能要到下一次分帧登记才更新。
#[derive(bevy::ecs::system::SystemParam)]
pub(in crate::shared) struct MeshLodSources<'w> {
    runtime: Option<Res<'w, MeshLodRuntime>>,
}

impl MeshLodSources<'_> {
    pub(in crate::shared) fn matches(
        &self, entity: Entity, root: Entity, original: AssetId<Mesh>, mesh: &Handle<Mesh>,
    ) -> bool {
        if mesh.id() == original { return true; }
        let Some(runtime) = &self.runtime else { return false; };
        runtime.targets.get(&entity).is_some_and(|target| {
            target.owner == root && target.original.id() == original && runtime.owns_display(target, mesh)
        })
    }
}

pub(super) fn owner(world: &World, entity: Entity) -> Option<Owner> {
    // GLB primitive 的直属父节点保存策略；父网格的策略不传给另一个节点的 primitive。
    let display = world.get::<Mesh3d>(entity)
        .and_then(|_| world.get::<ChildOf>(entity))
        .and_then(|parent| world.get::<SourceMeshProperties>(parent.parent()))
        .and_then(|properties| properties.display_lod);
    let mut cursor = entity;
    let mut active = true;
    for _ in 0..128 {
        let node = world.get_entity(cursor).ok()?;
        active &= !node.contains::<bevy::ecs::entity_disabling::Disabled>();
        if node
            .get::<avian3d::prelude::RigidBody>()
            .is_some_and(|body| *body != avian3d::prelude::RigidBody::Static)
        {
            return None;
        }
        if node.contains::<MeshLodAuxiliary>()
            || node.contains::<SkinnedMesh>()
            || node.contains::<bevy::mesh::morph::MorphWeights>()
            || node.contains::<VegetationMeshLodNode>()
            || node.contains::<VegetationMeshBatchNode>()
            || node.contains::<crate::shared::large_scene::DynamicWaterSurface>()
            || node
                .get::<Name>()
                .is_some_and(|name| name.as_str().starts_with("规划_"))
        {
            return None;
        }
        if let Some(instance) = node.get::<crate::ScenePlacementInstance>() {
            if instance.is_terrain_patch() {
                return None;
            }
            let mut policy = instance.mesh_lod_policy();
            if let Some(display) = display {
                policy.display = display;
            }
            return Some(Owner {
                root: cursor,
                policy,
                building: instance.is_building(),
                active: active && instance.is_active(),
            });
        }
        if let Some(instance) = node.get::<crate::TerrainObjectInstance>() {
            if !instance.definition.enabled
                || !matches!(
                    instance.definition.terrain.kind,
                    SceneTerrainKind::Gltf
                )
            {
                return None;
            }
            // 可雕刻GLB的隐藏输入保持原始身份，仅正式采用显示进入通用LOD。

            return Some(Owner {
                root: cursor,
                policy: instance.definition.mesh_lod.unwrap_or_default(),
                building: false,
                active: active && node.contains::<crate::SubsceneActive>(),
            });
        }
        cursor = node.get::<ChildOf>()?.parent();
    }
    None // 层级过深或歧义时失败关闭，不把其他场景/角色认作静态网格。
}

pub(super) fn hierarchy_changed(
    event: On<Insert<ChildOf>>,
    mut runtime: Option<ResMut<MeshLodRuntime>>,
) {
    if let Some(runtime) = runtime.as_mut() {
        runtime.discovery.push_back((event.entity, 0));
    }
}

pub(super) fn owner_inserted<T: Component>(
    event: On<Insert<T>>,
    mut runtime: Option<ResMut<MeshLodRuntime>>,
) {
    if let Some(runtime) = runtime.as_mut() {
        runtime.discovery.push_back((event.entity, 0));
    }
}

pub(super) fn world_ready(
    event: On<bevy::world_serialization::WorldInstanceReady>,
    mut runtime: Option<ResMut<MeshLodRuntime>>,
) {
    if let Some(runtime) = runtime.as_mut() {
        runtime.discovery.push_back((event.entity, 0));
    }
}
