//! 在原发布循环的替换钩子处退出，重建恢复器检查实盘。测试不通过修改清单伪造已发布状态。

use super::*;
use std::path::Path;

mod retry;

fn write(root: &Path, name: &str) -> PreparedWrite<'static> {
    PreparedWrite::borrowed(root.join(name), b"new")
}

fn manifest(root: &Path) -> PathBuf {
    root.join(".feathrise-save/manifest.jsonl")
}

fn artifact(root: &Path, suffix: &str) -> PathBuf {
    let paths = fs::read_dir(root).unwrap().map(|e| e.unwrap().path())
        .filter(|p| p.file_name().unwrap().to_string_lossy().ends_with(suffix))
        .collect::<Vec<_>>();
    assert_eq!(paths.len(), 1);
    paths[0].clone()
}

fn interrupted() -> Fixture {
    let dir = Fixture::new();
    publish_prefix(&dir.0);
    dir
}

fn publish_prefix(root: &Path) {
    fs::write(root.join("first"), b"old").unwrap();
    fs::write(root.join("last"), b"untouched").unwrap();
    let stopped = std::panic::catch_unwind(|| {
        let writes = ["first", "added", "last"].map(|s| write(root, s));
        commit_recoverable_writes_checked(root, writes.into(), |index, _| {
            if index == 3 {
                panic!("模拟中断");
            }
            Ok(())
        })
    });
    assert!(stopped.is_err());
    assert_eq!(fs::read(root.join("first")).unwrap(), b"new");
    assert_eq!(fs::read(root.join("added")).unwrap(), b"new");
    assert_eq!(fs::read(root.join("last")).unwrap(), b"untouched");
    assert_eq!(fs::read_to_string(manifest(root)).unwrap().lines().count(), 7);
}

fn assert_recovered(root: &Path) {
    assert_eq!(recover_interrupted_writes(root).unwrap(), 1);
    assert_eq!(recover_interrupted_writes(root).unwrap(), 0);
    assert_eq!(fs::read(root.join("first")).unwrap(), b"old");
    assert!(!root.join("added").exists());
    assert_eq!(fs::read(root.join("last")).unwrap(), b"untouched");
    assert_eq!(fs::read_dir(root).unwrap().count(), 2);
}

#[test]
fn pending_restores_old_bytes_and_removes_only_the_new_file() {
    let dir = interrupted();
    let root = &dir.0;
    let backup = artifact(root, "-2.backup");
    fs::write(root.join("last"), b"external").unwrap();
    assert_eq!(fs::read(backup).unwrap(), b"untouched"); // 未发布项也不能用硬链接冒充副本。
    assert!(recover_interrupted_writes(root).is_err());
    assert_eq!(fs::read(root.join("last")).unwrap(), b"external");
    assert_eq!(fs::read(root.join("first")).unwrap(), b"new");
    assert!(root.join("added").exists());
    fs::write(root.join("last"), b"untouched").unwrap();
    assert_recovered(root);
}

#[test]
fn interrupted_rollback_accepts_only_the_actual_backup_after_rename() {
    let dir = interrupted();
    let root = &dir.0;
    // 模拟逆序恢复刚移除新增件、把备份换回即再次退出。回执在最后核验前始终保留。
    fs::remove_file(root.join("added")).unwrap();
    atomic::atomic_replace(&artifact(root, "-0.backup"), &root.join("first")).unwrap();
    assert_recovered(root);
}

#[test]
fn equal_bytes_in_a_foreign_replacement_are_never_deleted() {
    let dir = interrupted();
    let root = &dir.0;
    fs::rename(root.join("added"), root.join("side")).unwrap();
    fs::write(root.join("added"), b"new").unwrap();
    assert!(recover_interrupted_writes(root).is_err());
    assert_eq!(fs::read(root.join("added")).unwrap(), b"new");
    assert_eq!(fs::read(root.join("first")).unwrap(), b"new");
    atomic::atomic_replace(&root.join("side"), &root.join("added")).unwrap();
    assert_recovered(root);
}

