//! 只在原恢复器的真实清理或重试边界干预自建夹具。人工补写清单不能证明持久提交点。

use super::*;

#[test]
fn cleanup_rechecks_target_before_retiring_its_backup() {
    let dir = interrupted();
    let root = &dir.0;
    let old = artifact(root, "-2.backup");
    let target = root.join("last");
    BEFORE_CLEANUP.set(Some(Box::new(move || fs::write(target, b"different").unwrap())));
    let result = recover_interrupted_writes(root);
    assert_eq!(fs::read(root.join("last")).unwrap(), b"different");
    assert!(result.is_err() && manifest(root).exists() && old.exists(),
        "残件预检后出现外改，不得丢失最后的旧副本和凭据：{result:?}");
    assert_eq!(fs::read(old).unwrap(), b"untouched");
    fs::write(root.join("last"), b"untouched").unwrap();
    assert_recovered(root);
}

#[test]
fn cleanup_rechecks_restored_and_missing_targets_without_artifacts() {
    // 首件旧副本已换回、新增件已撤回，两者都没有残件可触发按文件检查。
    for name in ["first", "added"] {
        let dir = interrupted();
        let root = &dir.0;
        let target = root.join(name);
        BEFORE_CLEANUP.set(Some(Box::new(move || fs::write(target, b"ext").unwrap())));
        assert!(recover_interrupted_writes(root).is_err());
        assert_eq!(fs::read(root.join(name)).unwrap(), b"ext");
        assert!(manifest(root).exists());
        if name == "first" { fs::write(root.join(name), b"old").unwrap(); }
        else { fs::remove_file(root.join(name)).unwrap(); }
        assert_recovered(root);
    }
}

#[test]
fn committed_addition_without_a_backup_must_still_match() {
    let dir = Fixture::new();
    let root = &dir.0;
    let target = root.join("added");
    BEFORE_CLEANUP.set(Some(Box::new(move || fs::write(target, b"ext").unwrap())));
    commit_recoverable_writes_checked(root, vec![write(root, "added")], |_, _| Ok(())).unwrap();
    assert_eq!(fs::read(root.join("added")).unwrap(), b"ext");
    assert!(manifest(root).exists() && recover_interrupted_writes(root).is_err());
    fs::write(root.join("added"), b"new").unwrap();
    assert_eq!(recover_interrupted_writes(root).unwrap(), 1);
    assert_eq!(recover_interrupted_writes(root).unwrap(), 0);
    assert_eq!(fs::read(root.join("added")).unwrap(), b"new");
}

#[test]
fn committed_cleanup_preserves_backup_if_the_published_target_changed() {
    let dir = Fixture::new();
    let root = &dir.0;
    let target = root.join("first");
    fs::write(&target, b"old").unwrap();
    BEFORE_CLEANUP.set(Some(Box::new(move || fs::write(target, b"ext").unwrap())));
    commit_recoverable_writes_checked(root, vec![write(root, "first")], |_, _| Ok(())).unwrap();
    assert_eq!(fs::read(root.join("first")).unwrap(), b"ext");
    assert!(manifest(root).exists() && recover_interrupted_writes(root).is_err());
    assert_eq!(fs::read(artifact(root, "-0.backup")).unwrap(), b"old");
    fs::write(root.join("first"), b"new").unwrap();
    assert_eq!(recover_interrupted_writes(root).unwrap(), 1);
    assert_eq!(fs::read(root.join("first")).unwrap(), b"new");
}

#[cfg(windows)]
fn deny_delete(path: &Path) -> File {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};
    File::options().read(true).share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE).open(path).unwrap()
}

#[cfg(windows)]
fn retry_after_external_change(change_manifest: bool) {
    let dir = interrupted();
    let root = &dir.0;
    let path = if change_manifest { manifest(root) } else { root.join("first") };
    let original = fs::read(&path).unwrap();
    let lock = deny_delete(&root.join("first"));
    let changed = path.clone();
    AFTER_RETRY_WAIT.set(Some(Box::new(move || {
        let mut bytes = fs::read(&changed).unwrap();
        bytes[0] ^= 1;
        fs::write(changed, bytes).unwrap();
        drop(lock);
    })));
    let error = recover_interrupted_writes(root).unwrap_err();
    assert_ne!(fs::read(&path).unwrap(), original, "没有触发真实重试");
    if change_manifest {
        assert!(error.contains("工程清单与本机凭据不一致"), "{error}");
        assert_eq!(fs::read(root.join("first")).unwrap(), b"new");
    } else {
        assert!(error.contains("first"), "{error}");
    }
    assert_eq!(fs::read(artifact(root, "-0.backup")).unwrap(), b"old");
    fs::write(path, original).unwrap();
    assert_recovered(root);
}

