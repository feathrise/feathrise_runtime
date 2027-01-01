//! 场景保存的跨文件回滚事务。
//!
//! 【功能设计】事务先收齐并校验全部正式目标，再逐项生成内容并写入同目录唯一stage；大型
//! KTX2/GLB写入stage后立即释放；同批外部派生只能读取已经完成的较早stage，并把结果直接
//! 写入自己的stage，不让大型Blend重新进入Rust内存。可恢复批次在首件发布前备齐独立旧副本，
//! 并将同一清单写入工程及本机。正式发布与回滚都使用平台原子替换，AssetServer不会观察到
//! “旧目标已移走、新目标尚未到位”的路径缺失窗口。

mod atomic;
mod recovery;
mod staging;
#[cfg(test)]
mod tests;

use std::fs::{File, OpenOptions}; // 正式旧目标复制backup时使用独占写句柄。
use std::path::{Path, PathBuf}; // stage、backup与正式目标同目录，避免跨卷非原子移动。
// 同进程并行场景任务也不会复用事务名。
use std::sync::atomic::{AtomicU64, Ordering};

use atomic::atomic_replace_checked;
use recovery::Journal;
pub use recovery::{ensure_no_pending_writes, is_save_artifact, recover_interrupted_writes};
pub use feathrise_scene_data::authoring_transaction::{
    FailurePhase, PreparedWrite, TransactionFailure, encode_json_bytes,
};
use staging::{StagedWrite, cleanup_stages, prepare_staged_targets, stage_one};

static SAVE_TRANSACTION_COUNTER: AtomicU64 = AtomicU64::new(0); // 事务级唯一后缀只用于内部文件。

/// 生产提交不注入故障；测试通过同一核心路径观察并精确中断第N个replace。
pub fn commit_prepared_writes(writes: Vec<PreparedWrite<'_>>) -> Result<(), TransactionFailure> {
    commit_prepared_writes_checked(writes, |_, _| Ok(()))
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
    commit_prepared_writes_with(None, writes, before_replace)
}

/// 在同一个资产根内发布可恢复的联合批次。调用方在后台 IO 任务中持有领域作者锁，
/// 开工程时先调用 [recover_interrupted_writes]。遗留事务未处理时禁止基于混版再次保存。
pub fn commit_recoverable_writes_checked<F>(
    root: &Path,
    writes: Vec<PreparedWrite<'_>>,
    before_replace: F,
) -> Result<(), TransactionFailure>
where
    F: FnMut(usize, &Path) -> Result<(), String>,
{
    commit_prepared_writes_with(Some(root), writes, before_replace)
}

fn commit_prepared_writes_with<F>(
    root: Option<&Path>,
    writes: Vec<PreparedWrite<'_>>,
    mut before_replace: F,
) -> Result<(), TransactionFailure>
where
    F: FnMut(usize, &Path) -> Result<(), String>,
{
    let transaction_id = SAVE_TRANSACTION_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tag = format!("{}-{transaction_id}", std::process::id()); // 进程号便于人工识别异常退出遗留物。
    let mut staged = prepare_staged_targets(&writes, &tag)?; // 只计算内部路径，不创建任何文件。
    if staged.is_empty() {
        return Ok(());
    }
    let mut journal = root.map(|root| Journal::begin(root, &tag, &staged)).transpose()?;

    for (index, write) in writes.into_iter().enumerate() {
        // 只借用预检时按同一词法键解析出的较早 stage，避免路径别名二次查找失配。
        let (earlier, pending) = staged.split_at_mut(index);
        let current = &mut pending[0];
        let source = current.source.map(|i| earlier[i].stage.as_path());
        let result = (|| {
            if let Some(log) = &journal {
                log.check_path(index)?;
            }
            stage_one(write, current, source)?;
            if let Some(log) = &mut journal {
                log.record_stage(current)?;
            }
            Ok(())
        })();
        if let Err(mut error) = result {
            if let Some(log) = &mut journal {
                log.abort_preparation(&staged, &mut error);
            } else {
                cleanup_stages(&staged);
            }
            return Err(TransactionFailure::before_publish(error)
                .at(FailurePhase::Stage, &staged[index].target, Vec::new()));
        }
    }

    if let Some(log) = &mut journal {
        // 所有派生都已成功。先形成与旧文件不共用文件号的副本，最后一条记录刷盘后才准发布。
        for index in 0..staged.len() {
            if let Err(mut error) = log.backup(&mut staged[index]) {
                log.abort_preparation(&staged, &mut error);
                return Err(TransactionFailure::before_publish(error)
                    .at(FailurePhase::Replace, &staged[index].target, Vec::new()));
            }
        }
    }
    for index in 0..staged.len() {
        let result = replace_one(&mut staged[index], index, journal.as_ref(), &mut before_replace)
            .and_then(|_| {
                if index + 1 == staged.len() && let Some(log) = &journal {
                    log.commit(&staged)?;
                }
                Ok(())
            });
        if let Err(error) = result {
            let rollback_targets: Vec<_> = staged
                .iter()
                .filter(|item| item.published)
                .map(|item| item.target.clone())
                .collect(); // 回滚前冻结确实可能已被AssetServer读到的新正式路径。
            let rollback_errors = match &mut journal {
                Some(log) => log.undo(&mut staged).err().into_iter().collect(),
                None => rollback_all(&mut staged, None),
            };
            // 清理错误不等于正式件混版，但也不能凭 published 全部撤回就允许交接。
            let (rollback_complete, unrestored) = match (&journal, rollback_errors.is_empty()) {
                (_, true) => (true, Vec::new()),
                (Some(log), false) => log.rollback_receipt(&staged, rollback_targets.len()),
                (None, false) => (false, staged.iter().filter(|item| item.published)
                    .map(|item| item.target.clone()).collect()),
            };
            return Err(TransactionFailure::after_rollback(
                append_rollback_errors(error, rollback_errors, rollback_complete),
                rollback_targets,
                rollback_complete,
            ).at(FailurePhase::Replace, &staged[index].target, unrestored));
        }
    }

    // 全部正式目标都已原子发布后才删除旧版本；完整新批次不能因清理诊断被误报成保存失败。
    if let Some(log) = &mut journal {
        // 标记已经提交，即使本次清理受占用，下一次也只核实正式件并续清理。
        let _ = log.finish(&staged, recovery::Finish::Published);
    } else {
        cleanup_after_success(&staged);
    }
    Ok(())
}

