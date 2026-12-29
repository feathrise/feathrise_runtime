//! 作者保存批次的值与失败回执。读写双方共享同一类型，不在数据层链接平台提交实现。

use std::path::PathBuf;

#[doc(hidden)]
pub mod write;
pub use write::{PreparedWrite, encode_json_bytes};

/// 事务失败同时携带曾经发布后又回滚的正式路径，供主线程纠正AssetServer中间缓存。
pub struct TransactionFailure {
    message: String,                // 包含原始失败与回滚完整性诊断。
    rollback_targets: Vec<PathBuf>, // 只列出本事务确实原子发布过的正式目标。
    rollback_complete: bool,        // 正式目标是否完整恢复到事务开始前，不能靠解析诊断字符串判断。
}

impl TransactionFailure {
    #[doc(hidden)]
    pub fn before_publish(message: String) -> Self {
        Self {
            message,                      // 纯预检、编码或stage失败的原始诊断。
            rollback_targets: Vec::new(), // 正式路径从未变化，不需要AssetServer重载。
            rollback_complete: true,      // 发布未开始，磁盘天然仍是完整旧批次。
        }
    }

    #[doc(hidden)]
    pub fn after_rollback(
        message: String,
        rollback_targets: Vec<PathBuf>,
        rollback_complete: bool,
    ) -> Self {
        Self { message, rollback_targets, rollback_complete }
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn rollback_targets(&self) -> &[PathBuf] {
        &self.rollback_targets
    }

    pub fn rollback_complete(&self) -> bool {
        self.rollback_complete
    }
}
