//! PAK 与 bevy_embedded_assets 共用启动快照展开器；在 App/帧循环之前准备文件，正式加载仍走原资产源。

use super::{ProjectContext, context::{checked_existing, ordinary, read_small_json, validate_relative}};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{collections::{BTreeMap, BTreeSet}, fs::{self, File, OpenOptions}, io::{Read, Seek, SeekFrom, Write}, path::{Component, Path, PathBuf}};

const INDEX: &str = "asset-delivery.json";
const INDEX_LIMIT: u64 = 32 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FileRecord { path: PathBuf, bytes: u64, sha256: String }
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LocatedFile { record: FileRecord, archive: String, offset: u64 }
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DeliveryManifest {
    format: u32, project_id: String, files: Vec<LocatedFile>, directories: Vec<PathBuf>, archives: Vec<FileRecord>,
}

trait ReadSeek: Read + Seek {}
impl<T: Read + Seek> ReadSeek for T {}

fn digest(bytes: &[u8]) -> String { Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect() }

fn embedded_bytes(name: &str) -> Result<&'static [u8], String> {
    #[cfg(feature = "embedded_assets")]
    { bevy_embedded_assets::EmbeddedAssetReader::preloaded().load_path_sync(Path::new(name))
        .map(|reader| reader.0).map_err(|error| format!("程序缺少本次嵌入资产 {name}：{error}")) }
    #[cfg(not(feature = "embedded_assets"))]
    { let _ = name; Err("工程 SDK 未编入 embedded_assets，请重新选择嵌入方式构建".into()) }
}

fn archive(root: &Path, embedded: bool, name: &Path) -> Result<Box<dyn ReadSeek>, String> {
    validate_relative(name, false)?;
    if name.components().count() != 1 || name.extension().is_none_or(|extension| extension != "pak") {
        return Err("资产包必须是根目录的 .pak 普通文件".into());
    }
    if embedded { Ok(Box::new(std::io::Cursor::new(embedded_bytes(name.to_str().ok_or("PAK 名称必须是 UTF-8")?)?))) }
    else { Ok(Box::new(File::open(checked_existing(root, name, false)?).map_err(|error| error.to_string())?)) }
}

fn hash_reader(reader: &mut impl Read, expected: u64) -> Result<(String, u64), String> {
    let mut hash = Sha256::new();
    let mut total = 0;
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let count = reader.read(&mut buffer).map_err(|error| error.to_string())?;
        if count == 0 { break; }
        total += count as u64;
        if total > expected { return Err("资产文件读取期间超过清单长度".into()); }
        hash.update(&buffer[..count]);
    }
    Ok((hash.finalize().iter().map(|byte| format!("{byte:02x}")).collect::<String>(), total))
}

fn cache_root() -> Result<PathBuf, String> {
    let temporary = std::env::temp_dir().canonicalize().map_err(|error| error.to_string())?;
    ensure_directory(&temporary, Path::new("feathrise-runtime-assets-v1"))
}

