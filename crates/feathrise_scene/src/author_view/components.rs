//! 作者相机预通道的运行时租约。相机输入沿用公共契约的组件与提取布局。
use bevy::prelude::*;
pub use feathrise_scene_core::author_view::{GridView, ShadingView};

/// 附件所有权保留原作者语义，离开该视图时只归还本模块取得的附件。
#[derive(Component, Clone, Copy)]
#[component(on_remove = release_prepass_graphics)]
pub struct PrepassLease {
    pub(super) msaa: Msaa,
    pub(super) depth: bool,
    pub(super) normal: bool,
    pub(super) graphics: Option<feathrise_settings::GraphicsRuntimeLeaseId>,
}

fn release_prepass_graphics(
    mut world: bevy::ecs::world::DeferredWorld,
    context: bevy::ecs::lifecycle::HookContext,
) {
    let ticket = world
        .get::<PrepassLease>(context.entity)
        .and_then(|lease| lease.graphics);
    if let Some(ticket) = ticket
        && let Some(mut registry) =
            world.get_resource_mut::<feathrise_settings::GraphicsRuntimeLeaseRegistry>()
    {
        // 正常归还与相机直接销毁都释放同一票据，不能在换相机后泄漏窗口覆盖。
        registry.release(ticket);
    }
}

#[cfg(test)]
mod contract_tests {
    use bevy::prelude::*;
    use feathrise_scene_core::author_view as input;
    use crate::author_view as runtime;

    #[test]
    fn author_view_contract_shares_camera_components_and_outline_sources() {
        let mut world = World::new();
        let model = world.spawn_empty().id();
        let color = LinearRgba::rgb(0.2, 0.4, 0.7);
        // 模型层只用基础契约写入，原渲染入口须能直接从同一台相机读取全部输入。
        let camera = world.spawn((
            input::GridView::horizontal_world(0.25),
            input::ShadingView::mesh_triangles(),
            input::SelectionOutline::new(vec![model]).with_color(color),
        )).id();
        assert_eq!(world.get::<runtime::GridView>(camera).unwrap().origin_stride.w, 0.25);
        assert!(!world.get::<runtime::ShadingView>(camera).unwrap().uses_work_background());
        let outline = world.get::<runtime::SelectionOutline>(camera).unwrap();
        assert_eq!(outline.entities(), &[model]);
        assert_eq!(outline.color(), color);
    }

    #[cfg(any(feature = "test_panel", feature = "author_view"))]
    #[test]
    fn author_view_contract_reads_the_runtime_terrain_resources() {
        let mut world = World::new();
        world.init_resource::<crate::TerrainGridPreview>();
        world.init_resource::<crate::TerrainShadingPreview>();
        world.init_resource::<crate::TerrainBackfacesPreview>();
        world.resource_mut::<input::TerrainGridPreview>().visible = true;
        world.resource_mut::<input::TerrainShadingPreview>().flat = true;
        world.resource_mut::<input::TerrainBackfacesPreview>().enabled = true;
        assert!(world.resource::<crate::TerrainGridPreview>().visible);
        assert!(world.resource::<crate::TerrainShadingPreview>().flat);
        assert!(world.resource::<crate::TerrainBackfacesPreview>().enabled);
    }
}
