//! glTF 源节点、图元和片段目录的公共身份契约。

use bevy::{mesh::morph::MorphWeights, prelude::*, world_serialization::WorldAsset};
use std::{collections::{HashMap, HashSet}, sync::Arc};

/// 节点索引只在同一文件与资产代次内有效；跨换代需重新核对来源。
#[derive(Component, Reflect)]
#[reflect(Component)]
#[type_path = "feathrise_scene_content::gltf_source::components"]
pub struct EmbeddedNodeIndex(pub usize);

/// 保留源图元索引及原始材质，编辑器和场景运行时认领同一真实图元。
#[derive(Component, Reflect)]
#[reflect(Component)]
#[type_path = "feathrise_scene_content::gltf_source::components"]
pub struct EmbeddedPrimitive {
    pub index: usize,
    pub material: Option<usize>,
    pub inverted: bool,
}

/// 源文件片段目录只存在于 WorldAsset，实例不重复克隆该列表。
#[derive(Component)]
#[component(clone_behavior = Ignore)]
pub struct EmbeddedSceneAnimations(pub Arc<[String]>);

/// 源 GLB 各场景共享烘焙片段号。绑定时从动作来源读取，实例不复制，换源后重新认领。
#[derive(Component, Clone, Default)]
#[component(clone_behavior = Ignore)]
pub struct EmbeddedBakedRigClips(pub(super) Arc<HashSet<usize>>);

impl EmbeddedBakedRigClips {
    pub fn from_asset(asset: &WorldAsset) -> Option<&Self> {
        asset.world.try_query::<&Self>()?.single(&asset.world).ok()
    }

    pub fn contains(&self, source_index: usize) -> bool { self.0.contains(&source_index) }

    /// 控制器与技能槽都传已选中的原始句柄。按 AnimationN 核对本文件，不靠名称、请求顺序或派生句柄。
    pub fn is_baked(asset: &WorldAsset, gltf: &Gltf, clip: &Handle<AnimationClip>) -> bool {
        let Some(flags) = Self::from_asset(asset) else { return false; };
        clip.path().and_then(|path| path.label())
            .and_then(|label| label.strip_prefix("Animation")?.parse::<usize>().ok())
            .is_some_and(|i| gltf.animations.get(i) == Some(clip) && flags.contains(i))
    }
}

/// 源 World 的节点地址。重复索引无法唯一认领，实例也不能使用源 World 的实体号。
#[derive(Component, Default)]
#[component(clone_behavior = Ignore)]
pub(super) struct RestNodeIndex(HashMap<usize, Option<Entity>>);

impl RestNodeIndex {
    pub(super) fn unique(&self, index: usize) -> Option<Entity> {
        *self.0.get(&index)?
    }

    pub(super) fn record(&mut self, index: usize, entity: Entity) {
        self.0
            .entry(index)
            .and_modify(|source| *source = None)
            .or_insert(Some(entity));
    }
}

/// 借用一个已加载的源场景，供建模按源节点读取静置姿态。
pub struct EmbeddedSceneRestPose<'a> {
    world: &'a World,
    nodes: &'a RestNodeIndex,
}

/// glTF 加载器实际生成的节点局部变换及默认形态权重。
pub struct EmbeddedNodeRestPose<'a> {
    pub transform: &'a Transform,
    pub morph_weights: Option<&'a [f32]>,
}

impl<'a> EmbeddedSceneRestPose<'a> {
    /// 只在来源 WorldAsset 中取其唯一索引，调用方须核对当前实例的资产代次。
    pub fn from_asset(asset: &'a WorldAsset) -> Option<Self> {
        let world = &asset.world;
        let nodes = world.try_query::<&RestNodeIndex>()?.single(world).ok()?;
        Some(Self { world, nodes })
    }

    /// 按文件的真实节点索引读取已转换坐标的局部值，保留加载后的非零默认形态。
    pub fn node(&self, index: usize) -> Option<EmbeddedNodeRestPose<'a>> {
        let entity = self.source_node(index)?;
        Some(EmbeddedNodeRestPose {
            transform: self.world.get::<Transform>(entity)?,
            morph_weights: self.world.get::<MorphWeights>(entity).map(MorphWeights::weights),
        })
    }

    /// 返回源 WorldAsset 内唯一的节点实体；必须结合实例映射才能认领运行时节点。
    pub fn source_node(&self, index: usize) -> Option<Entity> {
        let entity = self.nodes.unique(index)?;
        (self.world.get::<EmbeddedNodeIndex>(entity)?.0 == index).then_some(entity)
    }
}
