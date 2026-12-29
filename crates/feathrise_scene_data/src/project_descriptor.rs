//! SDK、编辑器和作者插件共用工程清单格式与受限读取。工程归属、资产装配和迁移由入口负责。
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::{
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
};

/// 所有新工程、编辑器保存和正式导出使用的唯一清单文件名。
pub const DESCRIPTOR_FILE_NAME: &str = "feathrise.toml";
/// 仅供尚未迁移的旧工程读取，普通流程不得再创建该文件。
pub const LEGACY_DESCRIPTOR_FILE_NAME: &str = "editor-project.json";
/// 按优先级查找当前清单；正式 TOML 始终优先于旧 JSON。
pub const DESCRIPTOR_FILE_NAMES: [&str; 2] = [DESCRIPTOR_FILE_NAME, LEGACY_DESCRIPTOR_FILE_NAME];
/// 工程清单只承载小型启动与资产路由信息，所有读取入口共用同一上限。
pub const DESCRIPTOR_MAX_BYTES: usize = 64 * 1024;

/// TOML 与旧 JSON 使用同一套工程字段，按受支持的清单文件名选择解析器。
pub fn parse_descriptor<T: DeserializeOwned>(name: &str, bytes: &[u8]) -> Result<T, String> {
    match name {
        // TOML 解析器已经处理首个 BOM。各入口传原始字节，重复标记必须报错。
        DESCRIPTOR_FILE_NAME => {
            let source = std::str::from_utf8(bytes)
                .map_err(|error| format!("工程清单不是 UTF-8：{error}"))?;
            toml::from_str(source).map_err(|error| format!("工程清单 TOML 无效：{error}"))
        }
        LEGACY_DESCRIPTOR_FILE_NAME => crate::authoring_io::parse_json_bytes(bytes)
            .map_err(|error| format!("工程清单 JSON 无效：{error}")),
        _ => Err(format!("不支持的工程清单文件名：{name}")),
    }
}

/// 新建、迁移、保存及自有夹具共用正式 TOML 编码，并固定保留一个末尾换行。
pub fn serialize_descriptor<T: Serialize + ?Sized>(value: &T) -> Result<String, toml::ser::Error> {
    let mut source = toml::to_string_pretty(value)?;
    if !source.ends_with('\n') {
        source.push('\n');
    }
    Ok(source)
}

/// 同一工程只有一个生效清单。旧名称仅用于首次打开时迁移。
pub fn find_descriptor_name(root: &Path) -> Result<Option<&'static str>, String> {
    for name in DESCRIPTOR_FILE_NAMES {
        match fs::symlink_metadata(root.join(name)) {
            Ok(_) => return Ok(Some(name)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
            Err(error) => return Err(format!("工程清单不可读：{error}")),
        }
    }
    Ok(None)
}

/// 工程启动还需要实际路径，以便继续检查 Cargo 和资产根的归属。
pub fn find_descriptor(root: &Path) -> Result<Option<PathBuf>, String> {
    Ok(find_descriptor_name(root)?.map(|name| root.join(name)))
}

/// 读同一份工程清单，并复用普通文件与 64 KiB 的校验。
pub fn read_descriptor(root: &Path) -> Result<Option<Value>, String> {
    find_descriptor(root)?
        .map(|path| read_descriptor_file(&path))
        .transpose()
}

/// 启动入口已校验归属，使用同一文件读取，不再按目录选择另一份清单。
pub fn read_descriptor_file(path: &Path) -> Result<Value, String> {
    // Windows 的规范路径可能保留磁盘大小写，仍按已检索的清单格式识别。
    if path
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("toml"))
    {
        let bytes = read_small_file(path, DESCRIPTOR_MAX_BYTES as u64)?;
        parse_descriptor(DESCRIPTOR_FILE_NAME, &bytes)
    } else {
        read_small_json(path, DESCRIPTOR_MAX_BYTES as u64)
    }
}

/// 工程导出标记、交付清单与旧 JSON 描述共用同一文件约束。
pub fn read_small_json(path: &Path, limit: u64) -> Result<Value, String> {
    let bytes = read_small_file(path, limit)?;
    // 编辑器打开和完整导出均保留原清单，运行时沿用作者 JSON 的 UTF-8 BOM 兼容规则。
    crate::authoring_io::parse_json_bytes(&bytes)
        .map_err(|error| format!("配置JSON无效：{}：{error}", path.display()))
}

/// 只读取给定上限内的普通配置文件，打开后继续防止文件增长。
pub fn read_small_file(path: &Path, limit: u64) -> Result<Vec<u8>, String> {
    let metadata = fs::symlink_metadata(path).map_err(|error| error.to_string())?;
    if !ordinary(&metadata) || !metadata.is_file() || metadata.len() > limit {
        return Err(format!(
            "配置必须是{limit}字节内的普通配置文件：{}",
            path.display()
        ));
    }
    let mut bytes = Vec::new();
    File::open(path)
        .map_err(|error| error.to_string())?
        .take(limit.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    if bytes.len() as u64 > limit {
        return Err("配置读取期间超过约定容量".into());
    }
    Ok(bytes)
}

/// 用 symlink_metadata 核对工程目录及配置，Windows 同时排除重解析点。
pub fn ordinary(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    !metadata.file_type().is_symlink()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_bom_prefixed_toml_and_legacy_json_with_the_same_fields() {
        let toml: serde_json::Value = parse_descriptor(
            DESCRIPTOR_FILE_NAME,
            b"\xef\xbb\xbfformat = 2\nid = 'shared-project'\n",
        )
        .unwrap();
        let json: serde_json::Value = parse_descriptor(
            LEGACY_DESCRIPTOR_FILE_NAME,
            b"\xef\xbb\xbf{\"format\":2,\"id\":\"shared-project\"}",
        )
        .unwrap();
        assert_eq!(toml, json);
    }

    #[test]
    fn serialization_round_trips_and_keeps_one_trailing_newline() {
        let value = json!({"format": 2, "id": "shared-project", "nested": {"enabled": true}});
        let source = serialize_descriptor(&value).unwrap();
        assert!(source.ends_with('\n'));
        assert!(!source.ends_with("\n\n"));
        assert_eq!(
            parse_descriptor::<serde_json::Value>(DESCRIPTOR_FILE_NAME, source.as_bytes()).unwrap(),
            value
        );
    }

    #[test]
    fn malformed_or_unsupported_inputs_report_the_selected_contract() {
        let toml =
            parse_descriptor::<serde_json::Value>(DESCRIPTOR_FILE_NAME, b"format = [").unwrap_err();
        let json =
            parse_descriptor::<serde_json::Value>(LEGACY_DESCRIPTOR_FILE_NAME, b"{").unwrap_err();
        let unknown = parse_descriptor::<serde_json::Value>("project.txt", b"{}").unwrap_err();
        assert!(toml.contains("TOML"), "{toml}");
        assert!(json.contains("JSON"), "{json}");
        assert!(unknown.contains("不支持的工程清单文件名"), "{unknown}");
        assert!(serialize_descriptor(&json!({"unsupported": null})).is_err());
    }
}
