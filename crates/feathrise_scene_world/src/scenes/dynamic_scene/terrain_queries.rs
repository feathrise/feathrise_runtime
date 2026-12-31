//! 只冻结单对象的真实表面和源坐标桥；调用方有界捕获后在后台完成跨对象排序。
use avian3d::prelude::Collider;
use bevy::{ecs::system::SystemParam, prelude::*};
use feathrise_scene_content::{SceneContentRegistry, SceneId, TerrainId};
use feathrise_scene_core::residency::{InstanceResourceTable, ResidentSceneToken, SceneResidencyActivity, SceneSourceFrame};
use std::ops::Bound::{Excluded, Unbounded};
use super::{instances::{SubsceneActive, SubsceneInstance, TerrainObjectInstance},
    clipmap::{DynamicClipmapGroundSurface, ClipmapGroundSnapshot},
    voxel_objects::VoxelObjectRuntime};

mod placement;
pub(crate) use placement::{PlacementGroundSources, PlacementGroundSurface};

#[derive(Clone)]
pub enum TerrainQueryGeometry {
    Clipmap(ClipmapGroundSnapshot, SceneSourceFrame),
    Mesh(Collider, SceneSourceFrame),
}
#[derive(SystemParam)]
pub struct TerrainQuerySources<'w, 's> {
    residency: Option<Res<'w, SceneResidencyActivity>>,
    runtime: Option<Res<'w, super::instances::SubsceneRuntime>>,
    lookup: Option<Res<'w, super::instances::TerrainInstanceLookup>>,
    sources: Option<Res<'w, InstanceResourceTable<SceneContentRegistry>>>,
    root_content: Option<Res<'w, SceneContentRegistry>>,
    manifests: Option<Res<'w, Assets<feathrise_scene_content::SceneManifestAsset>>>,
    definitions: Query<'w, 's, (&'static SubsceneInstance, &'static TerrainObjectInstance, &'static SceneSourceFrame)>,
    contexts: Query<'w, 's, &'static SubsceneInstance>,
    context_frames: Query<'w, 's, &'static SceneSourceFrame>,
    active: Query<'w, 's, Ref<'static, SubsceneActive>>,
    ground: Option<Res<'w, InstanceResourceTable<DynamicClipmapGroundSurface>>>,
    root_ground: Option<Res<'w, DynamicClipmapGroundSurface>>,
    voxels: Option<Res<'w, InstanceResourceTable<VoxelObjectRuntime>>>,
    scenes: Option<Res<'w, InstanceResourceTable<super::resources::DynamicSceneRuntimeState>>>,
    root_scene: Option<Res<'w, super::resources::DynamicSceneRuntimeState>>,
    root_clipmap: Option<Res<'w, super::sparse_runtime::SparseClipmapRuntime>>,
    clipmaps: Option<Res<'w, InstanceResourceTable<super::sparse_runtime::SparseClipmapRuntime>>>,
    render_meshes: Query<'w, 's, (&'static Mesh3d, &'static Transform)>,
    render_children: Query<'w, 's, &'static Children>,
    colliders: Query<'w, 's, Ref<'static, Collider>>,
}
/// 正式父图的驻留、活动批次及地表内容代次。候选准备和刷页都不占用新代次。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TerrainGroundEpoch {
    resident: Option<ResidentSceneToken>,
    batch: Option<(Entity, u32, u64)>,
}

/// 常驻实例只保留内容键。窗口缺页表与作者页进度只进入需要冻结查询的快照。
#[derive(Clone, PartialEq)]
pub(super) struct TerrainSurfaceContent {
    entity: Entity,
    instance: Option<(Entity, u64)>,
    collider: Option<(Entity, u64)>,
    clipmap: Option<([u64; 7], bool)>,
    frame: Mat4,
}

