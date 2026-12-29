//! 只推进已冻结的摆放记录和碰撞输入，世界仍负责换代、采用和退役。
pub mod collision;
mod mesh_lod;
pub mod planning;
mod reuse;
pub use reuse::reuse_placement;
