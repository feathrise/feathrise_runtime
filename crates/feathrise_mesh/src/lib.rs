//! 共享受检网格、内置几何生成和蒙皮属性判定。输入是作者数据或已有网格，
//! 不访问场景、文件系统与主世界资产表。大网格由调用方在原有后台任务中生成。

mod builtin;
mod editable_cuboid;
mod editable_mesh;
mod skinning;

pub use builtin::{
    ATTRIBUTE_AUTHORING_WIRE, ExpandedTriangles, editable_cuboid_mesh, editable_mesh_mesh,
    expand_triangles,
};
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
