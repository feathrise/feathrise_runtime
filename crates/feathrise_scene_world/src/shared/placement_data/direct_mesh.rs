//! 场景正式实例和作者预览共用的有界直接网格构建器。

use bevy::asset::{AssetPath, DependencyLoadState, LoadState, RecursiveDependencyLoadState};
use bevy::prelude::*;
use feathrise_scene_content::{
    SceneMeshMaterials, ScenePlacementAssetTarget, ScenePlacementRecord, mesh::has_complete_skinning_attributes,
};

use super::{ScenePlacementPrimitiveVisual, components::{PlacementDirectVisuals, PlacementMotionMaterial}};

#[derive(Debug)]
pub(super) struct PendingPlacementPrimitive {
    pub(super) mesh: Handle<Mesh>,
    pub(super) material: Handle<StandardMaterial>,
}

impl PendingPlacementPrimitive {
    pub(super) fn source(&self) -> super::components::PlacementPrimitiveSource {
        super::components::PlacementPrimitiveSource { mesh: self.mesh.id(), material: self.material.id() }
    }
}

#[derive(Debug)]
enum Source {
    Primitive { index: u32, material: Option<u32> },
    Mesh(SceneMeshMaterials),
}

/// 单个实例的精确来源和等待句柄。调用方隐藏根，直到 Finished 才整体显示。
///
/// 【功能设计】每次推进最多请求并生成一个真实图元，正式候选与未保存预览调用同一
/// 构建器；取消实例只需移除它并按现有树回收路径释放已经生成的不可见子节点。
#[derive(Component, Debug)]
pub struct SceneDirectMeshBuilder {
    id: String,
    path: AssetPath<'static>,
    mesh: u32,
    source: Source,
    next: usize,
    waiting: Option<PendingPlacementPrimitive>,
    preview_visuals: PlacementDirectVisuals,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SceneDirectMeshAdvance {
    Waiting, // 稳定等待依赖，不能当作进展。
    Requested, // 首次请求了当前图元的强句柄。
    Advanced, // 生成了一个图元，仍有后续图元。
    Finished, // 最后一个图元已排入命令，调用方可在同批命令中解除隐藏。
}

impl SceneDirectMeshBuilder {
    pub fn for_record(record: &ScenePlacementRecord) -> Option<Self> {
        let (mesh, source) = match &record.asset_target {
            ScenePlacementAssetTarget::Primitive { mesh, primitive, material, .. } =>
                (*mesh, Source::Primitive { index: *primitive, material: *material }),
            ScenePlacementAssetTarget::Mesh { mesh, materials, .. } if !materials.as_slice().is_empty() =>
                (*mesh, Source::Mesh(materials.clone())),
            _ => return None,
        };
        let path = feathrise_scene_content::gltf_source::placement_asset_path(&record.asset_path)?.into_owned();
        Some(Self { id: record.id.clone(), path, mesh,
            source, next: 0, waiting: None, preview_visuals: default() })
    }

    /// 正式场景与作者草稿沿用已选资源的来源，只去掉标签。转成文件名会丢失内嵌来源或误读井号。
    pub fn for_asset<A: Asset>(record: &ScenePlacementRecord, asset: &Handle<A>) -> Option<Self> {
        let mut builder = Self::for_record(record)?;
        if let Some(path) = asset.path() { builder.path = path.without_label().clone_owned(); }
        Some(builder)
    }

    /// 只推进一个图元。错误代表整组失败，调用方不得发布已生成的部分。
    pub fn advance(
        &mut self, commands: &mut Commands, asset_server: &AssetServer,
        meshes: &Assets<Mesh>, root: Entity,
    ) -> Result<SceneDirectMeshAdvance, String> {
        let mut visual = None;
        let progress = self.advance_with(asset_server, meshes, |_, mesh, primitive, material, asset| {
            visual = Some(spawn_primitive(commands, root, mesh, primitive, material, &asset));
            Ok(())
        })?;
        // 与正式候选一样，只发布完整图元目录。预览换组时不会接管仍在加载的其他子树。
        if let Some(entity) = visual {
            self.preview_visuals.0.push(entity);
            if progress == SceneDirectMeshAdvance::Finished {
                commands.entity(root).insert(std::mem::take(&mut self.preview_visuals));
            }
        }
        Ok(progress)
    }

    /// 副本换源不生成实体。每步返回是否完成和本次刚通过核对的网格，供调用方保活并监听至采用。
    pub fn validate_next(&mut self, server: &AssetServer, meshes: &Assets<Mesh>) -> Result<(bool, Option<Handle<Mesh>>), String> {
        let mut checked = None;
        let progress = self.advance_with(server, meshes, |_, _, _, _, asset| {
            checked = Some(asset.mesh);
            Ok(())
        })?;
        Ok((progress == SceneDirectMeshAdvance::Finished, checked))
    }

