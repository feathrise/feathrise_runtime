use super::*;
use feathrise_scene_content::{SceneId, ScenePlacementRecord};
use serde_json::json;

#[derive(Reflect, Default, PartialEq, Debug)]
enum Lock {
    #[default]
    Open,
    Key,
}

#[derive(Reflect, Default)]
#[reflect(Default)]
struct Reward {
    coins: u32,
    item: EditorAssetPath,
}

#[derive(Component, Reflect, Default)]
#[reflect(Component)]
struct TreasureChest {
    locked: bool,
    label: String,
    offset: Vec3,
    color: Color,
    lock: Lock,
    target: EditorPlacementId,
    rewards: Vec<Reward>,
    counts: Vec<u16>,
    #[reflect(ignore)]
    opened: bool,
}

fn record() -> ScenePlacementRecord {
    serde_json::from_value(json!({
        "id":"chest-a", "asset_path":"models/chest.glb", "translation":[0,0,0],
        "yaw_degrees":0,"scale":[1,1,1],
        "editor":{"components":{"example.chest":{
            "label":"宝箱", "locked":true, "offset":{"x":2.5}, "lock":"Key",
            "target":"door", "rewards":[{"coins":5,"item":"icons/gold.png"}],
            "counts":[0,65535], "future":42
        }}}
    }))
    .unwrap()
}

#[test]
fn registered_fields_round_trip_and_spawn_once_per_active_placement() {
    let mut app = App::new();
    app.register_editor_component_as::<TreasureChest>("example.chest");
    let bytes = serde_json::to_vec(app.world().resource::<ComponentCatalog>()).unwrap();
    let catalog: ComponentCatalog = serde_json::from_slice(&bytes).unwrap();
    assert!(catalog.0["example.chest"].default.get("opened").is_none());
    let map = SceneId("scene".into());
    let mut object = record();
    let root = ScenePlacementInstance::new(&map, &object);
    let entity = app
        .world_mut()
        .spawn((root.clone(), PlacementPendingInstance))
        .id();
    app.world_mut().flush();
    assert!(app.world().get::<TreasureChest>(entity).is_none());
    app.world_mut()
        .entity_mut(entity)
        .remove::<PlacementPendingInstance>();
    app.world_mut().flush();
    let chest = app.world().get::<TreasureChest>(entity).unwrap();
    assert!(chest.locked);
    assert_eq!(chest.lock, Lock::Key);
    assert_eq!(chest.label, "宝箱");
    assert_eq!(chest.offset, Vec3::new(2.5, 0.0, 0.0));
    assert_eq!(chest.target.0, "door");
    assert_eq!(chest.counts, [0, 65535]);
    assert_eq!(chest.rewards[0].coins, 5);
    assert_eq!(chest.rewards[0].item.0, "icons/gold.png");
    app.world_mut().get_mut::<TreasureChest>(entity).unwrap().opened = true;
    app.world_mut()
        .entity_mut(entity)
        .insert((root.clone(), PlacementPendingInstance));
    app.world_mut()
        .entity_mut(entity)
        .remove::<PlacementPendingInstance>();
    app.world_mut().flush();
    assert!(app.world().get::<TreasureChest>(entity).unwrap().opened);
    std::sync::Arc::make_mut(&mut object.editor)
        .components
        .get_mut("example.chest")
        .unwrap()["counts"] = json!([-1]);
    assert!(root.with_updated_transform_record(&object).is_none());
    let invalid = app
        .world_mut()
        .spawn(ScenePlacementInstance::new(&map, &object))
        .id();
    app.world_mut().flush();
    assert!(app.world().get::<TreasureChest>(invalid).is_none());
    std::sync::Arc::make_mut(&mut object.editor).components.clear();
    let empty = app
        .world_mut()
        .spawn(ScenePlacementInstance::new(&map, &object))
        .id();
    app.world_mut().flush();
    assert!(app.world().get::<TreasureChest>(empty).is_none());
}
