//! 同一作者记录换用冻结 Scene 版本时，旧根不能冒充新候选。

use super::*;
use bevy::{asset::AssetApp, world_serialization::{WorldAsset, WorldAssetRoot}};

#[test]
fn placement_reuse_requires_the_same_world_asset_as_the_candidate() {
    for same in [true, false] {
        let (mut app, roots, active_container) = fixture(1);
        app.init_asset::<WorldAsset>();
        let (old_asset, new_asset) = {
            let mut assets = app.world_mut().resource_mut::<Assets<WorldAsset>>();
            (assets.add(WorldAsset::new(World::new())), assets.add(WorldAsset::new(World::new())))
        };
        let root = roots[0];
        let child = app.world().get::<Children>(root).unwrap()[0];
        let mut source = record("kept-0");
        source.asset_target = feathrise_scene_content::ScenePlacementAssetTarget::Scene0;
        source.asset_path = "models/source.glb".into();
        let gate = app.world().resource::<ScenePlacementRuntimeState>().active.as_ref().unwrap().gate.clone();
        app.world_mut().entity_mut(root).insert((
            ScenePlacementInstance::new_pending(&SceneId("MAP-reuse".into()), &source, gate),
            WorldAssetRoot(old_asset.clone()),
        ));
        begin(&mut app, vec![source]);
        app.world_mut().resource_mut::<ScenePlacementRuntimeState>().pending.as_mut().unwrap().plans[0].scene =
            if same { old_asset } else { new_asset };
        app.update(); // 真实候选生成和复用代码判断，不能手写采用回执。
        let carried = app.world().get::<ChildOf>(root).unwrap().parent() != active_container;
        assert_eq!(carried, same, "只有实际 WorldAsset 相同的旧根才能复用");
        assert_eq!(app.world().get::<GameplayMemory>(root), Some(&GameplayMemory(42)));
        assert_eq!(app.world().get::<GameplayMemory>(child), Some(&GameplayMemory(99)));
        assert!(app.world().get::<ScenePlacementInstance>(root).unwrap().is_active());
        assert_ne!(app.world().resource::<ScenePlacementRuntimeStatus>().phase,
            ScenePlacementRuntimePhase::Ready, "新候选还没完成 WorldReady 前不能提前采用");
    }
}

#[test]
fn direct_placement_reuse_requires_the_same_world_asset_as_the_candidate() {
    for same in [true, false] {
        let (mut app, roots, active_container) = fixture(1);
        app.init_asset::<WorldAsset>().init_asset::<StandardMaterial>();
        let (old_asset, new_asset) = {
            let mut assets = app.world_mut().resource_mut::<Assets<WorldAsset>>();
            (assets.add(WorldAsset::new(World::new())), assets.add(WorldAsset::new(World::new())))
        };
        let root = roots[0];
        let mut source = record("kept-0");
        source.asset_target = feathrise_scene_content::ScenePlacementAssetTarget::Primitive {
            mesh: 0, primitive: 0, material: None, collision: false,
        };
        source.asset_path = "models/source.glb".into();
        let gate = app.world().resource::<ScenePlacementRuntimeState>().active.as_ref().unwrap().gate.clone();
        app.world_mut().entity_mut(root).insert((
            ScenePlacementInstance::new_pending(&SceneId("MAP-reuse".into()), &source, gate),
            PlacementDirectSource(old_asset.clone()),
        ));
        begin(&mut app, vec![source]);
        app.world_mut().resource_mut::<ScenePlacementRuntimeState>().pending.as_mut().unwrap().plans[0].scene =
            if same { old_asset } else { new_asset };
        app.update(); // 使用正式候选的增量复用路径判断来源，不手动改根或发布状态。
        let carried = app.world().get::<ChildOf>(root).unwrap().parent() != active_container;
        assert_eq!(carried, same, "只有同一个 Scene0 强句柄的直接图元才能沿用");
        assert!(app.world().get::<ScenePlacementInstance>(root).unwrap().is_active());
    }
}
