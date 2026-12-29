//! 直系地形共享当前场景的只读摆放文档，编辑中的作者资源仍按所选地形隔离。
use bevy::{ecs::{component::Mutable, system::SystemParam}, prelude::*};
use feathrise_scene_content::ActiveDynamicScene;
use feathrise_scene_core::residency::{InstanceFrame, InstanceResourceTable};

/// 空场景容器只借用自己的空作者资源；它的清理路径不能消费当前地形的预览或保存信用。
#[derive(Resource)]
struct ContainerAuthor<T: Resource>(T);
impl<T: Resource + Default> Default for ContainerAuthor<T> { fn default() -> Self { Self(T::default()) } }
pub(super) fn install(app: &mut App) {
    app.init_resource::<ContainerAuthor<feathrise_scene_content::SparseHeightLiveOverride>>()
        .init_resource::<ContainerAuthor<feathrise_scene_content::ScenePuddleLiveOverride>>()
        .init_resource::<ContainerAuthor<feathrise_scene_content::ScenePuddleSaveHandoff>>()
        .init_resource::<ContainerAuthor<super::surface::DynamicSurfaceAuthorPreview>>()
        .init_resource::<ContainerAuthor<super::vegetation::DynamicBladeDraft>>()
        .init_resource::<ContainerAuthor<super::water::DynamicClipmapWaterDraft>>()
        .init_resource::<ContainerAuthor<super::terrain_topology::TerrainVolumePreviewRequest>>()
        .init_resource::<ContainerAuthor<super::volume_stream::TerrainVolumeStreamControl>>();
}

#[derive(SystemParam)]
struct AuthorScope<'w, 's> {
    frame: InstanceFrame<'w>,
    active: Res<'w, ActiveDynamicScene>,
    objects: Query<'w, 's, (&'static super::instances::TerrainObjectInstance, &'static super::instances::SubsceneInstance)>,
    active_batches: Query<'w, 's, (), With<super::instances::SubsceneActive>>,
    registry: Option<Res<'w, feathrise_scene_content::SceneContentRegistry>>,
    manifests: Option<Res<'w, Assets<feathrise_scene_content::SceneManifestAsset>>>,
    target: Option<Res<'w, super::instances::TerrainObjectAuthoringTarget>>,
    preview: Option<Res<'w, feathrise_scene_content::SceneInstanceAuthorPreview>>,
}
impl AuthorScope<'_, '_> {
    fn is_container(&self) -> bool {
        self.frame.instance().is_none() && (self.preview.as_ref().is_some_and(|preview|
            preview.scene_id == self.active.scene_id && preview.terrains.is_some())
            || self.active.scene_id.as_ref().and_then(|id| self.registry.as_ref()?.handles(id))
                .and_then(|handles| self.manifests.as_ref()?.get(&handles.manifest)).is_some_and(|manifest| manifest.terrains.is_some()))
    }
    fn preparing_selected(&self) -> Option<(Entity, &super::instances::SubsceneInstance)> {
        let entity = self.frame.instance()?;
        let (_, node) = self.objects.get(entity).ok()?;
        (!self.active_batches.contains(node.batch) && self.instance::<super::TerrainVolumeStreamControl>().is_none())
            .then_some((entity, node))
    }
    fn instance<T: Resource>(&self) -> Option<Entity> {
        let entity = self.frame.instance()?;
        let Ok((object, node)) = self.objects.get(entity) else { return Some(entity); };
        if !node.path.instances.is_empty() || self.active.scene_id.as_ref() != Some(&node.source_scene_id) {
            return Some(entity);
        }
        // 切回未保存场景时，整图快照也包含未选地形的洞区，正式规划会按 terrain_id 各自筛选。
        if std::any::TypeId::of::<T>() == std::any::TypeId::of::<feathrise_scene_content::SceneAuthorPreview>() {
            return None;
        }
        // 同路径的活动地形和隐藏候选可同时存在。窗口请求及联合回执必须由批次独占。
        if std::any::TypeId::of::<T>() == std::any::TypeId::of::<super::TerrainVolumePreviewRequest>()
            && !self.active_batches.contains(node.batch)
        {
            return Some(entity);
        }
        let selected = super::instances::TerrainObjectAuthoringTarget::selected(
            self.target.as_deref(), &node.source_scene_id,
        );
        (&object.definition.id != selected).then_some(entity)
    }
}

