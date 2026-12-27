//! 摆放运行时写入、编辑器拾取与投影共同读取的图元身份。
use bevy::prelude::Component;

/// 标记由直接摆放或内置网格生成的可视子实体。
///
/// 直接 primitive 没有 Scene0 对象层级和 `GltfMeshName`，中央视口通过本标记
/// 命中其可视网格，再从祖先恢复摆放记录，不伪造 Blender 节点或 Scene0 展开需求。
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct ScenePlacementPrimitiveVisual;
