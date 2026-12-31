//! 显式实例隐藏候选根和World实例完成标记。

use std::sync::{
    Arc,
    atomic::{AtomicU8, Ordering},
}; // 整批根共享一个O(1)三态门，采用或退役帧不逐实体改作者身份。

use bevy::prelude::*;
use crate::shared::authoring_version::AuthoringVersion; // 作者重施和正式批次采用是两个独立身份。
use super::resources::ScenePlacementGateEpoch; // 正式批次变化通知同一World内所有来源域。
use feathrise_scene_content::{
    SceneId, SceneMotionMaterialSample, ScenePlacementAssetTarget, ScenePlacementRecord,
}; // 根冻结场景、文件内目标与完整作者记录。

/// 共享批次门的内部状态；数值只写入同一`AtomicU8`，不得持久化或跨进程解释。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
enum PlacementInstanceState {
    Pending = 0, // 当前隐藏正式候选可以参与同快照保存等待，但不能接受F12写回。
    Active = 1,  // 已原子采用正式根或当前作者会话精确预览可以接受作者写回。
    Retired = 2, // 已切换场景、换代或取消的根仅等待有界清理，不能再提供保存证据。
}

/// 一批placement根共享的作者可见性门。
///
/// 【功能设计】物理`PlacementPendingInstance`只负责场景内部隔离与分帧清理；
/// F12是否能写入必须由本门整批切换，避免8192根逐项解除标记时出现半批可编辑。
#[derive(Clone, Debug)]
pub(crate) struct PlacementInstanceGate(Arc<AtomicU8>, Option<ScenePlacementGateEpoch>);

impl PlacementInstanceGate {
    pub(super) fn new(active: bool) -> Self {
        let state = if active {
            PlacementInstanceState::Active // 编辑器精确预览创建后立即属于当前作者会话。
        } else {
            PlacementInstanceState::Pending // 正式候选在整批采用前保持隐藏等待态。
        };
        Self(Arc::new(AtomicU8::new(state as u8)), None) // 独立作者预览的实体生命周期由来源索引观察。
    }

    pub(super) fn new_with_epoch(active: bool, epoch: &ScenePlacementGateEpoch) -> Self {
        let mut gate = Self::new(active);
        gate.1 = Some(epoch.clone()); // 正式批次只浅持有全World共享凭据。
        gate
    }

    fn set_state(&self, state: PlacementInstanceState) {
        if self.0.swap(state as u8, Ordering::AcqRel) != state as u8 {
            if let Some(epoch) = &self.1 { epoch.advance(); } // 仅真实换态撤销跨帧捕获信用。
        }
    }

    pub(super) fn activate(&self) {
        self.set_state(PlacementInstanceState::Active); // 可见容器发布前后以一次原子操作切换整批作者身份。
    }

    pub(super) fn retire(&self) {
        self.set_state(PlacementInstanceState::Retired); // 切换场景、取消或替换时撤销本批保存与作者资格。
    }

    pub(super) fn is_active(&self) -> bool {
        self.state() == PlacementInstanceState::Active // F12读取时与采用侧Release建立完整身份边界。
    }

    fn is_pending(&self) -> bool {
        self.state() == PlacementInstanceState::Pending // 只有仍由当前隐藏候选拥有的根可参与首次保存等待。
    }

    fn state(&self) -> PlacementInstanceState {
        match self.0.load(Ordering::Acquire) {
            value if value == PlacementInstanceState::Pending as u8 => {
                PlacementInstanceState::Pending // 初建候选保持等待。
            }
            value if value == PlacementInstanceState::Active as u8 => {
                PlacementInstanceState::Active // 整批已正式采用。
            }
            _ => PlacementInstanceState::Retired, // 未知值也失败关闭为不可保存、不可编辑的退役态。
        }
    }
}

