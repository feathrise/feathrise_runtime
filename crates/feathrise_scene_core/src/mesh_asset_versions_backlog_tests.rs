//! 使用真实资产事件与消息双缓冲，验证积压被淘汰后旧来源凭据仍然失效。

use super::*;
use bevy::{
    asset::{AssetEventSystems, AssetPlugin},
    ecs::message::{MessageRegistry, ShouldUpdateMessages},
};

#[derive(Resource)]
struct Burst {
    source: Handle<Mesh>,
    unrelated: Handle<Mesh>,
    enabled: bool,
}

#[derive(Resource, Default)]
struct ObservedSourceModification(bool);

fn emit_burst(mut assets: ResMut<Assets<Mesh>>, burst: Res<Burst>,
    mut events: MessageWriter<AssetEvent<Mesh>>) {
    if !burst.enabled { return; }
    for _ in 0..EVENTS_PER_FRAME * 4 {
        events.write(AssetEvent::Modified { id: burst.unrelated.id() });
    }
    // 实际修改排在无关消息之后，由 Bevy 的资产系统在 PostUpdate 发出。
    assets.get_mut(&burst.source).unwrap()
        .insert_attribute(Mesh::ATTRIBUTE_POSITION, vec![[3.0, 0.0, 0.0]; 24]);
}

fn observe_actual_source(mut events: MessageReader<AssetEvent<Mesh>>, burst: Res<Burst>,
    mut observed: ResMut<ObservedSourceModification>) {
    if events.read().any(|event| matches!(event, AssetEvent::Modified { id } if *id == burst.source.id())) {
        observed.0 = true;
    }
}

fn update_with_message_rotation(app: &mut App) {
    // 模拟真实应用的固定时钟已经触发消息换代，仍由 Bevy 正式系统执行双缓冲回收。
    app.world_mut().resource_mut::<MessageRegistry>().should_update = ShouldUpdateMessages::Always;
    app.update();
}

#[test]
fn expired_asset_event_cannot_revive_a_pre_backlog_mesh_proof() {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default())).init_asset::<Mesh>();
    install(&mut app);
    let (source, unrelated) = {
        let mut assets = app.world_mut().resource_mut::<Assets<Mesh>>();
        (assets.add(Mesh::from(Cuboid::default())), assets.add(Mesh::from(Cuboid::default())))
    };
    app.insert_resource(Burst { source: source.clone(), unrelated, enabled: false })
        .init_resource::<ObservedSourceModification>()
        .add_systems(Update, emit_burst)
        .add_systems(PostUpdate, observe_actual_source.after(AssetEventSystems).before(collect));
    let group = {
        let mut versions = app.world_mut().resource_mut::<MeshAssetVersions>();
        let group = versions.new_group();
        versions.watch_group(group, source.id());
        group
    };
    update_with_message_rotation(&mut app);
    let (old, old_group) = {
        let versions = app.world().resource::<MeshAssetVersions>();
        (versions.pair(source.id(), source.id()).unwrap(), versions.group_version(group).unwrap())
    };

    app.world_mut().resource_mut::<Burst>().enabled = true;
    update_with_message_rotation(&mut app);
    app.world_mut().resource_mut::<Burst>().enabled = false;
    assert!(app.world().resource::<ObservedSourceModification>().0,
        "必须先由独立读者证明真实来源 Modified 已经产生");
    assert!(app.world().resource::<MeshAssetVersions>().pair(source.id(), source.id()).is_none());

    for _ in 0..4 { update_with_message_rotation(&mut app); }
    let versions = app.world().resource::<MeshAssetVersions>();
    let after = versions.pair(source.id(), source.id()).expect("消息清理后可以重新核验来源");
    assert_eq!(after.original, old.original, "目标消息应在读到之前被双缓冲淘汰");
    assert_ne!(after.barrier, old.barrier, "积压开始时必须撤销旧票据");
    assert_ne!(after, old, "不能把未读到的目标修改当作旧证明仍有效");
    assert_ne!(versions.group_version(group), Some(old_group));
    let assets = app.world().resource::<Assets<Mesh>>();
    let Some(bevy::mesh::VertexAttributeValues::Float32x3(positions)) =
        assets.get(&source).unwrap().attribute(Mesh::ATTRIBUTE_POSITION)
    else { panic!("夹具来源缺少位置属性"); };
    assert_eq!(positions[0], [3.0, 0.0, 0.0], "重新认领必须面向实际新来源");
}
