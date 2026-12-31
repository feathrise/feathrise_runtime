//! 作者几何、面角展开和已有网格的蒙皮检查。GLB 保存与静态处理无需依赖显示网格生成。

mod constants;
mod editable_cuboid;
mod editable_mesh;
mod skinning;
mod triangles;

pub use constants::ATTRIBUTE_AUTHORING_WIRE;
pub use editable_cuboid::{
    EDITABLE_CUBOID_EDGES, EDITABLE_CUBOID_FACES, EDITABLE_CUBOID_TRIANGLES,
    cuboid_vertices_half_mm,
};
pub use editable_mesh::{
    EditableMeshGeometry, MeshFace, MAX_EDITABLE_MESH_BYTES, MAX_EDITABLE_MESH_EDGES,
    MAX_EDITABLE_MESH_FACES, MAX_EDITABLE_MESH_FACE_VERTICES, MAX_EDITABLE_MESH_TRIANGLES,
    MAX_EDITABLE_MESH_VERTICES, author_position, editable_mesh_required_bytes, validate_cuboid,
};
pub use skinning::{
    direct_primitive_requires_skinning, has_any_skinning_attribute, has_complete_skinning_attributes,
    has_skin_or_morph_targets,
};
pub use triangles::{ExpandedTriangles, builtin_uv0, expand_triangles};
