//! 场景资产注册、异步加载与目录热更新。原 SDK 入口与只读调用方共用同一份数据类型。

mod collision_layers;
mod loaders;
mod scene_instances;
mod scene_motion;
mod sparse_height_loaders;
mod surface_crater;
mod systems;

pub use feathrise_scene_data::*;
pub use feathrise_scene_glb::{references, references::{validate_glb_json_references, validate_glb_references}};
// 旧入口只转发公共实现。读取共享资产的内部模块可直接依赖数据包。
pub use feathrise_scene_glb::{
    read_scene_author_mesh_node, read_scene_placements, rebind_scene_animation_geometry_hash,
    rebind_scene_native_geometry_hash, replace_scene_author_mesh, replace_scene_author_placements,
    replace_scene_author_placements_with_deletions, known_glb_extension, check_glb_cleanup_extension,
    scene_node_has_valid_author_recipe, verify_scene_author_geometry_preserved,
    write_scene_placements_glb,
};
pub use feathrise_scene_save::{SparseHeightSave, authoring_transaction};

/// 兼容既有模块通配导入，编辑器与游戏使用同一套高度保存事务。
pub mod sparse_height {
    pub use feathrise_scene_data::sparse_height::*;
    pub use feathrise_scene_save::SparseHeightSave;
}

pub use surface_crater::SceneSurfaceSourceLoader;

use bevy::prelude::*;

/// 注册场景目录、清单、传送图和显式实例热加载能力。
#[derive(Default)]
pub struct SceneContentPlugin;

impl Plugin for SceneContentPlugin {
    fn build(&self, app: &mut App) {
        gltf_source::install_gltf_source_identity(app);
        collision_layers::install(app);
        scene_instances::install(app);
        scene_motion::install_gltf_motion(app);
        app.init_asset::<SceneCatalogAsset>()
            .init_asset::<BuildingPresetCatalogAsset>() // 建筑数量和类别完全由全局 JSON 目录驱动。
            .init_asset::<CourtyardPresetCatalogAsset>() // 院落组合从独立全局目录热加载，不改变旧场景摆放格式。
            .init_asset::<VegetationPresetCatalogAsset>() // 开发者预设数量不绑定 Rust 枚举或固定数组。
            .init_asset::<SurfacePresetCatalogAsset>() // PBR 地表预设同样不绑定场景层数或硬编码按钮。
            .init_asset::<WaterPresetCatalogAsset>() // 水体预设数量与固定四波两法线GPU成本完全分离。
            .init_asset::<WorldEnvironmentAsset>() // 全局环境失败时注册表仍保留编译期安全默认值。
            .init_asset::<SceneManifestAsset>()
            .init_asset::<SceneMotionAsset>()
            .init_asset_loader::<scene_motion::SceneGlbMotionLoader>()
            .init_asset::<SparseHeightManifestAsset>() // 新图稀疏清单经 AssetServer 受检加载，发布版无需工作区绝对路径。
            .init_asset::<SceneVoxelTerrainSource>() // 独立体素通过同一资产源热加载，不依赖高度图。
            .init_asset_loader::<loaders::SceneVoxelTerrainSourceLoader>()
            .init_asset::<SparseHeightTileAsset>() // 内容寻址块只按当前视图/碰撞需求申请句柄。
            .init_asset::<SceneWaterMaskAsset>() // 原始R8作者源在Bevy IO阶段冻结，主线程不深拷贝整图。
            .init_asset::<ScenePortalsAsset>()
            .init_asset::<ScenePlacementsAsset>()
            .init_asset::<SceneSurfaceAsset>()
            .init_asset::<SceneSurfaceSourceAsset>() // 稀疏技能地形只读CPU作者四槽源。
            .init_asset::<SceneVegetationAsset>()
            .init_asset::<SceneWaterAsset>()
            .init_asset::<SceneBoundariesAsset>()
            .init_asset_loader::<loaders::SceneCatalogLoader>()
            .init_asset_loader::<loaders::BuildingPresetCatalogLoader>() // 固定入口支持首载、热更和失败保留旧快照。
            .init_asset_loader::<loaders::CourtyardPresetCatalogLoader>() // 组合目录在资产 IO 阶段有界读取。
            .init_asset_loader::<loaders::VegetationPresetCatalogLoader>() // 固定入口支持首次加载和热更新。
            .init_asset_loader::<loaders::SurfacePresetCatalogLoader>() // 目录和三张派生数组使用明确资产路径。
            .init_asset_loader::<loaders::WaterPresetCatalogLoader>() // 静水外观从固定全局JSON入口热加载。
            .init_asset_loader::<loaders::WorldEnvironmentLoader>()
            .init_asset_loader::<loaders::SceneManifestLoader>()
            .init_asset_loader::<sparse_height_loaders::SparseHeightManifestLoader>() // 清单版本、路径场景 ID 和块引用一次校验。
            .init_asset_loader::<sparse_height_loaders::SparseHeightTileLoader>() // 二进制块执行有界读取、文件名哈希和头部校验。
            .init_asset_loader::<loaders::SceneWaterMaskLoader>() // CPU建水读取作者源，KTX2继续保留为GPU派生纹理。
            .init_asset_loader::<loaders::ScenePortalsLoader>()
            .init_asset_loader::<loaders::ScenePlacementsLoader>()
            .init_asset_loader::<loaders::SceneSurfaceLoader>()
            .init_asset_loader::<SceneSurfaceSourceLoader>() // IO线程有界读取；不在施法帧访问文件。
            .init_asset_loader::<loaders::SceneVegetationLoader>()
            .init_asset_loader::<loaders::SceneWaterLoader>()
            .init_asset_loader::<loaders::SceneBoundariesLoader>()
            .init_resource::<ScenePuddleSaveHandoff>() // 保存后保持作者画面直到正式R8内容证明完成。
            .init_resource::<ScenePuddleLiveOverride>() // 没有作者会话时默认为无覆盖，正式场景照常使用保存纹理。
            .init_resource::<SparseHeightLiveOverride>() // F12未保存块以SceneId和修订覆盖正式Clipmap页。
            .init_resource::<ActiveDynamicScene>()
            .init_resource::<DynamicCelestialLightingPreview>() // F12 未保存预览通过共享小资源进入动态运行时。
            .add_systems(
                Startup,
                (
                    systems::load_scene_catalog,
                    systems::load_world_environment,
                    systems::load_building_preset_catalog,
                    systems::load_courtyard_preset_catalog,
                    systems::load_vegetation_preset_catalog,
                    systems::load_surface_preset_catalog,
                    systems::load_water_preset_catalog,
                ),
            )
            .add_systems(
                Update,
                (
                    systems::apply_scene_catalog,
                    systems::warn_scene_catalog_load_failed,
                    systems::apply_world_environment,
                    systems::warn_world_environment_load_failed,
                    systems::apply_building_preset_catalog,
                    systems::warn_building_preset_catalog_load_failed,
                    systems::apply_courtyard_preset_catalog,
                    systems::warn_courtyard_preset_catalog_load_failed,
                    systems::apply_vegetation_preset_catalog,
                    systems::warn_vegetation_preset_catalog_load_failed,
                    systems::apply_surface_preset_catalog,
                    systems::warn_surface_preset_catalog_load_failed,
                    systems::apply_water_preset_catalog,
                    systems::warn_water_preset_catalog_load_failed,
                ),
            );
    }
}

