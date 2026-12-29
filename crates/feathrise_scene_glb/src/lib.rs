//! 场景 GLB 的运行时读取、作者局部修改与保存校验共用同一节点身份和几何摘要。

mod placement_glb;

pub use placement_glb::{
    read_scene_author_mesh_node, read_scene_placements, rebind_scene_animation_geometry_hash,
    rebind_scene_native_geometry_hash, replace_scene_author_mesh, replace_scene_author_placements,
    scene_geometry_hash, scene_node_has_valid_author_recipe, verify_scene_author_geometry_preserved,
    write_scene_placements_glb,
};
