//! 用真实 WorldAsset 写入与 Bevy 事件冲刷验证共享代次屏障。

use super::*;
use bevy::{asset::{AssetEventSystems, AssetPlugin}, ecs::change_detection::DetectChanges,
    world_serialization::{WorldAssetRoot, WorldInstanceReady, WorldSerializationPlugin}};

fn fixture() -> (App, Handle<WorldAsset>, Handle<WorldAsset>, Handle<WorldAsset>) {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default(), WorldSerializationPlugin));
    install_world_assets(&mut app);
    let (source, candidate, other) = {
        let mut assets = app.world_mut().resource_mut::<Assets<WorldAsset>>();
        (assets.add(WorldAsset { world: World::new() }), assets.add(WorldAsset { world: World::new() }),
            assets.add(WorldAsset { world: World::new() }))
    };
    app.update();
    let tick = app.world().get_resource_ref::<Assets<WorldAsset>>().unwrap().last_changed();
    let mut versions = app.world_mut().resource_mut::<WorldAssetVersions>();
    assert!(versions.watch_caught_up(source.id(), tick).is_some());
    assert!(versions.watch_caught_up(candidate.id(), tick).is_some());
    drop(versions);
    (app, source, candidate, other)
}

#[derive(Resource)]
struct ReadyWrite { root: Entity, target: Option<Handle<WorldAsset>>, fired: bool }

fn write_during_ready(event: On<WorldInstanceReady>, mut write: ResMut<ReadyWrite>,
    mut assets: ResMut<Assets<WorldAsset>>) {
    if event.entity != write.root { return; }
    write.fired = true;
    if let Some(target) = &write.target { assets.get_mut(target).unwrap().world.spawn_empty(); }
}

#[test]
fn real_spawner_and_synchronous_ready_writes_preserve_only_matching_world_versions() {
    for case in ["read_only", "source", "candidate", "unrelated"] {
        let (mut app, source, candidate, other) = fixture();
        let initial = app.world().resource::<WorldAssetVersions>().pair(source.id(), candidate.id()).unwrap();
        let root = app.world_mut().spawn(WorldAssetRoot(candidate.clone())).id();
        let target = match case {
            "source" => Some(source.clone()), "candidate" => Some(candidate.clone()),
            "unrelated" => Some(other.clone()), _ => None,
        };
        app.insert_resource(ReadyWrite { root, target, fired: false }).add_observer(write_during_ready);
        app.update(); // 真实 SpawnScene 在 Ready 回调中同步执行 tracked 写入。
        assert!(app.world().resource::<ReadyWrite>().fired, "{case}");
        let tick = app.world().get_resource_ref::<Assets<WorldAsset>>().unwrap().last_changed();
        let versions = app.world().resource::<WorldAssetVersions>();
        let messages = app.world().resource::<Messages<AssetEvent<WorldAsset>>>();
        assert!(versions.caught_up_notified(tick, messages), "{case}");
        let after = versions.pair(source.id(), candidate.id()).unwrap();
        assert_eq!(after.barrier, initial.barrier, "实例化和无关写入不应撤销整组：{case}");
        assert_eq!(after.original != initial.original, case == "source", "{case}");
        assert_eq!(after.candidate != initial.candidate, case == "candidate", "{case}");
    }
}

#[test]
fn late_world_messages_wait_for_collection_and_idle_rotation_preserves_proof() {
    let (mut app, source, candidate, other) = fixture();
    let initial = app.world().resource::<WorldAssetVersions>().pair(source.id(), candidate.id()).unwrap();
    for _ in 0..5 {
        app.update();
        let tick = app.world().get_resource_ref::<Assets<WorldAsset>>().unwrap().last_changed();
        let versions = app.world().resource::<WorldAssetVersions>();
        assert!(versions.caught_up_notified(tick, app.world().resource::<Messages<AssetEvent<WorldAsset>>>()));
        assert_eq!(versions.pair(source.id(), candidate.id()), Some(initial));
    }
    for handle in [&other, &source] {
        // 收口之后的事件不一定改变 Assets tick；必须检查真实消息水位。
        app.world_mut().write_message(AssetEvent::LoadedWithDependencies { id: handle.id() });
        let tick = app.world().get_resource_ref::<Assets<WorldAsset>>().unwrap().last_changed();
        let versions = app.world().resource::<WorldAssetVersions>();
        assert!(!versions.caught_up_notified(tick, app.world().resource::<Messages<AssetEvent<WorldAsset>>>()));
        app.update();
        let versions = app.world().resource::<WorldAssetVersions>();
        let current = versions.pair(source.id(), candidate.id()).unwrap();
        if handle == &other { assert_eq!(current, initial); }
        else {
            assert_ne!(current.original, initial.original);
            assert_eq!(versions.content_pair(source.id(), candidate.id()), Some(initial));
            assert!(versions.dependencies_loaded(source.id()));
        }
    }
}

