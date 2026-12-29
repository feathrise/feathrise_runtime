//! Mesh 与 WorldAsset 共享资产代次及事件收口，保留原 Mesh 系统的公开调度身份。

use bevy::{asset::AssetEvent, ecs::message::Messages, gltf::Gltf, prelude::*, world_serialization::WorldAsset};
#[cfg(test)]
use bevy::ecs::change_detection::DetectChanges;

#[path = "asset_versions_shared.rs"]
mod shared;
pub use shared::{AssetVersions, MeshGroupVersion, MeshVersions, MeshWatchGroup};
#[cfg(test)]
use shared::EVENTS_PER_FRAME;

pub type MeshAssetVersions = AssetVersions<Mesh>;
pub type WorldAssetVersions = AssetVersions<WorldAsset>;
pub type GltfAssetVersions = AssetVersions<Gltf>;

/// 为遵守 Bevy 变更通知的清单类资产安装现有收口。多个场景和实例共用一次 PostUpdate。
pub fn install_notified<A: Asset>(app: &mut App) {
    if !app.is_plugin_added::<NotifiedAssetVersions<A>>() {
        app.add_plugins(NotifiedAssetVersions::<A>(std::marker::PhantomData));
    }
}

struct NotifiedAssetVersions<A>(std::marker::PhantomData<A>);

impl<A: Asset> Plugin for NotifiedAssetVersions<A> {
    fn build(&self, app: &mut App) {
        use bevy::asset::AssetEventSystems;
        let present = |assets: Option<Res<Assets<A>>>, events: Option<Res<Messages<AssetEvent<A>>>>| {
            assets.is_some() && events.is_some()
        };
        app.init_resource::<AssetVersions<A>>()
            .add_systems(PostUpdate, shared::before_flush::<A>.before(AssetEventSystems).run_if(present))
            .add_systems(PostUpdate, collect_notified::<A>.after(AssetEventSystems).run_if(present));
    }
}

fn collect_notified<A: Asset>(versions: ResMut<AssetVersions<A>>, assets: Res<Assets<A>>,
    messages: Res<Messages<AssetEvent<A>>>, events: MessageReader<AssetEvent<A>>) {
    shared::collect(versions, assets, messages, events, true);
}

/// 场景和编辑器只安装一次同一事件屏障；原有 Mesh 系统身份不变。
pub fn install(app: &mut App) {
    if !app.is_plugin_added::<MeshAssetVersionsPlugin>() { app.add_plugins(MeshAssetVersionsPlugin); }
}

struct MeshAssetVersionsPlugin;

impl Plugin for MeshAssetVersionsPlugin {
    fn build(&self, app: &mut App) {
        use bevy::asset::AssetEventSystems;
        app.init_resource::<MeshAssetVersions>()
            .add_systems(PostUpdate, before_flush.before(AssetEventSystems).run_if(has_mesh_resources))
            .add_systems(PostUpdate, collect.after(AssetEventSystems).run_if(has_mesh_resources));
    }
}

fn has_mesh_resources(meshes: Option<Res<Assets<Mesh>>>, events: Option<Res<Messages<AssetEvent<Mesh>>>>) -> bool {
    meshes.is_some() && events.is_some()
}

pub fn before_flush(versions: ResMut<MeshAssetVersions>, meshes: Res<Assets<Mesh>>,
    events: Res<Messages<AssetEvent<Mesh>>>) {
    shared::before_flush(versions, meshes, events);
}

pub fn collect(versions: ResMut<MeshAssetVersions>, meshes: Res<Assets<Mesh>>,
    messages: Res<Messages<AssetEvent<Mesh>>>, events: MessageReader<AssetEvent<Mesh>>) {
    shared::collect(versions, meshes, messages, events, false);
}

/// 显示文档候选与网格比较使用同一收口算法，各资产类型独立跟踪事件和在途句柄。
pub fn install_world_assets(app: &mut App) {
    if !app.is_plugin_added::<WorldAssetVersionsPlugin>() { app.add_plugins(WorldAssetVersionsPlugin); }
}

struct WorldAssetVersionsPlugin;

impl Plugin for WorldAssetVersionsPlugin {
    fn build(&self, app: &mut App) {
        use bevy::asset::AssetEventSystems;
        app.init_resource::<WorldAssetVersions>()
            .add_systems(PostUpdate, world_before_flush.before(AssetEventSystems).run_if(has_world_resources))
            .add_systems(PostUpdate, world_collect.after(AssetEventSystems).run_if(has_world_resources));
    }
}