/// 标记一个已保存显式摆放记录对应的唯一Scene0或直接primitive根。
///
/// 【功能设计】F12以稳定摆放ID直接定位正式实例根，不通过名称推断、
/// 不逐帧扫描世界；ID字段保持私有，外部只能读取而不能破坏运行时身份。
#[derive(Component, Clone, Debug)] // 字符串逐根保存，活动门则由同批全部根共享。
pub struct ScenePlacementInstance {
    scene_id: SceneId,      // 同一稳定placement ID只在所属场景内有效，切换场景残留根不能串图证明。
    id: String,         // 私有字段阻止实例生命期中被属性面板意外改名。
    // 与作者记录共享不可变快照。运行时只读取已注册的工程字段，不从 GLB 子节点推断类型。
    editor: Arc<feathrise_scene_content::ScenePlacementEditorMetadata>,
    asset_path: String, // 冻结创建该可视根的GLB/GLTF作者来源。
    asset_target: ScenePlacementAssetTarget, // Scene0或Mesh/Primitive/Material数字组合必须参与保存证明。
    building_preset_id: Option<String>,    // 建筑身份变化必须重建或重施根证据，普通资产保持None。
    terrain_patch: Option<feathrise_scene_content::ScenePlacementTerrainPatch>, // 洞口与真实碰撞一起参与保存证明。
    pub(crate) collision_layer: feathrise_scene_content::CollisionLayerId,
    mesh_lod: Option<feathrise_scene_content::MeshLodPolicy>, // 显式网格策略属于作者身份，换策略不能借用旧根证明。
    translation: [f32; 3], // 保存证明比较原始JSON平移，不用归一化后的Transform猜作者值。
    rotation: Quat,        // 三轴变换的任意一轴变化都必须有新候选证据。
    scale: [f32; 3],       // 保存证明比较原始三轴缩放快照。
    gate: PlacementInstanceGate, // 采用/退役只需O(1)切换整批，不扫描世界或逐根改组件。
    previous_gate: Option<PlacementInstanceGate>, // 未变根跨候选保留旧活动信用；最多两票据，禁止递归门链。
    authoring_version: Option<AuthoringVersion>, // 初始版本浅借gate；同批热改独立换票据而不拆正式采用门。
} // 结束显式摆放根身份组件。

impl ScenePlacementInstance {
    /// 为当前作者会话的一条已校验摆放记录建立活动预览根身份。
    pub fn new(scene_id: &SceneId, record: &ScenePlacementRecord) -> Self {
        Self::new_pending(scene_id, record, PlacementInstanceGate::new(true))
    }

    /// 作者预览传入独立活动门，正式候选传入共享等待门。两者只在门的归属上有差异。
    pub(super) fn new_pending(
        scene_id: &SceneId,
        record: &ScenePlacementRecord,
        gate: PlacementInstanceGate,
    ) -> Self {
        Self {
            scene_id: scene_id.clone(), // 正式候选的场景身份来自同一完整JSON修订。
            id: record.id.clone(),  // 根ID与场景句柄、变换和覆盖共享同一计划快照。
            editor: record.editor.clone(),
            asset_path: record.asset_path.clone(), // 保存门拒绝同ID但不同GLB来源的旧根。
            asset_target: record.asset_target.clone(), // 直接primitive不能借用同文件Scene0旧根的Ready信用。
            building_preset_id: record.building_preset_id.clone(), // 正式候选保留同修订建筑语义。
            terrain_patch: record.terrain_patch.clone(),
            collision_layer: record.collision_layer,
            mesh_lod: record.mesh_lod,
            translation: record.translation, // 精确保留计划生成前的作者平移。
            rotation: record.rotation(),
            scale: record.scale,             // 精确保留计划生成前的作者缩放。
            gate,                            // 全候选批次共享Pending、Active、Retired三态。
            previous_gate: None,
            authoring_version: None,
        }
    }

    /// 返回与`ScenePlacementRecord.id`完全一致的只读身份。
    pub fn id(&self) -> &str {
        &self.id // 借用读取避免F12枚举实例时为每项分配新字符串。
    } // 完成摆放ID读取。

    pub fn editor_components(&self) -> &feathrise_scene_content::editor_components::ComponentValues {
        &self.editor.components
    }

    /// 返回创建该Scene0根时冻结的场景身份。
    pub fn scene_id(&self) -> &SceneId {
        &self.scene_id // 保存与诊断只借用稳定身份，不复制字符串。
    }

    /// 返回创建该根时冻结的Scene0或直接primitive目标。
    pub fn asset_target(&self) -> ScenePlacementAssetTarget {
        self.asset_target.clone() // 可编辑网格只增加共享引用，不复制作者点面。
    }

    /// 当前摆放记录上稳定的工程碰撞身份。
    pub fn collision_layer(&self) -> feathrise_scene_content::CollisionLayerId { self.collision_layer }

