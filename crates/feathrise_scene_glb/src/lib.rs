//! 场景 GLB 的运行时读取、作者局部修改与保存校验共用同一节点身份和几何摘要。

mod placement_glb;
pub mod references;

pub use placement_glb::{
    read_scene_author_mesh_node, read_scene_placements, rebind_scene_animation_geometry_hash,
    rebind_scene_native_geometry_hash, replace_scene_author_mesh, replace_scene_author_placements,
    replace_scene_author_placements_with_deletions, known_glb_extension, check_glb_cleanup_extension,
    scene_geometry_hash, rebind_scene_uri_geometry_hash, scene_has_verified_author_geometry, scene_node_has_valid_author_recipe, verify_scene_author_geometry_preserved,
    read_scene_glb_name, scene_glb_name, set_scene_glb_name, sync_scene_glb_names, write_scene_placements_glb,
};