fn has_world_resources(assets: Option<Res<Assets<WorldAsset>>>,
    events: Option<Res<Messages<AssetEvent<WorldAsset>>>>) -> bool {
    assets.is_some() && events.is_some()
}

pub fn world_before_flush(versions: ResMut<WorldAssetVersions>, assets: Res<Assets<WorldAsset>>,
    events: Res<Messages<AssetEvent<WorldAsset>>>) {
    shared::before_flush(versions, assets, events);
}

pub fn world_collect(versions: ResMut<WorldAssetVersions>, assets: Res<Assets<WorldAsset>>,
    messages: Res<Messages<AssetEvent<WorldAsset>>>, events: MessageReader<AssetEvent<WorldAsset>>) {
    shared::collect(versions, assets, messages, events, true);
}

/// GLTF 根句柄也使用同一收口核；源文件在画面采用前的迟到通知不能被遗漏。
pub fn install_gltf_assets(app: &mut App) {
    if !app.is_plugin_added::<GltfAssetVersionsPlugin>() { app.add_plugins(GltfAssetVersionsPlugin); }
}

struct GltfAssetVersionsPlugin;

impl Plugin for GltfAssetVersionsPlugin {
    fn build(&self, app: &mut App) {
        use bevy::asset::AssetEventSystems;
        app.init_resource::<GltfAssetVersions>()
            .add_systems(PostUpdate, gltf_before_flush.before(AssetEventSystems).run_if(has_gltf_resources))
            .add_systems(PostUpdate, gltf_collect.after(AssetEventSystems).run_if(has_gltf_resources));
    }
}

fn has_gltf_resources(assets: Option<Res<Assets<Gltf>>>, events: Option<Res<Messages<AssetEvent<Gltf>>>>) -> bool {
    assets.is_some() && events.is_some()
}

fn gltf_before_flush(versions: ResMut<GltfAssetVersions>, assets: Res<Assets<Gltf>>,
    events: Res<Messages<AssetEvent<Gltf>>>) {
    shared::before_flush(versions, assets, events);
}