    /// 通用表面后台读取与显示根共用同一来源路径，避免碰撞关闭后丢失种植几何。
    pub fn asset_path(&self) -> &str { &self.asset_path }

    /// 同Entity上的后来作者快照必须使旧保存失去回收权；克隆仍表示同一版本。
    pub fn authoring_version(&self) -> AuthoringVersion {
        self.authoring_version.clone().unwrap_or_else(||
            AuthoringVersion::from_shared_state(self.gate.0.clone()))
    }

    /// 更新同一内置摆放的作者快照，保留所属批次的采用与退役门。
    /// 【功能设计】属性热改不能用独立活动门替换正式共享门，否则旧批次退役后仍会冒充可编辑根。
    pub fn with_updated_record(&self, record: &ScenePlacementRecord) -> Option<Self> {
        if !self.same_source(record)
            || !self.asset_target.is_builtin() || !record.asset_target.is_builtin()
            || self.asset_target.is_builtin_mesh() != record.asset_target.is_builtin_mesh()
        {
            return None; // 切换记录或外部资产必须重建正式身份，不能借用本根原有信用。
        }
        Some(self.updated_snapshot(record))
    }

    /// 作者属性预览只更新LOD策略，保持原根的批次门和其他来源字段；正式保存仍走完整候选。
    pub fn with_author_preview_mesh_lod_policy(
        &self, policy: Option<feathrise_scene_content::MeshLodPolicy>,
    ) -> Result<Self, String> {
        if let Some(policy) = policy { policy.validate()?; }
        let mut updated = self.clone();
        if updated.mesh_lod != policy {
            updated.mesh_lod = policy;
            updated.authoring_version = Some(AuthoringVersion::default());
        } // 只撤销真实策略变化前的保存租约，不能把正式根换成永久活动的独立预览门。
        Ok(updated)
    }

    /// 仅变换热改复用真实运行根；资产、碰撞与LOD结构变化仍走正式候选。
    pub fn with_updated_transform_record(&self, record: &ScenePlacementRecord) -> Option<Self> {
        if !self.same_source(record) || self.editor.components != record.editor.components
            || !self.same_structure(record)
        {
            return None;
        }
        Some(self.updated_snapshot(record))
    }

    /// 作者手柄只预览姿态。沿用正式碰撞根、组件快照和两个批次门，未保存的组件仍待正式热改采用。
    pub fn with_author_preview_transform_record(
        mut self, scene_id: &SceneId, record: &ScenePlacementRecord,
    ) -> Option<Self> {
        if self.scene_id != *scene_id || !self.same_source(record) || !self.same_structure(record) {
            return None;
        }
        if !self.matches_transform(record) {
            self.translation = record.translation;
            self.rotation = record.rotation();
            self.scale = record.scale;
            self.authoring_version = Some(AuthoringVersion::default()); // 旧保存不能收走后来拖动或取消的根。
        }
        Some(self)
    }

    /// 热改只撤销旧作者版本的保存回收权，原批次门和取消后仍有效的旧门一并保留。
    fn updated_snapshot(&self, record: &ScenePlacementRecord) -> Self {
        let mut updated = Self::new_pending(&self.scene_id, record, self.gate.clone());
        updated.previous_gate = self.previous_gate.clone();
        updated.authoring_version = Some(AuthoringVersion::default());
        updated
    }

    /// 同一作者记录跨批次沿用实体；候选失败时仍借旧活动门，采用后只借新门。
    pub(super) fn carried_to(&self, gate: PlacementInstanceGate) -> Option<Self> {
        let previous = if self.gate.is_active() { self.gate.clone() }
            else { self.previous_gate.as_ref().filter(|gate| gate.is_active())?.clone() };
        let mut carried = self.clone();
        carried.authoring_version = Some(self.authoring_version()); // 换容器不是作者修改，不撤销当前保存版本。
        carried.gate = gate;
        carried.previous_gate = Some(previous);
        Some(carried)
    }

    /// 返回该根是否必须等待静态网格碰撞完成。
    pub(crate) fn is_building(&self) -> bool {
        self.has_building_preset() || self.uses_async_mesh_collision()
    }

    pub(crate) fn has_building_preset(&self) -> bool {
        self.building_preset_id.is_some()
    }

    pub(crate) fn uses_async_mesh_collision(&self) -> bool {
        self.is_terrain_patch() || self.asset_target.has_gltf_collision()
    }