fn cache_key(marker: &Value) -> Result<&str, String> {
    marker["asset_manifest_sha256"].as_str().filter(|value| value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .ok_or_else(|| "导出标记缺少资产快照 SHA-256".into())
}

/// 文件身份按快照摘要隔离，补丁删除的路径不会从其它版本的缓存中回退。
pub(super) fn prepare(root: &Path, marker: &Value) -> Result<PathBuf, String> {
    let mode = marker["asset_mode"].as_str().unwrap_or("external");
    if mode == "external" { return Ok(root.to_owned()); }
    if !matches!(mode, "pak" | "embedded") { return Err("不支持的资产交付方式".into()); }
    let embedded = mode == "embedded";
    let bytes = if embedded { embedded_bytes(INDEX)?.to_vec() }
        else { super::context::read_small_file(&checked_existing(root, Path::new(INDEX), false)?, INDEX_LIMIT)? };
    let key = cache_key(marker)?;
    if bytes.len() as u64 > INDEX_LIMIT || digest(&bytes) != key { return Err("资产清单与本次构建身份不一致".into()); }
    let index: DeliveryManifest = serde_json::from_slice(&bytes).map_err(|error| format!("资产清单无效：{error}"))?;
    validate_index(&index, marker["project_id"].as_str().ok_or("导出缺少工程身份")?)?;
    let cache = cache_root()?;
    let destination = cache.join(key);
    if destination.exists() { verify_cache(&destination, &index, &bytes)?; return Ok(destination); }
    for record in &index.archives {
        let mut source = archive(root, embedded, &record.path)?;
        if hash_reader(&mut source, record.bytes)? != (record.sha256.clone(), record.bytes) { return Err("PAK 字节与导出清单不一致".into()); }
    }
    let token = bevy::asset::uuid::Uuid::new_v4().to_string();
    let stage = cache.join(format!("stage-{token}"));
    fs::create_dir(&stage).map_err(|error| error.to_string())?;
    let result = (|| {
        for relative in &index.directories { ensure_directory(&stage, relative)?; }
        let mut buffer = [0_u8; 64 * 1024];
        for file in &index.files {
            let mut source = archive(root, embedded, Path::new(&file.archive))?;
            let mut magic = [0_u8; 16];
            source.read_exact(&mut magic).map_err(|error| error.to_string())?;
            let header = u64::from_le_bytes(magic[8..].try_into().unwrap());
            if &magic[..8] != b"FTHPAK01" || header > INDEX_LIMIT || file.offset < 16 + header {
                return Err("PAK 头部或文件偏移无效".into());
            }
            source.seek(SeekFrom::Start(file.offset)).map_err(|error| error.to_string())?;
            if let Some(parent) = file.record.path.parent() { ensure_directory(&stage, parent)?; }
            let path = stage.join(&file.record.path);
            let mut output = OpenOptions::new().write(true).create_new(true).open(&path).map_err(|error| error.to_string())?;
            let mut remaining = file.record.bytes;
            let mut hash = Sha256::new();
            while remaining > 0 {
                let count = (remaining.min(buffer.len() as u64)) as usize;
                source.read_exact(&mut buffer[..count]).map_err(|error| error.to_string())?;
                output.write_all(&buffer[..count]).map_err(|error| error.to_string())?;
                hash.update(&buffer[..count]); remaining -= count as u64;
            }
            if hash.finalize().iter().map(|byte| format!("{byte:02x}")).collect::<String>() != file.record.sha256 { return Err("资产解包摘要不一致".into()); }
            output.sync_all().map_err(|error| error.to_string())?;
        }
        fs::write(stage.join(INDEX), &bytes).map_err(|error| error.to_string())?;
        match fs::rename(&stage, &destination) {
            Ok(()) => Ok(()),
            Err(_) if destination.exists() => verify_cache(&destination, &index, &bytes),
            Err(error) => Err(format!("资产缓存未发布：{error}")),
        }
    })();
    // 只回收本次独占 UUID 暂存；有后加链接或未知内容时保留现场，不递归穿越。
    if stage.exists() && stage.parent() == Some(cache.as_path()) && ordinary_tree(&stage).is_ok() { let _ = fs::remove_dir_all(&stage); }
    result?;
    Ok(destination)
}

pub(super) fn asset_base(project: &ProjectContext) -> Result<PathBuf, String> {
    if project.asset_roots.iter().all(|root| root.starts_with(&project.root)) { return Ok(project.root.clone()); }
    let marker = read_small_json(&checked_existing(&project.root, Path::new("feathrise-export.json"), false)?, 64 * 1024)?;
    let base = cache_root()?.join(cache_key(&marker)?);
    checked_existing(&base, Path::new(""), true)
}

fn validate_index(index: &DeliveryManifest, id: &str) -> Result<(), String> {
    if index.format != 1 || index.project_id != id || index.files.len() > 100_000 || index.directories.len() > 100_000
        || index.archives.len() > 100_000 { return Err("资产清单版本、工程身份或容量无效".into()); }
    let mut archives = BTreeMap::new();
    for archive in &index.archives {
        delivery_path(&archive.path)?;
        if archive.path.components().count() != 1 || archive.path.extension().is_none_or(|extension| extension != "pak")
            || !valid_hash(&archive.sha256) || archive.bytes > 64 * 1024 * 1024 * 1024
            || archives.insert(archive.path.to_string_lossy().to_lowercase(), archive).is_some() {
            return Err("PAK 名称、摘要、长度或唯一性无效".into());
        }
    }
    let mut names = BTreeSet::from([INDEX.to_owned()]);
    let mut directories = BTreeSet::new();
    for directory in &index.directories {
        delivery_path(directory)?;
        let name = directory.to_string_lossy().to_lowercase();
        if !names.insert(name.clone()) { return Err("资产清单含重复或保留目录".into()); }
        directories.insert(name);
    }
    let mut total = 0_u64;
    for file in &index.files {
        delivery_path(&file.record.path)?;
        let name = file.record.path.to_string_lossy().to_lowercase();
        if !names.insert(name) || !valid_hash(&file.record.sha256) || file.record.bytes > 8 * 1024 * 1024 * 1024 {
            return Err("资产路径、摘要或长度无效".into());
        }
        total = total.checked_add(file.record.bytes).filter(|bytes| *bytes <= 64 * 1024 * 1024 * 1024).ok_or("资产快照超过64GiB")?;
        let archive = archives.get(&file.archive.to_lowercase()).ok_or("资产引用的 PAK 不存在")?;
        if archive.path != Path::new(&file.archive) { return Err("PAK 引用大小写不一致".into()); }
        if file.offset.checked_add(file.record.bytes).is_none_or(|end| end > archive.bytes) { return Err("资产偏移超出 PAK".into()); }
    }
    // 所有父目录必须显式登记；既保证空目录还原，也在写盘前拒绝文件祖先冲突。
    for path in index.files.iter().map(|file| &file.record.path).chain(&index.directories) {
        if let Some(parent) = path.parent().filter(|parent| !parent.as_os_str().is_empty())
            && !directories.contains(&parent.to_string_lossy().to_lowercase()) {
            return Err("资产清单缺少父目录或文件与目录冲突".into());
        }
    }
    Ok(())
}

fn valid_hash(value: &str) -> bool { value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit()) }