#[derive(Clone, PartialEq)]
pub struct TerrainSurfaceVersion {
    content: TerrainSurfaceContent,
    query: Option<([u64; 3], [UVec4; 16], Option<u64>)>,
}
impl TerrainSurfaceVersion {
    pub fn same_content(&self, other: &Self) -> bool { self.content == other.content }
    /// 几何修订不含相机换页和对象姿态；公共表面命中仍另带完整实例地址与局部坐标。
    pub fn geometry_revision(&self) -> [u8; 32] {
        use sha2::{Digest, Sha256};
        let mut digest = Sha256::new();
        digest.update(self.content.entity.to_bits().to_le_bytes());
        if let Some((entity, revision)) = self.content.collider {
            digest.update([1]); digest.update(entity.to_bits().to_le_bytes()); digest.update(revision.to_le_bytes());
        } else { digest.update([0]); }
        if let Some((words, ready)) = self.content.clipmap {
            digest.update([1, u8::from(ready)]);
            for word in words { digest.update(word.to_le_bytes()); }
        } else { digest.update([0]); }
        digest.finalize().into()
    }
}
/// 观察席位、分帧复核和真正的后台捕获共用来源选择。仅捕获时克隆页窗口或碰撞形状。
#[derive(Clone, Copy)]
enum SurfaceRef<'a> {
    Clipmap(&'a ClipmapGroundSnapshot),
    Mesh(&'a Collider, Entity, u64),
}

impl SurfaceRef<'_> {
    fn content(self, entity: Entity, instance: Option<&SubsceneInstance>, frame: SceneSourceFrame) -> TerrainSurfaceContent {
        let (collider, clipmap) = match self {
            Self::Clipmap(ground) => (None, Some(ground.content_key())),
            Self::Mesh(_, root, generation) => (Some((root, generation)), None),
        };
        TerrainSurfaceContent {
            entity, instance: instance.map(|row| (row.batch, row.generation)), collider, clipmap,
            frame: frame.source_to_world,
        }
    }

    fn freeze(self, entity: Entity, instance: Option<&SubsceneInstance>, frame: SceneSourceFrame)
        -> (TerrainQueryGeometry, TerrainSurfaceVersion) {
        let content = self.content(entity, instance, frame);
        let (snapshot, query) = match self {
            Self::Clipmap(ground) => (
                TerrainQueryGeometry::Clipmap(ground.clone(), frame),
                Some((ground.revision, ground.missing_pages, ground.authoritative_page_revision())),
            ),
            Self::Mesh(collider, ..) => (TerrainQueryGeometry::Mesh(collider.clone(), frame), None),
        };
        (snapshot, TerrainSurfaceVersion { content, query })
    }
}

/// 查询由 driver 在每个已推进的地形席位结束时调用，复用与正式捕获相同的表面选择。
pub(super) fn context_surface(In(entity): In<Entity>, queries: TerrainQuerySources) -> Option<TerrainSurfaceContent> {
    let (instance, object, frame) = queries.definitions.get(entity).ok()?;
    if !object.definition.enabled || instance.path.terrain_id.as_ref() != Some(&object.definition.id)
        || instance.path.root_scene_id != instance.source_scene_id { return None; }
    Some(queries.surface(entity, &instance.source_scene_id)?.content(entity, Some(instance), *frame))
}

impl TerrainQuerySources<'_, '_> {
    /// 无实例域的独立 World 可以没有批次；已有运行域必须同时通过正式地址和活动门。
    pub fn ground_epoch(&self, owner: &SceneId) -> Option<TerrainGroundEpoch> {
        if self.residency.as_ref().is_some_and(|activity| activity.switching) { return None; }
        let batch = if let Some(runtime) = &self.runtime {
            let (root, revision) = runtime.active_ground(owner)?;
            // 同根退役再挂回也要换票。子图内容推进 last_changed，不会改变父图活动门的 added。
            Some((root, self.active.get(root).ok()?.added().get(), revision))
        } else { None };
        Some(TerrainGroundEpoch {
            resident: self.residency.as_ref().and_then(|activity| activity.active), batch,
        })
    }

