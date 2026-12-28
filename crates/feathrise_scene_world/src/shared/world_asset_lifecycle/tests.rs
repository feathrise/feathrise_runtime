//! Scene消息积压、真实WorldReady确认与稳定空帧复杂度回归。

use bevy::asset::{AssetEvent, AssetId, uuid::Uuid};
use bevy::ecs::message::{MessageCursor, Messages};
use bevy::world_serialization::WorldAsset;

use super::*;

fn asset_id(value: u128) -> AssetId<WorldAsset> {
    AssetId::Uuid {
        uuid: Uuid::from_u128(value),
    }
}

#[test]
fn shared_root_index_tracks_beyond_the_former_three_batch_limit() {
    let mut index = WorldAssetLifecycleIndex::default();
    let asset = asset_id(79);
    for raw in 1..=24_577 {
        let root = Entity::from_raw_u32(raw).unwrap();
        assert_eq!(index.mark_world_ready(root, asset), 0);
        assert_eq!(index.current_ready_epoch(root, asset), Some(0));
    }
    let first = Entity::from_raw_u32(1).unwrap();
    let last = Entity::from_raw_u32(24_577).unwrap();
    index.unregister(first);
    assert_eq!(index.current_ready_epoch(first, asset), None);
    assert_eq!(index.current_ready_epoch(last, asset), Some(0));
}

#[test]
fn suppressed_modified_restores_previous_ready_with_bounded_root_step() {
    let mut index = WorldAssetLifecycleIndex::default();
    let root = Entity::from_raw_u32(81).expect("测试根必须合法");
    let asset_id = asset_id(81);
    assert_eq!(index.mark_world_ready(root, asset_id), 0);

    assert_eq!(
        index.begin_modified_invalidation(asset_id, 1, 10),
        (1, true)
    );
    assert_eq!(index.current_ready_epoch(root, asset_id), None); // epoch O(1)推进后旧信用立即失效。
    let WorldAssetInvalidationStep::Root(first) = index.next_invalidation().unwrap() else {
        panic!("首次定向步骤必须撤销根信用");
    };
    assert!(!first.ready_after_event);
    assert!(!first.sweep_complete); // Modified尚未由下一SpawnScene的Ready结果确认。

    index.resolve_provisional_modifications(11, 1); // 没有WorldReady即精确对应Bevy debounce抑制。
    let WorldAssetInvalidationStep::Root(restored) = index.next_invalidation().unwrap() else {
        panic!("第二轮定向步骤必须恢复此前Scene信用");
    };
    assert!(restored.ready_after_event);
    assert!(restored.sweep_complete);
    assert_eq!(index.current_ready_epoch(root, asset_id), Some(1));
}

#[test]
fn confirmed_modified_uses_world_ready_instead_of_reader_frame_debounce_guess() {
    let mut index = WorldAssetLifecycleIndex::default();
    let root = Entity::from_raw_u32(82).expect("测试根必须合法");
    let asset_id = asset_id(82);
    index.register(root, asset_id);
    index.mark_world_ready(root, asset_id);

    index.begin_modified_invalidation(asset_id, 1, 20);
    assert_eq!(index.mark_world_ready(root, asset_id), 1); // 模拟同帧SpawnScene真实重生完成。
    index.resolve_provisional_modifications(21, 1);
    assert!(matches!(
        index.next_invalidation(),
        Some(WorldAssetInvalidationStep::Complete { epoch: 1, .. })
    ));
    assert_eq!(index.current_ready_epoch(root, asset_id), Some(1));
}