fn replace_one<F>(
    staged: &mut StagedWrite,
    index: usize,
    journal: Option<&Journal>,
    before_replace: &mut F,
) -> Result<(), String>
where
    F: FnMut(usize, &Path) -> Result<(), String>,
{
    if journal.is_none() {
        let _ = prepare_backup(staged, false)?;
    }
    atomic_replace_checked(&staged.stage, &staged.target, || {
        before_replace(index + 1, &staged.target)?;
        if let Some(log) = journal {
            return log.check_publish(staged, index).map(Some);
        } else if staged.stage_id != Some(recovery::file_id(&staged.stage, false)?) {
            return Err(format!("发布前暂存文件已被替换：{}", staged.stage.display()));
        }
        Ok(None)
    })?;
    staged.stage_id = None;
    staged.published = true;
    Ok(())
}

/// 仅独立复制返回写入句柄对应的文件号。普通事务的旧硬链接沿用原回滚流程。
fn prepare_backup(staged: &mut StagedWrite, independent: bool) -> Result<Option<[u64; 2]>, String> {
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
    if !staged.had_original { return Ok(None); }
    let id = if !independent && std::fs::hard_link(&staged.target, &staged.backup).is_ok() {
        None // 同目录硬链接不复制大文件且保留完全相同的旧 inode 内容。
    } else {
        Some(backup_file(&staged.target, &staged.backup)?)
    };
    staged.backup_ready = true;
    Ok(id)
}

fn backup_file(source: &Path, backup: &Path) -> Result<[u64; 2], String> {
    let mut source_file = File::open(source)
        .map_err(|error| format!("读取旧场景目标{}失败：{error}", source.display()))?;
    let mut output = OpenOptions::new().write(true).create_new(true).open(backup)
        .map_err(|error| format!("创建场景事务备份{}失败：{error}", backup.display()))?;
    let result = std::io::copy(&mut source_file, &mut output)
        .map_err(|error| format!("复制场景事务备份{}失败：{error}", backup.display()))
        .and_then(|_| output.sync_all().map_err(|error| format!("刷新场景事务备份{}失败：{error}", backup.display())));
    staging::complete_output(backup, &output, result)
}

fn rollback_all(staged: &mut [StagedWrite], journal: Option<&Journal>) -> Vec<String> {
    let mut errors = Vec::new();
    for (index, item) in staged.iter_mut().enumerate().rev() {
        let guard = || journal.map(|log| log.check_undo(item, index)).transpose();
        if item.published && item.had_original {
            if let Err(error) = atomic_replace_checked(&item.backup, &item.target, guard) {
                errors.push(format!(
                    "原子恢复旧目标{}失败：{error}",
                    item.target.display()
                ));
                continue; // 唯一旧快照必须保留，不能在错误清理中删除backup。
            }
            item.backup_ready = false; // replace已把backup移动回正式目标。
            item.published = false;
        } else if item.published {
            let _guard = match guard() {
                Ok(guard) => guard,
                Err(error) => { errors.push(error); continue; }
            };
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
        } else if journal.is_none() && item.backup_ready {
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
    if journal.is_none() {
        cleanup_stages(staged);
    } // 可恢复事务待整批核实后，按文件身份清理临时件。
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

fn append_rollback_errors(error: String, rollback_errors: Vec<String>, complete: bool) -> String {
    if rollback_errors.is_empty() {
        format!("{error}；已恢复保存前全部场景文件")
    } else if complete {
        format!("{error}；已恢复保存前全部场景文件，事务清理待重试：{}", rollback_errors.join("；"))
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
    commit_prepared_writes_checked(writes, before_replace)
}
