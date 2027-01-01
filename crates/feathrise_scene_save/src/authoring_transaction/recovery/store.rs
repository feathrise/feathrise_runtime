//! 一份工程清单配一份本机凭据。工程可以由外部提供，不能靠它自带的摘要授权覆盖或删除文件。
//! 提交点是本机凭据的原子改名。回收完成后先标记已核，再移除工程清单，最后移除凭据。

use super::files::{DIRECTORY, confirmed_id, exists, file_id, sync_parent};
use super::super::atomic::atomic_replace_checked;
use feathrise_scene_data::authoring_io::content_author_lock_path;
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{Seek, Write};
use std::path::{Path, PathBuf};

pub(super) const PENDING: &str = "pending";
pub(super) const COMMITTED: &str = "committed";
pub(super) const CHECKED: &str = "checked";

/// 只有本批创建的目录和两份原记录允许追加或退役。即使项目清单字节相同也不能认领替代文件。
#[derive(Clone, Copy, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RecordIds {
    directory: [u64; 2],
    local: [u64; 2],
    manifest: [u64; 2],
}

pub(super) struct Store {
    pub root: PathBuf,
    manifest: PathBuf,
    local: PathBuf,
    _lock: Option<File>,
    writers: Option<[File; 2]>,
    #[cfg(unix)]
    changes: [(i64, i64); 2],
    pub ids: RecordIds,
    pub bytes: Vec<u8>,
}

#[cfg(all(test, windows))]
pub(in crate::authoring_transaction) fn pending_path(root: &Path) -> PathBuf {
    Store::acquire(root, true).unwrap().witness(PENDING)
}

fn state_root() -> Result<PathBuf, String> {
    #[cfg(windows)]
    let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    #[cfg(not(windows))]
    let local = std::env::var_os("XDG_STATE_HOME").map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|p| PathBuf::from(p).join(".local/state")));
    Ok(local.filter(|p| p.is_absolute()).ok_or("无法确定本机用户状态目录")?
        .join("Feathrise").join("SceneSave"))
}

fn io(error: std::io::Error) -> String {
    format!("场景事务记录读写失败：{error}")
}

impl Store {
    pub fn acquire(root: &Path, read_only: bool) -> Result<Self, String> {
        if !exists(root, true)? {
            return Err(format!("资产根不存在：{}", root.display()));
        }
        let root = root.canonicalize().map_err(io)?;
        let mut base = state_root()?;
        if !read_only {
            fs::create_dir_all(&base).map_err(io)?;
        }
        if exists(&base, true)? {
            base = base.canonicalize().map_err(io)?;
        }
        if base.starts_with(&root) || root.starts_with(&base) {
            return Err("资产根和本机事务目录不能重叠".into());
        }
        // 场景保存调用方已持有领域作者锁。另取同一规范根键的事务锁，覆盖工具、恢复和重入。
        let key = content_author_lock_path(&root)?;
        let local = base.join(key.file_name().ok_or("缺少作者锁键")?);
        let lock = if exists(&local, false)? || !read_only {
            let file = File::options().read(true).write(!read_only).create(!read_only).truncate(false)
                .open(&local).map_err(io)?;
            file.try_lock().map_err(|e| format!("另一场景保存或恢复正在使用资产根：{e}"))?;
            Some(file)
        } else {
            None // 旧工程的纯检查不创建目录或锁。退出检查前再排除并发的首次保存。
        };
        let manifest = root.join(DIRECTORY).join("manifest.jsonl");
        Ok(Self {
            root, manifest, local, _lock: lock, writers: None, ids: RecordIds::default(), bytes: Vec::new(),
            #[cfg(unix)]
            changes: [(0, 0); 2],
        })
    }

    fn directory(&self) -> &Path {
        self.manifest.parent().unwrap()
    }

    fn witness(&self, phase: &str) -> PathBuf {
        self.local.with_extension(phase)
    }

