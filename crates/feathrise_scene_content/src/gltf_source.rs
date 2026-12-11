//! 场景与编辑器共享的 glTF 加载身份，随原 WorldAsset 保留节点和图元来源。

mod components;
pub use components::{
    EmbeddedNodeIndex, EmbeddedNodeRestPose, EmbeddedPrimitive, EmbeddedSceneAnimations,
    EmbeddedSceneRestPose,
};
use components::RestNodeIndex;

use bevy::{
    asset::LoadContext,
    ecs::world::EntityWorldMut,
    gltf::{
        GltfLoaderSettings, gltf,
        extensions::{ErasedGltfExtensionHandler, GltfExtensionHandler, GltfExtensionHandlers},
    },
    mesh::morph::MorphWeights,
    picking::mesh_picking::ray_cast::RayCastBackfaces,
    prelude::*,
};
use std::sync::Arc;

/// 场景运行时和独立动画宿主均可安装，任意先后顺序都只登记一套加载钩子。
pub fn install_gltf_source_identity(app: &mut App) {
    if !app.is_plugin_added::<GltfSourceIdentityPlugin>() {
        app.add_plugins(GltfSourceIdentityPlugin);
    }
}

struct GltfSourceIdentityPlugin;

impl Plugin for GltfSourceIdentityPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<GltfExtensionHandlers>()
            .register_type::<EmbeddedNodeIndex>()
            .register_type::<EmbeddedPrimitive>()
            .register_type::<RayCastBackfaces>();
        app.world().resource::<GltfExtensionHandlers>().0.try_write()
            .expect("GLTF 加载器启动前登记公共来源身份")
            .push(Box::new(RecordSourceNodes::default()));
    }
}

#[derive(Default)]
struct RecordSourceNodes {
    animation_names: Option<Arc<[String]>>,
    rest_nodes: RestNodeIndex,
}

impl GltfExtensionHandler for RecordSourceNodes {
    fn dyn_clone(&self) -> Box<dyn ErasedGltfExtensionHandler> {
        Box::new(Self::default())
    }

    fn on_root(&mut self, context: &mut LoadContext<'_>, file: &gltf::Gltf, _: &GltfLoaderSettings) {
        let glb = context.path().path().extension().is_some_and(|ext| ext.eq_ignore_ascii_case("glb"));
        if glb && file.meshes().next().is_some() {
            self.animation_names = Some(file.animations().enumerate().map(|(index, clip)| {
                clip.name().filter(|name| !name.trim().is_empty()).map(str::to_owned)
                    .unwrap_or_else(|| format!("动画 {}", index + 1))
            }).collect());
        }
    }

    fn on_gltf_node(&mut self, _: &mut LoadContext<'_>, node: &gltf::Node, entity: &mut EntityWorldMut) {
        // 文件层级中的真实索引不依赖节点名称；World 实例复制后仍可用于来源核验。
        entity.insert(EmbeddedNodeIndex(node.index()));
        apply_node_morph_weights(entity, node.weights());
        self.rest_nodes.record(node.index(), entity.id());
    }

    fn on_scene_completed(&mut self, _: &mut LoadContext<'_>, _: &gltf::Scene, root: Entity, world: &mut World) {
        // 各场景共享同一份片段目录，默认场景不一定是 Scene0。
        let mut root = world.entity_mut(root);
        if let Some(names) = self.animation_names.as_ref().filter(|names| !names.is_empty()) {
            root.insert(EmbeddedSceneAnimations(names.clone()));
        }
        // 同文件各场景有自己的源实体表。直接读源组件使变换与形态和实际加载结果一致。
        root.insert(std::mem::take(&mut self.rest_nodes));
    }

    fn on_spawn_mesh_and_material(&mut self, _: &mut LoadContext<'_>, primitive: &gltf::Primitive,
        _: &gltf::Mesh, material: &gltf::Material, entity: &mut EntityWorldMut, label: &str) {
        // 身份与是否能写回源文件无关，外链缓冲和只读 glTF 也须定位到真实图元。
        entity.insert(EmbeddedPrimitive { index: primitive.index(), material: material.index(), inverted: label.ends_with(" (inverted)") });
        // 双面材质沿源网格角序允许从两侧拾取；镜像单面仍使用原局部正面。
        if material.double_sided() {
            entity.insert(RayCastBackfaces);
        }
    }
}

fn apply_node_morph_weights(entity: &mut EntityWorldMut, defaults: Option<&[f32]>) {
    // 显式节点权重只改当前实例，沿用加载器生成的原网格句柄。
    if let Some(defaults) = defaults
        && let Some(mut weights) = entity.get_mut::<MorphWeights>()
        && defaults.len() == weights.weights().len()
        && defaults.iter().all(|weight| weight.is_finite())
    {
        weights.weights_mut().copy_from_slice(defaults);
    }
}

#[cfg(test)]
mod tests;
