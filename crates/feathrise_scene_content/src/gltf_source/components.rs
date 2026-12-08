//! glTF 源节点、图元和片段目录的公共身份契约。

use bevy::prelude::*;
use std::sync::Arc;

/// 节点索引只在同一文件与资产代次内有效；跨换代需重新核对来源。
#[derive(Component, Reflect)]
#[reflect(Component)]
pub struct EmbeddedNodeIndex(pub usize);

/// 保留源图元索引及原始材质，编辑器和场景运行时认领同一真实图元。
#[derive(Component, Reflect)]
#[reflect(Component)]
pub struct EmbeddedPrimitive {
    pub index: usize,
    pub material: Option<usize>,
    pub inverted: bool,
}

/// 源文件片段目录只存在于 WorldAsset，实例不重复克隆该列表。
#[derive(Component)]
#[component(clone_behavior = Ignore)]
pub struct EmbeddedSceneAnimations(pub Arc<[String]>);