#[test]
fn consecutive_frames_revoke_previous_world_ready_before_resolving_the_latest_save() {
    let mut index = WorldAssetLifecycleIndex::default();
    let asset = asset_id(86);
    let current = Entity::from_raw_u32(86).unwrap();
    let stale = Entity::from_raw_u32(87).unwrap();
    index.mark_world_ready(current, asset);
    index.mark_world_ready(stale, asset);
    assert_eq!(index.begin_modified_invalidation(asset, 1, 20), (1, true));
    assert_eq!(index.begin_modified_invalidation(asset, 2, 20), (1, true));
    assert_eq!(index.mark_world_ready(current, asset), 1);

    // Update 先采集下一次保存，再处理上一帧留下的临时修改。
    assert_eq!(index.begin_modified_invalidation(asset, 3, 21), (2, true));
    index.resolve_provisional_modifications(21, 1);
    while let Some(step) = index.next_invalidation() {
        assert!(matches!(step, WorldAssetInvalidationStep::Root(root)
            if !root.ready_after_event && !root.sweep_complete));
    }
    assert!(!index.request_epoch_is_current(current, asset, 1));
    assert_eq!(index.current_ready_epoch(current, asset), None);

    // 第二次保存被 Bevy 抑制时，只恢复第一次真实重生成功的根。
    index.resolve_provisional_modifications(22, 1);
    while index.next_invalidation().is_some() {}
    assert!(index.request_epoch_is_current(current, asset, 2));
    assert_eq!(index.current_ready_epoch(stale, asset), None);
}

#[test]
fn suppressed_save_cannot_restore_a_removed_asset_before_the_root_sweep() {
    let mut index = WorldAssetLifecycleIndex::default();
    let asset = asset_id(88);
    let root = Entity::from_raw_u32(88).unwrap();
    index.mark_world_ready(root, asset);
    index.invalidate_removed_asset(asset);
    index.begin_modified_invalidation(asset, 2, u32::MAX);
    index.resolve_provisional_modifications(0, 1);
    assert!(matches!(index.next_invalidation(), Some(WorldAssetInvalidationStep::Root(step))
        if !step.ready_after_event && step.sweep_complete));
    assert_eq!(index.current_ready_epoch(root, asset), None);
    assert_eq!(index.mark_world_ready(root, asset), 2);
    assert!(index.request_epoch_is_current(root, asset, 2));
}

#[test]
fn terrain_ready_tracks_real_spawn_parked_reload_and_rebinding_without_crediting_placements() {
    use bevy::world_serialization::WorldSerializationPlugin;

    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default(), WorldSerializationPlugin));
    install_world_asset_lifecycle(&mut app);
    let world = app.world_mut();
    let [first, second] = [(); 2].map(|_| {
        world.resource_mut::<Assets<WorldAsset>>().add(WorldAsset::new(World::new()))
    });
    let (a, b) = (first.id(), second.id());
    let root = world.spawn((DynamicSceneTerrainRoot, WorldAssetRoot(first.clone()))).id();
    let placement = world.spawn((PlacementPendingInstance, WorldAssetRoot(first.clone()))).id();
    world.spawn(WorldAssetRoot(first)); // 普通根不参加地形和摆放的就绪判定。
    let index = world.resource::<WorldAssetLifecycleIndex>();
    assert!(index.contains_asset(a));
    assert_eq!(index.current_ready_epoch(root, a), None);

    app.update();
    let old = **app.world().get::<WorldInstance>(root).unwrap();
    let index = app.world().resource::<WorldAssetLifecycleIndex>();
    assert!(index.request_epoch_is_current(root, a, 0));
    assert_eq!(index.current_ready_epoch(placement, a), None);

    // 等原生 Added 的去抖窗口结束，再让停放中的同一实例收到真实重生。
    app.world_mut().entity_mut(root).insert(Disabled);
    for _ in 0..4 { app.update(); }
    app.world_mut().resource_mut::<Assets<WorldAsset>>().insert(a, WorldAsset::new(World::new())).unwrap();
    app.update(); // PostUpdate 发布 Modified。
    app.update(); // Update 撤销旧信用，SpawnScene 使用相同 InstanceId 重新授信。
    assert_eq!(**app.world().get::<WorldInstance>(root).unwrap(), old);
    let index = app.world().resource::<WorldAssetLifecycleIndex>();
    assert!(index.request_epoch_is_current(root, a, 1));
    assert_eq!(index.current_ready_epoch(placement, a), None);

    let world = app.world_mut();
    world.entity_mut(root).remove::<Disabled>().insert(WorldAssetRoot(second));
    world.trigger(WorldInstanceReady { entity: root, instance_id: old });
    let index = world.resource::<WorldAssetLifecycleIndex>();
    assert_eq!(index.current_ready_epoch(root, a), None);
    assert_eq!(index.current_ready_epoch(root, b), None, "换绑间隙的旧回执不能放行新资产");
    app.update();
    let world = app.world_mut();
    assert_ne!(**world.get::<WorldInstance>(root).unwrap(), old);
    assert!(world.resource::<WorldAssetLifecycleIndex>().request_epoch_is_current(root, b, 0));
    world.despawn(root);
    world.despawn(placement);
    let index = world.resource::<WorldAssetLifecycleIndex>();
    assert!(!index.contains_asset(a) && !index.contains_asset(b));
}