#[test]
fn lost_world_messages_revoke_existing_proof() {
    let (mut app, source, candidate, _) = fixture();
    let initial = app.world().resource::<WorldAssetVersions>().pair(source.id(), candidate.id()).unwrap();
    app.world_mut().write_message(AssetEvent::Modified { id: source.id() });
    {
        let mut messages = app.world_mut().resource_mut::<Messages<AssetEvent<WorldAsset>>>();
        messages.update();
        messages.update(); // 模拟系统暂停超过双缓冲保留期，不能把丢失消息视为无变化。
    }
    let tick = app.world().get_resource_ref::<Assets<WorldAsset>>().unwrap().last_changed();
    assert!(!app.world().resource::<WorldAssetVersions>().caught_up_notified(tick,
        app.world().resource::<Messages<AssetEvent<WorldAsset>>>()));
    app.update();
    assert_ne!(app.world().resource::<WorldAssetVersions>().pair(source.id(), candidate.id()).unwrap().barrier,
        initial.barrier);
}

#[test]
fn real_world_asset_change_invalidates_only_the_watched_handle() {
    let (mut app, source, candidate, other) = fixture();
    let initial = app.world().resource::<WorldAssetVersions>().pair(source.id(), candidate.id()).unwrap();
    app.world_mut().resource_mut::<Assets<WorldAsset>>().get_mut(&other).unwrap().world.spawn_empty();
    app.update();
    let tick = app.world().get_resource_ref::<Assets<WorldAsset>>().unwrap().last_changed();
    let versions = app.world().resource::<WorldAssetVersions>();
    assert!(versions.caught_up(tick));
    assert_eq!(versions.pair(source.id(), candidate.id()), Some(initial), "无关场景写入不能撤销来源");
    app.world_mut().resource_mut::<Assets<WorldAsset>>().get_mut(&source).unwrap().world.spawn_empty();
    app.update();
    let tick = app.world().get_resource_ref::<Assets<WorldAsset>>().unwrap().last_changed();
    let versions = app.world().resource::<WorldAssetVersions>();
    assert!(versions.caught_up(tick));
    let changed = versions.pair(source.id(), candidate.id()).unwrap();
    assert_ne!(changed.original, initial.original, "同句柄的真实 WorldAsset 修改必须换代");
    assert_eq!(changed.candidate, initial.candidate);
}

#[derive(Resource)]
struct LateWrite { source: Handle<WorldAsset>, enabled: bool }

fn late_write(mut assets: ResMut<Assets<WorldAsset>>, write: Res<LateWrite>) {
    if write.enabled { assets.get_mut(&write.source).unwrap().world.spawn_empty(); }
}

#[test]
fn real_world_asset_write_after_flush_delays_and_invalidates_adoption() {
    let (mut app, source, candidate, _) = fixture();
    let initial = app.world().resource::<WorldAssetVersions>().pair(source.id(), candidate.id()).unwrap();
    app.insert_resource(LateWrite { source: source.clone(), enabled: true })
        .add_systems(PostUpdate, late_write.after(AssetEventSystems).before(world_collect));
    app.update();
    let tick = app.world().get_resource_ref::<Assets<WorldAsset>>().unwrap().last_changed();
    let versions = app.world().resource::<WorldAssetVersions>();
    assert!(!versions.caught_up(tick), "冲刷后真实迟写不能沿用旧票据");
    assert!(versions.pair(source.id(), candidate.id()).is_none());
    app.world_mut().resource_mut::<LateWrite>().enabled = false;
    app.update();
    let tick = app.world().get_resource_ref::<Assets<WorldAsset>>().unwrap().last_changed();
    let versions = app.world().resource::<WorldAssetVersions>();
    assert!(versions.caught_up(tick));
    assert_ne!(versions.pair(source.id(), candidate.id()), Some(initial));
}