#[test]
fn altered_manifest_backup_or_remaining_stage_keeps_the_whole_batch() {
    let dir = interrupted();
    let root = &dir.0;
    for path in [manifest(root), artifact(root, "-0.backup"), artifact(root, "-2.stage")] {
        let saved = fs::read(&path).unwrap();
        fs::write(&path, b"bad").unwrap();
        assert!(recover_interrupted_writes(root).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"bad");
        assert!(root.join("added").exists());
        assert_eq!(fs::read(root.join("first")).unwrap(), b"new");
        fs::write(path, saved).unwrap();
    }
    assert_recovered(root);
}

#[test]
fn prepared_stage_is_recorded_before_next_encoder_and_stale_fragments_are_not_owned() {
    let dir = Fixture::new();
    let root = &dir.0;
    let orphan = root.join(".first.scene-save-0-11-0.stage");
    fs::write(&orphan, b"foreign").unwrap();
    let stopped = std::panic::catch_unwind(|| {
        let writes = vec![write(root, "first"), PreparedWrite::deferred(root.join("last"), || {
            panic!("第二个生产器尚未写出");
        })];
        commit_recoverable_writes_checked(root, writes, |_, _| Ok(()))
    });
    assert!(stopped.is_err());
    assert_eq!(fs::read_to_string(manifest(root)).unwrap().lines().count(), 2);
    assert_eq!(recover_interrupted_writes(root).unwrap(), 1);
    assert_eq!(fs::read(&orphan).unwrap(), b"foreign");
    assert_eq!(fs::read_dir(root).unwrap().count(), 1);
}

#[test]
fn streaming_publishes_the_output_from_its_own_handle() {
    let dir = Fixture::new();
    let root = &dir.0;
    let input = PreparedWrite::streaming(root.join("first"), |writer| {
        writer.write_all(b"from handle").map_err(|e| e.to_string())
    });
    commit_recoverable_writes_checked(root, vec![input], |_, _| Ok(())).unwrap();
    assert_eq!(fs::read(root.join("first")).unwrap(), b"from handle");
    assert_eq!(fs::read_dir(root).unwrap().count(), 1);
}

#[test]
fn streaming_never_registers_or_deletes_a_swapped_output_on_success_or_failure() {
    for success in [true, false] {
        let dir = Fixture::new();
        let root = &dir.0;
        fs::write(root.join("first"), b"old").unwrap();
        let input = PreparedWrite::streaming(root.join("first"), |writer| {
            writer.write_all(b"from handle").unwrap();
            writer.flush().unwrap();
            let stage = artifact(root, "-0.stage");
            fs::rename(&stage, root.join("moved")).unwrap();
            fs::write(stage, b"foreign").unwrap();
            if success { Ok(()) } else { Err("编码器拒绝".into()) }
        });
        let error = commit_recoverable_writes_checked(root, vec![input], |_, _| panic!("不应发布")).unwrap_err();
        assert_eq!(error.phase(), Some(FailurePhase::Stage));
        assert_eq!(fs::read(root.join("first")).unwrap(), b"old");
        assert_eq!(fs::read(root.join("moved")).unwrap(), b"from handle");
        assert_eq!(fs::read_to_string(manifest(root)).unwrap().lines().count(), 1);
        assert!(recover_interrupted_writes(root).is_err());
        let foreign = artifact(root, "-0.stage");
        assert_eq!(fs::read(&foreign).unwrap(), b"foreign");
        fs::rename(foreign, root.join("other")).unwrap();
        assert_eq!(recover_interrupted_writes(root).unwrap(), 1);
        assert_eq!(fs::read(root.join("other")).unwrap(), b"foreign");
    }
}

#[test]
fn preparation_checks_both_complete_records_once_regardless_of_batch_size() {
    for count in [1, 7, 24] {
        let dir = Fixture::new();
        let root = &dir.0;
        let writes = (0..count).map(|i| write(root, &format!("target-{i}"))).collect();
        let before = recovery::FULL_CHECKS.get();
        let mut first = true;
        commit_recoverable_writes_checked(root, writes, |index, _| {
            if first {
                first = false;
                assert_eq!(index, 1);
                // 头、一组暂存行、一组备份行全部刷盘后，才执行首次完整双份比对。
                assert_eq!(recovery::FULL_CHECKS.get() - before, 1);
                assert_eq!(fs::read_to_string(manifest(root)).unwrap().lines().count(), 1 + 2 * count);
            }
            Ok(())
        }).unwrap();
        assert!(!first);
        assert!(recovery::FULL_CHECKS.get() - before > count); // 发布与清理边界仍复验。
        assert_eq!(fs::read_dir(root).unwrap().count(), count);
    }
}

