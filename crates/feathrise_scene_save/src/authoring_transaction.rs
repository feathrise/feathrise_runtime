//! 场景保存的跨文件回滚事务。
//!
//! 【功能设计】事务先收齐并校验全部正式目标，再逐项生成内容并写入同目录唯一stage；大型
//! KTX2/GLB写入stage后立即释放；同批外部派生只能读取已经完成的较早stage，并把结果直接
//! 写入自己的stage，不让大型Blend重新进入Rust内存。全部stage成功后，旧目标以硬链接或
//! 受检复制形成backup，正式发布与回滚都使用平台原子替换，AssetServer永远不会观察到
//! “旧目标已移走、新目标尚未到位”的路径缺失窗口。

mod atomic;
mod staging;
#[cfg(test)]
mod tests;

use std::fs::{File, OpenOptions}; // 正式旧目标复制backup时使用独占写句柄。
use std::path::{Path, PathBuf}; // stage、backup与正式目标同目录，避免跨卷非原子移动。
// 同进程并行场景任务也不会复用事务名。
use std::sync::atomic::{AtomicU64, Ordering};

use atomic::{atomic_replace, atomic_replace_checked};
pub use feathrise_scene_data::authoring_transaction::{
    FailurePhase, PreparedWrite, TransactionFailure, encode_json_bytes,
};
use staging::{StagedWrite, cleanup_stages, prepare_staged_targets, stage_one};

static SAVE_TRANSACTION_COUNTER: AtomicU64 = AtomicU64::new(0); // 事务级唯一后缀只用于内部文件。

/// 生产提交不注入故障；测试通过同一核心路径观察并精确中断第N个replace。
pub fn commit_prepared_writes(writes: Vec<PreparedWrite<'_>>) -> Result<(), TransactionFailure> {
    commit_prepared_writes_with(writes, |_, _| Ok(()))
}

/// 让全局预设等作者域复用场景保存的跨文件stage、回滚和原子替换实现。
pub fn commit_owned_files(files: Vec<(PathBuf, Vec<u8>)>) -> Result<(), String> {
    let writes = files
        .into_iter()
        .map(|(path, bytes)| PreparedWrite::new(path, bytes))
        .collect();
    commit_prepared_writes(writes).map_err(|failure| failure.message().to_owned())
}

/// 每次正式原子替换尝试前执行只读校验；共享冲突重试也重新检查，失败回滚较早目标。
pub fn commit_prepared_writes_checked<F>(
    writes: Vec<PreparedWrite<'_>>,
    before_replace: F,
) -> Result<(), TransactionFailure>
where
    F: FnMut(usize, &Path) -> Result<(), String>,
{
    commit_prepared_writes_with(writes, before_replace)
}

fn commit_prepared_writes_with<F>(
    writes: Vec<PreparedWrite<'_>>,
    mut before_replace: F,
) -> Result<(), TransactionFailure>
where
    F: FnMut(usize, &Path) -> Result<(), String>,
{
    let transaction_id = SAVE_TRANSACTION_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tag = format!("{}-{transaction_id}", std::process::id()); // 进程号便于人工识别异常退出遗留物。
    let mut staged = prepare_staged_targets(&writes, &tag)?; // 只计算内部路径，不创建任何文件。

    for (index, write) in writes.into_iter().enumerate() {
        // 只借用预检时按同一词法键解析出的较早 stage，避免路径别名二次查找失配。
        let (earlier, pending) = staged.split_at_mut(index);
        let current = &mut pending[0];
        let source = current.source.map(|i| earlier[i].stage.as_path());
        if let Err(error) = stage_one(write, current, source) {
            cleanup_stages(&staged); // 编码或staging失败时正式目标从未改变。
            return Err(TransactionFailure::before_publish(error)
                .at(FailurePhase::Stage, &staged[index].target, Vec::new()));
        }
    }

    for index in 0..staged.len() {
        if let Err(error) = replace_one(&mut staged[index], index + 1, &mut before_replace) {
            let rollback_targets = staged
                .iter()
                .filter(|item| item.published)
                .map(|item| item.target.clone())
                .collect(); // 回滚前冻结确实可能已被AssetServer读到的新正式路径。
            let rollback_errors = rollback_all(&mut staged);
            let rollback_complete = rollback_errors.is_empty(); // 混合磁盘版本绝不能进入“旧资源已恢复”交接门。
            // rollback_all 仅在恢复成功时撤回 published。保留精确子集，不把部分回滚等同于整批失败。
            let unrestored = staged.iter().filter(|item| item.published)
                .map(|item| item.target.clone()).collect();
            return Err(TransactionFailure::after_rollback(
                append_rollback_errors(error, rollback_errors),
                rollback_targets,
                rollback_complete,
            ).at(FailurePhase::Replace, &staged[index].target, unrestored));
        }
    }

    // 全部正式目标都已原子发布后才删除旧版本；完整新批次不能因清理诊断被误报成保存失败。
    cleanup_after_success(&staged);
    Ok(())
}