#[derive(SystemParam)]
pub(crate) struct TerrainAuthorRes<'w, 's, T: Resource> {
    root: Res<'w, T>, scope: AuthorScope<'w, 's>, table: Option<Res<'w, InstanceResourceTable<T>>>,
    container: Option<Res<'w, ContainerAuthor<T>>>,
}
impl<T: Resource> TerrainAuthorRes<'_, '_, T> { pub(crate) fn is_container(&self) -> bool { self.scope.is_container() } }
impl<T: Resource> std::ops::Deref for TerrainAuthorRes<'_, '_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        if self.scope.is_container() && let Some(container) = &self.container { return &container.0; }
        self.scope.instance::<T>().map_or(&self.root, |entity|
            self.table.as_ref().and_then(|table| table.values.get(&entity)).expect("地形作者上下文必须已初始化"))
    }
}

#[derive(SystemParam)]
pub(crate) struct TerrainAuthorResMut<'w, 's, T: Resource<Mutability = Mutable>> {
    root: ResMut<'w, T>, scope: AuthorScope<'w, 's>, table: Option<ResMut<'w, InstanceResourceTable<T>>>,
    container: Option<ResMut<'w, ContainerAuthor<T>>>,
}
impl<T: Resource<Mutability = Mutable>> TerrainAuthorResMut<'_, '_, T> { pub(crate) fn is_container(&self) -> bool { self.scope.is_container() } }
impl<T: Resource<Mutability = Mutable>> std::ops::Deref for TerrainAuthorResMut<'_, '_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        if self.scope.is_container() && let Some(container) = &self.container { return &container.0; }
        self.scope.instance::<T>().map_or(&self.root, |entity|
            self.table.as_ref().and_then(|table| table.values.get(&entity)).expect("地形作者上下文必须已初始化"))
    }
}
impl<T: Resource<Mutability = Mutable>> std::ops::DerefMut for TerrainAuthorResMut<'_, '_, T> {
    fn deref_mut(&mut self) -> &mut T {
        if self.scope.is_container() && let Some(container) = self.container.as_deref_mut() { return &mut container.0; }
        if let Some(entity) = self.scope.instance::<T>() {
            self.table.as_mut().and_then(|table| table.values.get_mut(&entity)).expect("地形作者上下文必须已初始化")
        } else { &mut self.root }
    }
}

impl TerrainAuthorResMut<'_, '_, super::TerrainVolumeStreamControl> {
    /// 候选只跟随选中地形的作者输入。忙碌、环带和物理焦点仍写本实例，避免覆盖活动批次。
    pub(super) fn stream(&mut self) -> &mut super::TerrainVolumeStreamControl {
        if let Some((entity, _)) = self.scope.preparing_selected() {
            let table = self.table.as_deref_mut().expect("地形作者上下文必须已初始化");
            let local = table.values.get_mut(&entity).expect("地形作者上下文必须已初始化");
            let input = &*self.root;
            if local.draft != input.draft { local.draft.clone_from(&input.draft); }
            if local.excluded != input.excluded { local.excluded.clone_from(&input.excluded); }
            local.editing = input.editing;
            local.focus_anchor = input.focus_anchor;
            local.focus_override = input.focus_override;
            return local;
        }
        self
    }
}

impl TerrainAuthorResMut<'_, '_, super::TerrainVolumePreviewRequest> {
    /// 隐藏批次创建之后仍可能落笔。仅在作者根或操作变化时更新借用目标，回执必须重新取得。
    pub(super) fn follow_author(
        &mut self,
        last: &mut Option<(Entity, bool)>,
        authors: &Query<&super::TerrainVolumeAuthorPreviewRoot>,
    ) {
        let Some((entity, node)) = self.scope.preparing_selected() else { return; };
        let source = self.root.target.as_ref().filter(|t| {
            t.scene_id == node.source_scene_id && authors.get(t.entity).is_ok_and(|a| a.0 == node.path)
        });
        let next = source.map(|t| (t.entity, t.removal));
        if *last == next { return; }
        let table = self.table.as_deref_mut().expect("地形作者上下文必须已初始化");
        let request = table.values.get_mut(&entity).expect("地形作者上下文必须已初始化");
        let current = request.target.as_ref().map(|t| (t.entity, t.removal));
        if next != current && (next.is_some() || current == *last) {
            request.target = source.cloned();
        }
        *last = next;
    }
}
