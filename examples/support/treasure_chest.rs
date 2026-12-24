//! 示例只在工程里声明玩法组件。给同一个模型的两个摆放分别设置金币数即可核对实例配置。
use bevy::prelude::*;
use feathrise_runtime::{EditorAssetPath, EditorComponentAppExt, EditorPlacementId, ScenePlacementInstance};

#[derive(Component, Reflect, Default)]
#[reflect(Component)]
struct TreasureChest {
    coins: u32,
    locked: bool,
    label: String,
    offset: Vec3,
    icon: EditorAssetPath,
    opens_door: EditorPlacementId,
}

pub(super) fn install(app: &mut App) {
    app.register_editor_component_as::<TreasureChest>("example.TreasureChest")
        .add_observer(report_chest);
}

fn report_chest(event: On<Add<TreasureChest>>, roots: Query<(&ScenePlacementInstance, &TreasureChest)>) {
    if let Ok((root, chest)) = roots.get(event.entity)
        && root.is_active()
    {
        info!(
            "宝箱 {} · {} · 金币 {} · 上锁 {}",
            root.id(),
            chest.label,
            chest.coins,
            chest.locked
        );
    }
}
