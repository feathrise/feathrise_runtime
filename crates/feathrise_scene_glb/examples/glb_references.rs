//! 离线核对资产，修复只允许写到新的候选文件，不直接修改来源或推断删除意图。
use feathrise_scene_glb::references::{inspect_glb_references, repair_glb_references, validate_glb_references};
use std::{env, fs, io::Write, path::Path, process::ExitCode};

fn run() -> Result<(), String> {
    let args = env::args_os().skip(1).collect::<Vec<_>>();
    let (source, output) = match args.as_slice() {
        [path] => (Path::new(path), None),
        [path, flag, target] if flag == "--repair-to" => (Path::new(path), Some(Path::new(target))),
        _ => return Err("用法：glb_references <原文件.glb> [--repair-to <新候选.glb>]".into()),
    };
    let bytes = fs::read(source).map_err(|e| format!("{}：{e}", source.display()))?;
    let report = inspect_glb_references(&bytes).map_err(|e| format!("{}：{e}", source.display()))?;
    println!(
        "{} 未挂载节点 {:?}，保留场景 {:?}，缺少路径 {} 条",
        source.display(),
        report.orphan_nodes,
        report.archive_scene,
        report.missing_bindings.len()
    );
    for binding in &report.missing_bindings {
        println!(
            "animations[{}].channels[{}] -> nodes[{}]（{}），原层级根 nodes[{}]",
            binding.animation,
            binding.channel,
            binding.node,
            binding.name.as_deref().unwrap_or("未命名"),
            binding.root
        );
    }
    let Some(path) = output else {
        return validate_glb_references(&bytes);
    };
    if report.missing_bindings.is_empty() {
        println!("没有需修复的引用，未写文件");
        return Ok(());
    }
    let candidate = repair_glb_references(&bytes)?;
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| format!("无法新建 {}：{e}", path.display()))?;
    file.write_all(&candidate)
        .and_then(|_| file.sync_all())
        .map_err(|e| format!("写入失败，请勿使用该候选：{e}"))?;
    if fs::read(path).map_err(|e| e.to_string())? != candidate {
        return Err("候选读回不一致，请勿使用".into());
    }
    println!("已验证新候选 {}，来源保持不变", path.display());
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}
