//! 无渲染宿主不虚构限制；已知的设备能力需要跨冷根和原驻留根保留。

use super::*;

#[test]
fn volume_storage_limit_survives_cold_root_and_restore_without_copying_author_state() {
    for limit in [None, Some(4096)] {
        let mut app = App::new();
        app.insert_resource(TerrainVolumeStreamControl {
            gpu_storage_limit: limit,
            excluded: Some("parked".into()),
            ..default()
        });
        GameScenePlugin.finish(&mut app);
        let world = app.world_mut();
        let parked = world
            .remove_resource::<TerrainVolumeStreamControl>()
            .unwrap();
        assert_eq!(parked.gpu_storage_limit, limit);
        world.init_resource::<TerrainVolumeStreamControl>();
        let cold = world.resource::<TerrainVolumeStreamControl>();
        assert_eq!(cold.gpu_storage_limit, limit);
        assert!(cold.excluded.is_none());
        world.insert_resource(parked);
        let restored = world.resource::<TerrainVolumeStreamControl>();
        assert_eq!(restored.gpu_storage_limit, limit);
        assert_eq!(restored.excluded.as_deref(), Some("parked"));
    }
}
