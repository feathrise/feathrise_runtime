//! 验证真实同目录暂存、前置依赖与发布失败后的文件归属。

use std::fs;
use std::sync::Arc;

use super::*;

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let id = SAVE_TRANSACTION_COUNTER.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!("feathrise-scene-save-{}-{id}", std::process::id()));
        fs::create_dir(&root).unwrap();
        Self(root)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn staged_dependency_uses_the_same_lexical_key_as_preflight() {
    let dir = Fixture::new();
    let source = dir.0.join("Scene.json");
    let output = dir.0.join("copy.json");
    let value = serde_json::json!({"version": 2});
    fs::write(&source, b"old").unwrap();
    let writes = vec![
        PreparedWrite::json(source.clone(), &value),
        PreparedWrite::from_staged_file(
            output.clone(),
            dir.0.join("part/../scene.json"),
            |stage, dest| {
                assert_eq!(fs::read(&source).unwrap(), b"old");
                fs::copy(stage, dest).map(|_| ()).map_err(|e| e.to_string())
            },
        ),
    ];
    commit_prepared_writes(writes).unwrap_or_else(|err| panic!("{}", err.message()));
    let expected = encode_json_bytes(&source, &value).unwrap();
    assert_eq!(fs::read(source).unwrap(), expected);
    assert_eq!(fs::read(output).unwrap(), expected);
    assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 2);
}

#[test]
fn later_dependency_fails_before_any_encoder_or_stage() {
    let dir = Fixture::new();
    let later = dir.0.join("later");
    let writes = vec![
        PreparedWrite::deferred(dir.0.join("first"), || panic!("预检之前不能编码")),
        PreparedWrite::from_staged_file(dir.0.join("copy"), later.clone(), |_, _| {
            panic!("不得执行前向引用")
        }),
        PreparedWrite::new(later, vec![1]),
    ];
    let error = commit_prepared_writes(writes).unwrap_err();
    assert!(error.rollback_complete());
    assert!(error.rollback_targets().is_empty());
    assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 0);
}

#[test]
fn failed_third_replace_restores_old_file_and_removes_new_file() {
    let dir = Fixture::new();
    let first = dir.0.join("first");
    let second = dir.0.join("second");
    let third = dir.0.join("third");
    fs::write(&first, b"before").unwrap();
    fs::write(&third, b"preserved").unwrap();
    let writes = vec![
        PreparedWrite::borrowed(first.clone(), b"after"),
        PreparedWrite::shared(second.clone(), Arc::new(vec![1])),
        PreparedWrite::new(third.clone(), vec![2]),
    ];
    let error = commit_prepared_writes_checked(writes, |ordinal, _| {
        if ordinal == 3 {
            return Err("候选版本已过期".into());
        }
        Ok(())
    }).unwrap_err();
    assert!(error.rollback_complete());
    assert_eq!(error.rollback_targets(), &[first.clone(), second.clone()]);
    assert_eq!(fs::read(first).unwrap(), b"before");
    assert!(!second.exists());
    assert_eq!(fs::read(third).unwrap(), b"preserved");
    assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 2);
}