#[test]
fn parked_placement_root_tracks_replacement_and_releases_its_asset_on_despawn() {
    let mut app = App::new();
    install_world_asset_lifecycle(&mut app);
    let world = app.world_mut();
    let mut assets = Assets::<WorldAsset>::default();
    let first = assets.add(WorldAsset::new(World::new()));
    let second = assets.add(WorldAsset::new(World::new()));
    let (old_id, new_id) = (first.id(), second.id());
    let root = world.spawn((WorldAssetRoot(first), PlacementPendingInstance)).id();
    assert!(world.resource::<WorldAssetLifecycleIndex>().contains_asset(old_id));

    world.entity_mut(root).insert(Disabled).insert(WorldAssetRoot(second));
    let index = world.resource::<WorldAssetLifecycleIndex>();
    assert!(!index.contains_asset(old_id));
    assert!(index.contains_asset(new_id));
    world.despawn(root);
    assert!(!world.resource::<WorldAssetLifecycleIndex>().contains_asset(new_id));
}

#[test]
fn world_asset_root_retirement_releases_empty_provisional_bucket() {
    let mut index = WorldAssetLifecycleIndex::default();
    let asset = asset_id(84);
    let old_root = Entity::from_raw_u32(84).unwrap();
    let new_root = Entity::from_raw_u32(85).unwrap();
    index.mark_world_ready(old_root, asset);
    assert_eq!(index.begin_modified_invalidation(asset, 1, 40), (1, true));
    assert!(matches!(index.next_invalidation(), Some(WorldAssetInvalidationStep::Root(_))));

    // 最后一根在 Modified 已收到、真实 WorldReady 尚待确认时退役。
    index.unregister(old_root);
    assert_eq!(index.begin_modified_invalidation(asset, 2, 41), (0, false));
    assert_eq!(index.invalidate_removed_asset(asset), (0, false));
    index.resolve_provisional_modifications(41, 1);
    assert!(matches!(
        index.next_invalidation(),
        Some(WorldAssetInvalidationStep::Complete { epoch: 1, .. })
    ));
    assert_eq!(index.mark_world_ready(new_root, asset), 0, "下一次登记不能继承已回收的空桶");
}

#[test]
fn event_129_blocks_old_and_new_ready_credit_until_reader_catches_up() {
    let mut index = WorldAssetLifecycleIndex::default();
    let root = Entity::from_raw_u32(83).expect("测试根必须合法");
    let asset_id = asset_id(83);
    index.register(root, asset_id);
    index.mark_world_ready(root, asset_id);

    let backlog = WORLD_ASSET_EVENT_BUDGET_PER_FRAME + 1;
    index.begin_event_collection(backlog, WORLD_ASSET_EVENT_BUDGET_PER_FRAME, backlog);
    assert!(!index.events_caught_up());
    index.mark_world_ready(root, asset_id); // 即使浅工作已看到Ready，全局消息门仍关闭。
    let (epoch, _) = index.begin_modified_invalidation(asset_id, backlog, 30);
    let Some(WorldAssetInvalidationStep::Root(promoted)) = index.next_invalidation() else {
        panic!("积压期新Ready必须由定向根步骤追授当前epoch");
    };
    assert!(promoted.ready_after_event);
    assert!(!index.request_epoch_is_current(root, asset_id, epoch));

    index.finish_event_collection(true);
    assert!(index.events_caught_up());
    assert!(index.request_epoch_is_current(root, asset_id, epoch)); // 追平后才允许当前epoch请求推进。
}

