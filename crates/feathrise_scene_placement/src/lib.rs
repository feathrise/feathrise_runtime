//! 解码源网格属性，推进已冻结的摆放记录和碰撞输入。世界负责换代、采用和退役。
pub mod collision;
mod mesh_lod;
pub mod planning;
mod reuse;
mod source_lod;
pub mod source_mesh_properties;
pub use reuse::reuse_placement;
