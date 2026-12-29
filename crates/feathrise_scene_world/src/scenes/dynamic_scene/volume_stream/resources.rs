//! 作者与运行时共用的背压资源，以及固定大小窗口状态；不存整层块目录。
use super::types::{Identity, Pending, Work};
use bevy::{prelude::*, tasks::Task};
use feathrise_scene_content::{SceneId, ScenePlacementRecord};
use feathrise_scene_model::volume::VolumeCandidates;
use feathrise_terrain::volume::sparse::paged::VolumeDisplayLod;
use std::sync::Arc;

/// 编辑器只提交当前小型作者版本；新笔与运行时窗口任务共用一份背压门。
#[derive(Resource, Default, Clone)]
pub struct TerrainVolumeStreamControl {
    pub draft: Option<(SceneId, ScenePlacementRecord)>,
    pub excluded: Option<String>,
    pub editing: bool,
    pub native_busy: bool,
    pub retirement_busy: bool, // 作者与运行时共同等候退役信用，不在主帧析构大作者字典。
    pub focus_override: Option<Vec3>,
    pub focus_anchor: Option<Vec3>,
    pub physics_focus: Option<Vec3>,
    /// 只由已经采用的高度显示计划更新；作者与运行时读取同一小型快照。
    pub display_lods: Arc<[VolumeDisplayLod]>,
    /// 插件finish从真实RenderDevice取得；无渲染的测试宿主不伪造显存能力。
    pub gpu_storage_limit: Option<u64>,
}

#[derive(Resource, Default)]
pub struct TerrainVolumeStreamStatus {
    pub scene_id: Option<SceneId>,
    pub root: Option<Entity>,
    pub placement_revision: Option<u64>,
    pub ready: bool,
    pub detail: String,
}

impl TerrainVolumeStreamStatus {
    /// 空层也需要同一场景根、同一正式摆放修订给出的明确回执。
    pub(in crate::scenes::dynamic_scene) fn ready_for(
        &self,
        map: &super::super::resources::DynamicSceneRuntimeState,
        placements: &crate::ScenePlacementRuntimeStatus,
    ) -> bool {
        self.ready
            && self.root.is_some()
            && self.root == map.root
            && self.scene_id.is_some()
            && self.scene_id == map.active_scene_id
            && self.scene_id == placements.scene_id
            && placements.phase == crate::ScenePlacementRuntimePhase::Ready
            && self.placement_revision == Some(placements.revision)
    }
}

#[derive(Resource, Default)]
pub(super) struct Runtime {
    pub scope: Option<(SceneId, Entity)>,
    pub candidates: VolumeCandidates,
    pub work: Option<Work>,
    pub pending: Option<Pending>,
    pub active: Option<Identity>,
    // 同一实体的显示和撤销是两份不同的联合回执。
    pub observed_root: Option<(Entity, bool)>,
    pub borrowed_author: Option<(Entity, bool)>, // 仅隐藏批次跟随作者操作，不能反复覆盖自己的处理进度。
    pub failed: Option<Identity>,
    pub release: Option<Task<()>>,
    pub material: Option<Handle<StandardMaterial>>,
}