#[test]
fn a_same_length_edit_during_encoding_never_receives_another_record() {
    let dir = Fixture::new();
    let root = &dir.0;
    let path = manifest(root);
    let mut original = Vec::new();
    let input = PreparedWrite::deferred(root.join("first"), || {
        original = fs::read(&path).unwrap();
        #[cfg(unix)]
        std::thread::sleep(std::time::Duration::from_millis(10));
        let changed = fs::write(&path, vec![b'x'; original.len()]);
        #[cfg(windows)]
        assert!(changed.is_err()); // 原写句柄在封存前不允许其他写端。
        #[cfg(unix)]
        changed.unwrap();
        Ok(b"new".to_vec())
    });
    let result = commit_recoverable_writes_checked(root, vec![input], |_, _| Ok(()));
    #[cfg(windows)]
    {
        result.unwrap();
        assert_eq!(fs::read(root.join("first")).unwrap(), b"new");
    }
    #[cfg(unix)]
    {
        assert!(result.is_err());
        assert_eq!(fs::read(&path).unwrap(), vec![b'x'; original.len()]);
        assert!(!root.join("first").exists());
        fs::write(&path, original).unwrap();
        fs::remove_file(artifact(root, "-0.stage")).unwrap();
        assert_eq!(recover_interrupted_writes(root).unwrap(), 1);
    }
}

#[test]
fn failed_backup_cleanup_uses_the_open_handle_not_the_reserved_name() {
    for swapped in [false, true] {
        let dir = Fixture::new();
        let backup = dir.0.join(".first.scene-save-10-41-0.backup");
        let file = File::create_new(&backup).unwrap();
        if swapped {
            fs::rename(&backup, dir.0.join("moved")).unwrap();
            fs::write(&backup, b"foreign").unwrap();
        }
        let error = staging::complete_output(&backup, &file, Err("复制失败".into())).unwrap_err();
        drop(file);
        if swapped {
            assert_eq!(fs::read(&backup).unwrap(), b"foreign");
            assert!(dir.0.join("moved").is_file());
        } else {
            assert_eq!(error, "复制失败");
            assert!(!backup.exists());
        }
    }
}

#[test]
fn identical_backup_substitute_cannot_be_registered_or_cleaned_as_the_copy() {
    let dir = Fixture::new();
    let root = &dir.0;
    fs::write(root.join("first"), b"old").unwrap();
    let writes = [write(root, "first")];
    let mut items = prepare_staged_targets(&writes, "10-42").unwrap();
    let mut log = Journal::begin(root, "10-42", &items).unwrap();
    let [input] = writes;
    stage_one(input, &mut items[0], None).unwrap();
    log.record_stage(&items[0]).unwrap();
    let created = prepare_backup(&mut items[0], true).unwrap();
    let backup = &items[0].backup;
    let moved = root.join("moved");
    fs::rename(backup, &moved).unwrap();
    fs::copy(&moved, backup).unwrap();
    assert!(log.record_backup(&items[0], created).is_err());
    assert_eq!(fs::read_to_string(manifest(root)).unwrap().lines().count(), 2);
    drop(log);
    assert!(recover_interrupted_writes(root).is_err());
    assert_eq!(fs::read(backup).unwrap(), b"old");
    assert_eq!(fs::read(root.join("first")).unwrap(), b"old");
    fs::rename(backup, root.join("foreign")).unwrap();
    assert_eq!(recover_interrupted_writes(root).unwrap(), 1);
    assert_eq!(fs::read(moved).unwrap(), b"old");
    assert_eq!(fs::read(root.join("foreign")).unwrap(), b"old");
}