    /// 批次与驻留在每帧采用前由 ground_epoch 统一校验。单行只借用现有内容，不复制查询窗口。
    pub fn is_surface_current(&self, owner: &SceneId, version: &TerrainSurfaceVersion) -> bool {
        let entity = version.content.entity;
        let Some((instance, _, frame)) = self.parent_terrain(entity, owner) else { return false; };
        self.surface(entity, owner).is_some_and(|surface| surface.content(entity, Some(instance), frame) == version.content)
    }

    /// 整体子场景预览与取证只按稳定地址定位当前活动根，不扫描实体或借用候选批次。
    pub fn subscene_instance(&self, owner: &SceneId, id: &feathrise_scene_content::SceneInstanceId) -> Option<Entity> {
        let path = feathrise_scene_content::SceneInstancePath::root(owner.clone()).child(id.clone());
        self.active_subscene_at(&path)
    }

    pub(crate) fn active_subscene_at(&self, path: &feathrise_scene_content::SceneInstancePath) -> Option<Entity> {
        let entity = self.runtime.as_ref()?.active_entity(path)?;
        let instance = self.contexts.get(entity).ok()?;
        (&instance.path == path && self.active.contains(instance.batch)).then_some(entity)
    }
    /// 父图只看活动批次。子场景本身也参与整批就绪判定，必须先能访问自己的候选地址。
    pub(crate) fn binding_batch(&self, owner: &SceneId, scope: Option<Entity>) -> Option<Entity> {
        if let Some(scope) = scope {
            return self.contexts.get(scope).ok().map(|instance| instance.batch);
        }
        self.ground_epoch(owner)?.batch.map(|(root, ..)| root)
    }

    /// 内容仍属于场景容器；同源多实例通过完整路径查询，不能用TerrainId跨实例借姿态。
    pub fn binding_pose(&self, owner: &SceneId, scope: Option<Entity>, binding: &feathrise_scene_content::SceneTerrainBinding)
        -> Result<feathrise_scene_content::TerrainObjectTransform,String> {
        self.binding_source(owner, scope, binding)?.map(|(_, pose)| pose).ok_or_else(|| {
            if scope.is_some() {
                format!("关联地形{}已删除、禁用或不属于本实例", binding.terrain_id.as_str())
            } else {
                "关联地形仍在加载".into()
            }
        })
    }