    fn phase(&self) -> Result<Option<&'static str>, String> {
        let mut found = None;
        for state in [PENDING, COMMITTED, CHECKED] {
            if exists(&self.witness(state), false)? && found.replace(state).is_some() {
                return Err("发现相互矛盾的本机事务凭据，已保留现场".into());
            }
        }
        Ok(found)
    }

    pub fn ensure_idle(&self) -> Result<(), String> {
        if self.phase()?.is_some() || exists(self.directory(), true)?
            || (self._lock.is_none() && exists(&self.local, false)?)
        {
            return Err("发现未清理的场景事务，请先关闭并恢复后重试".into());
        }
        Ok(())
    }

    pub fn start(&mut self) -> Result<RecordIds, String> {
        self.ensure_idle()?;
        fs::create_dir(self.directory()).map_err(io)?;
        sync_parent(self.directory())?;
        // 全程只向 create_new 得到的原始句柄写入，生成器执行期间不按路径重新打开写端。
        let local = self.witness(PENDING);
        let mut options = super::files::without_shared_writes();
        options.write(true).create_new(true);
        let writers = [options.open(&local).map_err(io)?, options.open(&self.manifest).map_err(io)?];
        self.ids = RecordIds {
            directory: file_id(self.directory(), true)?,
            local: confirmed_id(&local, &writers[0])?,
            manifest: confirmed_id(&self.manifest, &writers[1])?,
        };
        self.writers = Some(writers);
        Ok(self.ids)
    }

    pub fn append(&mut self, record: &impl serde::Serialize, flush: bool) -> Result<(), String> {
        let mut line = serde_json::to_vec(record).map_err(|e| e.to_string())?;
        line.push(b'\n');
        let complete = flush && !self.bytes.is_empty();
        // 同一对写句柄按顺序增长。先确认两边都处在上次末尾，封存后再整份核对，避免反复读前缀。
        let position = self.bytes.len() as u64;
        let local = self.witness(PENDING);
        if self.phase()? != Some(PENDING) || file_id(self.directory(), true)? != self.ids.directory {
            return Err("场景事务阶段或目录发生变化，停止追加".into());
        }
        let paths = [&local, &self.manifest];
        let ids = [self.ids.local, self.ids.manifest];
        let writers = self.writers.as_mut().ok_or("场景事务记录已封存")?;
        for (i, file) in writers.iter_mut().enumerate() {
            let meta = file.metadata().map_err(io)?;
            if file_id(paths[i], false)? != ids[i] || meta.len() != position || file.stream_position().map_err(io)? != position {
                return Err("场景事务记录已被替换或长度变化，停止追加".into());
            }
            #[cfg(unix)]
            if position != 0 && changed(&meta) != self.changes[i] {
                return Err("场景事务记录已被外部修改，停止追加".into());
            }
        }
        for (i, file) in writers.iter_mut().enumerate() {
            file.write_all(&line).map_err(io)?;
            if flush {
                file.sync_all().map_err(io)?;
                sync_parent(paths[i])?;
            }
            #[cfg(unix)]
            { self.changes[i] = changed(&file.metadata().map_err(io)?); }
        }
        if complete {
            self.close_writers();
        }
        self.bytes.extend_from_slice(&line);
        Ok(())
    }

    pub fn close_writers(&mut self) {
        self.writers = None;
    }

    fn check_project(&self, checked: bool) -> Result<(), String> {
        let folder = exists(self.directory(), true)?;
        if folder {
            if file_id(self.directory(), true)? != self.ids.directory {
                return Err("场景事务目录已被替换，已保留现场".into());
            }
            for entry in fs::read_dir(self.directory()).map_err(io)? {
                if entry.map_err(io)?.path() != self.manifest {
                    return Err("场景事务目录含未知文件，保留现场".into());
                }
            }
        }
        if checked && (!folder || !exists(&self.manifest, false)?) {
            return Ok(());
        }
        if file_id(&self.manifest, false)? != self.ids.manifest
            || fs::metadata(&self.manifest).map_err(io)?.len() != self.bytes.len() as u64
            || fs::read(&self.manifest).map_err(io)? != self.bytes
        {
            return Err("工程清单与本机凭据不一致，已保留现场".into());
        }
        Ok(())
    }

    pub fn verify(&self, phase: &str) -> Result<(), String> {
        #[cfg(test)]
        super::FULL_CHECKS.set(super::FULL_CHECKS.get() + 1);
        let local = self.witness(phase);
        if self.phase()? != Some(phase)
            || file_id(&local, false)? != self.ids.local
            || fs::read(&local).map_err(io)? != self.bytes
        {
            return Err("场景事务凭据发生变化，停止处理".into());
        }
        // 清理备份之前必须确保已提交标记的改名持久化。若目录刷新失败，仍保留全套证据。
        if phase == COMMITTED {
            sync_parent(&local)?;
        }
        self.check_project(phase == CHECKED)
    }

    pub fn load(&mut self) -> Result<Option<&'static str>, String> {
        let Some(phase) = self.phase()? else {
            if exists(self.directory(), true)? {
                return Err("工程存在遗留事务但本机凭据缺失，不自动改写，请保留现场".into());
            }
            return Ok(None);
        };
        let path = self.witness(phase);
        file_id(&path, false)?;
        self.bytes = fs::read(path).map_err(io)?;
        Ok(Some(phase))
    }

    pub fn mark(&self, from: &str, to: &str, targets: impl Fn(bool) -> Result<(), String>) -> Result<(), String> {
        let mut retry = false;
        atomic_replace_checked(&self.witness(from), &self.witness(to), || {
            targets(retry)?;
            retry = true;
            self.verify(from)
        })
    }

    pub fn retire(&self) -> Result<(), String> {
        let checked = self.witness(CHECKED);
        // 已核标记只准继续清理记录，绝不会再碰正式目标。中断后目录或清单可能已删除。
        sync_parent(&checked)?;
        self.verify(CHECKED)?;
        if exists(self.manifest.as_path(), false)? {
            fs::remove_file(&self.manifest).map_err(io)?;
        }
        if exists(self.directory(), true)? {
            fs::remove_dir(self.directory()).map_err(io)?;
            sync_parent(self.directory())?;
        }
        fs::remove_file(&checked).map_err(io)?;
        sync_parent(&checked)
    }
}

/// Unix 的写锁仅是协作式约定。用变更时间识别原地等长改写，即使对方还原了修改时间。
#[cfg(unix)]
fn changed(meta: &fs::Metadata) -> (i64, i64) {
    use std::os::unix::fs::MetadataExt;
    (meta.ctime(), meta.ctime_nsec())
}
