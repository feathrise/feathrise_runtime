//! 场景保存事务的目标校验、逐项stage生成与内部暂存文件清理。
//!
//! 【功能设计】普通JSON、纹理和GLB仍通过借用、共享或独占字节逐项落盘；Blend等大型
//! 外部派生只能读取同批较早目标已经sync完成的stage，并直接生成当前stage。此模块不接触
//! 任何正式目标的backup或replace，发布与回滚继续由父事务统一负责。

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions}; // 字节stage使用create_new，外部stage完成后用可写句柄刷新。
use std::io::Write; // 完整写入与sync确保字节stage可作为提交完成值。
use std::path::{Path, PathBuf}; // 目标、依赖和事务内部路径保持原生平台路径。

use super::{FailurePhase, PreparedWrite, TransactionFailure, recovery::{confirmed_id, file_id}};
use feathrise_scene_data::authoring_io::asset_path_collision_key;
use feathrise_scene_data::authoring_transaction::write::{
    BytesProducer, PreparedProducer, StagedFileProducer, StreamProducer,
};

/// 一个正式目标对应的stage、backup及回滚状态。
pub(super) struct StagedWrite {
    pub(super) source: Option<usize>, // 派生依赖只指向本批已校验的较早目标。
    pub(super) target: PathBuf,    // 对外可见的正式资产路径。
    pub(super) stage: PathBuf,     // 同目录、同事务的完整新文件。
    pub(super) backup: PathBuf,    // 同目录、同事务的旧文件备份。
    pub(super) stage_id: Option<[u64; 2]>, // 从生成时的句柄取得，不凭同名路径认领完成值。
    pub(super) had_original: bool, // 回滚时区分原子恢复旧文件与删除本次新增文件。
    pub(super) backup_ready: bool, // 旧目标已经复制或硬链接到backup。
    pub(super) published: bool,    // stage已经原子替换正式目标。
}

