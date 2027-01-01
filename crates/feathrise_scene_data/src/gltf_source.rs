//! 场景与编辑器共享的 glTF 加载身份，随原 WorldAsset 保留节点和图元来源。

mod components;
pub use components::{
    EmbeddedBakedRigClips, EmbeddedNodeIndex, EmbeddedNodeRestPose, EmbeddedPrimitive, EmbeddedSceneAnimations,
    EmbeddedSceneRestPose,
};
use components::RestNodeIndex;
use crate::animation_events::{self, AnimationEventTracks};
use crate::humanoid::retarget::{InvalidSkeleton, Skeleton, SourceSkeleton};
mod single_rotation;

use bevy::{
    asset::{AssetPath, LoadContext},
    ecs::world::EntityWorldMut,
    gltf::{
        GltfLoaderSettings, gltf,
        extensions::{ErasedGltfExtensionHandler, GltfExtensionHandler, GltfExtensionHandlers},
    },
    mesh::morph::MorphWeights,
    picking::mesh_picking::ray_cast::RayCastBackfaces,
    prelude::*,
};
use std::{path::Path, sync::Arc};

/// 正式摆放的目标另存于 asset_target。文件和目录中的井号属于原路径，只有扩展名后的
/// 旧式子资源标签才拆出（保留开头的 #），例如 Tree #1.glb#Mesh0/Primitive0。
pub fn asset_path_label(value: &str) -> (&str, &str) {
    let Some(index) = value.rfind('#') else { return (value, ""); };
    let (path, label) = value.split_at(index);
    if label.contains('.') || !path.is_empty() && Path::new(path).extension().is_none() {
        (value, "")
    } else {
        (path, label) // 单独的 #Scene0 没有物理文件，交给路径校验拒绝。
    }
}

/// 作者快照和模型描述只接收工程内的物理文件。含井号时须有可区分的扩展名，
/// 不接收 #Scene0 等标签，也不把无扩展名的歧义输入交给加载器猜测。
pub fn is_physical_asset_file(value: &str) -> bool {
    crate::authoring_io::validate_content_relative_path(value).is_ok_and(|path| {
        !value.contains('#') || path.extension().is_some() && asset_path_label(value).1.is_empty()
    })
}

/// 仅供已支持工程多资产根的入口。根零是默认源，其余由工程按 root1、root2… 登记；
/// 只剥离源名，相对路径内的井号原样交给 Bevy，不交给字符串标签解析器。
pub fn project_asset_path(value: &str) -> Option<AssetPath<'_>> {
    let Some((source, path)) = value.split_once("://") else {
        return is_physical_asset_file(value).then(|| AssetPath::from_path(Path::new(value)));
    };
    let index = source.strip_prefix("root")?;
    if !matches!(index.as_bytes().first(), Some(b'1'..=b'9')) || index.parse::<usize>().is_err() {
        return None;
    }
    is_physical_asset_file(path).then(|| AssetPath::from_path_buf(path.into()).with_source(source.to_owned()))
}

/// 已有的文件加载接口接收拥有型路径。只识别工程明示的 rootN 源，普通文件直接移交原字符串；
/// 不把自定义前缀或物理井号再送给 Bevy 的字符串解析器做隐式跳转。
pub fn asset_file_request(value: String) -> AssetPath<'static> {
    if value.contains("://") && let Some(path) = project_asset_path(&value) {
        return path.into_owned();
    }
    AssetPath::from_path_buf(value.into())
}

/// 正式摆放的文件必须是模型，子资源一律由 asset_target 指定。
pub fn placement_asset_path(value: &str) -> Option<AssetPath<'_>> {
    project_asset_path(value).filter(|path| path.path().extension().is_some_and(|ext|
        ext.eq_ignore_ascii_case("glb") || ext.eq_ignore_ascii_case("gltf")))
}