    pub fn is_terrain_patch(&self) -> bool {
        self.terrain_patch.is_some()
    }

    /// 显示与碰撞独立继承全局策略；建筑显示也使用该契约。
    pub fn mesh_lod_policy(&self) -> feathrise_scene_content::MeshLodPolicy {
        self.mesh_lod.unwrap_or_default()
    }

    pub(crate) fn terrain_patch(&self) -> Option<&feathrise_scene_content::ScenePlacementTerrainPatch> {
        self.terrain_patch.as_ref()
    }

    fn same_source(&self, record: &ScenePlacementRecord) -> bool {
        self.id == record.id && self.asset_path == record.asset_path
    }

    /// 变换热改和保存共同核对网格、建筑和碰撞身份。组件值由热改与旧根复用单独复核。
    fn same_structure(&self, record: &ScenePlacementRecord) -> bool {
        self.asset_target == record.asset_target
            && self.building_preset_id == record.building_preset_id
            && self.terrain_patch == record.terrain_patch
            && self.collision_layer == record.collision_layer
            && self.mesh_lod == record.mesh_lod
    }

    /// 当前根是否对应同一份草稿记录。
    pub fn matches_record(
        &self,
        scene_id: &SceneId,
        record: &ScenePlacementRecord,
    ) -> bool {
        self.scene_id == *scene_id // 跨场景同名placement首先失败关闭。
            && self.same_source(record)
            && self.same_structure(record)
            && self.matches_transform(record)
    }

    fn matches_transform(&self, record: &ScenePlacementRecord) -> bool {
        self.translation == record.translation // 平移变化必须由对应预览或正式候选证明。
            && self.rotation == record.rotation() // 旋转变化不能借用旧根Ready。
            && self.scale == record.scale // 缩放变化不能借用旧根Ready。
    }

    /// 当前根是否属于已原子采用批次或编辑器自己的独立预览。
    pub fn is_active(&self) -> bool {
        self.gate.is_active() || self.previous_gate.as_ref().is_some_and(PlacementInstanceGate::is_active)
    }

    /// 当前根是否仍属于尚未采用、也尚未取消的正式隐藏候选。
    pub fn is_pending(&self) -> bool {
        !self.is_active() && self.gate.is_pending() // 仍在旧画面中的复用根不能被误判为不可见候选。
    }
} // 结束显式摆放根身份公开接口。

impl PartialEq for ScenePlacementInstance {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id // 公开值相等语义保持为稳定记录ID，不把运行时批次指针泄漏给作者域。
    }
}

impl Eq for ScenePlacementInstance {}

#[cfg(test)]
mod builtin_record_update_tests {
    use super::*;

