//! 作者保存批次的值与失败回执。读写双方共享同一类型，不在数据层链接平台提交实现。

use std::path::{Path, PathBuf};

#[doc(hidden)]
pub mod write;
pub use write::{PreparedWrite, encode_json_bytes};

/// 失败发生在正式目标检查、暂存，还是单项发布（含备份及发布前校验）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailurePhase {
    Preflight,
    Stage,
    Replace,
}

/// 事务失败同时携带曾经发布后又回滚的正式路径，供主线程纠正AssetServer中间缓存。
#[derive(Debug)]
pub struct TransactionFailure {
    failed: Option<(FailurePhase, PathBuf)>,
    unrestored: Vec<PathBuf>,
    message: String,                // 包含原始失败与回滚完整性诊断。
    rollback_targets: Vec<PathBuf>, // 只列出本事务确实原子发布过的正式目标。
    rollback_complete: bool,        // 正式目标是否完整恢复到事务开始前，不能靠解析诊断字符串判断。
}

impl TransactionFailure {
    #[doc(hidden)]
    pub fn before_publish(message: String) -> Self {
        Self {
            failed: None,
            unrestored: Vec::new(),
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
        Self { rollback_targets, rollback_complete, ..Self::before_publish(message) }
    }

    #[doc(hidden)]
    pub fn at(mut self, phase: FailurePhase, target: &Path, unrestored: Vec<PathBuf>) -> Self {
        self.failed = Some((phase, target.to_owned()));
        self.unrestored = unrestored;
        self
    }

    pub fn phase(&self) -> Option<FailurePhase> {
        self.failed.as_ref().map(|(phase, _)| *phase)
    }

    /// 对外只报告正式文件名，不暴露暂存或备份作为写入目标。
    pub fn failed_target(&self) -> Option<&Path> {
        self.failed.as_ref().map(|(_, path)| path.as_path())
    }

    /// 曾发布且回滚后仍未恢复的子集。未发布备份的清理错误仍保留在完整诊断中。
    pub fn unrestored_targets(&self) -> &[PathBuf] {
        &self.unrestored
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