/// owner 与 expected 是同一已登记根内的物理路径，decoded 是 glTF 加载器解码后的完整 URI。
pub fn matches_model_uri(owner: &str, decoded: &str, expected: &str) -> bool {
    let owner = AssetPath::from_path(Path::new(owner));
    owner.resolve_embed_str(decoded).is_ok_and(|path|
        path.source() == owner.source() && path.path() == Path::new(expected))
}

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
            .register_type::<crate::humanoid::JointRole>()
            .register_type::<Skeleton>()
            .register_type::<crate::rig::JointProjection>()
            .register_type::<crate::rig::RigLayout>()
            .register_type::<InvalidSkeleton>()
            .register_type::<crate::wearables::Garment>()
            .register_type::<crate::wearables::InvalidGarment>()
            .register_type::<crate::sockets::WeaponLayout>()
            .add_observer(crate::sockets::align_ready)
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
    events: AnimationEventTracks,
    baked: EmbeddedBakedRigClips,
    skeleton: Option<Result<Skeleton, String>>,
    rig: Option<crate::rig::RigSource>,
    single_rotations: single_rotation::SingleRotations,
    rest_nodes: RestNodeIndex,
    sockets: crate::sockets::WeaponPoints<Entity>,
}

impl GltfExtensionHandler for RecordSourceNodes {
    fn dyn_clone(&self) -> Box<dyn ErasedGltfExtensionHandler> {
        Box::new(Self::default())
    }

    fn on_root(&mut self, context: &mut LoadContext<'_>, file: &gltf::Gltf, _: &GltfLoaderSettings) {
        // 从原加载任务冻结骨架。纯动作即使没有网格，也需要未插帧的祖先和静置骨长。
        if file.skins().next().is_some() || file.animations().next().is_some() {
            self.skeleton = Some(Skeleton::from_gltf(file));
            if let Some(Ok(skeleton)) = &self.skeleton {
                self.single_rotations = single_rotation::SingleRotations::read(file, skeleton);
                match crate::rig::RigSource::read(file, skeleton) {
                    Ok(source) => self.rig = source,
                    Err(error) => warn!("骨骼约束不可用，保留原动画：{error}"),
                }
            }
        }
        let glb = context.path().path().extension().is_some_and(|ext| ext.eq_ignore_ascii_case("glb"));
        if glb && file.meshes().next().is_some() {
            self.animation_names = Some(file.animations().enumerate().map(|(index, clip)| {
                clip.name().filter(|name| !name.trim().is_empty()).map(str::to_owned)
                    .unwrap_or_else(|| format!("动画 {}", index + 1))
            }).collect());
        }
    }

    fn on_animation(&mut self, _: &mut LoadContext<'_>, animation: &gltf::Animation, clip: &mut AnimationClip) {
        // 单键样条和骨骼来源均先于事件筛选，未写事件的片段也要使用正确的旋转值。
        self.single_rotations.apply(animation.index(), clip);
        // 作者设定的结束帧可以长于最后一枚键，静止尾段的事件依然有效。
        let name = animation.name();
        if let Some(name) = name { Arc::make_mut(&mut self.events.clips).remove(name); } // 与 Bevy 重名时选最后一段一致。
        let Some(raw) = animation.extras() else { return; };
        let Ok(extras) = serde_json::from_str::<serde_json::Value>(raw.get()) else { return; };
        // 烘焙与名称、事件互相独立。按源片段编号保存，重名、匿名和纯骨架动作也不能二次求解。
        if extras["feathriseRigBaked"] == true {
            Arc::make_mut(&mut self.baked.0).insert(animation.index());
        }
        let Some(name) = name.filter(|_| extras.get(animation_events::EVENT_KEY).is_some()) else { return; };
        if let Some(seconds) = extras["feathrise_duration"].as_f64().map(|value| value as f32)
            && seconds.is_finite() && seconds > clip.duration()
        {
            clip.set_duration(seconds);
        }
        let events = animation_events::from_extras(&extras, clip.duration()).map(Arc::from);
        Arc::make_mut(&mut self.events.clips).insert(name.to_owned(), events);
    }

