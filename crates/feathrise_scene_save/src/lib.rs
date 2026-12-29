//! 场景作者文件的事务执行端。所有同步文件操作由调用方安排到后台 IO 任务。

pub mod authoring_transaction;
mod sparse_height;

pub use sparse_height::SparseHeightSave;