fn replace_one<F>(
    staged: &mut StagedWrite,
    replace_index: usize,
    before_replace: &mut F,
) -> Result<(), String>
where
    F: FnMut(usize, &Path) -> Result<(), String>,
{
    staged.had_original = match std::fs::symlink_metadata(&staged.target) {
        Ok(metadata) if metadata.file_type().is_file() => true, // 普通旧文件可以安全形成备份。
        Ok(_) => {
            return Err(format!(
                "场景保存目标不是普通文件：{}",
                staged.target.display()
            )); // 目录或符号链接不能进入可能越过资产所有者边界的替换事务。
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(error) => {
            return Err(format!(
                "检查场景保存目标{}失败：{error}",
                staged.target.display()
            ));
        }
    };
    if staged.had_original {
        backup_file(&staged.target, &staged.backup)?; // 正式目标仍留在原路径，AssetServer不会看到Removed。
        staged.backup_ready = true;
    }
    atomic_replace_checked(&staged.stage, &staged.target, || {
        before_replace(replace_index, &staged.target) // 备份后且每次重试前都重新核对版本；冲突立即停止。
    })?; // 单文件发布继续保持原 atomic_write 的路径原子性。
    staged.stage_ready = false; // stage已经移动到正式路径，不再拥有内部文件名。
    staged.published = true;
    Ok(())
}

fn backup_file(source: &Path, backup: &Path) -> Result<(), String> {
    if std::fs::hard_link(source, backup).is_ok() {
        return Ok(()); // 同目录硬链接不复制大文件且保留完全相同的旧inode内容。
    }
    let mut backup_created = false; // create_new失败时绝不能删除同名的外部遗留文件。
    let result = (|| {
        let mut source_file = File::open(source)
            .map_err(|error| format!("读取旧场景目标{}失败：{error}", source.display()))?;
        let mut backup_file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(backup)
            .map_err(|error| format!("创建场景事务备份{}失败：{error}", backup.display()))?;
        backup_created = true; // 从此处起失败清理只删除本调用创建的部分副本。
        std::io::copy(&mut source_file, &mut backup_file)
            .map_err(|error| format!("复制场景事务备份{}失败：{error}", backup.display()))?;
        backup_file
            .sync_all()
            .map_err(|error| format!("刷新场景事务备份{}失败：{error}", backup.display()))?;
        Ok(())
    })();
    if result.is_err() && backup_created {
        let _ = std::fs::remove_file(backup); // 失败的部分backup绝不能冒充可恢复快照。
    }
    result
}

fn rollback_all(staged: &mut [StagedWrite]) -> Vec<String> {
    let mut errors = Vec::new();
    for item in staged.iter_mut().rev() {
        if item.published && item.had_original {
            if let Err(error) = atomic_replace(&item.backup, &item.target) {
                errors.push(format!(
                    "原子恢复旧目标{}失败：{error}",
                    item.target.display()
                ));
                continue; // 唯一旧快照必须保留，不能在错误清理中删除backup。
            }
            item.backup_ready = false; // replace已把backup移动回正式目标。
            item.published = false;
        } else if item.published {
            if let Err(error) = std::fs::remove_file(&item.target)
                && error.kind() != std::io::ErrorKind::NotFound
            {
                errors.push(format!(
                    "删除事务新增目标{}失败：{error}",
                    item.target.display()
                ));
                continue;
            }
            item.published = false; // 原本不存在的正式路径已经恢复为缺席。
        } else if item.backup_ready {
            if let Err(error) = std::fs::remove_file(&item.backup) {
                errors.push(format!(
                    "清理未发布备份{}失败：{error}",
                    item.backup.display()
                ));
                continue;
            }
            item.backup_ready = false; // 原子覆盖未发生，正式目标始终还是旧文件。
        }
    }
    cleanup_stages(staged); // 正常回滚后清除全部未发布stage。
    errors
}

fn cleanup_after_success(staged: &[StagedWrite]) {
    cleanup_stages(staged); // 全部stage在成功时均已移动，但统一清扫防御异常文件系统行为。
    for item in staged {
        if item.backup_ready {
            let _ = std::fs::remove_file(&item.backup); // 全批成功后且由本事务创建的旧快照才可删除。
        }
    }
}

fn append_rollback_errors(error: String, rollback_errors: Vec<String>) -> String {
    if rollback_errors.is_empty() {
        format!("{error}；已恢复保存前全部场景文件")
    } else {
        format!(
            "{error}；场景保存回滚不完整：{}",
            rollback_errors.join("；")
        )
    }
}

pub fn commit_with_replace_hook<F>(
    writes: Vec<PreparedWrite<'_>>,
    before_replace: F,
) -> Result<(), TransactionFailure>
where
    F: FnMut(usize, &Path) -> Result<(), String>,
{
    commit_prepared_writes_with(writes, before_replace)
}