#[test]
fn missing_published_backup_blocks_the_entire_rollback() {
    let dir = interrupted();
    let root = &dir.0;
    let backup = artifact(root, "-0.backup");
    let moved = root.join("moved");
    fs::rename(&backup, &moved).unwrap();
    assert!(recover_interrupted_writes(root).is_err());
    assert_eq!(fs::read(root.join("first")).unwrap(), b"new");
    assert_eq!(fs::read(root.join("added")).unwrap(), b"new");
    fs::rename(moved, backup).unwrap();
    assert_recovered(root);
}

#[test]
fn generator_cannot_redirect_appends_to_another_file() {
    let dir = Fixture::new();
    let root = &dir.0;
    let redirected = manifest(root);
    let original = root.join("original");
    let input = PreparedWrite::deferred(root.join("first"), || {
        fs::rename(&redirected, &original).unwrap();
        fs::write(&redirected, b"foreign").unwrap();
        Ok(b"new".to_vec())
    });
    let error = commit_recoverable_writes_checked(root, vec![input], |_, _| panic!("不能发布")).unwrap_err();
    assert_eq!(error.phase(), Some(FailurePhase::Stage));
    assert_eq!(fs::read(&redirected).unwrap(), b"foreign");
    assert!(!root.join("first").exists());
    atomic::atomic_replace(&original, &redirected).unwrap();
    // 尚未登记归属的暂存件不能自动删除。仅测试清理自己确认的输出，再验证可以续清理。
    assert!(recover_interrupted_writes(root).is_err());
    fs::remove_file(artifact(root, "-0.stage")).unwrap();
    assert_eq!(recover_interrupted_writes(root).unwrap(), 1);
}

#[test]
fn publication_rejects_even_a_byte_identical_substitute_manifest() {
    let dir = Fixture::new();
    let root = &dir.0;
    let original = root.join("original");
    let path = manifest(root);
    fs::write(root.join("first"), b"old").unwrap();
    let result = commit_recoverable_writes_checked(root, vec![write(root, "first")], |_, _| {
        fs::rename(&path, &original).unwrap();
        fs::copy(&original, &path).unwrap();
        Ok(())
    });
    assert!(result.is_err());
    assert!(recover_interrupted_writes(root).is_err());
    assert_eq!(fs::read(&path).unwrap(), fs::read(&original).unwrap());
    assert_eq!(fs::read(root.join("first")).unwrap(), b"old");
    atomic::atomic_replace(&original, &path).unwrap();
    assert_eq!(recover_interrupted_writes(root).unwrap(), 1);
    assert_eq!(fs::read_dir(root).unwrap().count(), 1);
}

#[test]
fn ordinary_failures_keep_existing_receipts_and_clear_owned_files() {
    let dir = Fixture::new();
    let root = &dir.0;
    fs::write(root.join("first"), b"old").unwrap();
    let writes = vec![write(root, "first"), PreparedWrite::streaming(root.join("last"), |file| {
        file.write_all(b"partial").unwrap();
        Err("拒绝继续编码".into())
    })];
    let error = commit_recoverable_writes_checked(root, writes, |_, _| Ok(())).unwrap_err();
    assert_eq!(error.phase(), Some(FailurePhase::Stage));
    assert_eq!(fs::read_dir(root).unwrap().count(), 1);
    let writes = ["first", "added", "last"].map(|s| write(root, s));
    let error = commit_recoverable_writes_checked(root, writes.into(), |i, _| {
        if i == 3 { Err("拒绝发布".into()) } else { Ok(()) }
    }).unwrap_err();
    assert!(error.rollback_complete());
    assert_eq!(error.rollback_targets(), &[root.join("first"), root.join("added")]);
    assert!(error.unrestored_targets().is_empty());
    assert_eq!(error.failed_target(), Some(root.join("last").as_path()));
    assert_eq!(fs::read(root.join("first")).unwrap(), b"old");
    assert_eq!(fs::read_dir(root).unwrap().count(), 1);
}