    fn on_gltf_node(&mut self, _: &mut LoadContext<'_>, node: &gltf::Node, entity: &mut EntityWorldMut) {
        // 文件层级中的真实索引不依赖节点名称；World 实例复制后仍可用于来源核验。
        entity.insert(EmbeddedNodeIndex(node.index()));
        // 原生播放器从文件根开始，纯蒙皮角色的播放器也可能建在髋上方的具名节点。
        match &self.skeleton {
            Some(Ok(rig)) if rig.can_host_player(node.index()) => { entity.insert(rig.clone()); }
            Some(Err(error)) => { entity.insert(InvalidSkeleton(error.clone())); }
            _ => {}
        }
        if let Some(name) = node.name() { self.sockets.record(name, entity.id()); }
        if let Some(raw) = node.extras()
            && let Ok(extras) = serde_json::from_str(raw.get())
        {
            if let Some(Ok(skeleton)) = &self.skeleton
                && let Some(limit) = crate::rig::JointProjection::read(
                    &extras, skeleton.local()[node.index()].rotation,
                )
            {
                entity.insert(limit);
            }
            match crate::humanoid::explicit(&extras) {
                Ok(Some(role)) => { entity.insert(crate::humanoid::JointRole(role.to_owned())); }
                Ok(None) => {}
                Err(error) => {
                    warn!("节点 {} 的人形定义无效：{error}", node.index());
                    entity.insert(crate::humanoid::JointRole::invalid());
                }
            }
            match crate::wearables::read(&extras) {
                Ok(Some(part)) => { entity.insert(part); }
                Ok(None) => {}
                Err(error) => { entity.insert(crate::wearables::InvalidGarment(error)); }
            }
        }
        apply_node_morph_weights(entity, node.weights());
        self.rest_nodes.record(node.index(), entity.id());
    }

    fn on_scene_completed(&mut self, _: &mut LoadContext<'_>, _: &gltf::Scene, root: Entity, world: &mut World) {
        std::mem::take(&mut self.sockets).finish(root, world);
        // 各场景共享同一份片段目录，默认场景不一定是 Scene0。
        let mut root = world.entity_mut(root);
        if let Some(names) = self.animation_names.as_ref().filter(|names| !names.is_empty()) {
            root.insert(EmbeddedSceneAnimations(names.clone()));
        }
        // 纯骨架文件也可能是动作来源，事件不依赖是否具有可见模型。
        if !self.events.clips.is_empty() { root.insert(self.events.clone()); }
        if !self.baked.0.is_empty() { root.insert(self.baked.clone()); }
        if let Some(source) = &self.skeleton { root.insert(SourceSkeleton(source.clone())); }
        if let Some(source) = &self.rig {
            // 场景外、重名索引或缺失的辅助骨不能被假实体补齐。实例复制时由 Bevy 统一重映射。
            let nodes = source.plan.required().map(|i| self.rest_nodes.unique(i)).collect::<Option<Vec<_>>>();
            if let Some(nodes) = nodes {
                root.insert(crate::rig::RigLayout { source: source.clone(), nodes });
            } else {
                warn!("当前场景缺少约束依赖，保留原动画");
            }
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

#[test]
fn native_nodes_use_only_valid_morph_overrides() {
    let initial = [0.25, 0.5];
    let cases: [(Option<&[f32]>, [f32; 2]); 4] = [
        (Some(&[0.75, -0.25]), [0.75, -0.25]),
        (None, initial),
        (Some(&[1.0]), initial),
        (Some(&[0.5, f32::INFINITY]), initial),
    ];
    let mut world = World::new();
    for (defaults, expected) in cases {
        let mut node = world.spawn(MorphWeights::new(initial.to_vec(), None).unwrap());
        apply_node_morph_weights(&mut node, defaults);
        assert_eq!(node.get::<MorphWeights>().unwrap().weights(), &expected);
    }
    let mut no_mesh = world.spawn_empty();
    apply_node_morph_weights(&mut no_mesh, Some(&initial));
    assert!(no_mesh.get::<MorphWeights>().is_none());
}