    fn record() -> ScenePlacementRecord {
        let mut record: ScenePlacementRecord = serde_json::from_str(r#"{"id":"cube","asset_path":"","translation":[0,1,0],"yaw_degrees":0,"scale":[1,1,1]}"#).unwrap();
        record.asset_target = ScenePlacementAssetTarget::DEFAULT_CUBOID;
        record
    }

    #[test]
    fn formal_batch_tickets_cover_other_domains_and_ignore_repeated_states() {
        let epoch = ScenePlacementGateEpoch::default();
        let first_domain = PlacementInstanceGate::new_with_epoch(false, &epoch);
        let second_domain = PlacementInstanceGate::new_with_epoch(false, &epoch);
        let shared_root_gate = first_domain.clone();
        let initial = epoch.ticket();
        assert_ne!(initial, ScenePlacementGateEpoch::default().ticket()); // 不同World的初始数值不能相互借用。

        second_domain.activate();
        let adopted = epoch.ticket();
        assert_ne!(initial, adopted); // 另一子场景采用也必须撤销正在捕获的全局同源组。
        assert!(second_domain.is_active());
        assert!(!first_domain.is_active() && !shared_root_gate.is_active());
        second_domain.activate();
        assert_eq!(adopted, epoch.ticket()); // 相同状态不产生虚假的变化。

        first_domain.retire();
        let cancelled = epoch.ticket();
        assert_ne!(adopted, cancelled); // 等待态取消不依赖公开运行状态发生变化。
        assert!(!shared_root_gate.is_pending()); // 同批根共享真实门。
        first_domain.retire();
        assert_eq!(cancelled, epoch.ticket());
        second_domain.retire();
        assert_ne!(cancelled, epoch.ticket()); // 已采用批次的退役同样可被观察。
    }

    #[test]
    fn mesh_lod_author_preview_keeps_batch_and_carried_gates_until_retirement() {
        let map = SceneId("MAP-lod-preview-gate".into());
        let mut expected = record();
        expected.mesh_lod = Some(feathrise_scene_content::MeshLodPolicy {
            display: feathrise_scene_content::MeshLodMode::Disabled, ..Default::default()
        });
        for active in [false, true] {
            let gate = PlacementInstanceGate::new(active);
            let original = ScenePlacementInstance::new_pending(&map, &record(), gate.clone());
            let updated = original.with_author_preview_mesh_lod_policy(expected.mesh_lod).unwrap();
            assert_eq!(updated.is_active(), active);
            assert_eq!(updated.is_pending(), !active);
            assert!(updated.matches_record(&map, &expected));
            assert_ne!(updated.authoring_version(), original.authoring_version());
            assert_eq!(updated.authoring_version(), updated.with_author_preview_mesh_lod_policy(expected.mesh_lod).unwrap().authoring_version());
            gate.activate(); assert!(updated.is_active());
            gate.retire(); assert!(!updated.is_active() && !updated.is_pending());
        }
        let old = PlacementInstanceGate::new(true);
        let candidate = PlacementInstanceGate::new(false);
        let carried = ScenePlacementInstance::new_pending(&map, &record(), old.clone()).carried_to(candidate.clone()).unwrap();
        let updated = carried.with_author_preview_mesh_lod_policy(expected.mesh_lod).unwrap();
        candidate.retire(); assert!(updated.is_active()); // 失败候选仍借旧批次，不能丢掉previous_gate。
        old.retire(); assert!(!updated.is_active() && !updated.is_pending());
    }

    #[test]
    fn builtin_record_update_keeps_the_formal_batch_gate_through_adoption_and_retirement() {
        let map = SceneId("MAP-cube".into());
        for active in [false, true] {
            let gate = PlacementInstanceGate::new(active);
            let original = ScenePlacementInstance::new_pending(&map, &record(), gate.clone());
            assert_eq!(original.authoring_version(), original.clone().authoring_version());
            assert_ne!(original.authoring_version(), ScenePlacementInstance::new(&map, &record()).authoring_version());
            let mut changed = record();
            changed.translation = [2.0, 3.0, 4.0];
            changed.asset_target = ScenePlacementAssetTarget::Cuboid {
                size_mm: [1000, 2000, 3000], color_srgb: [255, 64, 32],
                roughness_milli: 350, collision: false,
            };
            let refreshed = original.with_updated_record(&changed).unwrap();
            assert_ne!(original.authoring_version(), refreshed.authoring_version(), "同正式批次的后来作者参数也须撤销旧保存租约");
            assert_eq!(refreshed.authoring_version(), refreshed.clone().authoring_version());
            assert!(refreshed.matches_record(&map, &changed));
            assert_eq!(refreshed.is_active(), active);
            assert_eq!(refreshed.is_pending(), !active);
            gate.activate();
            assert!(refreshed.is_active());
            gate.retire();
            assert!(!refreshed.is_active());
            assert!(!refreshed.is_pending());
            assert!(!refreshed.with_updated_record(&changed).unwrap().is_active());
        }
    }

    #[test]
    fn builtin_record_update_rejects_other_records_and_external_asset_targets() {
        let source = record();
        let instance = ScenePlacementInstance::new(&SceneId("MAP-cube".into()), &source);
        let mut changed = source.clone();
        changed.id = "other-cube".into();
        assert!(instance.with_updated_record(&changed).is_none());
        changed = source.clone();
        changed.asset_path = "other.glb".into();
        assert!(instance.with_updated_record(&changed).is_none());
        changed = source;
        changed.asset_target = ScenePlacementAssetTarget::Scene0;
        assert!(instance.with_updated_record(&changed).is_none());
    }

    #[test]
    fn transform_edits_keep_batch_ownership_and_require_the_original_structure() {
        let map = SceneId("MAP-transform".into());
        let old = PlacementInstanceGate::new(true);
        let next = PlacementInstanceGate::new(false);
        let original = ScenePlacementInstance::new_pending(&map, &record(), old.clone());
        let carried = original.carried_to(next.clone()).unwrap();
        let mut changed = record();
        changed.translation[0] = 4.;
        changed.yaw_degrees = 20.;
        changed.scale[1] = 2.;
        let updated = carried.with_updated_transform_record(&changed).unwrap();
        let mut draft = changed.clone();
        Arc::make_mut(&mut draft.editor).components.insert("game.gold".into(), serde_json::json!(50));
        assert!(carried.with_updated_transform_record(&draft).is_none());
        let moved = carried.clone().with_author_preview_transform_record(&map, &draft).unwrap();
        assert!(moved.matches_record(&map, &draft));
        assert!(Arc::ptr_eq(&moved.editor, &original.editor));
        assert_ne!(moved.authoring_version(), original.authoring_version());
        let stable = moved.clone().with_author_preview_transform_record(&map, &draft).unwrap();
        assert_eq!(stable.authoring_version(), moved.authoring_version());
        let cancelled = stable.with_author_preview_transform_record(&map, &record()).unwrap();
        assert!(cancelled.matches_record(&map, &record()));
        assert_ne!(cancelled.authoring_version(), moved.authoring_version());
        assert!(!carried.matches_record(&map, &changed));
        assert!(updated.matches_record(&map, &changed));
        assert_ne!(original.authoring_version(), updated.authoring_version());
        next.retire();
        assert!(updated.is_active() && !updated.is_pending());
        assert!(cancelled.is_active() && moved.is_active());
        old.retire();
        assert!(!updated.is_active() && !updated.is_pending());
        assert!(!cancelled.is_active() && !moved.is_active());

        let preview = ScenePlacementInstance::new(&map, &changed);
        assert!(preview.matches_record(&map, &changed));
        assert!(!preview.matches_record(&SceneId("MAP-other".into()), &changed));
        assert!(preview.clone().with_author_preview_transform_record(&SceneId("MAP-other".into()), &changed).is_none());
        let changes: [fn(&mut ScenePlacementRecord); 7] = [
            |r| r.id.push('2'),
            |r| r.asset_path = "other.glb".into(),
            |r| r.asset_target = ScenePlacementAssetTarget::Scene0,
            |r| r.building_preset_id = Some("hall".into()),
            |r| r.terrain_patch = Some(Default::default()),
            |r| r.collision_layer = feathrise_scene_content::CollisionLayerId(1),
            |r| r.mesh_lod = Some(Default::default()),
        ];
        for edit in changes {
            let mut other = changed.clone();
            edit(&mut other);
            assert!(!preview.matches_record(&map, &other));
            assert!(preview.with_updated_transform_record(&other).is_none());
            assert!(preview.clone().with_author_preview_transform_record(&map, &other).is_none());
        }
        Arc::make_mut(&mut changed.editor).components.insert("game.test".into(), serde_json::json!(1));
        assert!(preview.matches_record(&map, &changed));
        assert!(preview.with_updated_transform_record(&changed).is_none());
    }

    #[test]
    fn independent_preview_versions_cannot_borrow_same_id_ownership() {
        let map = SceneId("MAP-preview-versions".into());
        let first = ScenePlacementInstance::new(&map, &record());
        let next = ScenePlacementInstance::new(&map, &record());
        assert_eq!(first, next, "既有公开值相等语义仍只比较稳定记录ID");
        assert_ne!(first.authoring_version(), next.authoring_version(), "同记录同值的新作者快照不能继承旧回收权");
        assert_eq!(first.authoring_version(), first.clone().authoring_version());
    }

    #[test]
    fn carried_placement_keeps_old_activity_on_cancel_and_drops_it_after_adoption() {
        let map = SceneId("MAP-carry-gate".into());
        let old = PlacementInstanceGate::new(true);
        let source = ScenePlacementInstance::new_pending(&map, &record(), old.clone());
        let failed = PlacementInstanceGate::new(false);
        let carried = source.carried_to(failed.clone()).unwrap();
        failed.retire();
        assert!(carried.is_active() && !carried.is_pending());
        assert_eq!(source.authoring_version(), carried.authoring_version());
        let next = PlacementInstanceGate::new(false);
        let adopted = carried.carried_to(next.clone()).unwrap();
        next.activate();
        old.retire();
        assert!(adopted.is_active());
        assert!(!carried.is_active());
        next.retire();
        assert!(!adopted.is_active() && !adopted.is_pending());
        assert!(adopted.carried_to(PlacementInstanceGate::new(false)).is_none());
    }
}

#[cfg(test)] // 使用真实私有批次门验证遮雨消费者，不为测试扩大生产写接口。
mod rain_shelter_gate_tests {
    // 测试位于门所有权模块内。
    use super::*; // 直接使用正式pending/active/retired门。
    use feathrise_environment::rain_shelter::{RainShelterBox, RainShelterState}; // 正式CPU受雨数据。
    use feathrise_scene_content::ActiveDynamicScene; // 场景桥需要完整动态身份。
    use feathrise_scene_core::state::ScenePhase; // 当前正式场景。