#[cfg(windows)]
#[test]
fn rollback_rechecks_manifest_after_a_real_sharing_conflict() { retry_after_external_change(true); }

#[cfg(windows)]
#[test]
fn rollback_rechecks_target_after_a_real_sharing_conflict() { retry_after_external_change(false); }

#[cfg(windows)]
#[test]
fn commit_mark_rechecks_published_targets_after_a_sharing_conflict() {
    let dir = Fixture::new();
    let root = &dir.0;
    fs::write(root.join("first"), b"old").unwrap();
    let pending = recovery::pending_path(root);
    let mut held = false;
    let result = commit_recoverable_writes_checked(root, vec![write(root, "first")], |_, _| {
        if !held {
            held = true;
            let lock = deny_delete(&pending);
            let target = root.join("first");
            AFTER_RETRY_WAIT.set(Some(Box::new(move || {
                assert_eq!(fs::read(&target).unwrap(), b"new");
                fs::write(target, b"ext").unwrap();
                drop(lock);
            })));
        }
        Ok(())
    });
    assert_eq!(fs::read(root.join("first")).unwrap(), b"ext");
    assert!(result.is_err() && pending.exists() && manifest(root).exists());
    assert_eq!(fs::read(artifact(root, "-0.backup")).unwrap(), b"old");
    fs::write(root.join("first"), b"new").unwrap();
    assert_eq!(recover_interrupted_writes(root).unwrap(), 1);
    assert_eq!(fs::read(root.join("first")).unwrap(), b"old");
}

#[cfg(windows)]
#[test]
fn checked_mark_rechecks_restored_files_after_a_sharing_conflict() {
    let dir = interrupted();
    let root = &dir.0;
    let pending = recovery::pending_path(root);
    let target = root.join("first");
    let lock = deny_delete(&pending);
    AFTER_RETRY_WAIT.set(Some(Box::new(move || {
        assert_eq!(fs::read(&target).unwrap(), b"old");
        fs::write(target, b"ext").unwrap();
        drop(lock);
    })));
    let result = recover_interrupted_writes(root);
    assert_eq!(fs::read(root.join("first")).unwrap(), b"ext");
    assert!(result.is_err() && pending.exists() && manifest(root).exists());
    fs::write(root.join("first"), b"old").unwrap();
    assert_recovered(root);
}

#[cfg(windows)]
#[test]
fn recovery_wont_move_someone_elses_open_writer_to_the_live_target() {
    use std::io::Write;
    let dir = interrupted();
    let root = &dir.0;
    let backup = artifact(root, "-0.backup");
    let mut writer = File::options().write(true).open(&backup).unwrap();
    let result = recover_interrupted_writes(root);
    // 仍然操作同一只原始句柄。若把其文件移上正式路径，后续写入会越过事务的所有核对。
    writer.write_all(b"ext").unwrap();
    drop(writer);
    assert_eq!(fs::read(root.join("first")).unwrap(), b"new");
    assert!(result.is_err() && manifest(root).exists());
    assert_eq!(fs::read(&backup).unwrap(), b"ext");
    fs::write(backup, b"old").unwrap();
    assert_recovered(root);
}

#[cfg(windows)]
#[test]
fn publish_wont_promote_a_stage_with_an_open_writer() {
    use std::io::Write;
    let dir = Fixture::new();
    let root = &dir.0;
    fs::write(root.join("first"), b"old").unwrap();
    let mut writer = None;
    let result = commit_recoverable_writes_checked(root, vec![write(root, "first")], |_, _| {
        if writer.is_none() {
            writer = Some(File::options().write(true).open(artifact(root, "-0.stage")).unwrap());
        }
        Ok(())
    });
    writer.take().unwrap().write_all(b"ext").unwrap();
    assert_eq!(fs::read(root.join("first")).unwrap(), b"old");
    assert!(result.is_err() && manifest(root).exists());
    let stage = artifact(root, "-0.stage");
    assert_eq!(fs::read(&stage).unwrap(), b"ext");
    fs::write(stage, b"new").unwrap();
    assert_eq!(recover_interrupted_writes(root).unwrap(), 1);
    assert_eq!(fs::read(root.join("first")).unwrap(), b"old");
}

