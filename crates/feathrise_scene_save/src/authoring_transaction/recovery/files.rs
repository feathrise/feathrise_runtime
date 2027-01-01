//! 恢复只认可本机登记过的正式路径、同目录临时文件和实际文件号。摘要相同不能证明所有权。

use feathrise_scene_data::authoring_io::{file_hash, safe_content_path};
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::ErrorKind;
use std::path::Path;

pub(super) const DIRECTORY: &str = ".feathrise-save";

/// 写凭据、清残件都要跨越多次读盘。Windows 不共享写，路径改名另由原句柄与文件号核对。
pub(super) fn without_shared_writes() -> fs::OpenOptions {
    let options = File::options();
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_DELETE, FILE_SHARE_READ};
        let mut options = options;
        options.share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE);
        options
    }
    #[cfg(not(windows))]
    options
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Stamp {
    pub id: [u64; 2],
    pub hash: String,
}

pub(super) fn exists(path: &Path, directory: bool) -> Result<bool, String> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(format!("检查{}失败：{error}", path.display())),
    };
    #[cfg(windows)]
    let redirected = {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    };
    #[cfg(not(windows))]
    let redirected = meta.is_symlink();
    if redirected || if directory { !meta.is_dir() } else { !meta.is_file() } {
        return Err(format!("事务路径类型不符或被重定向：{}", path.display()));
    }
    Ok(true)
}

#[cfg(windows)]
fn identity(file: &File) -> std::io::Result<([u64; 2], u64)> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle};

    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // 句柄持有到调用结束。Windows 文件号须和卷号合用，硬链接不能充当独立备份。
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    let index = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
    Ok(([info.dwVolumeSerialNumber.into(), index], info.nNumberOfLinks.into()))
}

#[cfg(unix)]
fn identity(file: &File) -> std::io::Result<([u64; 2], u64)> {
    use std::os::unix::fs::MetadataExt;
    let meta = file.metadata()?;
    Ok(([meta.dev(), meta.ino()], meta.nlink()))
}

#[cfg(not(any(windows, unix)))]
fn identity(_: &File) -> std::io::Result<([u64; 2], u64)> {
    Err(std::io::Error::other("当前平台不能确认事务文件身份"))
}

pub(in crate::authoring_transaction) fn file_id(path: &Path, directory: bool) -> Result<[u64; 2], String> {
    if !exists(path, directory)? {
        return Err(format!("缺少事务文件：{}", path.display()));
    }
    let mut options = File::options();
    #[cfg(windows)]
    if directory {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS);
    }
    let (id, links) = options.read(true).open(path).and_then(|file| identity(&file))
        .map_err(|error| format!("读取{}文件号失败：{error}", path.display()))?;
    if !directory && links != 1 {
        return Err(format!("事务文件存在硬链接：{}", path.display()));
    }
    Ok(id)
}

/// 生成器可以在持有输出句柄时移动文件。后续登记与清理必须同时认出原句柄和当前路径。
pub(in crate::authoring_transaction) fn confirmed_id(path: &Path, file: &File) -> Result<[u64; 2], String> {
    let (id, links) = identity(file).map_err(|e| format!("读取{}原句柄失败：{e}", path.display()))?;
    if links != 1 || file_id(path, false)? != id {
        return Err(format!("事务文件与原写入句柄不符，已保留现场：{}", path.display()));
    }
    Ok(id)
}

/// 阻止外部可写句柄随暂存或备份一起进入正式路径。返回值持有到本次替换或删除结束。
pub(super) fn guarded(path: &Path, known: &Stamp, check_target: impl FnOnce() -> Result<(), String>)
    -> Result<File, String> {
    if !exists(path, false)? { return Err(format!("事务文件缺失：{}", path.display())); }
    let file = without_shared_writes().read(true).open(path)
        .map_err(|e| format!("保护事务文件{}失败：{e}", path.display()))?;
    expect(path, Some(known))?;
    check_target()?;
    if confirmed_id(path, &file)? != known.id {
        return Err(format!("事务文件已被替换：{}", path.display()));
    }
    Ok(file)
}

