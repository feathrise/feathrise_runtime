//! 联合保存断点。唯一正式发布循环在父模块；恢复只辨认已经落盘的结果和可证明的回滚操作。
//! 同根最多一批，串行复用保存 worker。内存只保留清单与摘要，备份和大文件摘要均流式处理。

mod files;
mod store;

use super::{FailurePhase, PreparedWrite, StagedWrite, TransactionFailure, prepare_backup,
    prepare_staged_targets, rollback_all};
use files::{Stamp, exists, expect, stamp, sync_parent, validate};
pub use files::is_save_artifact;
pub(super) use files::{confirmed_id, file_id};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use store::{CHECKED, COMMITTED, PENDING, Store};
#[cfg(all(test, windows))]
pub(super) use store::pending_path;

#[cfg(test)]
std::thread_local! {
    pub(super) static FULL_CHECKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Header {
    version: u8,
    root: PathBuf,
    directory_id: [u64; 2],
    records: store::RecordIds,
    tag: String,
    targets: Vec<Target>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Target {
    name: String,
    old: Option<Stamp>,
}

pub(super) struct Journal {
    store: Store,
    header: Header,
    stages: Vec<Stamp>,
    copies: Vec<Option<Stamp>>,
    // 本次清理确实标记成功之后，退役失败的回执才可以核 CHECKED。
    checked_here: bool,
}

fn preflight(target: &Path, message: String) -> TransactionFailure {
    TransactionFailure::before_publish(message).at(FailurePhase::Preflight, target, Vec::new())
}

fn target_name(root: &Path, canonical: &Path, path: &Path) -> Result<String, String> {
    let relative = path.strip_prefix(root).or_else(|_| path.strip_prefix(canonical))
        .map_err(|_| format!("联合保存路径越出资产根：{}", path.display()))?;
    let name = relative.to_str().ok_or("场景目标路径不是有效 Unicode")?;
    #[cfg(windows)]
    let name = name.replace('\\', "/");
    let name = name.to_owned();
    validate(canonical, &name)?;
    Ok(name)
}

pub(super) enum Finish { Pending, Published, ResumeCommitted }

impl Journal {
    pub fn begin(root: &Path, tag: &str, items: &[StagedWrite]) -> Result<Self, TransactionFailure> {
        let first = |message| preflight(&items[0].target, message);
        let mut store = Store::acquire(root, false).map_err(first)?;
        store.ensure_idle().map_err(first)?;
        let mut targets = Vec::with_capacity(items.len());
        for item in items {
            let fail = |message| preflight(&item.target, message);
            let name = target_name(root, &store.root, &item.target).map_err(fail)?;
            // PID 可复用。旧版同名残件即使摘要恰巧相同，也不能由新批次认领。
            expect(&item.stage, None).map_err(fail)?;
            expect(&item.backup, None).map_err(fail)?;
            targets.push(Target { name, old: stamp(&item.target).map_err(fail)? });
        }
        let header = Header {
            version: 1,
            root: store.root.clone(),
            directory_id: file_id(&store.root, true).map_err(first)?,
            records: store.start().map_err(first)?,
            tag: tag.to_owned(),
            targets,
        };
        // 首个生成器运行前先刷两份意图。每个已完成的 stage、backup 按序各占一行。
        store.append(&header, true).map_err(first)?;
        Ok(Self { store, header, stages: Vec::new(), copies: Vec::new(), checked_here: false })
    }

    pub(super) fn check_path(&self, index: usize) -> Result<(), String> {
        if file_id(&self.store.root, true)? != self.header.directory_id {
            return Err("资产根已换代，停止场景事务".into());
        }
        validate(&self.store.root, &self.header.targets[index].name)
    }

    pub fn record_stage(&mut self, item: &StagedWrite) -> Result<(), String> {
        self.check_path(self.stages.len())?;
        let new = stamp(&item.stage)?.ok_or("新暂存文件消失")?;
        if item.stage_id != Some(new.id) {
            return Err(format!("登记前暂存文件已被替换：{}", item.stage.display()));
        }
        sync_parent(&item.stage)?;
        self.store.append(&new, false)?;
        self.stages.push(new);
        Ok(())
    }

    pub fn backup(&mut self, item: &mut StagedWrite) -> Result<(), String> {
        let index = self.copies.len();
        self.check_path(index)?;
        let old = self.header.targets[index].old.as_ref();
        expect(&item.target, old)?;
        let id = prepare_backup(item, true)?;
        self.record_backup(item, id)
    }

    pub(super) fn record_backup(&mut self, item: &StagedWrite, id: Option<[u64; 2]>) -> Result<(), String> {
        let index = self.copies.len();
        let old = self.header.targets[index].old.as_ref();
        let copy = stamp(&item.backup)?;
        if !match (old, &copy, id) {
            (Some(a), Some(b), Some(created)) => b.id == created && a.id != b.id && a.hash == b.hash,
            (None, None, None) => true,
            _ => false,
        } {
            return Err(format!("无法核实独立旧副本：{}", item.target.display()));
        }
        sync_parent(&item.backup)?;
        let complete = index + 1 == self.header.targets.len();
        self.store.append(&copy, complete)?;
        self.copies.push(copy);
        if complete {
            self.store.verify(PENDING)?;
        }
        Ok(())
    }

    pub fn check_publish(&self, item: &StagedWrite, index: usize) -> Result<fs::File, String> {
        self.store.verify(PENDING)?;
        self.check_path(index)?;
        expect(&item.backup, self.copies[index].as_ref())?;
        let stage = &self.stages[index];
        files::guarded(&item.stage, stage, || expect(&item.target, self.header.targets[index].old.as_ref()))
    }

    pub fn check_undo(&self, item: &StagedWrite, index: usize) -> Result<fs::File, String> {
        // 回滚同样可能在 Windows 共享冲突后重试，不能沿用等待前的双凭据。
        self.store.verify(PENDING)?;
        self.check_path(index)?;
        let stage = &self.stages[index];
        match &self.copies[index] {
            Some(copy) => files::guarded(&item.backup, copy, || expect(&item.target, Some(stage))),
            None => files::guarded(&item.target, stage, || expect(&item.backup, None)),
        }
    }

    pub fn commit(&self, items: &[StagedWrite]) -> Result<(), String> {
        // 整批新件、旧副本与清单必须对应实际提交这一次尝试。清单仍只整读一次。
        self.store.mark(PENDING, COMMITTED, |_| {
            for (i, item) in items.iter().enumerate() {
                self.check_path(i)?;
                expect(&item.backup, self.copies[i].as_ref())?;
                expect(&item.target, Some(&self.stages[i]))?;
                sync_parent(&item.target)?;
            }
            Ok(())
        })
    }

    fn old_or_restored(&self, item: &StagedWrite, index: usize, actual: Option<Stamp>) -> Result<(), String> {
        if actual == self.header.targets[index].old {
            return Ok(());
        }
        // 上次恢复可能恰好在 backup 原子换回之后退出。此时文件号随独立副本移动。
        if let Some(Some(copy)) = self.copies.get(index)
            && actual.as_ref() == Some(copy) && !exists(&item.backup, false)?
        {
            return Ok(());
        }
        Err(format!("正式目标已被外部改写，保留事务：{}", item.target.display()))
    }

    fn check_target(&self, item: &StagedWrite, i: usize, phase: &str) -> Result<(), String> {
        self.check_path(i)?;
        if phase == COMMITTED {
            expect(&item.target, self.stages.get(i))
        } else {
            self.old_or_restored(item, i, stamp(&item.target)?)
        }
    }

    fn artifacts(&self, items: &[StagedWrite], cleanup: Option<&str>) -> Result<(), String> {
        for (i, item) in items.iter().enumerate() {
            self.check_path(i)?;
            let copy = self.copies.get(i).and_then(Option::as_ref);
            let mut unchecked = cleanup;
            for (path, expected) in [(&item.stage, self.stages.get(i)), (&item.backup, copy)] {
                if !exists(path, false)? {
                    if path == &item.backup && item.published && item.had_original {
                        return Err(format!("已发布项缺少旧副本，请保留现场：{}", path.display()));
                    }
                    continue;
                }
                // 未完成的外部生成器可能没来得及登记文件号，不能只凭文件名删除。
                let known = expected.ok_or_else(|| format!("未登记的暂存或备份，请保留：{}", path.display()))?;
                let Some(phase) = cleanup else { expect(path, Some(known))?; continue; };
                let file = files::guarded(path, known, || self.check_target(item, i, phase))?;
                fs::remove_file(path).map_err(|e| format!("清理{}失败：{e}", path.display()))?;
                drop(file);
                sync_parent(path)?;
                unchecked = None;
            }
            // 纯新增、已换回等情形没有残件可触发上方检查，仍须确认正式件。
            if let Some(phase) = unchecked { self.check_target(item, i, phase)?; }
        }
        Ok(())
    }

    pub(super) fn finish(&mut self, items: &[StagedWrite], mode: Finish) -> Result<(), String> {
        let phase = if matches!(mode, Finish::Pending) { PENDING } else { COMMITTED };
        self.store.verify(phase)?;
        for (i, item) in items.iter().enumerate() {
            self.check_target(item, i, phase)?;
            if phase == PENDING && self.copies.len() == items.len() {
                sync_parent(&item.target)?;
            }
        }
        self.artifacts(items, None)?;
        #[cfg(test)]
        if let Some(action) = super::tests::BEFORE_CLEANUP.take() { action(); }
        self.store.verify(phase)?;
        self.artifacts(items, Some(phase))?;
        #[cfg(test)]
        if let Some(action) = super::tests::BEFORE_CHECKED.take() { action(); }
        self.store.mark(phase, CHECKED, |retry| {
            // 续清或回滚时，先清过的正式件可能在处理后续项时又被改写，首标前也要复核。
            // 刚在原进程提交成功的正常路径沿用逐项检查；遇占用重试始终重查。
            if retry || !matches!(mode, Finish::Published) {
                for (i, item) in items.iter().enumerate() { self.check_target(item, i, phase)?; }
            }
            Ok(())
        })?;
        self.checked_here = true;
        self.store.retire()
    }

    pub fn abort_preparation(&mut self, items: &[StagedWrite], error: &mut String) {
        self.store.close_writers();
        if let Err(reason) = self.finish(items, Finish::Pending) {
            error.push_str(&format!("；保留未核实的事务：{reason}"));
        }
    }

    /// 仅在撤回或收尾报错时复算。发布依次进行，未恢复清单只列曾发布的前缀，
    /// 而允许旧版资源重新交接还要求未发布路径和两份凭据都可验证。
    pub(super) fn rollback_receipt(&self, items: &[StagedWrite], published: usize) -> (bool, Vec<PathBuf>) {
        let mut complete = self.store.verify(if self.checked_here { CHECKED } else { PENDING }).is_ok();
        let mut unrestored = Vec::new();
        for (i, item) in items.iter().enumerate() {
            if item.published || self.check_target(item, i, PENDING).is_err() {
                complete = false;
                if i < published { unrestored.push(item.target.clone()); }
            }
        }
        (complete, unrestored)
    }

    pub fn undo(&mut self, items: &mut [StagedWrite]) -> Result<(), String> {
        // 同进程失败只认发布循环已记下的正式件，不按用户文件猜测它是否发布过。
        for (i, item) in items.iter().enumerate() {
            if item.published {
                self.check_path(i)?;
                expect(&item.target, Some(&self.stages[i]))?;
            }
        }
        self.rollback_verified(items)
    }

    // 各入口已核过正式件。整批备份通过后，逐件实际回滚时仍复查正式件和备份。
    fn rollback_verified(&mut self, items: &mut [StagedWrite]) -> Result<(), String> {
        self.store.verify(PENDING)?;
        self.artifacts(items, None)?;
        let errors = rollback_all(items, Some(self));
        if !errors.is_empty() {
            return Err(errors.join("；"));
        }
        self.finish(items, Finish::Pending)
    }
}

fn decode<T: serde::de::DeserializeOwned>(line: &str) -> Result<T, String> {
    serde_json::from_str(line).map_err(|e| format!("场景事务记录损坏：{e}"))
}

fn read_journal(mut store: Store, phase: &str) -> Result<(Journal, Vec<StagedWrite>), String> {
    let text = std::str::from_utf8(&store.bytes).map_err(|e| e.to_string())?;
    let mut lines = text.strip_suffix('\n').ok_or("场景事务记录被截断")?.split('\n');
    let header: Header = decode(lines.next().ok_or("缺少场景事务记录")?)?;
    store.ids = header.records;
    store.verify(phase)?;
    if header.version != 1 || header.root != store.root || header.targets.is_empty()
        || file_id(&store.root, true)? != header.directory_id
        || !header.tag.split_once('-').is_some_and(|(pid, n)| pid.parse::<u32>().is_ok() && n.parse::<u64>().is_ok())
    {
        return Err("场景事务版本、资产根或批号不符".into());
    }
    let mut writes = Vec::with_capacity(header.targets.len());
    for target in &header.targets {
        validate(&store.root, &target.name)?;
        writes.push(PreparedWrite::new(store.root.join(&target.name), Vec::new()));
    }
    let items = prepare_staged_targets(&writes, &header.tag).map_err(|e| e.message().to_owned())?;
    let stages = lines.by_ref().take(items.len()).map(decode).collect::<Result<Vec<Stamp>, _>>()?;
    let copies = lines.map(decode).collect::<Result<Vec<Option<Stamp>>, _>>()?;
    if copies.len() > items.len() {
        return Err("场景事务清单存在多余记录".into());
    }
    Ok((Journal { store, header, stages, copies, checked_here: false }, items))
}

/// 独立运行、导出在扫描前只读核对。返回后不持有锁，工程版本与快照仍由调用方验证。
/// 旧工程可能尚无资产目录，此处不创建目录，也不替代工程完整性检查。
pub fn ensure_no_pending_writes(root: &Path) -> Result<(), String> {
    if !exists(root, true)? {
        return Ok(());
    }
    Store::acquire(root, true)?.ensure_idle()
}

/// 启动时在读取工程前调用。返回本次恢复或核实的批次数。只有可信的已提交记录允许保留新版本；
/// 未提交时逐个确认原件、新件或已恢复的旧副本。损坏、外改或归属不明时停止并保留证据。
pub fn recover_interrupted_writes(root: &Path) -> Result<usize, String> {
    if !exists(root, true)? {
        return Ok(0);
    }
    let mut store = Store::acquire(root, false)?;
    let Some(phase) = store.load()? else { return Ok(0); };
    let (mut journal, mut items) = read_journal(store, phase)?;
    if phase == CHECKED {
        // 已核标记只会在最后一件残件删除后出现。若两者并存，不能凭改名退役凭据。
        for item in &items {
            if exists(&item.stage, false)? || exists(&item.backup, false)? {
                return Err(format!("已核标记与事务残件冲突，请保留现场：{}", item.target.display()));
            }
        }
        journal.store.retire()?;
    } else if phase == COMMITTED {
        if journal.copies.len() != items.len() {
            return Err("已提交事务缺少完整的写入清单".into());
        }
        journal.finish(&items, Finish::ResumeCommitted)?;
    } else {
        // 清单未收齐时正式发布尚未开始。只核实原件并清理已经登记的临时件。
        let ready = journal.copies.len() == items.len();
        for (i, item) in items.iter_mut().enumerate() {
            journal.check_path(i)?;
            let actual = stamp(&item.target)?;
            if ready && actual.as_ref() == journal.stages.get(i) {
                item.had_original = journal.header.targets[i].old.is_some();
                item.published = true;
            } else {
                journal.old_or_restored(item, i, actual)?;
            }
        }
        journal.rollback_verified(&mut items)?;
    }
    Ok(1)
}