#[cfg(test)]
mod legacy_extension_tests;
#[cfg(test)]
#[path = "courtyard_presets/tests.rs"]
mod courtyard_tests;
#[cfg(test)]
#[path = "gltf_source/tests.rs"]
mod gltf_source_tests;

#[test]
fn scene_asset_registration_and_reflection_keep_the_legacy_identity() {
    // 旧入口安装的资产须可用数据包类型取到，源节点等反射组件仍由原模块名解析。
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default(), SceneContentPlugin));
    assert!(app.world().contains_resource::<Assets<feathrise_scene_data::SceneManifestAsset>>());
    assert_eq!(SceneManifestAsset::type_path(), "feathrise_scene_content::assets::SceneManifestAsset");
    assert_eq!(SceneMotionAsset::type_path(), "feathrise_scene_content::scene_motion::SceneMotionAsset");
    assert_eq!(SparseHeightTileAsset::type_path(), "feathrise_scene_content::sparse_height::assets::SparseHeightTileAsset");
    assert_eq!(sparse_height_loaders::SparseHeightTileLoader::type_path(), "feathrise_scene_content::sparse_height::assets::SparseHeightTileLoader");
    let registry = app.world().resource::<bevy::ecs::reflect::AppTypeRegistry>().read();
    let node = registry.get_with_type_path("feathrise_scene_content::gltf_source::components::EmbeddedNodeIndex").unwrap();
    assert_eq!(node.type_id(), std::any::TypeId::of::<feathrise_scene_data::gltf_source::EmbeddedNodeIndex>());
}