    /// 姿态和承托来源必须从同一个已校验对象取得，防止重叠地形或换代后串用碰撞。
    /// 缺行单独返回 None，由调用者区分父图尚未采用和完整批次已无此对象。
    pub(crate) fn binding_source(&self, owner: &SceneId, scope: Option<Entity>, binding: &feathrise_scene_content::SceneTerrainBinding)
        -> Result<Option<(Entity, feathrise_scene_content::TerrainObjectTransform)>, String> {
        let Some(scope) = scope else {
            // 根场景与拾取共用正式活动门。候选地址即使已完整，也不能被根绑定借用。
            let Some((entity, object, _)) = self.root_source(owner, &binding.terrain_id)? else { return Ok(None); };
            return binding.resolve(object.transform).map(|pose| Some((entity, pose)));
        };
        let context = self.contexts.get(scope).map_err(|_| "关联场景实例已不存在")?;
        if &context.source_scene_id != owner {
            return Err("关联内容不能借用另一源场景实例的地形姿态".into());
        }
        let path = context.path.terrain(binding.terrain_id.clone());
        let Some(entity) = self.lookup.as_ref().and_then(|lookup| lookup.instance(context.batch, &path)) else {
            if self.lookup.as_ref().is_some_and(|lookup| lookup.contexts_complete(context.batch)) {
                return Ok(None);
            }
            return Err("关联地形仍在加载".into());
        };
        let (instance, object, _) = self.definitions.get(entity).map_err(|_| "关联地形定义已失效")?;
        if &instance.source_scene_id != owner || instance.path != path || object.definition.id != binding.terrain_id
            || instance.batch != context.batch || instance.generation != context.generation {
            return Err("关联地形实例身份已换代".into());
        }
        if !object.definition.enabled { return Err("关联地形已禁用".into()); }
        binding.resolve(object.definition.transform).map(|pose| Some((entity, pose)))
    }
    pub fn instance(&self, owner: &SceneId, id: &TerrainId) -> Option<Entity> {
        self.instance_source(owner, id).map(|(entity, _, _)| entity)
    }
    /// 显式诊断只克隆已采用显示查询及小身份；三角摘要和射线仍须由调用方放入后台。
    #[cfg(feature = "test_panel")]
    pub fn voxel_diagnostic_snapshot(&self, owner: &SceneId, id: &TerrainId)
        -> Option<(Collider, SceneSourceFrame, serde_json::Value)> {
        let (entity, _, frame) = self.instance_source(owner, id)?;
        let runtime = self.voxels.as_ref()?.values.get(&entity)?;
        Some((runtime.display_query.clone()?, frame, runtime.diagnostic_identity()))
    }
    /// 仅报告该已采用地形实例的正式碰撞发布门；显示查询不能代替物理完成证据。
    pub fn collision_is_ready(&self, owner: &SceneId, id: &TerrainId) -> bool {
        let Some(entity) = self.instance(owner, id) else { return false; };
        self.scenes.as_ref().and_then(|table| table.values.get(&entity))
            .is_some_and(|map| map.active_scene_id.as_ref() == Some(owner) && map.collision_ready)
    }
    /// 活动地址表可能晚于退役实体失效；父级查询须同时证明真实身份、启用状态和活动批次。
    /// 返回已采用定义与完整源矩阵，供作者比较类型和姿态，不能把旧父级冒充新作者框架。
    pub fn instance_source(&self, owner: &SceneId, id: &TerrainId)
        -> Option<(Entity, &feathrise_scene_content::SceneTerrainObject, SceneSourceFrame)> {
        self.root_source(owner, id).ok().flatten()
    }

