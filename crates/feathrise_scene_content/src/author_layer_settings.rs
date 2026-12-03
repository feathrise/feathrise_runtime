//! 地表与静水共用的作者层状态；同 ID 的场景根与私有地形分别存储。

use bevy::prelude::{Resource, World};
use serde::{Deserialize, Serialize};
use std::{collections::{BTreeMap, BTreeSet}, sync::Arc};

use crate::{SceneId, SceneManifestAsset, TerrainId};

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct SourceSettings {
    // 独立 Arc 保留参与集合的身份，单改锁定位无需重建正式表现。
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    disabled: Arc<BTreeSet<String>>,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    locked: Arc<BTreeSet<String>>,
}

impl SourceSettings {
    fn is_empty(&self) -> bool { self.disabled.is_empty() && self.locked.is_empty() }

    fn set(&mut self, id: &str, enabled: bool, locked: bool) {
        fn set_member(set: &mut Arc<BTreeSet<String>>, id: &str, present: bool) {
            match (present, set.contains(id)) {
                (true, false) => { Arc::make_mut(set).insert(id.to_owned()); }
                (false, true) => { Arc::make_mut(set).remove(id); }
                _ => {}
            }
        }
        set_member(&mut self.disabled, id, !enabled);
        set_member(&mut self.locked, id, locked);
    }
}

/// 只保存与默认参与、解锁状态有差异的稳定层身份。
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SceneAuthorLayerSettings {
    #[serde(skip_serializing_if = "SourceSettings::is_empty")]
    root: SourceSettings,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    terrains: BTreeMap<TerrainId, SourceSettings>,
}

/// 静水继续使用原公开类型名及 JSON 结构。
pub type SceneStillWaterSettings = SceneAuthorLayerSettings;

impl SceneAuthorLayerSettings {
    pub(crate) fn is_empty(&self) -> bool { self.root.is_empty() && self.terrains.is_empty() }

    fn source(&self, terrain: Option<&TerrainId>) -> Option<&SourceSettings> {
        terrain.map_or(Some(&self.root), |terrain| self.terrains.get(terrain))
    }

    fn layer_state(&self, terrain: Option<&TerrainId>, id: &str) -> (bool, bool) {
        self.source(terrain).map_or((true, false), |source|
            (!source.disabled.contains(id), source.locked.contains(id)))
    }

    fn disabled_layers(&self, terrain: Option<&TerrainId>) -> Option<&Arc<BTreeSet<String>>> {
        let disabled = &self.source(terrain)?.disabled;
        (!disabled.is_empty()).then_some(disabled)
    }

    fn set_layer_state(settings: &mut Arc<Self>, terrain: Option<&TerrainId>, id: &str, enabled: bool, locked: bool) {
        if settings.layer_state(terrain, id) == (enabled, locked) { return; }
        let settings = Arc::make_mut(settings);
        if let Some(terrain) = terrain {
            let source = settings.terrains.entry(terrain.clone()).or_default();
            source.set(id, enabled, locked);
            if source.is_empty() { settings.terrains.remove(terrain); }
        } else {
            settings.root.set(id, enabled, locked);
        }
    }
}

/// 编辑器只为当前场景替换正式参与状态；眼睛不进入清单。
#[derive(Resource)]
pub struct SceneAuthorLayerPreviewState<const SURFACE: bool> {
    scene: SceneId,
    settings: Arc<SceneAuthorLayerSettings>,
    hidden: Arc<BTreeMap<Option<TerrainId>, BTreeSet<String>>>,
}

/// 静水与地表在 ECS 中各自拥有一个预览资源。
pub type SceneStillWaterPreviewState = SceneAuthorLayerPreviewState<false>;
/// 地表的预览覆盖独立于静水。
pub type SceneSurfaceLayerPreviewState = SceneAuthorLayerPreviewState<true>;

impl<const SURFACE: bool> SceneAuthorLayerPreviewState<SURFACE> {
    fn source_owner(terrain: Option<&TerrainId>) -> Option<&TerrainId> {
        if SURFACE { SceneManifestAsset::surface_layer_owner(terrain) } else { terrain }
    }

    /// 预览只接管这个场景的同类作者层。
    pub fn scene_id(&self) -> &SceneId {
        &self.scene
    }

    /// 借出当前来源的停用集与眼睛快照，运行时只需交换 Arc。
    pub fn visibility_snapshot(
        &self,
        terrain: Option<&TerrainId>,
    ) -> (Option<&Arc<BTreeSet<String>>>, &Arc<BTreeMap<Option<TerrainId>, BTreeSet<String>>>) {
        (self.settings.disabled_layers(Self::source_owner(terrain)), &self.hidden)
    }