#[cfg(windows)]
#[test]
fn cleanup_keeps_the_registered_backup_while_an_external_writer_is_open() {
    let dir = interrupted();
    let root = &dir.0;
    let path = artifact(root, "-2.backup");
    // 默认共享删除。旧的只读摘要检查和删除都可成功，但写方仍能在核对正式件时原位改写它。
    let writer = File::options().write(true).open(&path).unwrap();
    let result = recover_interrupted_writes(root);
    drop(writer);
    assert!(result.is_err() && manifest(root).exists());
    assert_eq!(fs::read(path).unwrap(), b"untouched");
    assert_recovered(root);
}

#[cfg(windows)]
#[test]
fn committed_batch_resumes_partial_cleanup_without_undo() {
    let dir = Fixture::new();
    let root = &dir.0;
    for name in ["first", "last"] { fs::write(root.join(name), b"old").unwrap(); }
    let mut lock = None;
    let writes = ["first", "added", "last"].map(|name| write(root, name));
    commit_recoverable_writes_checked(root, writes.into(), |_, _| {
        if lock.is_none() { lock = Some(deny_delete(&artifact(root, "-2.backup"))); }
        Ok(())
    }).unwrap();
    assert!(!fs::read_dir(root).unwrap().any(|e| e.unwrap().path().to_string_lossy().ends_with("-0.backup")));
    assert_eq!(fs::read(artifact(root, "-2.backup")).unwrap(), b"old");
    assert!(recover_interrupted_writes(root).is_err());
    drop(lock);
    // 续清时先前已清掉备份的首件也必须仍是提交版本。
    let first = root.join("first");
    BEFORE_CHECKED.set(Some(Box::new(move || fs::write(first, b"ext").unwrap())));
    let result = recover_interrupted_writes(root);
    assert!(result.is_err() && manifest(root).exists(), "已提交批次续清未核首件：{result:?}");
    assert_eq!(fs::read(root.join("first")).unwrap(), b"ext");
    fs::write(root.join("first"), b"new").unwrap();
    assert_eq!(recover_interrupted_writes(root).unwrap(), 1);
    assert_eq!(recover_interrupted_writes(root).unwrap(), 0);
    for name in ["first", "added", "last"] { assert_eq!(fs::read(root.join(name)).unwrap(), b"new"); }
    assert_eq!(fs::read_dir(root).unwrap().count(), 3);
}

fn reject_second(root: &Path, mut before_failure: impl FnMut()) -> TransactionFailure {
    let writes = ["first", "last"].map(|name| {
        fs::write(root.join(name), b"old").unwrap();
        write(root, name)
    });
    commit_recoverable_writes_checked(root, writes.into(), |index, _| {
        if index == 1 { return Ok(()); }
        before_failure();
        Err("拒绝第二项".into())
    }).unwrap_err()
}

#[cfg(windows)]
#[test]
fn rollback_receipt_distinguishes_complete_old_targets_from_blocked_cleanup() {
    for stage in [true, false] {
        let dir = Fixture::new();
        let root = &dir.0;
        let mut lock = None;
        let failure = reject_second(root, || {
            let held = if stage { artifact(root, "-1.stage") } else { manifest(root) };
            lock = Some(deny_delete(&held));
        });
        assert_eq!(failure.rollback_targets(), &[root.join("first")]);
        assert_eq!(failure.failed_target(), Some(root.join("last").as_path()));
        assert!(failure.unrestored_targets().is_empty());
        for name in ["first", "last"] { assert_eq!(fs::read(root.join(name)).unwrap(), b"old"); }
        assert!(manifest(root).is_file() && ensure_no_pending_writes(root).is_err());
        assert!(recover_interrupted_writes(root).is_err(), "清理未结不能打开工程");
        drop(lock);
        assert_eq!(recover_interrupted_writes(root).unwrap(), 1);
        assert_eq!(recover_interrupted_writes(root).unwrap(), 0);
        assert!(failure.rollback_complete(), "正式件已核全旧，清理失败另报：{failure:?}");
        assert!(failure.message().contains("清理") && !failure.message().contains("回滚不完整"));
    }
}

