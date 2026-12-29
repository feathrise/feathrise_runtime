//! 动态场景三类水体的作者值冻结与主线程整批安装辅助。
//!
//! 【功能设计】`systems.rs`继续只编排资产门、single-flight身份和原子替换；河流/瀑布作者值
//! 克隆以及完成Mesh到统一水面实体的组装集中在这里，避免准备和安装系统继续膨胀。

use bevy::prelude::{Assets, ChildOf, Commands, DespawnOnExit, Entity, Mesh, Transform};
use feathrise_scene_content::SceneId;
use feathrise_scene_core::state::ScenePhase; // 新安装水面统一随动态场景场景退出回收。

use crate::shared::large_scene::{
    PreparedWaterSurface, DynamicWaterMaterial, PaintedWaterPurpose, StagedWaterSurface,
    spawn_staged_water_surface, stage_water_surface_chunk,
}; // 湖、河、急流和瀑布共用唯一正式安装入口。

use super::resources::InstalledDynamicWaterLayer; // 整批安装结果继续由动态场景状态拥有资产句柄。
use super::still_water::{StillWaterDisplay, StillWaterRuntime};

/// 每帧只把一张后台完成Mesh登记为不可见资产候选。
pub(super) fn stage_dynamic_water_surface(
    commands: &mut Commands,
    meshes: &mut Assets<Mesh>,
    materials: &mut Assets<DynamicWaterMaterial>,
    staged: &mut Vec<StagedWaterSurface>,
    build: PreparedWaterSurface,
    elapsed_seconds: f32,
) -> usize {
    stage_water_surface_chunk(commands, meshes, materials, staged, build, elapsed_seconds)
}

/// RenderApp完整回执后一次生成整批真实实体；调用方随后在同一Commands提交中回收旧批。
pub(super) fn spawn_dynamic_water_batch(
    commands: &mut Commands,
    scene_id: &SceneId,
    staged: Vec<StagedWaterSurface>,
    batch_root: Entity,
    controls: &StillWaterRuntime,
) -> Vec<InstalledDynamicWaterLayer> {
    let mut installed = Vec::with_capacity(staged.len());
    for staged in staged {
        let still_water = staged.still_water_id().map(|id| StillWaterDisplay {
            id: id.to_owned(),
            // 单体眼睛使用单独父级，水面本身的 Visibility 继续归原作者预览 suppression。
            root: commands.spawn((Transform::IDENTITY, controls.visibility(id), ChildOf(batch_root))).id(),
        });
        let spawn = spawn_staged_water_surface(
            commands,
            scene_id.clone(),
            PaintedWaterPurpose::Runtime,
            staged,
        );
        commands
            .entity(spawn.entity)
            .insert((ChildOf(still_water.as_ref().map_or(batch_root, |still| still.root)), DespawnOnExit(ScenePhase::Active)));
        installed.push(InstalledDynamicWaterLayer {
            spawn, // 保存实体、Mesh和材质强句柄供原子替换时回收。
            still_water,
        });
    }
    installed
}