#[test]
fn normal_rollback_refuses_an_external_edit_to_an_already_published_file() {
    let dir = Fixture::new();
    let root = &dir.0;
    fs::write(root.join("first"), b"old").unwrap();
    let writes = ["first", "last"].map(|s| write(root, s));
    let failure = commit_recoverable_writes_checked(root, writes.into(), |i, _| {
        if i == 2 {
            fs::write(root.join("first"), b"external").unwrap();
            return Err("版本冲突".into());
        }
        Ok(())
    }).unwrap_err();
    assert!(!failure.rollback_complete());
    assert_eq!(failure.unrestored_targets(), &[root.join("first")]);
    assert!(recover_interrupted_writes(root).is_err());
    assert_eq!(fs::read(root.join("first")).unwrap(), b"external");
    assert_eq!(fs::read(artifact(root, "-0.backup")).unwrap(), b"old");
    fs::write(root.join("first"), b"new").unwrap();
    assert_eq!(recover_interrupted_writes(root).unwrap(), 1);
    assert_eq!(fs::read(root.join("first")).unwrap(), b"old");
}

#[test]
fn committed_marker_never_reverts_even_after_recovery_interruption() {
    let dir = Fixture::new();
    let root = &dir.0;
    fs::write(root.join("first"), b"old").unwrap();
    let writes = [write(root, "first")];
    let mut items = prepare_staged_targets(&writes, "10-91").unwrap();
    let mut log = Journal::begin(root, "10-91", &items).unwrap();
    let [input] = writes;
    stage_one(input, &mut items[0], None).unwrap();
    log.record_stage(&items[0]).unwrap();
    log.backup(&mut items[0]).unwrap();
    replace_one(&mut items[0], 0, Some(&log), &mut |_, _| Ok(())).unwrap();
    log.commit(&items).unwrap();
    drop(log);
    fs::write(root.join("first"), b"external").unwrap();
    assert!(recover_interrupted_writes(root).is_err());
    assert_eq!(fs::read(root.join("first")).unwrap(), b"external");
    fs::write(root.join("first"), b"new").unwrap();
    fs::remove_file(&items[0].backup).unwrap(); // 已提交清理到一半。
    assert_eq!(recover_interrupted_writes(root).unwrap(), 1);
    assert_eq!(fs::read(root.join("first")).unwrap(), b"new");
    assert_eq!(fs::read_dir(root).unwrap().count(), 1);
}

#[test]
fn one_writer_per_root_and_no_project_only_authority() {
    let dir = Fixture::new();
    let root = &dir.0;
    ensure_no_pending_writes(&root.join("not-created")).unwrap();
    ensure_no_pending_writes(root).unwrap();
    assert_eq!(fs::read_dir(root).unwrap().count(), 0);
    commit_recoverable_writes_checked(root, vec![write(root, "first")], |_, _| {
        assert!(ensure_no_pending_writes(root).is_err());
        assert!(recover_interrupted_writes(root).is_err());
        assert!(commit_recoverable_writes_checked(root, vec![write(root, "second")], |_, _| Ok(())).is_err());
        Ok(())
    }).unwrap();
    ensure_no_pending_writes(root).unwrap();
    assert_eq!(fs::read_dir(root).unwrap().count(), 1);
    assert_eq!(fs::read(root.join("first")).unwrap(), b"new");
    let other = interrupted();
    assert!(ensure_no_pending_writes(&other.0).is_err());
    fs::create_dir(manifest(root).parent().unwrap()).unwrap();
    fs::copy(manifest(&other.0), manifest(root)).unwrap();
    assert!(ensure_no_pending_writes(root).is_err());
    assert!(recover_interrupted_writes(root).is_err());
    assert!(manifest(root).is_file());
    assert_eq!(fs::read(root.join("first")).unwrap(), b"new");
    assert_recovered(&other.0);
}

#[test]
fn rejects_escape_reserved_paths_and_hard_linked_targets_before_encoding() {
    let dir = Fixture::new();
    let root = &dir.0;
    fs::write(root.join("real"), b"old").unwrap();
    fs::hard_link(root.join("real"), root.join("link")).unwrap();
    for path in ["../escape", ".feathrise-save/manifest.jsonl", "link"] {
        let input = PreparedWrite::deferred(root.join(path), || panic!("非法目标不能进入生成器"));
        let error = commit_recoverable_writes_checked(root, vec![input], |_, _| Ok(())).unwrap_err();
        assert_eq!(error.phase(), Some(FailurePhase::Preflight));
    }
    assert_eq!(fs::read(root.join("real")).unwrap(), b"old");
    assert_eq!(fs::read_dir(root).unwrap().count(), 2);
}
