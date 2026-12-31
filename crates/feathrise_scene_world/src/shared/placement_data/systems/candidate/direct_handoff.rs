//! 同一摆放切换直挂 GLB 来源时，分帧准备新句柄，保留原实体及其附属状态。

use super::*;
use super::super::super::{
    components::{PlacementDirectVisuals, PlacementMotionMaterial, PlacementPrimitiveSource, ScenePlacementPrimitiveVisual},
    direct_mesh::spawn_primitive,
    resources::{PendingPlacementRevision, PlacementReuseState, PreparedDirectVisual},
};
use bevy::world_serialization::WorldAsset;
use feathrise_scene_content::gltf_source::EmbeddedPrimitive;

#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct DirectViews<'w, 's> {
    lod: crate::shared::mesh_lod::MeshLodSources<'w>,
    roots: InstanceQuery<'w, 's, (
        &'static ScenePlacementInstance, &'static PlacementDirectSource, &'static PlacementDirectVisuals,
    )>,
    visuals: InstanceQuery<'w, 's, (
        &'static ChildOf, &'static EmbeddedPrimitive, Option<&'static MeshMaterial3d<StandardMaterial>>,
        &'static PlacementPrimitiveSource, &'static Mesh3d, Option<&'static PlacementMotionMaterial>,
    ), With<ScenePlacementPrimitiveVisual>>,
}

impl DirectViews<'_, '_> {
    pub(super) fn registered(&self, entity: Entity) -> bool {
        self.roots.get(entity).is_ok()
    }

    /// 与新建实例共用加载与图元预算。换源只持有已校验的新句柄，不复制实体或附属树。
    pub(super) fn advance(
        &self, commands: &mut Commands, server: &AssetServer, meshes: &Assets<Mesh>,
        direct: &mut PlacementDirectMeshSpawn, reuse: &mut PlacementReuseState,
    ) -> Result<SceneDirectMeshAdvance, String> {
        let root = direct.root;
        direct.builder.advance_with(server, meshes, |slot, mesh, primitive, material, asset| {
            if direct.previous.is_some() {
                let entity = self.roots.get(root).ok().and_then(|(_, _, visuals)| visuals.0.get(slot))
                    .copied().ok_or("换源时原摆放图元地址已失效")?;
                reuse.prepared.push(PreparedDirectVisual { root, entity, primitive: primitive as usize, asset });
            } else {
                let entity = spawn_primitive(commands, root, mesh, primitive, material, &asset);
                commands.entity(entity).insert(asset.source());
                direct.visuals.0.push(entity);
            }
            Ok(())
        })
    }

    pub(super) fn carry(
        &self, commands: &mut Commands, staging: &mut PlacementStaging, active: Option<&PlacementActiveBatch>,
        root: Entity, previous: AssetId<WorldAsset>,
    ) -> Result<(), String> {
        let (instance, ..) = self.roots.get(root).map_err(|_| "换源期间原摆放根已失效")?;
        reuse::carry(commands, root, instance, staging, active.ok_or("换源期间原活动批次已失效")?)
            .ok_or("换源期间原摆放已退役")?;
        staging.reuse.direct_changes.push((staging.next_plan, previous));
        Ok(())
    }

    /// 先核对所有改动的根及图元，再排入同一批写入，防止后一个图元失效时只换了前一个。
    pub(super) fn adopt(
        &self, commands: &mut Commands, staging: &mut PlacementStaging, pending: &PendingPlacementRevision,
    ) -> Result<(), String> {
        for &(slot, previous) in &staging.reuse.direct_changes {
            let (instance, source, _) = self.roots.get(staging.roots[slot]).map_err(|_| "原摆放已不存在")?;
            if !instance.is_active() || source.0.id() != previous
                || !instance.matches_record(&pending.scene_id, &pending.plans[slot].record)
            {
                return Err("换源期间原摆放或来源已改变".into());
            }
        }
        for item in &staging.reuse.prepared {
            let (parent, meta, _, source, mesh, _) = self.visuals.get(item.entity).map_err(|_| "原图元已失效")?;
            if parent.parent() != item.root || meta.index != item.primitive {
                return Err("换源期间原图元归属已改变".into());
            }
            if !self.lod.matches(item.entity, item.root, source.mesh, &mesh.0) {
                return Err("原网格已被其他系统接管，保留当前画面".into());
            }
        }
        for &(slot, _) in &staging.reuse.direct_changes {
            commands.entity(staging.roots[slot]).insert(PlacementDirectSource(pending.plans[slot].scene.clone()));
        }
        for item in staging.reuse.prepared.drain(..) {
            let (_, _, bound, original, _, animation) = self.visuals.get(item.entity).expect("已核对整批图元");
            let mut visual = commands.entity(item.entity);
            // Mesh3d 插入事件负责重新登记 LOD 和包围盒。运行中被接管或移除的材质保持原样。
            let source = item.asset.source();
            // 本实例的动画副本也属于原来源。换源后下次采样须从新材质复制，不能再恢复旧句柄。
            if bound.is_some_and(|current| current.0.id() == original.material
                || animation.and_then(|state| state.0.as_deref()).is_some_and(|value|
                    value.animated == current.0 && value.source.id() == original.material)) {
                visual.insert((Mesh3d(item.asset.mesh), MeshMaterial3d(item.asset.material), source,
                    PlacementMotionMaterial::default()));
            } else {
                visual.insert((Mesh3d(item.asset.mesh), source));
            }
        }
        Ok(())
    }
}