/// 包由 Windows 编辑器生成；在其它平台读取时也不能放行 Windows 设备名或分隔符别名。
fn delivery_path(path: &Path) -> Result<(), String> {
    validate_relative(path, false)?;
    for component in path.components() {
        let Component::Normal(name) = component else { unreachable!() };
        let name = name.to_str().ok_or("资产路径必须是 UTF-8")?;
        let stem = name.split('.').next().unwrap_or("").to_ascii_uppercase();
        if name.contains(['<', '>', '"', '|', '?', '*']) || name.contains('\\')
            || matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            || ["COM", "LPT"].iter().any(|prefix| stem.strip_prefix(prefix).is_some_and(|number|
                matches!(number, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9"))) {
            return Err("资产路径包含系统保留名称".into());
        }
    }
    Ok(())
}

fn ensure_directory(root: &Path, relative: &Path) -> Result<PathBuf, String> {
    validate_relative(relative, true)?;
    let mut path = checked_existing(root, Path::new(""), true)?;
    for component in relative.components() {
        path.push(component);
        match fs::create_dir(&path) {
            Ok(()) => (),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => (),
            Err(error) => return Err(error.to_string()),
        }
        if !ordinary(&fs::symlink_metadata(&path).map_err(|error| error.to_string())?) || !path.is_dir() {
            return Err("资产缓存不能经过文件、链接或 junction".into());
        }
    }
    Ok(path)
}

fn ordinary_tree(root: &Path) -> Result<(BTreeSet<PathBuf>, BTreeSet<PathBuf>), String> {
    checked_existing(root, Path::new(""), true)?;
    let mut files = BTreeSet::new(); let mut directories = BTreeSet::new(); let mut pending = vec![PathBuf::new()];
    while let Some(relative) = pending.pop() {
        for entry in fs::read_dir(root.join(&relative)).map_err(|error| error.to_string())? {
            let entry = entry.map_err(|error| error.to_string())?;
            let path = relative.join(entry.file_name());
            let metadata = fs::symlink_metadata(entry.path()).map_err(|error| error.to_string())?;
            if !ordinary(&metadata) { return Err("资产缓存含链接，保留现场".into()); }
            if metadata.is_dir() { directories.insert(path.clone()); pending.push(path); }
            else if metadata.is_file() { files.insert(path); }
            else { return Err("资产缓存含特殊文件".into()); }
            if files.len() > 100_001 || directories.len() > 100_000 { return Err("资产缓存超出清单容量，保留现场".into()); }
        }
    }
    Ok((files, directories))
}

fn verify_cache(root: &Path, index: &DeliveryManifest, bytes: &[u8]) -> Result<(), String> {
    let (files, directories) = ordinary_tree(root)?;
    let expected: BTreeSet<_> = index.files.iter().map(|file| file.record.path.clone()).chain(std::iter::once(INDEX.into())).collect();
    if files != expected || directories != index.directories.iter().cloned().collect()
        || fs::read(root.join(INDEX)).map_err(|error| error.to_string())? != bytes {
        return Err("资产缓存内容已变化，请移走对应缓存后重试".into());
    }
    for file in &index.files {
        if hash_reader(&mut File::open(checked_existing(root, &file.record.path, false)?).map_err(|error| error.to_string())?, file.record.bytes)?
            != (file.record.sha256.clone(), file.record.bytes) { return Err("资产缓存字节已变化，拒绝混合版本".into()); }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct Fixture { root: PathBuf, caches: Vec<PathBuf> }
    impl Fixture {
        fn new() -> Self {
            let root = std::env::temp_dir().join(format!("feathrise-pak-test-{}", bevy::asset::uuid::Uuid::new_v4()));
            fs::create_dir(&root).unwrap();
            Self { root: root.canonicalize().unwrap(), caches: Vec::new() }
        }
        fn snapshot(&mut self, files: &[(&str, &[u8])]) -> Value {
            // 每次独占包名保证多个测试/版本的缓存身份不同；字节仍按正式协议编码。
            let name = format!("assets-{}.pak", bevy::asset::uuid::Uuid::new_v4());
            let header = br#"{"format":1}"#;
            let mut archive = b"FTHPAK01".to_vec();
            archive.extend_from_slice(&(header.len() as u64).to_le_bytes()); archive.extend_from_slice(header);
            let mut records = Vec::new();
            for (path, bytes) in files {
                records.push(json!({"record":{"path":path,"bytes":bytes.len(),"sha256":digest(bytes)},
                    "archive":name,"offset":archive.len()}));
                archive.extend_from_slice(bytes);
            }
            fs::write(self.root.join(&name), &archive).unwrap();
            let index = json!({"format":1,"project_id":"owned-pak-test","files":records,
                "directories":["assets","assets/empty","secondary"],
                "archives":[{"path":name,"bytes":archive.len(),"sha256":digest(&archive)}]});
            let bytes = serde_json::to_vec(&index).unwrap();
            fs::write(self.root.join(INDEX), &bytes).unwrap();
            let key = digest(&bytes);
            self.caches.push(cache_root().unwrap().join(&key));
            json!({"asset_mode":"pak","project_id":"owned-pak-test","asset_manifest_sha256":key})
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            // 仅回收本测试随机包身份生成的缓存及 UUID 自有夹具，先核对边界和普通目录。
            let base = cache_root().unwrap();
            for cache in &self.caches {
                if cache.parent() == Some(base.as_path()) && ordinary_tree(cache).is_ok() { let _ = fs::remove_dir_all(cache); }
            }
            if self.root.file_name().and_then(|name| name.to_str()).and_then(|name| name.strip_prefix("feathrise-pak-test-"))
                .is_some_and(|id| bevy::asset::uuid::Uuid::parse_str(id).is_ok()) && ordinary_tree(&self.root).is_ok() {
                let _ = fs::remove_dir_all(&self.root);
            }
        }
    }

    #[test]
    fn pak_reconstructs_multiple_asset_roots_and_new_snapshot_never_revives_deleted_files() {
        let mut fixture = Fixture::new();
        let first = fixture.snapshot(&[("assets/config.json", b"old"), ("secondary/mesh.glb", b"mesh")]);
        let old = prepare(&fixture.root, &first).unwrap();
        assert_eq!(fs::read(old.join("secondary/mesh.glb")).unwrap(), b"mesh");
        assert!(old.join("assets/empty").is_dir());
        assert_eq!(prepare(&fixture.root, &first).unwrap(), old, "完整缓存可以重开");
        let next = fixture.snapshot(&[("assets/config.json", b"new")]);
        let current = prepare(&fixture.root, &next).unwrap();
        assert_ne!(old, current);
        assert_eq!(fs::read(current.join("assets/config.json")).unwrap(), b"new");
        assert!(!current.join("secondary/mesh.glb").exists());
        fs::write(current.join("assets/config.json"), b"tampered").unwrap();
        assert!(prepare(&fixture.root, &next).is_err());
    }

    #[test]
    fn changed_index_or_archive_cannot_publish_a_cache() {
        let mut fixture = Fixture::new();
        let marker = fixture.snapshot(&[("assets/config.json", b"bytes")]);
        let bytes = fs::read(fixture.root.join(INDEX)).unwrap();
        fs::write(fixture.root.join(INDEX), b"changed").unwrap();
        assert!(prepare(&fixture.root, &marker).unwrap_err().contains("身份不一致"));
        fs::write(fixture.root.join(INDEX), &bytes).unwrap();
        let index: DeliveryManifest = serde_json::from_slice(&bytes).unwrap();
        fs::write(fixture.root.join(&index.archives[0].path), b"broken pak").unwrap();
        assert!(prepare(&fixture.root, &marker).is_err());
        assert!(!fixture.caches[0].exists());
    }

    #[test]
    fn index_rejects_traversal_devices_aliases_missing_parents_and_bad_offsets() {
        let mut fixture = Fixture::new();
        fixture.snapshot(&[("assets/config.json", b"bytes")]);
        let original: Value = serde_json::from_slice(&fs::read(fixture.root.join(INDEX)).unwrap()).unwrap();
        for path in ["../escape", "C:/escape", "assets/CON.txt", INDEX, "assets/missing/file"] {
            let mut value = original.clone(); value["files"][0]["record"]["path"] = path.into();
            let index = serde_json::from_value(value).unwrap();
            assert!(validate_index(&index, "owned-pak-test").is_err(), "{path}");
        }
        let mut value = original.clone(); value["files"][0]["offset"] = u64::MAX.into();
        assert!(validate_index(&serde_json::from_value(value).unwrap(), "owned-pak-test").is_err());
        let mut value = original; let duplicate = value["archives"][0].clone(); value["archives"].as_array_mut().unwrap().push(duplicate);
        assert!(validate_index(&serde_json::from_value(value).unwrap(), "owned-pak-test").is_err());
    }
}