/// 发布画面须排在 GLTF、WorldAsset 和 Mesh 的真实事件收口之后。
pub fn gltf_collect(versions: ResMut<GltfAssetVersions>, assets: Res<Assets<Gltf>>,
    messages: Res<Messages<AssetEvent<Gltf>>>, events: MessageReader<AssetEvent<Gltf>>) {
    shared::collect(versions, assets, messages, events, true);
}
#[cfg(test)]
#[path = "mesh_asset_versions_backlog_tests.rs"]
mod backlog_tests;
#[cfg(test)]
#[path = "mesh_asset_versions_idle_tests.rs"]
mod idle_tests;
#[cfg(test)]
#[path = "mesh_asset_versions_world_tests.rs"]
mod world_tests;
#[cfg(test)]
#[path = "mesh_asset_versions_load_tests.rs"]
mod load_tests;
#[cfg(test)]
#[path = "mesh_asset_versions_gltf_tests.rs"]
mod gltf_tests;
#[cfg(test)]
#[path = "mesh_asset_versions_handshake_tests.rs"]
mod handshake_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Resource)]
    struct ScheduledMeshWrite { mesh: Handle<Mesh>, enabled: bool }

    fn write_scheduled_mesh(mut meshes: ResMut<Assets<Mesh>>, write: Res<ScheduledMeshWrite>) {
        if write.enabled {
            meshes.get_mut(&write.mesh).unwrap().insert_attribute(
                Mesh::ATTRIBUTE_POSITION, vec![[2.0, 0.0, 0.0]; 24]);
        }
    }

    fn real_asset_app() -> (App, Handle<Mesh>, Handle<Mesh>) {
        use bevy::asset::{AssetEventSystems, AssetPlugin};
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default())).init_asset::<Mesh>()
            .init_resource::<MeshAssetVersions>()
            .add_systems(PostUpdate, before_flush.before(AssetEventSystems))
            .add_systems(PostUpdate, collect.after(AssetEventSystems));
        let mut meshes = app.world_mut().resource_mut::<Assets<Mesh>>();
        let watched = meshes.add(Mesh::from(Cuboid::default()));
        let other = meshes.add(Mesh::from(Cuboid::default()));
        drop(meshes);
        app.world_mut().resource_mut::<MeshAssetVersions>().watch(watched.id());
        (app, watched, other)
    }

    #[test]
    fn shared_install_is_idempotent_and_rewatch_requires_a_new_flush() {
        use bevy::asset::AssetPlugin;
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default())).init_asset::<Mesh>();
        install(&mut app);
        install(&mut app);
        let mesh = app.world_mut().resource_mut::<Assets<Mesh>>().add(Mesh::from(Cuboid::default()));
        app.update(); // 空闲时仍完成 O(1) 收口；普通 watch 继续要求新一帧验证。
        app.world_mut().resource_mut::<MeshAssetVersions>().watch(mesh.id());
        assert!(app.world().resource::<MeshAssetVersions>().pair(mesh.id(), mesh.id()).is_none());
        app.update();
        let first = app.world().resource::<MeshAssetVersions>().pair(mesh.id(), mesh.id()).unwrap();
        app.world_mut().resource_mut::<MeshAssetVersions>().unwatch(mesh.id());
        app.update();
        app.world_mut().resource_mut::<MeshAssetVersions>().watch(mesh.id());
        assert!(app.world().resource::<MeshAssetVersions>().pair(mesh.id(), mesh.id()).is_none());
        app.update();
        let second = app.world().resource::<MeshAssetVersions>().pair(mesh.id(), mesh.id()).unwrap();
        assert_ne!(first.original, second.original);
    }

    #[test]
    fn shared_install_waits_safely_for_mesh_resources() {
        let mut app = App::new();
        install(&mut app);
        app.update(); // 最小宿主未安装 Mesh 资产时不能因空闲心跳触发系统参数错误。
        assert!(app.world().resource::<MeshAssetVersions>().watched.is_empty());
    }

    #[test]
    fn real_asset_flush_tracks_unrelated_mesh_writes_without_revoking_watched_mesh() {
        use bevy::asset::AssetEventSystems;
        let (mut app, watched, other) = real_asset_app();
        app.insert_resource(ScheduledMeshWrite { mesh: other, enabled: true })
            .add_systems(PostUpdate, write_scheduled_mesh.after(before_flush).before(AssetEventSystems));
        app.update();
        let initial = app.world().resource::<MeshAssetVersions>().pair(watched.id(), watched.id()).unwrap();
        for _ in 0..3 {
            app.update();
            let meshes = app.world().get_resource_ref::<Assets<Mesh>>().unwrap();
            let versions = app.world().resource::<MeshAssetVersions>();
            assert!(versions.caught_up(meshes.last_changed()));
            assert_eq!(versions.pair(watched.id(), watched.id()), Some(initial));
        }
    }

    #[test]
    fn real_asset_flush_rejects_late_write_then_publishes_its_version() {
        use bevy::asset::AssetEventSystems;
        let (mut app, watched, _) = real_asset_app();
        app.insert_resource(ScheduledMeshWrite { mesh: watched.clone(), enabled: false })
            .add_systems(PostUpdate, write_scheduled_mesh.after(AssetEventSystems).before(collect));
        app.update();
        let original = app.world().resource::<MeshAssetVersions>().pair(watched.id(), watched.id()).unwrap();

        app.world_mut().resource_mut::<ScheduledMeshWrite>().enabled = true;
        app.update();
        let meshes = app.world().get_resource_ref::<Assets<Mesh>>().unwrap();
        let versions = app.world().resource::<MeshAssetVersions>();
        assert!(!versions.caught_up(meshes.last_changed()));
        assert!(versions.pair(watched.id(), watched.id()).is_none());

        app.world_mut().resource_mut::<ScheduledMeshWrite>().enabled = false;
        app.update();
        let meshes = app.world().get_resource_ref::<Assets<Mesh>>().unwrap();
        let versions = app.world().resource::<MeshAssetVersions>();
        assert!(versions.caught_up(meshes.last_changed()));
        let current = versions.pair(watched.id(), watched.id()).unwrap();
        assert_ne!(current.original, original.original);
        assert_ne!(current.barrier, original.barrier);
    }

    #[test]
    fn real_retired_mesh_removal_does_not_revoke_another_source_group() {
        let (mut app, source, retired) = real_asset_app();
        app.update();
        let (active, other) = {
            let mut versions = app.world_mut().resource_mut::<MeshAssetVersions>();
            let active = versions.new_group();
            let other = versions.new_group();
            versions.watch_group(active, source.id());
            versions.watch_group(other, retired.id());
            (active, other)
        };
        let versions = app.world().resource::<MeshAssetVersions>();
        let active_before = versions.group_version(active).unwrap();
        let other_before = versions.group_version(other).unwrap();
        assert!(app.world_mut().resource_mut::<Assets<Mesh>>().remove(retired.id()).is_some());
        app.update(); // 使用真正的 AssetEventSystems 收口 Removed，而不是直接修改代次。
        let versions = app.world().resource::<MeshAssetVersions>();
        assert_eq!(versions.group_version(active), Some(active_before));
        assert_ne!(versions.group_version(other), Some(other_before));
        assert!(versions.caught_up(app.world().get_resource_ref::<Assets<Mesh>>().unwrap().last_changed()));

        app.world_mut().resource_mut::<Assets<Mesh>>().get_mut(&source).unwrap()
            .insert_attribute(Mesh::ATTRIBUTE_POSITION, vec![[3.0, 0.0, 0.0]; 24]);
        app.update();
        assert_ne!(app.world().resource::<MeshAssetVersions>().group_version(active), Some(active_before));
    }

    fn fixture() -> (App, Handle<Mesh>, Handle<Mesh>, Handle<Mesh>) {
        let mut app = App::new();
        app.init_resource::<Assets<Mesh>>().init_resource::<MeshAssetVersions>()
            .add_message::<AssetEvent<Mesh>>().add_systems(Update, (before_flush, collect).chain());
        let (a, b, other) = {
            let assets = app.world().resource::<Assets<Mesh>>();
            (assets.reserve_handle(), assets.reserve_handle(), assets.reserve_handle())
        };
        let mut versions = app.world_mut().resource_mut::<MeshAssetVersions>();
        versions.watch(a.id()); versions.watch(b.id());
        drop(versions);
        app.update();
        (app, a, b, other)
    }

    #[test]
    fn only_watched_mesh_events_change_the_pair_version() {
        let (mut app, a, b, other) = fixture();
        let original = app.world().resource::<MeshAssetVersions>().pair(a.id(), b.id()).unwrap();
        app.world_mut().write_message(AssetEvent::Modified { id: other.id() });
        app.update();
        assert_eq!(app.world().resource::<MeshAssetVersions>().pair(a.id(), b.id()), Some(original));
        app.world_mut().write_message(AssetEvent::Modified { id: b.id() });
        app.update();
        let changed = app.world().resource::<MeshAssetVersions>().pair(a.id(), b.id()).unwrap();
        assert_eq!(changed.original, original.original);
        assert_ne!(changed.candidate, original.candidate);
    }

    #[test]
    fn group_versions_isolate_retired_candidates_and_track_shared_sources() {
        let (mut app, a, b, other) = fixture();
        let (first, second) = {
            let mut versions = app.world_mut().resource_mut::<MeshAssetVersions>();
            let first = versions.new_group();
            let second = versions.new_group();
            versions.watch_group(first, a.id());
            versions.watch_group(first, b.id());
            versions.watch_group(second, other.id());
            versions.watch(other.id()); // 模拟独立候选仍持有同一监听。
            (first, second)
        };
        let versions = app.world().resource::<MeshAssetVersions>();
        let original = versions.pair(a.id(), b.id()).unwrap();
        let first_before = versions.group_version(first).unwrap();
        let second_before = versions.group_version(second).unwrap();

        // 其他候选的 Unused/Removed 不能撤销当前任务，但它所属组必须失效。
        app.world_mut().write_message(AssetEvent::Unused { id: other.id() });
        app.world_mut().write_message(AssetEvent::Removed { id: other.id() });
        app.update();
        let versions = app.world().resource::<MeshAssetVersions>();
        assert_eq!(versions.pair(a.id(), b.id()), Some(original));
        assert_eq!(versions.group_version(first), Some(first_before));
        assert_ne!(versions.group_version(second), Some(second_before));

        // 同组早期图元变化必须撤销整组，即使当前比较的是另一图元。
        let second_before = versions.group_version(second).unwrap();
        app.world_mut().write_message(AssetEvent::Modified { id: a.id() });
        app.update();
        let versions = app.world().resource::<MeshAssetVersions>();
        assert_ne!(versions.group_version(first), Some(first_before));
        assert_eq!(versions.group_version(second), Some(second_before));

        // 两组真实共享的句柄发生变化时，两者都要失效；重复登记按引用数归还。
        let first_before = versions.group_version(first).unwrap();
        let second_before = versions.group_version(second).unwrap();
        app.world_mut().resource_mut::<MeshAssetVersions>().watch_group(second, a.id());
        app.world_mut().resource_mut::<MeshAssetVersions>().watch_group(second, a.id());
        app.world_mut().resource_mut::<MeshAssetVersions>().unwatch_group(second, a.id());
        app.world_mut().write_message(AssetEvent::Modified { id: a.id() });
        app.update();
        let versions = app.world().resource::<MeshAssetVersions>();
        assert_ne!(versions.group_version(first), Some(first_before));
        assert_ne!(versions.group_version(second), Some(second_before));

        // 当前显示网格替换后，释放旧显示引用；其迟到回收不影响该来源组。
        let mut versions = app.world_mut().resource_mut::<MeshAssetVersions>();
        versions.unwatch_group(second, a.id());
        let second_before = versions.group_version(second).unwrap();
        drop(versions);
        app.world_mut().write_message(AssetEvent::Removed { id: a.id() });
        app.update();
        assert_eq!(app.world().resource::<MeshAssetVersions>().group_version(second), Some(second_before));
        let mut versions = app.world_mut().resource_mut::<MeshAssetVersions>();
        versions.unwatch_group(first, a.id());
        versions.unwatch_group(first, b.id());
        versions.unwatch_group(second, other.id());
        versions.retire_group(first);
        versions.retire_group(second);
        versions.unwatch(other.id());
    }

    #[test]
    fn event_backlog_blocks_new_proofs_and_revokes_old_ones() {
        let (mut app, a, b, other) = fixture();
        let original = app.world().resource::<MeshAssetVersions>().pair(a.id(), b.id()).unwrap();
        let group = app.world_mut().resource_mut::<MeshAssetVersions>().new_group();
        app.world_mut().resource_mut::<MeshAssetVersions>().watch_group(group, a.id());
        let group_before = app.world().resource::<MeshAssetVersions>().group_version(group).unwrap();
        for _ in 0..(EVENTS_PER_FRAME + 1) {
            app.world_mut().write_message(AssetEvent::Modified { id: other.id() });
        }
        app.update();
        assert_eq!(app.world().resource::<MeshAssetVersions>().pair(a.id(), b.id()), None);
        app.update();
        let next = app.world().resource::<MeshAssetVersions>().pair(a.id(), b.id()).unwrap();
        assert_ne!(next.barrier, original.barrier);
        assert_ne!(app.world().resource::<MeshAssetVersions>().group_version(group), Some(group_before));
    }

    #[test]
    fn released_and_reused_handle_never_reuses_old_version() {
        let (mut app, a, b, _) = fixture();
        let original = app.world().resource::<MeshAssetVersions>().pair(a.id(), b.id()).unwrap();
        let mut versions = app.world_mut().resource_mut::<MeshAssetVersions>();
        versions.unwatch(a.id()); versions.watch(a.id());
        assert_ne!(versions.pair(a.id(), b.id()).unwrap().original, original.original);
    }

    #[test]
    fn write_after_event_barrier_delays_adoption() {
        let (mut app, _, _, _) = fixture();
        app.update();
        let tick = app.world().get_resource_ref::<Assets<Mesh>>().unwrap().last_changed();
        assert!(app.world().resource::<MeshAssetVersions>().caught_up(tick));
        app.world_mut().increment_change_tick();
        app.world_mut().resource_mut::<Assets<Mesh>>().add(Mesh::from(Cuboid::default()));
        let tick = app.world().get_resource_ref::<Assets<Mesh>>().unwrap().last_changed();
        assert!(!app.world().resource::<MeshAssetVersions>().caught_up(tick));
        app.update();
        let tick = app.world().get_resource_ref::<Assets<Mesh>>().unwrap().last_changed();
        assert!(app.world().resource::<MeshAssetVersions>().caught_up(tick));
    }

    #[test]
    fn write_between_flush_and_collection_cannot_be_acknowledged() {
        #[derive(Resource)]
        struct Enabled(bool);
        fn simulated_flush(mut meshes: ResMut<Assets<Mesh>>, mut events: MessageWriter<AssetEvent<Mesh>>,
            enabled: Res<Enabled>) {
            if enabled.0 {
                let handle = meshes.add(Mesh::from(Cuboid::default()));
                events.write(AssetEvent::Added { id: handle.id() });
            }
        }
        fn late_write(mut meshes: ResMut<Assets<Mesh>>, enabled: Res<Enabled>) {
            if enabled.0 { meshes.add(Mesh::from(Cuboid::default())); }
        }
        let mut app = App::new();
        app.init_resource::<Assets<Mesh>>().init_resource::<MeshAssetVersions>()
            .insert_resource(Enabled(true)).add_message::<AssetEvent<Mesh>>()
            .add_systems(Update, (before_flush, simulated_flush, late_write, collect).chain());
        app.update();
        let tick = app.world().get_resource_ref::<Assets<Mesh>>().unwrap().last_changed();
        assert!(!app.world().resource::<MeshAssetVersions>().caught_up(tick));
        app.world_mut().resource_mut::<Enabled>().0 = false;
        app.update();
        let tick = app.world().get_resource_ref::<Assets<Mesh>>().unwrap().last_changed();
        assert!(app.world().resource::<MeshAssetVersions>().caught_up(tick));
    }
}