#[test]
fn rollback_receipt_does_not_claim_an_external_edit_or_broken_manifest_is_complete() {
    for name in ["last", "manifest", "first"] {
        let dir = Fixture::new();
        let root = &dir.0;
        let changed = if name == "manifest" { manifest(root) } else { root.join(name) };
        BEFORE_CLEANUP.set(Some(Box::new(move || fs::write(changed, b"ext").unwrap())));
        let failure = reject_second(root, || {});
        assert!(!failure.rollback_complete(), "{name}: {failure:?}");
        assert!(manifest(root).exists() && recover_interrupted_writes(root).is_err());
        // 回执只列曾发布的首件，未发布的第二件外改同样阻止“全部恢复”。
        if name == "first" { assert_eq!(failure.unrestored_targets(), &[root.join("first")]); }
        else { assert!(failure.unrestored_targets().is_empty()); }
    }
}

#[test]
fn pending_recovery_rechecks_formal_files_before_first_checked_mark() {
    let dir = interrupted();
    let root = &dir.0;
    let first = root.join("first");
    BEFORE_CHECKED.set(Some(Box::new(move || fs::write(first, b"ext").unwrap())));
    let result = recover_interrupted_writes(root);
    assert_eq!(fs::read(root.join("first")).unwrap(), b"ext");
    assert!(result.is_err() && manifest(root).exists(), "首标前改动了已清理项：{result:?}");
    fs::write(root.join("first"), b"old").unwrap();
    assert_recovered(root);
}

#[cfg(windows)]
#[test]
fn a_renamed_pending_witness_cannot_report_or_retire_as_checked() {
    let dir = Fixture::new();
    let root = &dir.0;
    let pending = recovery::pending_path(root);
    let checked = pending.with_extension("checked");
    let (from, to) = (pending.clone(), checked.clone());
    // 文件号、内容都没变，但本次还没清第二件，绝不能认领外部提前改名的核验标记。
    BEFORE_CLEANUP.set(Some(Box::new(move || fs::rename(from, to).unwrap())));
    let failure = reject_second(root, || {});
    let stage = artifact(root, "-1.stage");
    assert!(stage.exists() && checked.exists());
    let result = recover_interrupted_writes(root);
    assert!(!failure.rollback_complete() && result.is_err() && manifest(root).exists()
        && stage.exists() && checked.exists(), "误认了未完成的清理：{failure:?}，重开 {result:?}");
    fs::rename(checked, pending).unwrap();
    assert_eq!(recover_interrupted_writes(root).unwrap(), 1);
    assert!(!stage.exists() && ensure_no_pending_writes(root).is_ok());
}

const OWNER: &str = "FEATHRISE_TEST_RECOVERY_OWNER";

#[test]
#[ignore = "仅由下一项测试在独占临时目录中定点启动"]
fn recovery_child() {
    let dir = std::env::current_dir().unwrap().canonicalize().unwrap();
    let key = std::env::var(OWNER).unwrap();
    assert!(key.starts_with("feathrise-scene-save-") && dir.file_name().unwrap() == key.as_str());
    assert_eq!(dir.parent().unwrap(), std::env::temp_dir().canonicalize().unwrap());
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
    // 子进程只在独占创建的新目录产生三件批次，退出点在逆序撤回新增件和旧件后、清理前。
    let root = dir.join(format!("retry-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    publish_prefix(&root);
    BEFORE_CLEANUP.set(Some(Box::new(|| std::process::exit(87))));
    panic!("未在恢复时退出：{:?}", recover_interrupted_writes(&root));
}

#[test]
fn exits_during_actual_recovery_then_reopens_and_saves_again() {
    let owner = Fixture::new();
    let test = format!("{}::recovery_child", module_path!().split_once("::").unwrap().1);
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", &test]).env(OWNER, owner.0.file_name().unwrap())
        .current_dir(&owner.0).spawn().unwrap();
    let root = owner.0.join(format!("retry-{}", child.id()));
    assert_eq!(child.wait().unwrap().code(), Some(87));
    assert!(manifest(&root).exists() && !root.join("added").exists());
    assert_eq!(fs::read(root.join("first")).unwrap(), b"old");
    assert_eq!(fs::read(artifact(&root, "-2.backup")).unwrap(), b"untouched");
    assert_recovered(&root);
    commit_recoverable_writes_checked(&root, vec![write(&root, "first")], |_, _| Ok(())).unwrap();
    assert_eq!(fs::read(root.join("first")).unwrap(), b"new");
    ensure_no_pending_writes(&root).unwrap();
}