    fn root_source(&self, owner: &SceneId, id: &TerrainId)
        -> Result<Option<(Entity, &feathrise_scene_content::SceneTerrainObject, SceneSourceFrame)>, &'static str> {
        let path = feathrise_scene_content::SceneInstancePath::root(owner.clone()).terrain(id.clone());
        let Some(entity) = self.runtime.as_ref().and_then(|runtime| runtime.active_entity(&path)) else { return Ok(None); };
        let (_, object, frame) = self.active_terrain(entity, owner, &path)?;
        Ok(Some((entity, &object.definition, frame)))
    }

    fn active_terrain(&self, entity: Entity, owner: &SceneId, path: &feathrise_scene_content::SceneInstancePath)
        -> Result<(&SubsceneInstance, &TerrainObjectInstance, SceneSourceFrame), &'static str> {
        let epoch = self.ground_epoch(&path.root_scene_id).ok_or("关联地形仍在加载")?;
        let (instance, object, frame) = self.definitions.get(entity).map_err(|_| "关联地形定义已失效")?;
        if &instance.source_scene_id != owner || instance.path != *path
            || path.terrain_id.as_ref() != Some(&object.definition.id)
            || !epoch.batch.map_or_else(|| self.active.contains(instance.batch), |(batch, ..)| batch == instance.batch)
        { return Err("关联地形实例身份已换代"); }
        if !object.definition.enabled { return Err("关联地形已禁用"); }
        Ok((instance, object, *frame))
    }
    /// 作者预热与辅助显示复用已采用对象的几何；固定地址查询不扫描其他地形或子场景。
    /// 返回源框架与显示局部姿态的完整组合，调用方不得再叠加一次对象变换。
    pub fn render_mesh(&self, owner: &SceneId, id: &TerrainId) -> Option<(Handle<Mesh>, Mat4, feathrise_scene_content::SceneTerrainKind)> {
        let (entity, object, frame) = self.instance_source(owner, id)?;
        let kind = object.terrain.kind;
        let map = self.scenes.as_ref()?.values.get(&entity)?;
        if map.active_scene_id.as_ref() != Some(owner) { return None; }
        let display = match kind {
            feathrise_scene_content::SceneTerrainKind::SparseClipmap => {
                self.height_display(Some(entity), owner)?
            }
            feathrise_scene_content::SceneTerrainKind::Voxel => {
                // 首块只证明共同顶点布局，足够GPU材质预热；不能代表整套体素块辅助覆盖。
                let root = self.voxels.as_ref()?.values.get(&entity)?.active?;
                *self.render_children.get(root).ok()?.first()?
            }
            _ => return None,
        };
        let (mesh, local) = self.render_meshes.get(display).ok()?;
        Some((mesh.0.clone(), frame.source_to_world * local.to_matrix(), kind))
    }
    /// 旧单地形也读取自己的固定运行地址；空容器不会提供隐式平面或另一对象后备。
    pub fn root_render_mesh(&self, owner: &SceneId) -> Option<(Handle<Mesh>, Mat4, feathrise_scene_content::SceneTerrainKind)> {
        let map = self.root_scene.as_ref()?;
        if map.active_scene_id.as_ref() != Some(owner) { return None; }
        let display = self.height_display(None, owner)?;
        let (mesh, local) = self.render_meshes.get(display).ok()?;
        Some((mesh.0.clone(), local.to_matrix(), feathrise_scene_content::SceneTerrainKind::SparseClipmap))
    }

    /// 选择、取景和预热按已采用的场景地址共享同一显示实体。
    /// 旧单高度图沿用独立根地址，不能误取其他对象或候选批次。
    #[cfg(feature = "author_view")]
    pub fn height_render_entity(&self, owner: &SceneId, id: &TerrainId) -> Option<Entity> {
        if let Some((entity, object, _)) = self.instance_source(owner, id) {
            return (object.terrain.kind == feathrise_scene_content::SceneTerrainKind::SparseClipmap)
                .then(|| self.height_display(Some(entity), owner)).flatten();
        }
        (id == &TerrainId::legacy()).then(|| self.height_display(None, owner)).flatten()
    }

    fn height_display(&self, instance: Option<Entity>, owner: &SceneId) -> Option<Entity> {
        let (map, clipmap) = if let Some(entity) = instance {
            (self.scenes.as_ref()?.values.get(&entity)?, self.clipmaps.as_ref()?.values.get(&entity)?)
        } else {
            (self.root_scene.as_deref()?, self.root_clipmap.as_deref()?)
        };
        let applied = clipmap.applied.as_ref()?;
        if map.active_scene_id.as_ref() != Some(owner) || map.sparse_height_path.is_none()
            || &applied.scene_id != owner || Some(applied.root) != map.root
        {
            return None;
        }
        clipmap.display
    }
    /// BTreeMap游标只访问本帧固定数量的上下文；不会反复从头跳过整个实体查询。
    pub fn next_instance(&self, after: Option<Entity>) -> Option<Entity> {
        let sources = &self.sources.as_ref()?.values;
        if let Some(after) = after { sources.range((Excluded(after), Unbounded)).next().map(|(entity, _)| *entity) }
        else { sources.keys().next().copied() }
    }
    pub fn capture_versioned(&self, entity: Entity, owner: &SceneId) -> Option<(std::sync::Arc<feathrise_scene_content::SceneTerrainObject>, TerrainQueryGeometry, TerrainSurfaceVersion)> {
        let (instance, object, frame) = self.parent_terrain(entity, owner)?;
        let (snapshot, version) = self.surface(entity, owner)?.freeze(entity, Some(instance), frame);
        Some((object.definition.clone(), snapshot, version))
    }

    fn parent_terrain(&self, entity: Entity, owner: &SceneId)
        -> Option<(&SubsceneInstance, &TerrainObjectInstance, SceneSourceFrame)> {
        let instance = self.contexts.get(entity).ok()?;
        if !instance.path.instances.is_empty() || &instance.path.root_scene_id != owner
            || self.runtime.as_ref().is_some_and(|runtime| runtime.active_entity(&instance.path) != Some(entity))
        { return None; }
        self.active_terrain(entity, owner, &instance.path).ok()
    }
    /// 通过完整地址读取种植表面，兄弟子场景不能以相同 TerrainId 借用彼此的变换。
    pub fn capture_paint_surface(&self, path: &feathrise_scene_content::SceneInstancePath)
        -> Option<(TerrainQueryGeometry, TerrainSurfaceVersion)> {
        let entity = self.runtime.as_ref()?.active_entity(path)?;
        let (instance, _, _) = self.definitions.get(entity).ok()?;
        let (_, _, frame) = self.active_terrain(entity, &instance.source_scene_id, path).ok()?;
        Some(self.surface(entity, &instance.source_scene_id)?.freeze(entity, Some(instance), frame))
    }
    fn surface(&self, entity: Entity, owner: &SceneId) -> Option<SurfaceRef<'_>> {
        if let Some(snapshot) = self.ground.as_ref()
            .and_then(|table| table.values.get(&entity)).and_then(|surface| surface.snapshot.as_ref())
            .filter(|snapshot| &snapshot.scene_id == owner)
        {
            return Some(SurfaceRef::Clipmap(snapshot));
        }
        let voxel = self.voxels.as_ref().and_then(|table| table.values.get(&entity));
        if let Some(runtime) = voxel && let (Some(active), Some(query)) = (runtime.active, &runtime.display_query) {
            return Some(SurfaceRef::Mesh(query, active, runtime.generation));
        }
        let collider = voxel.and_then(|runtime| runtime.active)
            .or_else(|| self.scenes.as_ref().and_then(|table| table.values.get(&entity))
                .filter(|map| map.active_scene_id.as_ref() == Some(owner))
                .and_then(|map| map.terrain_display.or_else(|| (!map.derive_glb_height && map.glb_path.is_some()).then_some(map.root).flatten())))?;
        self.collider_surface(collider)
    }

    fn collider_surface(&self, entity: Entity) -> Option<SurfaceRef<'_>> {
        let collider = self.colliders.get(entity).ok()?;
        let revision = u64::from(collider.last_changed().get());
        Some(SurfaceRef::Mesh(collider.into_inner(), entity, revision))
    }
}

