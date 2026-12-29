//! 将工程碰撞表接入资产服务，仅采用校验通过的完整修订。

use bevy::prelude::*;
use crate::{COLLISION_CATALOG_PATH, CollisionCatalog};

#[derive(Resource)]
struct CatalogHandle(Handle<CollisionCatalog>);

pub(crate) fn install(app: &mut App) {
    app.init_resource::<CollisionCatalog>()
        .init_asset::<CollisionCatalog>()
        .init_asset_loader::<crate::loaders::CollisionCatalogLoader>()
        .add_systems(
            Startup,
            |mut commands: Commands, server: Res<AssetServer>| {
                commands.insert_resource(CatalogHandle(server.load(COLLISION_CATALOG_PATH)));
            },
        )
        .add_systems(
            Update,
            |handle: Option<Res<CatalogHandle>>,
             assets: Res<Assets<CollisionCatalog>>,
             mut events: MessageReader<AssetEvent<CollisionCatalog>>,
             mut active: ResMut<CollisionCatalog>| {
                let Some(handle) = handle else {
                    return;
                };
                if events
                    .read()
                    .any(|e| e.is_added(handle.0.id()) || e.is_modified(handle.0.id()))
                    && let Some(catalog) = assets.get(&handle.0)
                {
                    match catalog.validate() {
                        Ok(()) => {
                            active.set_if_neq(catalog.clone());
                        }
                        Err(error) => warn!("碰撞表无效，保留上次配置：{error}"),
                    }
                }
            },
        );
}
