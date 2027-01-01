//! 离线检查或转换一份旧地图作者文件。以下两条命令从 SDK 工作区执行：
//! cargo run -p feathrise_scene_data --example migrate_scene_json -- inspect crates/feathrise_scene_data/examples/migrate_scene_json/water.map_water.json
//! cargo run -p feathrise_scene_data --example migrate_scene_json -- convert crates/feathrise_scene_data/examples/migrate_scene_json/water.map_water.json target/water-preview
//! 输出目录必须尚未存在。生成的是待核对副本，不移动资产、不登记工程、不改原件。

use feathrise_scene_data::{
    SCENE_PORTALS_FILE_NAME, SCENE_SCHEMA_VERSION, SCENE_WATER_FILE_NAME, SceneId,
    ScenePortalsAsset, SceneWaterAsset, SceneWaterLayer,
    authoring_io::{bytes_hash, edit_json_bytes, file_hash, parse_json_bytes},
};
use serde::Deserialize;
use serde_json::Value;
use std::{collections::BTreeSet, env, fs, io::Write, path::Path};

#[cfg(test)]
#[path = "migrate_scene_json/tests.rs"]
mod tests;

/// 检查未知版本时只读元数据，不去解析或改写未来格式的正文。
#[derive(Debug, Deserialize)]
struct Header {
    schema_version: u32,
    map_id: Option<String>,
    scene_id: Option<String>,
}

// 只支持旧 MapWaterAsset 和 MapPortalsAsset 的 v1 记录。两种旧 ID 的词法规则
// 与 SceneId 相同。扩展数据保留在原始 JSON，由公共编辑器按稳定 ID 合入。
#[derive(Deserialize)]
struct OldWater {
    layers: Vec<SceneWaterLayer>,
}

#[derive(Deserialize)]
struct OldPortals {
    portals: Vec<OldPortal>,
}

#[derive(Deserialize)]
struct OldPortal {
    id: String,
    target: OldTarget,
}

#[derive(Deserialize)]
struct OldTarget {
    map_id: String,
    portal_id: Option<String>,
}

fn rename_id(record: &mut Value) -> Result<(), String> {
    let object = record.as_object_mut().ok_or("旧版引用必须是对象")?;
    if object.contains_key("scene_id") {
        return Err("同时存在 map_id 和 scene_id，不能判断所属场景".into());
    }
    // 原 ID 已按 SceneId 验证，保持原值，不能按文件名重新分配身份。
    let id = object.remove("map_id").ok_or("缺少旧版 map_id")?;
    object.insert("scene_id".into(), id);
    Ok(())
}

fn convert_portals(bytes: &[u8], doc: &mut Value, owner: &str) -> Result<(), String> {
    let old: OldPortals = parse_json_bytes(bytes).map_err(|e| e.to_string())?;
    let ids: BTreeSet<_> = old.portals.iter().map(|p| p.id.as_str()).collect();
    if ids.len() != old.portals.len() || ids.iter().any(|id| id.trim().is_empty()) {
        return Err("旧传送点 ID 为空或重复".into());
    }
    for (index, portal) in old.portals.iter().enumerate() {
        // 旧版省略目标表示清单 default_spawn，新版省略则表示原点贴地。禁止猜测。
        let target = &portal.target;
        let Some(id) = target.portal_id.as_deref().filter(|id| !id.trim().is_empty()) else {
            return Err(format!("传送点 {} 依赖旧版出生点，请先指定具名目标", portal.id));
        };
        if target.map_id != owner || !ids.contains(id) {
            return Err(format!("单文件无法核对传送点 {} 的目标 {} / {id}", portal.id, target.map_id));
        }
        // Serde 结构也可由位置数组解码，旧作者格式只允许有字段名的对象。
        let reference = doc["portals"][index].get_mut("target")
            .ok_or_else(|| format!("portals[{index}] 必须是含 target 的对象"))?;
        rename_id(reference)?;
    }
    Ok(())
}

fn run(source: &Path, directory: Option<&Path>) -> Result<(), String> {
    let bytes = fs::read(source).map_err(|e| e.to_string())?;
    let header: Header = parse_json_bytes(&bytes).map_err(|e| e.to_string())?;
    let Some(directory) = directory else {
        println!("只读检查 {}：{header:?}", source.display());
        return Ok(());
    };
    if header.schema_version != 1 || header.scene_id.is_some() {
        return Err("只转换版本 1 的旧地图水域和具名传送点文件".into());
    }
    let owner = SceneId::parse(header.map_id.ok_or("缺少旧版 map_id")?)?;
    let mut doc: Value = parse_json_bytes(&bytes).map_err(|e| e.to_string())?;
    rename_id(&mut doc)?;
    doc["schema_version"] = SCENE_SCHEMA_VERSION.into();
    let (name, output) = match source.file_name().and_then(|name| name.to_str()) {
        Some("water.map_water.json") if doc.get("portals").is_none() => {
            let old: OldWater = parse_json_bytes(&bytes).map_err(|e| e.to_string())?;
            let output = edit_json_bytes(source, &bytes, &doc)?;
            let water: SceneWaterAsset = parse_json_bytes(&output).map_err(|e| e.to_string())?;
            water.validate(&owner)?;
            if old.layers != water.layers {
                return Err("转换前后的旧水层不一致".into());
            }
            (SCENE_WATER_FILE_NAME, output)
        }
        Some("portals.map_portals.json") if doc.get("layers").is_none() => {
            convert_portals(&bytes, &mut doc, owner.as_str())?;
            let output = edit_json_bytes(source, &bytes, &doc)?;
            let portals: ScenePortalsAsset = parse_json_bytes(&output).map_err(|e| e.to_string())?;
            if portals.scene_id != owner {
                return Err("转换后的传送点文件所属场景发生变化".into());
            }
            (SCENE_PORTALS_FILE_NAME, output)
        }
        _ => return Err("无法确认旧文件类型或引用规则，请保留原件".into()),
    };

    // 只创建全新的目录和文件。即使目标已存在或写入中断，也绝不打开原件写入。
    let path = directory.join(name);
    let error = |e: std::io::Error| format!("无法生成独立副本 {}：{e}", path.display());
    fs::create_dir(directory).map_err(error)?;
    let mut file = fs::File::create_new(&path).map_err(error)?;
    file.write_all(&output).and_then(|()| file.sync_all()).map_err(error)?;
    drop(file);
    let actual = fs::read(&path).map_err(error)?;
    if actual != output || file_hash(source)? != bytes_hash(&bytes) {
        return Err("转换过程中原件或副本已改变，不能采用该副本".into());
    }
    println!("生成待核对副本 {}，原件与工程登记未修改。", path.display());
    Ok(())
}

fn main() -> Result<(), String> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let (source, directory) = match args.as_slice() {
        [cmd, src] if cmd == "inspect" => (Path::new(src), None),
        [cmd, src, dst] if cmd == "convert" => (Path::new(src), Some(Path::new(dst))),
        _ => return Err("用法：inspect <文件> 或 convert <旧文件> <未存在的目录>".into()),
    };
    run(source, directory).map_err(|e| format!("{}：{e}", source.display()))
}
