//! 每个响应各有一张双向过滤表。实体形状承托阻挡对象，同形状的零密度传感器只报告感应对象。
use avian3d::prelude::*;
use bevy::prelude::*;
use feathrise_scene_content::{CollisionCatalog, CollisionLayerId};
use std::collections::BTreeMap;
use std::ops::Bound::{Excluded, Unbounded};

/// 感应事件的 collider 指向感应子实体，玩法可由此取回原碰撞体。
#[derive(Component, Clone, Copy)]
pub struct CollisionSensorOwner(pub Entity);

#[derive(Resource, Default)]
struct Bindings {
    // 目录变更按已有碰撞体增量采用；普通帧只处理新建、换形状和显隐的实体。
    owners: BTreeMap<Entity, Option<Entity>>,
    resuming: bool,
    cursor: Option<Entity>,
    masks: BTreeMap<CollisionLayerId, (u32, u32, u32)>,
}

pub(crate) fn install(app: &mut App) {
    app.init_resource::<CollisionCatalog>()
        .init_resource::<Bindings>()
        .add_systems(PreUpdate, sync_layers);
}

type ShapeChanges = Or<(
    Changed<Collider>,
    Changed<CollisionLayerId>,
    Added<ColliderDisabled>,
)>;

fn sync_layers(
    mut commands: Commands,
    catalog: Res<CollisionCatalog>,
    mut bindings: ResMut<Bindings>,
    changed: Query<Entity, (With<Collider>, Without<CollisionSensorOwner>, ShapeChanges)>,
    shapes: Query<
        (
            &Collider,
            Option<&CollisionLayerId>,
            Option<&CollisionLayers>,
            Has<ColliderDisabled>,
        ),
        Without<CollisionSensorOwner>,
    >,
    mut enabled: RemovedComponents<ColliderDisabled>,
    mut removed: RemovedComponents<Collider>,
) {
    for owner in removed.read() {
        if let Some(Some(sensor)) = bindings.owners.remove(&owner) {
            commands.entity(sensor).try_despawn();
        }
    }
    if catalog.is_changed() {
        bindings.masks = catalog
            .layers
            .iter()
            .filter_map(|l| Some((l.id, catalog.masks(l.id)?)))
            .collect();
        bindings.resuming = true;
        bindings.cursor = None;
    }
    // 大场景的全局规则变更分帧。每个对象的阻挡和感应在同一命令批中替换。
    let mut pending = Vec::new();
    if bindings.resuming {
        let start = bindings.cursor.map_or(Unbounded, Excluded);
        pending.extend(
            bindings
                .owners
                .range((start, Unbounded))
                .map(|(&e, _)| e)
                .take(128),
        );
        bindings.cursor = pending.last().copied();
        bindings.resuming = pending.len() == 128;
    }
    pending.extend(changed.iter());
    pending.extend(enabled.read());
    pending.sort_unstable();
    pending.dedup();
    for owner in pending {
        let Ok((collider, named, previous, disabled)) = shapes.get(owner) else {
            continue;
        };
        let id = if let Some(id) = named {
            *id
        } else {
            let layers = previous.copied().unwrap_or_default();
            // 默认世界和工程登记的代码来源可从既有单层入口接入；调试用空层和第三方自定义过滤保持独立。
            let layer = catalog.layers.iter().find(|l| {
                layers.memberships.0 == 1u32 << l.slot
                    && (if l.id.is_world() {
                        layers == CollisionLayers::DEFAULT
                    } else {
                        l.source.is_some()
                    })
            });
            let Some(layer) = layer else {
                continue;
            };
            commands.entity(owner).insert(layer.id);
            layer.id
        };
        let (member, block, sense) = bindings.masks.get(&id).copied().unwrap_or_default();
        let solid = CollisionLayers::from_bits(member, block);
        if previous.copied() != Some(solid) {
            commands.entity(owner).insert(solid);
        }
        let sensor = bindings.owners.entry(owner).or_default();
        if sense == 0 || disabled {
            if let Some(old) = sensor.take() {
                commands.entity(old).try_despawn();
            }
        } else {
            let layers = CollisionLayers::from_bits(member, sense);
            // 双方都同意“感应”才会形成 sensor-sensor 配对；不会另产生一对实体接触。
            if let Some(old) = *sensor {
                commands.entity(old).try_insert((collider.clone(), layers));
            } else {
                *sensor = Some(
                    commands
                        .spawn((
                            CollisionSensorOwner(owner),
                            ChildOf(owner),
                            Transform::IDENTITY,
                            collider.clone(),
                            Sensor,
                            ColliderDensity(0.0),
                            CollisionEventsEnabled,
                            layers,
                        ))
                        .id(),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use feathrise_scene_content::CollisionResponse;

    #[test]
    fn collision_layers_block_the_floor_and_sense_through_a_second_shape() {
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            AssetPlugin::default(),
            TransformPlugin,
            bevy::mesh::MeshPlugin,
            PhysicsPlugins::default(),
        ));
        install(&mut app);
        app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
            std::time::Duration::from_secs_f64(1.0 / 60.0),
        ));
        let mut table = CollisionCatalog::default();
        let player = table.add("玩家").unwrap();
        let loot = table.add("掉落物").unwrap();
        table
            .set_response(player, CollisionLayerId::WORLD, CollisionResponse::Block)
            .unwrap();
        table
            .set_response(player, loot, CollisionResponse::Sense)
            .unwrap();
        app.insert_resource(table);
        app.finish();
        let body = app
            .world_mut()
            .spawn((
                RigidBody::Dynamic,
                player,
                Collider::sphere(0.25),
                Transform::from_xyz(0., 3., 0.),
            ))
            .id();
        app.world_mut().spawn((
            RigidBody::Static,
            Collider::cuboid(5., 0.2, 5.),
            Transform::from_xyz(0., -0.1, 0.),
        ));
        let trigger = app
            .world_mut()
            .spawn((
                RigidBody::Static,
                loot,
                Collider::cuboid(2., 0.4, 2.),
                Transform::from_xyz(0., 1.5, 0.),
            ))
            .id();
        let mut starts = bevy::ecs::message::MessageCursor::<CollisionStart>::default();
        let mut ends = bevy::ecs::message::MessageCursor::<CollisionEnd>::default();
        let (mut entered, mut exited) = (false, false);
        for _ in 0..120 {
            app.update();
            let world = app.world();
            let owners = |a, b| {
                let pair = [a, b].map(|e| world.get::<CollisionSensorOwner>(e).map(|o| o.0));
                pair.contains(&Some(body)) && pair.contains(&Some(trigger))
            };
            entered |= starts
                .read(world.resource())
                .any(|e| owners(e.collider1, e.collider2));
            exited |= ends
                .read(world.resource())
                .any(|e| owners(e.collider1, e.collider2));
        }
        assert!(
            entered && exited,
            "同一物体穿过感应区应产生一对进入/离开事件"
        );
        let y = app.world().get::<Position>(body).unwrap().y;
        assert!(
            (y - 0.25).abs() < 0.07,
            "穿过感应区后地面仍应承托玩家，实际高度 {y}"
        );
    }
}