    /// 返回草稿停用集和会话隐藏集；空集仍表示作者视口掌管当前场景的呈现。
    pub fn hidden(&self, scene: &SceneId, terrain: Option<&TerrainId>) -> Option<(Option<&BTreeSet<String>>, Option<&BTreeSet<String>>)> {
        if &self.scene != scene { return None; }
        let (disabled, hidden) = self.visibility_snapshot(terrain);
        Some((disabled.map(Arc::as_ref), hidden.get(&Self::source_owner(terrain).cloned())))
    }

    fn sync(
        world: &mut World,
        draft: Option<&SceneManifestAsset>,
        settings: impl FnOnce(&SceneManifestAsset) -> &Arc<SceneAuthorLayerSettings>,
        hidden: Arc<BTreeMap<Option<TerrainId>, BTreeSet<String>>>,
    ) {
        let Some(draft) = draft else { world.remove_resource::<Self>(); return; };
        let settings = settings(draft);
        if world.get_resource::<Self>().is_some_and(|old|
            old.scene == draft.id && Arc::ptr_eq(&old.settings, settings) && Arc::ptr_eq(&old.hidden, &hidden)) { return; }
        world.insert_resource(Self { scene: draft.id.clone(), settings: settings.clone(), hidden });
    }
}

impl SceneManifestAsset {
    /// 公开编辑器可检测旧 SDK 是否能保存逐静水体状态。
    pub const fn supports_still_water_layers(&self) -> bool { true }

    /// 返回指定来源中的（参与，锁定），未登记的旧水体使用默认值。
    pub fn still_water_layer_state(&self, terrain: Option<&TerrainId>, id: &str) -> (bool, bool) {
        self.scene_layers.still_water.layer_state(terrain, id)
    }

    /// 运行时可以按来源借用独立参与集，兄弟来源和锁定位改变时沿用原身份。
    pub fn still_water_disabled_layers(&self, terrain: Option<&TerrainId>) -> Option<&Arc<BTreeSet<String>>> {
        self.scene_layers.still_water.disabled_layers(terrain)
    }

    /// 修改指定来源的一项，恢复默认时自动删去稀疏记录。
    pub fn set_still_water_layer_state(&mut self, terrain: Option<&TerrainId>, id: &str, enabled: bool, locked: bool) {
        SceneAuthorLayerSettings::set_layer_state(&mut self.scene_layers.still_water, terrain, id, enabled, locked);
    }

    /// 通过共享快照发布作者显隐；关闭或交接时归还正式清单。
    pub fn set_still_water_preview_state(
        world: &mut World,
        draft: Option<&SceneManifestAsset>,
        hidden: Arc<BTreeMap<Option<TerrainId>, BTreeSet<String>>>,
    ) {
        SceneStillWaterPreviewState::sync(world, draft, |draft| &draft.scene_layers.still_water, hidden);
    }

    /// 公开编辑器可检测旧 SDK 是否能保存逐地表层状态。
    pub const fn supports_surface_layers(&self) -> bool { true }

    /// 认领旧地形为显式主对象时仍使用原作者画布，参与、锁定及眼睛共用原场景根键。
    pub fn surface_layer_owner(terrain: Option<&TerrainId>) -> Option<&TerrainId> {
        terrain.filter(|terrain| !terrain.is_legacy())
    }

    /// 返回指定来源的（参与，锁定），旧地表默认参与且未锁定。
    pub fn surface_layer_state(&self, terrain: Option<&TerrainId>, id: &str) -> (bool, bool) {
        self.scene_layers.surface.layer_state(Self::surface_layer_owner(terrain), id)
    }

    /// 按来源借出停用集合，锁定位和其他来源的变化不改写此快照。
    pub fn surface_disabled_layers(&self, terrain: Option<&TerrainId>) -> Option<&Arc<BTreeSet<String>>> {
        self.scene_layers.surface.disabled_layers(Self::surface_layer_owner(terrain))
    }

    /// 修改地表清单状态，恢复默认后删去稀疏记录，不触碰图层权重。
    pub fn set_surface_layer_state(&mut self, terrain: Option<&TerrainId>, id: &str, enabled: bool, locked: bool) {
        SceneAuthorLayerSettings::set_layer_state(&mut self.scene_layers.surface, Self::surface_layer_owner(terrain), id, enabled, locked);
    }

    /// 发布当前场景的草稿参与项和仅编辑器使用的眼睛快照，眼睛按 `surface_layer_owner` 寻址。
    pub fn set_surface_layer_preview_state(
        world: &mut World,
        draft: Option<&SceneManifestAsset>,
        hidden: Arc<BTreeMap<Option<TerrainId>, BTreeSet<String>>>,
    ) {
        SceneSurfaceLayerPreviewState::sync(world, draft, |draft| &draft.scene_layers.surface, hidden);
    }
}
