//! 作者网格的顶点布局标记，供显示生成、LOD 和线框读取方共用。

use bevy_mesh::{MeshVertexAttribute, VertexFormat};

/// 声明UV1承载作者真实边编码；私有固定ID排在标准属性之后，不改变原属性偏移或正式Shader输入。
/// 额外Float32使完整顶点步长增加4字节，避免与普通UV1网格共用源管线/多重绘制批次；无需逐实体提取标记。
pub const ATTRIBUTE_AUTHORING_WIRE: MeshVertexAttribute = MeshVertexAttribute::new(
    "AuthoringWire", 0x4155_5448_5749_5245, VertexFormat::Float32,
);
