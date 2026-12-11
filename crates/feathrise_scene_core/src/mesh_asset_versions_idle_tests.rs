//! 验证空闲资源收口后同帧登记与迟写；不依赖手工伪造资产版本。

use super::*;
use bevy::asset::{AssetEventSystems, AssetPlugin};

#[derive(Resource)]
struct LateWrite {
    source: Handle<Mesh>,
    group: MeshWatchGroup,
    baseline: Option<MeshGroupVersion>,
    enabled: bool,
    waited: bool,
    invalidated: bool,
}

fn register_after_flush(mut versions: ResMut<MeshAssetVersions>, assets: Res<Assets<Mesh>>,
    mut probe: ResMut<LateWrite>) {
    if probe.baseline.is_none() {
        let group = probe.group;
        let source = probe.source.id();
        probe.baseline = versions.watch_group_caught_up(group, &[source, source, source], assets.last_changed());
    }
}

fn write_after_registration(mut assets: ResMut<Assets<Mesh>>, probe: Res<LateWrite>) {
    if probe.enabled {
        assets.get_mut(&probe.source).unwrap()
            .insert_attribute(Mesh::ATTRIBUTE_POSITION, vec![[4.0, 0.0, 0.0]; 24]);
    }
}

fn check_after_late_write(versions: Res<MeshAssetVersions>, assets: Res<Assets<Mesh>>,
    mut probe: ResMut<LateWrite>) {
    let Some(expected) = probe.baseline else { return; };
    if !versions.caught_up(assets.last_changed()) {
        probe.waited = true;
    } else if versions.group_version(probe.group) != Some(expected) {
        probe.invalidated = true;
    }
}

#[test]
fn idle_flush_separates_old_events_from_a_real_same_frame_late_write() {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default())).init_asset::<Mesh>();
    install(&mut app);
    let source = app.world_mut().resource_mut::<Assets<Mesh>>().add(Cuboid::default());
    // 登记前已有真实 Modified；它属于当前来源，不应变成登记后的迟到写入。
    app.world_mut().resource_mut::<Assets<Mesh>>().get_mut(&source).unwrap()
        .insert_attribute(Mesh::ATTRIBUTE_POSITION, vec![[1.0, 0.0, 0.0]; 24]);
    app.update();
    let assets = app.world().get_resource_ref::<Assets<Mesh>>().unwrap();
    assert!(app.world().resource::<MeshAssetVersions>().caught_up(assets.last_changed()),
        "空闲状态也必须有真实 AssetEventSystems 收口");

    let group = app.world_mut().resource_mut::<MeshAssetVersions>().new_group();
    app.insert_resource(LateWrite { source: source.clone(), group, baseline: None,
        enabled: true, waited: false, invalidated: false })
        .add_systems(PostUpdate, (register_after_flush, write_after_registration, check_after_late_write)
            .chain().after(collect).after(AssetEventSystems));
    app.update(); // 同帧收口、登记别名、真实写入，然后检查必须等待。
    {
        let probe = app.world().resource::<LateWrite>();
        assert!(probe.baseline.is_some());
        assert!(probe.waited, "同帧迟写不能在事件发布前沿用收口票据");
        assert!(!probe.invalidated);
        let versions = app.world().resource::<MeshAssetVersions>();
        assert_eq!(versions.watched[&source.id()].users, 3);
    }
    app.world_mut().resource_mut::<LateWrite>().enabled = false;
    app.update();
    assert!(app.world().resource::<LateWrite>().invalidated,
        "真实 Modified 收口后，登记时冻结的组版本必须失效");
    let mut versions = app.world_mut().resource_mut::<MeshAssetVersions>();
    for _ in 0..3 { versions.unwatch_group(group, source.id()); }
    versions.retire_group(group);
    assert!(!versions.watched.contains_key(&source.id()), "取消必须归还全部别名引用");
}