    #[test] // 原子门变更没有Changed<Component>也必须即时反映。
    fn pending_active_retired_placement_controls_shelter_without_component_changes() {
        // 坏候选不能影响旧有效批次。
        let mut app = App::new(); // 不安装渲染或物理插件。
        app.insert_resource(State::new(ScenePhase::Active)); // 活动场景与记录一致。
        app.insert_resource(ActiveDynamicScene { scene_id: Some(SceneId("HN-01".into())) }); // 当前场景与两个placement批次身份一致。
        app.add_plugins(crate::shared::rain_shelter::RainShelterPlugin); // 正式完整作者桥。
        let record: ScenePlacementRecord = serde_json::from_str(r#"{"id":"roof","asset_path":"scenes/HN-01/roof.glb","translation":[0,0,0],"yaw_degrees":0,"scale":[1,1,1]}"#).unwrap(); // 正式serde数据而非复制构造所有私有细节。
        let old_gate = PlacementInstanceGate::new(true); // 旧有效屋顶继续拥有活动权。
        let new_gate = PlacementInstanceGate::new(false); // 热更候选尚未原子采用。
        let old_root = app
            .world_mut()
            .spawn(ScenePlacementInstance::new_pending(
                &SceneId("HN-01".into()),
                &record,
                old_gate.clone(),
            ))
            .id(); // 保留旧有效根。
        let new_root = app
            .world_mut()
            .spawn(ScenePlacementInstance::new_pending(
                &SceneId("HN-01".into()),
                &record,
                new_gate.clone(),
            ))
            .id(); // 新隐藏候选根。
        app.world_mut().spawn((
            RainShelterBox {
                center: Vec3::ZERO,
                half_extents: Vec3::ONE,
            },
            GlobalTransform::from(Transform::from_xyz(0.0, 4.0, 0.0)),
            ChildOf(old_root),
        )); // 旧有效遮雨几何。
        let candidate = app
            .world_mut()
            .spawn((
                RainShelterBox {
                    center: Vec3::ZERO,
                    half_extents: Vec3::NAN,
                },
                GlobalTransform::from(Transform::from_xyz(0.0, 4.0, 0.0)),
                ChildOf(new_root),
            ))
            .id(); // 坏候选不能让旧活动批次关闭。
        app.update(); // 检查同场景两根活动门。
        assert_eq!(
            app.world()
                .resource::<RainShelterState>()
                .exposure(Vec3::ZERO),
            0.0
        ); // pending坏源被整根跳过，旧源继续遮雨。
        app.world_mut()
            .entity_mut(candidate)
            .insert(RainShelterBox {
                center: Vec3::ZERO,
                half_extents: Vec3::ONE,
            }); // 修复候选但尚未采用。
        app.update(); // 候选仍不增加正式体数量。
        assert_eq!(app.world().resource::<RainShelterState>().gpu.header.x, 1.0); // 只有旧完整版本。
        old_gate.retire(); // 原子撤销旧批次。
        new_gate.activate(); // 同帧原子采用新完整批次。
        app.update(); // 不依赖任何Changed<Instance>通知。
        assert_eq!(app.world().resource::<RainShelterState>().gpu.header.x, 1.0); // 正式代理没有双批叠加。
        new_gate.retire(); // 取消后即使实体尚未删除也不能遮雨。
        app.update(); // 单根gate检查即时撤销。
        assert_eq!(app.world().resource::<RainShelterState>().gpu.header.x, 0.0); // retired实体不留下幽灵代理。
    } // 完成共享门生命周期回归。
} // 完成门内部集成测试。

pub use feathrise_scene_core::placement::ScenePlacementPrimitiveVisual;

/// 内置参数网格的唯一可视子节点；父根只通过精确地址替换或切换它的碰撞。
#[derive(Component)]
pub(super) struct BuiltinPlacementVisual;

/// 正式根和作者预览共用单子节点地址，附加作者子树再宽也不扫描Children。
/// 地址使用前仍须核验可视标记和真实ChildOf，失效或被重挂的节点不再属于原根。
#[derive(Component)]
pub(super) struct BuiltinPlacementVisualRoot(pub(super) Entity);

/// 每个图元独立记住覆盖前的材质。多个图元可共享源资产，也可具有不同的透明度和纹理。
#[derive(Component, Default)]
pub(super) struct PlacementMotionMaterial(pub(super) Option<Box<AnimatedPlacementMaterial>>);

pub(super) struct AnimatedPlacementMaterial {
    pub(super) source: Handle<StandardMaterial>,
    pub(super) animated: Handle<StandardMaterial>,
    pub(super) sampled: SceneMotionMaterialSample,
}

/// 当前完整JSON修订的隐藏候选根。
#[derive(Component)]
pub(super) struct PlacementStagingRoot;

/// 标记仍属于隐藏原子候选树的显式摆放根。
///
/// 【内部协调约定】场景运行时独占本组件的插入和移除；编辑器等外部系统
/// 不得修改候选内容或自行改变其生命周期。该物理标记在单根结算后仍保留，
/// 整批采用后按固定预算移除；外部作者系统必须改用`ScenePlacementInstance::is_active`，
/// 不能以本标记是否存在推断正式身份。
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct PlacementPendingInstance;

/// 直接图元没有 WorldAssetRoot；活动根必须持有生成它的同版 Scene0，直到实体退役。
/// 【功能设计】只保存 AssetId 会让临时来源在计划释放后过早卸载，后续图元请求无法重读同一来源。
#[derive(Component, Clone, Debug)]
pub(super) struct PlacementDirectSource(pub Handle<bevy::world_serialization::WorldAsset>);

/// 正式直挂网格按构建顺序保存图元地址，外部挂件和子节点排序不参与换源。
#[derive(Component, Default, Debug)]
pub(super) struct PlacementDirectVisuals(pub Vec<Entity>);

/// 对比实际安装的源句柄，区分显示 LOD、外部网格接管和独立的玩法材质覆盖。
#[derive(Component, Clone, Copy)]
pub(super) struct PlacementPrimitiveSource {
    pub mesh: AssetId<Mesh>,
    pub material: AssetId<StandardMaterial>,
}

/// 标记根在整个隐藏候选生命期中所属的代次/修订。
///
/// 根暂时Ready后仍保留身份，因此GLB热更再次发出`WorldInstanceReady`时
/// 能撤销该根的旧Ready信用；只在整批原子采用或候选销毁时移除。
#[derive(Component)]
pub(super) struct PlacementPendingRevision {
    pub(super) generation: u32,
    pub(super) revision: u32,
}

/// 来源贴地准备向所属候选根汇报一次真实游标/阶段推进。
///
/// 事件直接定向到根上注册的observer，不需要全局消息资源；旧代次、已采用或已退役根
/// 即使迟到触发，也会被observer按当前`PlacementPendingRevision`失败关闭。
#[derive(EntityEvent, Clone, Copy, Debug)]
pub(crate) struct ScenePlacementProgressPulse {
    pub entity: Entity,
}

/// 标记Bevy已完整实例化候选根，等待碰撞准备就绪。
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)] // 瞬时门标记只在隐藏候选事务内存在。
pub(super) struct PlacementWorldInstanceReady(pub(super) u64); // 资产epoch让同InstanceId热重载也不能复用旧WorldReady。

/// 当前建筑根收到的 World 与 Avian 层级碰撞完成代次。
///
/// 【功能设计】Scene0 热更可能复用同一根与同一 World instance ID，因此不能让旧碰撞
/// Ready 标记给新层级授信。两个真实完成边沿各推进一次计数，只有计数相等时才属于同一代。
#[derive(Component, Clone, Copy, Debug, Default)]
pub(super) struct PlacementBuildingCollisionGeneration {
    pub(super) world_ready: u64, // 新层级不能借旧碰撞，未执行的层级构造可被最新请求替代。
    pub(super) collision_ready: u64, // 每次 ColliderConstructorHierarchyReady 推进。
}

/// Avian 已完成某一代建筑可见网格的层级碰撞构造。
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PlacementBuildingCollisionReady(pub(super) u64); // 数值必须追平当前 World 完成代次。