#[cfg(any(test, feature = "runtime_test_support"))]
pub(super) fn test_definition(id: TerrainId, pose: feathrise_scene_content::TerrainObjectTransform)
    -> std::sync::Arc<feathrise_scene_content::SceneTerrainObject> {
    use feathrise_scene_content::{SceneTerrainObject, SceneTerrainDescriptor, SceneTerrainKind};
    use std::sync::Arc;
    Arc::new(SceneTerrainObject {clipmap_stitches: Default::default(),mesh_lod: None,id, display_name:"实例绑定回归".into(), enabled:true, transform:pose,
        world_min:[-4.;2],world_max:[4.;2],terrain:SceneTerrainDescriptor {resolved_stitches: Default::default(),kind:SceneTerrainKind::Gltf,
            glb_path:"gltf/test.glb".into(),resolution:[2;2],..SceneTerrainDescriptor::empty()},
        voxel:None,surface_path:None,vegetation_path:None,water_path:None,puddles:None})
}

#[cfg(test)]
impl TerrainQuerySources<'_, '_> {
    /// 安装正式父图地址或尚未公开的子图候选地址，供跨模块绑定回归复用相同的查询入口。
    pub(crate) fn test_binding_batch<const N: usize>(
        world: &mut World, owner: &SceneId, scope: Option<Entity>, ids: [TerrainId; N],
    ) -> [Entity; N] {
        use super::instances::{SubsceneRuntime, TerrainInstanceLookup};
        use feathrise_scene_content::{SceneInstanceId, SceneInstancePath};
        use feathrise_scene_core::residency::SceneTerrainOwner;
        let batch = world.spawn_empty().id();
        let mut base = SceneInstancePath::root(owner.clone());
        if let Some(instance) = scope {
            base = base.child(SceneInstanceId::parse("child").unwrap());
            world.entity_mut(instance).insert(SubsceneInstance {
                path: base.clone(), source_scene_id: owner.clone(), generation: 1, batch,
            });
        }
        let mut addresses = std::collections::BTreeMap::new();
        let entities = ids.map(|id| {
            let path = base.terrain(id.clone());
            let entity = world.spawn((
                SubsceneInstance { path: path.clone(), source_scene_id: owner.clone(), generation: 1, batch },
                TerrainObjectInstance { definition: test_definition(id, default()) },
                SceneTerrainOwner { scene_instance: scope }, SceneSourceFrame::default(),
            )).id();
            addresses.insert(path, entity);
            entity
        });
        if scope.is_some() {
            world.init_resource::<TerrainInstanceLookup>();
            world.resource_mut::<TerrainInstanceLookup>().test_batch(batch, addresses);
        } else {
            world.entity_mut(batch).insert(SubsceneActive);
            world.insert_resource(SubsceneRuntime::test_active(batch, addresses));
        }
        entities
    }
}

