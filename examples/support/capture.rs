//! 示例的显式有限截图模式；普通交互运行不安装截图或自动退出系统。

use bevy::{
    prelude::*,
    render::view::screenshot::{Screenshot, ScreenshotCaptured},
    window::PrimaryWindow,
};
use std::{fs::OpenOptions, path::PathBuf};

#[derive(Resource)]
struct Capture {
    path: PathBuf,
    requested: bool,
}

pub(super) fn parse_arguments() -> Result<Option<PathBuf>, String> {
    let mut args = std::env::args_os().skip(1);
    // 只处理示例的截图参数，其余启动参数交给所选的 SDK 入口处理。
    if !args.next().is_some_and(|flag| flag == "--capture") {
        return Ok(None);
    }
    let path = args.next().ok_or("--capture 后需要 PNG 输出路径")?;
    if args.next().is_some() {
        return Err("用法：cargo run -- --capture 输出.png".into());
    }
    // 输出路径以启动目录为基准，示例资产目录仅提供运行数据。
    let path = std::path::absolute(path).map_err(|error| error.to_string())?;
    if path.extension().is_none_or(|extension| extension != "png")
        || !path.parent().is_some_and(|parent| parent.is_dir())
    {
        return Err("截图需要已有目录内的 .png 文件路径".into());
    }
    if path.exists() {
        return Err("截图文件已存在，请指定新的文件名，避免覆盖已有结果".into());
    }
    Ok(Some(path))
}

pub(super) fn install(app: &mut App, path: PathBuf) {
    app.insert_resource(Capture {
        path,
        requested: false,
    })
    .add_systems(Update, request_capture);
}

fn request_capture(
    mut commands: Commands,
    time: Res<Time<Real>>,
    mut capture: ResMut<Capture>,
    mut frames: Local<u32>,
    mut exit: MessageWriter<AppExit>,
) {
    *frames = frames.saturating_add(1);
    if time.elapsed_secs() >= 45.0 {
        error!("示例截图超时，未取得同时含地面和立方体的 GPU 回读");
        exit.write(AppExit::error());
        return;
    }
    // 同时最多一个在途回读。界面可能先于三维管线就绪，未画全时沿用本次超时重新取样。
    if !capture.requested && time.elapsed_secs() >= 3.0 && *frames >= 12 {
        capture.requested = true;
        commands
            .spawn(Screenshot::primary_window())
            .observe(finish_capture);
    }
}

fn finish_capture(
    event: On<ScreenshotCaptured>,
    mut capture: ResMut<Capture>,
    windows: Query<&Window, With<PrimaryWindow>>,
    mut exit: MessageWriter<AppExit>,
) {
    // 示例相机固定，中心列依次穿过背景、青色方块与灰色地面。预热帧数不能证明三维管线已出图。
    let image = &event.image;
    let sample = |y| image.get_color_at(image.width() / 2, y).ok().map(|c| c.to_srgba());
    let ready = matches!(
        (sample(image.height() / 8), sample(image.height() / 2), sample(image.height() * 3 / 4)),
        (Some(sky), Some(cube), Some(floor))
            if floor.green > sky.green && cube.green > floor.green && cube.blue > floor.blue
    );
    if !ready {
        capture.requested = false;
        return;
    }
    // 通过内容检查后才编码，写入失败仍由本次验收报告。
    let save = || -> Result<(), String> {
        let image = event
            .image
            .clone()
            .try_into_dynamic()
            .map_err(|error| error.to_string())?
            .to_rgb8(); // HDR 回读的 alpha 可储存亮度，和 Bevy 默认截图一样只保存 RGB。
        let format = bevy::image::ImageFormat::Png
            .as_image_crate_format()
            .ok_or("当前构建不支持 PNG 编码")?;
        // 再用原子 create_new 拒绝覆盖，防止启动后同名文件被其他任务创建。
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&capture.path)
            .map_err(|error| error.to_string())?;
        image
            .write_to(&mut file, format)
            .map_err(|error| error.to_string())?;
        file.sync_all().map_err(|error| error.to_string())
    };
    match save() {
        Ok(()) => {
            println!(
                "FEATHRISE_MINIMAL_CAPTURED width={} height={} present_mode={:?}",
                event.image.width(),
                event.image.height(),
                windows.single().ok().map(|window| window.present_mode),
            );
            exit.write(AppExit::Success);
        }
        Err(error) => {
            error!("示例截图保存失败：{error}");
            exit.write(AppExit::error());
        }
    }
}