#[test]
fn previous_backlog_ready_cannot_credit_the_next_frames_save() {
    let mut app = App::new();
    app.add_message::<AssetEvent<WorldAsset>>().insert_resource(FrameCount(40));
    install_world_asset_lifecycle(&mut app);
    let root = app.world_mut().spawn_empty().id();
    let asset = asset_id(89);
    app.world_mut().resource_mut::<WorldAssetLifecycleIndex>().mark_world_ready(root, asset);
    for _ in 0..WORLD_ASSET_EVENT_BUDGET_PER_FRAME {
        app.world_mut().write_message(AssetEvent::Added { id: asset });
    }
    app.world_mut().write_message(AssetEvent::Modified { id: asset });
    app.update();
    let mut index = app.world_mut().resource_mut::<WorldAssetLifecycleIndex>();
    assert!(!index.events_caught_up());
    index.mark_world_ready(root, asset); // 原生重生只看到了前 129 条。

    app.world_mut().resource_mut::<FrameCount>().0 = 41;
    app.world_mut().write_message(AssetEvent::Modified { id: asset });
    app.update();
    let index = app.world().resource::<WorldAssetLifecycleIndex>();
    assert!(index.events_caught_up());
    assert_eq!(index.current_ready_epoch(root, asset), None, "第二次保存尚未经过 SpawnScene");
    app.world_mut().resource_mut::<FrameCount>().0 = 42;
    app.update();
    let index = app.world().resource::<WorldAssetLifecycleIndex>();
    assert!(index.request_epoch_is_current(root, asset, 2), "第二次被抑制后可恢复第一份真实重生");
}

#[test]
fn message_cursor_loss_is_detectable_and_permanently_fail_closed() {
    let mut messages = Messages::<AssetEvent<WorldAsset>>::default();
    let cursor = MessageCursor::<AssetEvent<WorldAsset>>::default();
    for value in 0..129u128 {
        messages.write(AssetEvent::Modified {
            id: asset_id(value + 1),
        });
    }
    messages.update();
    for value in 0..129u128 {
        messages.write(AssetEvent::Modified {
            id: asset_id(value + 1_000),
        });
    }
    messages.update(); // 双缓冲淘汰第一批，而测试游标从未消费。
    let missed = cursor.missed_messages(&messages);
    assert_eq!(missed, 129);

    let mut index = WorldAssetLifecycleIndex::default();
    assert!(index.record_missed_messages(missed));
    index.finish_event_collection(true);
    assert!(!index.events_caught_up());
    assert_eq!(index.missed_message_count(), 129); // 未知AssetId不能静默恢复或clear。
    let mut placement = ScenePlacementRuntimeState::default();
    assert!(synchronize_placement_message_gate(&index, &mut placement));
    assert!(!placement.world_asset_events_caught_up); // 游标空也不能把候选采用门反写为true。
}

#[test]
fn stable_frame_source_contains_no_world_root_changed_scan() {
    let lifecycle = include_str!("mod.rs");
    let settlement = include_str!("../placement_data/settlement.rs");
    assert!(!settlement.contains(concat!("Changed<", "WorldInstance>")));
    assert!(lifecycle.contains("MessageCursor<AssetEvent<WorldAsset>>"));
    assert!(lifecycle.contains("ApplyDeferred"));
}