pub(super) fn stamp(path: &Path) -> Result<Option<Stamp>, String> {
    if !exists(path, false)? {
        return Ok(None);
    }
    let id = file_id(path, false)?;
    let hash = file_hash(path)?;
    if hash == "missing" || id != file_id(path, false)? {
        return Err(format!("读取时文件发生替换：{}", path.display()));
    }
    Ok(Some(Stamp { id, hash }))
}

pub(super) fn expect(path: &Path, value: Option<&Stamp>) -> Result<(), String> {
    // 只需证明路径空闲时，遇到同名外部文件直接拒绝，不读取与本批无关的正文。
    let matches = match value {
        Some(expected) => stamp(path)?.as_ref() == Some(expected),
        None => !exists(path, false)?,
    };
    if !matches {
        return Err(format!("事务文件缺失或被外部修改，请保留现场：{}", path.display()));
    }
    Ok(())
}

/// 传入一个目录项名，识别事务专用目录和同目录暂存器的完整保留名。
/// 保存和导出共用此判断。命中只表示需要隔离，绝不能据此删除文件。
pub fn is_save_artifact(name: &str) -> bool {
    if name.eq_ignore_ascii_case(DIRECTORY) { return true; }
    let Some(name) = name.strip_prefix('.') else { return false; };
    if name.contains(['/', '\\']) { return false; }
    let name = name.to_ascii_lowercase();
    let Some((target, suffix)) = name.rsplit_once(".scene-save-") else { return false; };
    let Some((tag, extension)) = suffix.rsplit_once('.') else { return false; };
    if target.is_empty() || !matches!(extension, "stage" | "backup") { return false; }
    let mut parts = tag.split('-');
    (0..3).all(|_| parts.next().is_some_and(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit())))
        && parts.next().is_none()
}

/// 清单只存相对目标。临时路径始终由同一暂存器推导，绝不直接采纳文件里提供的删除路径。
pub(super) fn validate(root: &Path, name: &str) -> Result<(), String> {
    let path = safe_content_path(root, name)?;
    let mut current = root.to_path_buf();
    for component in name.split('/') {
        if is_save_artifact(component) {
            return Err(format!("事务目标不能占用内部路径：{name}"));
        }
        current.push(component);
        exists(&current, current != path)?;
    }
    Ok(())
}

/// Windows 替换沿用 MoveFileExW 的写穿透。Unix 额外刷新承载目录项的父目录。
pub(super) fn sync_parent(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    if let Some(parent) = path.parent() {
        File::open(parent).and_then(|d| d.sync_all())
            .map_err(|e| format!("刷新目录{}失败：{e}", parent.display()))?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::is_save_artifact;

    #[test]
    fn reserved_save_names_distinguish_user_backups_from_transaction_artifacts() {
        for name in [".feathrise-save", ".FEATHRISE-SAVE", ".scene.glb.scene-save-12-0-3.stage",
            ".目录.scene-save-42-1-10.backup", "..hidden.scene-save-7-2-0.STAGE"] {
            assert!(is_save_artifact(name), "{name}");
        }
        for name in ["keep.backup", ".private.stage", ".feathrise-save-copy", "asset/.feathrise-save",
            ".a/b.scene-save-1-2-3.stage", "name.scene-save-1-2-3.stage", "..scene-save-1-2-3.stage",
            ".x.scene-save-old.backup", ".x.scene-save-1-2.stage", ".x.scene-save-1--3.backup",
            ".x.scene-save-1-+2-3.stage", ".x.scene-save-1-2-3-4.stage", ".x.scene-save-1-2-3.stage.tmp"] {
            assert!(!is_save_artifact(name), "{name}");
        }
    }
}