    /// 预览、新实例和原地换源共用同一套标签解析、依赖等待与蒙皮检查。
    pub(super) fn advance_with(
        &mut self, asset_server: &AssetServer, meshes: &Assets<Mesh>,
        ready: impl FnOnce(usize, u32, u32, Option<u32>, PendingPlacementPrimitive) -> Result<(), String>,
    ) -> Result<SceneDirectMeshAdvance, String> {
        let (primitive, material, count) = match &self.source {
            Source::Primitive { index, material } => (*index, *material, 1),
            Source::Mesh(materials) => {
                if self.next >= materials.as_slice().len() { return Ok(SceneDirectMeshAdvance::Finished); }
                let primitive = u32::try_from(self.next).map_err(|_| "GLB 图元索引超出格式容量")?;
                let material = *materials.as_slice().get(self.next).ok_or("GLB 图元来源为空或已完成")?;
                (primitive, material, materials.as_slice().len())
            }
        };
        if self.next >= count { return Ok(SceneDirectMeshAdvance::Finished); }
        let requested = self.waiting.is_none();
        if requested {
            // 不把来源和标签拼回字符串。预览可能使用独立资产源，文件名也可以包含井号。
            let mesh = self.mesh;
            self.waiting = Some(PendingPlacementPrimitive {
                mesh: asset_server.load(self.path.clone().with_label(format!("Mesh{mesh}/Primitive{primitive}"))),
                material: asset_server.load(self.path.clone().with_label(match material {
                    Some(index) => format!("Material{index}/std"),
                    None => "DefaultMaterial/std".to_owned(),
                })),
            });
        }
        let asset = self.waiting.as_ref().expect("图元句柄已请求");
        if !primitive_assets_ready(asset_server, meshes, asset)? {
            return Ok(if requested { SceneDirectMeshAdvance::Requested } else { SceneDirectMeshAdvance::Waiting });
        }
        check_primitive(meshes, &self.id, self.mesh, primitive, asset)?;
        ready(self.next, self.mesh, primitive, material, self.waiting.take().unwrap())?;
        self.next += 1;
        Ok(if self.next == count { SceneDirectMeshAdvance::Finished } else { SceneDirectMeshAdvance::Advanced })
    }
}

/// 网格与材质均完整就绪后才允许实际生成；Loaded 与主世界采用可相差一帧。
fn primitive_assets_ready(
    asset_server: &AssetServer, meshes: &Assets<Mesh>, primitive: &PendingPlacementPrimitive,
) -> Result<bool, String> {
    for (id, label) in [
        (primitive.mesh.id().untyped(), "primitive网格"),
        (primitive.material.id().untyped(), "primitive原关联材质"),
    ] {
        let Some((direct, dependencies, recursive)) = asset_server.get_load_states(id) else { return Ok(false); };
        if matches!(direct, LoadState::Failed(_)) || matches!(dependencies, DependencyLoadState::Failed(_))
            || matches!(recursive, RecursiveDependencyLoadState::Failed(_)) {
            return Err(format!("显式摆放的{label}加载失败"));
        }
        if !asset_server.is_loaded_with_dependencies(id) { return Ok(false); }
    }
    Ok(meshes.contains(primitive.mesh.id()))
}

pub(super) fn check_primitive(
    meshes: &Assets<Mesh>, id: &str, mesh: u32, primitive: u32, asset: &PendingPlacementPrimitive,
) -> Result<(), String> {
    let primitive_mesh = meshes.get(&asset.mesh).ok_or("显式摆放的primitive网格尚未进入主世界Assets")?;
    if has_complete_skinning_attributes(primitive_mesh)
        .map_err(|_| format!("显式摆放记录{id}的Mesh{mesh}/Primitive{primitive}顶点属性无法读取"))? {
        return Err(format!("显式摆放记录{id}的Mesh{mesh}/Primitive{primitive}是蒙皮网格；请改用完整Scene0"));
    }
    Ok(())
}

pub(super) fn spawn_primitive(
    commands: &mut Commands, root: Entity, mesh: u32, primitive: u32,
    material: Option<u32>, asset: &PendingPlacementPrimitive,
) -> Entity {
    commands.spawn((
        Name::new(format!("场景子资产_Mesh{mesh}_Primitive{primitive}")),
        ScenePlacementPrimitiveVisual,
        PlacementMotionMaterial::default(),
        feathrise_scene_content::gltf_source::EmbeddedPrimitive {
            index: primitive as usize, material: material.map(|index| index as usize), inverted: false,
        },
        Mesh3d(asset.mesh.clone()), MeshMaterial3d(asset.material.clone()),
        Transform::IDENTITY, Visibility::Inherited, ChildOf(root),
    )).id()
}
