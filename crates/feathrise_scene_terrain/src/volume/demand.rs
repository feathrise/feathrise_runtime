//! 借用正式摆放规划交付的作者层，按当前观察位置选层，观察与物理共用这份来源。
use bevy::prelude::*;
use feathrise_scene_content::ScenePlacementRecord;
use feathrise_scene_model::volume::{
    VolumeCandidates, VolumeDemand, VolumeFocus, VolumeFocusInput, VolumeWindow,
};
use feathrise_terrain::volume::sparse::SPARSE_CELL_SIZE;
pub use feathrise_terrain::volume::sparse::paged::block;

#[cfg(test)]
mod tests;

pub(super) fn focus(input: VolumeFocusInput) -> VolumeFocus {
    // 作者移动超过原锚点容差即归还视角；无作者时玩家自身就是主焦点。
    let clear_override = input
        .author
        .zip(input.focus_anchor)
        .is_some_and(|(view, anchor)| anchor.distance(view) > 0.25);
    VolumeFocus {
        focus: input
            .author
            .or(input.player)
            .or(input.camera)
            .unwrap_or(Vec3::ZERO),
        local_override: input
            .author
            .and(input.focus_override)
            .filter(|_| !clear_override),
        physics_focus: input.author.and(input.player),
        clear_override,
    }
}

pub(super) fn demand<'a>(
    candidates: &mut VolumeCandidates,
    mut input: VolumeDemand<'a>,
) -> Option<VolumeWindow<'a>> {
    let draft = input
        .draft
        .filter(|(scene, record)| {
            scene == input.scene_id
                && record.editor.participates()
                && record
                    .terrain_patch
                    .as_ref()
                    .is_some_and(|p| p.streamed_volume)
                && input.filter.accepts(record)
        })
        .map(|(_, record)| record);
    // 保存后草稿清空但笔触仍是当前焦点。错图、错域或停用草稿的笔触不能带走正式层。
    if input.draft.is_none() || draft.is_some() {
        input.focus = input.local_override.unwrap_or(input.focus);
    }
    let record = draft.or_else(|| nearest(candidates, &input))?;
    let cell_size = record
        .terrain_patch
        .as_ref()
        .and_then(|p| p.volume_cell_size)
        .unwrap_or(SPARSE_CELL_SIZE);
    Some(window(record, cell_size, input.focus, input.physics_focus).0)
}

/// 选层后统一从地形坐标扣除记录原点。返回驻留窗口、局部显示点和可选的局部物理点。
pub fn window(
    record: &ScenePlacementRecord,
    cell_size: f32,
    focus: Vec3,
    physics: Option<Vec3>,
) -> (VolumeWindow<'_>, Vec3, Option<Vec3>) {
    let origin = Vec3::from_array(record.translation);
    let focus = focus - origin;
    let physics = physics.map(|point| point - origin);
    let selected = VolumeWindow {
        record,
        center: block(focus, cell_size),
        physics_center: physics.map(|point| block(point, cell_size)),
    };
    (selected, focus, physics)
}

fn nearest<'a>(
    candidates: &mut VolumeCandidates,
    input: &VolumeDemand<'a>,
) -> Option<&'a ScenePlacementRecord> {
    if input.records.is_empty() {
        return None;
    }
    // 只缓存精确 XZ，不能按块吸附后再选层。两层的等距边界可以穿过同一块。
    let xz = input.focus.xz();
    let exclusion_changed = candidates.excluded.as_deref() != input.excluded;
    if candidates.last_xz != Some(xz) || exclusion_changed {
        candidates.last_xz = Some(xz);
        if exclusion_changed {
            candidates.excluded = input.excluded.map(str::to_owned);
        }
        candidates.nearest = input
            .records
            .iter()
            .enumerate()
            .filter(|(_, record)| Some(record.id.as_str()) != input.excluded)
            .map(|(i, record)| (i, distance(record, xz)))
            // 下标保持原始摆放顺序，等距沿用最先出现的记录。
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i);
    }
    candidates.nearest.and_then(|i| input.records.get(i))
}

fn distance(record: &ScenePlacementRecord, xz: Vec2) -> f32 {
    // v3 载体声明的是单个作者包围矩形，驻留后的实际洞口另由整窗结果提供。
    record
        .terrain_patch
        .as_ref()
        .and_then(|p| p.cutouts.first())
        .map(|h| {
            let local = xz - Vec3::from_array(record.translation).xz();
            local.distance_squared(local.clamp(Vec2::from_array(h.min), Vec2::from_array(h.max)))
        })
        .unwrap_or(f32::INFINITY)
}
