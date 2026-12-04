//! 只同步已采用且继承可见的作者风盒。隐藏候选、停放分区和删掉的根不进入新风场。

use bevy::prelude::*;
use feathrise_environment::vegetation::wind::{LocalWindField, WindBox};
use feathrise_scene_content::LocalWindZone;

use super::super::placement_data::ScenePlacementInstance;

pub(super) fn sync_local_wind_zones(
    mut field: ResMut<LocalWindField>,
    mut removed: RemovedComponents<LocalWindZone>,
    zones: Query<
        (
            Entity,
            &LocalWindZone,
            &GlobalTransform,
            &InheritedVisibility,
            Option<&ScenePlacementInstance>,
        ),
        Or<(
            Changed<LocalWindZone>,
            Changed<GlobalTransform>,
            Changed<InheritedVisibility>,
            Changed<ScenePlacementInstance>,
        )>,
    >,
) {
    for entity in removed.read() {
        field.set_box(entity, None);
    }
    for (entity, zone, transform, visibility, placement) in &zones {
        // 原子采用会放开候选父级可见性，这个变化随可见性传播到风盒根。
        let active = visibility.get() && placement.is_none_or(ScenePlacementInstance::is_active);
        field.set_box(
            entity,
            active.then_some(WindBox {
                transform: *transform,
                strength: zone.strength,
                edge_fade: zone.edge_fade,
            }),
        );
    }
}

#[cfg(feature = "test_panel")]
impl ScenePlacementInstance {
    /// 检查正式可见根及其完整风场修订已采用，与编辑器的保存和重开验收共用。
    pub fn has_adopted_wind_zone(&self, world: &World, entity: Entity) -> bool {
        let (Some(zone), Some(transform), Some(visibility), Some(field)) = (
            world.get::<LocalWindZone>(entity),
            world.get::<GlobalTransform>(entity),
            world.get::<InheritedVisibility>(entity),
            world.get_resource::<LocalWindField>(),
        ) else {
            return false;
        };
        self.is_active()
            && visibility.get()
            && field.has_adopted_box(
                entity,
                WindBox {
                    transform: *transform,
                    strength: zone.strength,
                    edge_fade: zone.edge_fade,
                },
            )
    }
}