/// 创建文件前统一核对正式目标并冻结依赖，不再用原始路径逐项扫描。
pub(super) fn prepare_staged_targets(
    writes: &[PreparedWrite<'_>],
    tag: &str,
) -> Result<Vec<StagedWrite>, TransactionFailure> {
    let mut targets = BTreeMap::new();
    let mut staged = Vec::with_capacity(writes.len());
    for (index, write) in writes.iter().enumerate() {
        let invalid = |message| TransactionFailure::before_publish(message)
            .at(FailurePhase::Preflight, &write.path, Vec::new());
        let target_key = asset_path_collision_key(&write.path); // 同批目标按跨平台词法身份去重。
        if targets.contains_key(&target_key) {
            return Err(invalid(format!(
                "场景保存批次包含重复目标：{}",
                write.path.display()
            ))); // 重复正式路径不能靠写入顺序决定胜者。
        }
        let Some(parent) = write.path.parent().filter(|_| write.path.file_name().is_some()) else {
            return Err(invalid(format!(
                "场景保存目标没有有效文件名或父目录：{}",
                write.path.display()
            ))); // 内部stage必须能与正式目标同目录构造。
        };
        let file_name = write.path.file_name().and_then(|value| value.to_str()).ok_or_else(|| {
            invalid(format!("场景保存文件名不是有效Unicode：{}", write.path.display()))
        })?;
        let source = if let Some(path) = write.source_target() {
            let Some(&earlier) = targets.get(&asset_path_collision_key(path)) else {
                return Err(invalid(format!(
                    "场景保存派生目标{}依赖的较早stage不存在：{}",
                    write.path.display(),
                    path.display()
                )));
            };
            Some(earlier)
        } else {
            None
        };
        targets.insert(target_key, index);
        staged.push(StagedWrite {
            source,
            target: write.path.clone(), // 提交时才会变更正式路径。
            stage: parent.join(format!(".{file_name}.scene-save-{tag}-{index}.stage")), // 新完成值。
            backup: parent.join(format!(".{file_name}.scene-save-{tag}-{index}.backup")), // 旧快照。
            stage_id: None,      // stage_one成功后才取得清理所有权。
            had_original: false, // 父事务replace_one会在备份前冻结真实存在性。
            backup_ready: false, // 尚未接触旧目标。
            published: false,    // 尚未发布新目标。
        });
    }
    Ok(staged)
}

/// 按当前项类型写入字节或调用依赖stage的外部文件生成器。
pub(super) fn stage_one(
    write: PreparedWrite<'_>,    // 当前唯一待生成项。
    staged: &mut StagedWrite,    // 当前项的事务内部路径和所有权状态。
    source_stage: Option<&Path>, // 外部文件生成项取得的已完成依赖stage。
) -> Result<(), String> {
    let parent = staged
        .stage
        .parent()
        .expect("stage与已验证正式目标位于同一父目录"); // prepare_staged_targets已建立同目录身份。
    std::fs::create_dir_all(parent)
        .map_err(|error| format!("创建场景保存目录{}失败：{error}", parent.display()))?; // IO仍只发生在后台任务。
    match write.into_producer() {
        PreparedProducer::Bytes(produce) => stage_bytes(produce, staged), // 普通项保持原逐项字节写入路径。
        PreparedProducer::Stream(produce) => stage_stream(produce, staged), // 流式JSON不使用容量门槛。
        PreparedProducer::FromStagedFile {
            source_target,
            produce,
        } => {
            let source_stage = source_stage.ok_or_else(|| {
                format!(
                    "场景保存派生目标{}缺少已完成stage：{}",
                    staged.target.display(),
                    source_target.display()
                )
            })?; // 防御未来调用绕过prepare_staged_targets。
            stage_generated_file(produce, source_stage, staged) // 外部工具只接触两个内部stage路径。
        }
    }
}

fn stage_stream(produce: StreamProducer<'_>, staged: &mut StagedWrite) -> Result<(), String> {
    let file = create_transaction_file(&staged.stage)?;
    let mut writer = std::io::BufWriter::new(file);
    let result = produce(&mut writer)
        .and_then(|()| writer.flush().map_err(|error| error.to_string()))
        .and_then(|()| {
            writer
                .get_ref()
                .sync_all()
                .map_err(|error| error.to_string())
        });
    let result = result.map_err(|error| format!("流式写入{}失败：{error}", staged.target.display()));
    complete_stage(staged, writer.get_ref(), result)
}

/// 把借用、共享或独占字节写入当前唯一stage并同步落盘。
fn stage_bytes(
    produce: BytesProducer<'_>, // 当前项只执行一次的字节生成器。
    staged: &mut StagedWrite,   // 当前事务目标状态。
) -> Result<(), String> {
    let bytes = produce()?; // 当前大型派生只在这一项的stage即将写入时存在。
    let mut file = create_transaction_file(&staged.stage)?; // create_new拒绝未知遗留文件。
    let write_result = file
        .write_all(bytes.as_slice()) // 一次写入完整当前项。
        .and_then(|()| file.sync_all()); // 完成值刷新成功后才取得stage资格。
    drop(bytes); // 本项stage完整落盘后立刻释放KTX2/GLB，不叠加下一项峰值。
    let result = write_result.map_err(|error| format!("写入场景事务暂存文件{}失败：{error}", staged.stage.display()));
    complete_stage(staged, &file, result)
}

fn complete_stage(staged: &mut StagedWrite, file: &File, result: Result<(), String>) -> Result<(), String> {
    staged.stage_id = Some(complete_output(&staged.stage, file, result)?);
    Ok(())
}

/// 暂存和独立备份共用原写入句柄认领。无论成功还是失败，都不能登记或删除换进来的同名文件。
pub(super) fn complete_output(path: &Path, file: &File, result: Result<(), String>) -> Result<[u64; 2], String> {
    let id = confirmed_id(path, file)?;
    if let Err(error) = result {
        let _ = std::fs::remove_file(path);
        return Err(error);
    }
    Ok(id)
}

/// 让受检生成器直接写出当前stage，避免大型Blend再次读入Rust内存。
fn stage_generated_file(
    produce: StagedFileProducer<'_>, // 接收依赖stage和当前输出stage的单次生成器。
    source_stage: &Path,             // 已经sync且尚未正式发布的不可变依赖。
    staged: &mut StagedWrite,        // 当前输出stage所有权。
) -> Result<(), String> {
    if std::fs::symlink_metadata(&staged.stage).is_ok() {
        return Err(format!(
            "场景事务外部生成stage已经存在：{}",
            staged.stage.display()
        )); // 与create_new字节路径保持相同不覆盖语义。
    }
    if let Err(error) = produce(source_stage, &staged.stage) {
        let _ = std::fs::remove_file(&staged.stage); // 生成器部分输出只属于本事务精确stage。
        return Err(error); // 正式目标尚未开始发布，原诊断直接返回。
    }
    let metadata = std::fs::symlink_metadata(&staged.stage).map_err(|error| {
        format!(
            "场景事务外部生成器没有形成stage {}：{error}",
            staged.stage.display()
        )
    })?; // 外部进程零退出但没写文件仍属于失败。
    if !metadata.file_type().is_file() || metadata.len() == 0 {
        let _ = std::fs::remove_file(&staged.stage); // 空文件或非普通文件不能进入提交集合。
        return Err(format!(
            "场景事务外部生成stage不是非空普通文件：{}",
            staged.stage.display()
        )); // 正式目标保持旧版本。
    }
    let file = OpenOptions::new()
        .read(true) // 保留完成值读取资格供文件系统刷新。
        .write(true) // Windows FlushFileBuffers需要可写句柄。
        .open(&staged.stage)
        .map_err(|error| format!("打开场景事务外部生成stage {}失败：{error}", staged.stage.display()))?;
    let result = file.sync_all().map_err(|error| format!("刷新场景事务外部生成stage {}失败：{error}", staged.stage.display()));
    complete_stage(staged, &file, result)
}

/// 创建字节项独占stage文件。
fn create_transaction_file(path: &Path) -> Result<File, String> {
    OpenOptions::new()
        .write(true) // 当前项只需要顺序写入。
        .create_new(true) // 不覆盖崩溃遗留或外部同名文件。
        .open(path)
        .map_err(|error| format!("创建场景事务暂存文件{}失败：{error}", path.display())) // 返回正式可诊断内部路径。
}

/// 删除本事务确实生成完成但尚未发布的stage。
pub(super) fn cleanup_stages(staged: &[StagedWrite]) {
    for item in staged {
        if item.stage_id.is_some_and(|id| file_id(&item.stage, false) == Ok(id)) {
            let _ = std::fs::remove_file(&item.stage); // 只清除本事务确实创建并仍持有的stage。
        }
    }
}