#[cfg(feature = "runtime_test_support")]
pub fn paint_query_fixture() -> (World, SceneId) {
    use std::{collections::BTreeMap, sync::Arc};
    use super::instances::SubsceneRuntime;
    use feathrise_scene_content::{SceneInstancePath, SceneTerrainKind};
    use super::{clipmap::test_ground_snapshot,
        resources::DynamicSceneRuntimeState};
    let mut world = World::new();
    let owner = SceneId::parse("MAP-paint-without-physics").unwrap();
    let batch = world.spawn(SubsceneActive).id();
    let mut addresses = BTreeMap::new();
    let mut grounds = InstanceResourceTable::<DynamicClipmapGroundSurface>::default();
    let mut voxels = InstanceResourceTable::<VoxelObjectRuntime>::default();
    let mut scenes = InstanceResourceTable::<DynamicSceneRuntimeState>::default();
    for kind in [SceneTerrainKind::SparseClipmap, SceneTerrainKind::Voxel] {
        let id = TerrainId::parse(if kind == SceneTerrainKind::SparseClipmap { "height" } else { "volume" }).unwrap();
        let mut object = (*test_definition(id.clone(), Default::default())).clone();
        object.terrain.kind = kind;
        let path = SceneInstancePath::root(owner.clone()).terrain(id.clone());
        let entity = world.spawn((SubsceneInstance { path: path.clone(), source_scene_id: owner.clone(), generation: 1, batch },
            TerrainObjectInstance { definition: Arc::new(object) }, SceneSourceFrame::default())).id();
        addresses.insert(path.clone(), entity);
        scenes.values.insert(entity, DynamicSceneRuntimeState { active_scene_id: Some(owner.clone()), collision_ready: false, ..default() });
        if kind == SceneTerrainKind::SparseClipmap {
            let mut snapshot = test_ground_snapshot(); snapshot.scene_id = owner.clone();
            let mut ground = DynamicClipmapGroundSurface::default(); ground.snapshot = Some(snapshot);
            grounds.values.insert(entity, ground);
        } else {
            let mut runtime = VoxelObjectRuntime::default();
            runtime.active = Some(world.spawn_empty().id());
            // 与体素显示面共用三角绕序。盒体射线可命中顶面，但特征法线不代表地形承托方向。
            runtime.display_query = Some(Collider::try_trimesh_with_config(
                vec![Vec3::new(-2., 1., -2.), Vec3::new(0., 1., 2.), Vec3::new(2., 1., -2.)],
                vec![[0, 1, 2]],
                avian3d::prelude::TrimeshFlags::FIX_INTERNAL_EDGES,
            ).unwrap());
            voxels.values.insert(entity, runtime);
        }
    }
    world.insert_resource(SubsceneRuntime::test_active(batch, addresses));
    world.insert_resource(grounds); world.insert_resource(voxels); world.insert_resource(scenes);
    assert_eq!(world.query::<&Collider>().iter(&world).count(), 0, "只读几何不安装物理组件");
    (world, owner)
}
