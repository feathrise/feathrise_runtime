//! 在无窗口设备上读取正式风场和 Mesh 位移函数的当前、历史相位。

use std::{path::Path, sync::mpsc, time::Duration};

use bevy::{
    app::{SubApp, TaskPoolPlugin},
    asset::{AssetApp, AssetPlugin, AssetServer, uuid::Uuid},
    prelude::*,
    render::{RenderApp, storage::ShaderBuffer},
    shader::{ShaderCache, ShaderCacheSource, ShaderDefVal, ShaderLoader},
    tasks::block_on,
};
use feathrise_vegetation::wind::{LocalWindPlugin, LocalWindWeather, WIND_WEATHER_BUFFER};
use wgpu::util::{DeviceExt, DownloadBuffer};

const QUERY: &str = r#"
import feathrise_vegetation::wind::field::{VegetationWindSample, sample_vegetation_wind};
import feathrise_environment::mesh_wind::shaders::wind::scene_mesh_wind_phase;

@group(3) @binding(106) var<storage, read_write> phases: array<f32, 4>;

@compute @workgroup_size(1) fn probe() {
    let fallback = VegetationWindSample(vec2<f32>(1.0, 0.0), 0.0, 0.0, 0.0, 0.0);
    let current = sample_vegetation_wind(vec3<f32>(0.0), false, fallback);
    let previous = sample_vegetation_wind(vec3<f32>(0.0), true, fallback);
    phases[0] = scene_mesh_wind_phase(0.0, previous, 10.0);
    phases[1] = scene_mesh_wind_phase(0.0, current, 10.0);
    phases[2] = scene_mesh_wind_phase(0.1, current, 10.0);
    phases[3] = scene_mesh_wind_phase(0.0, current, 1.0);
}
"#;

fn phase_shader(app: &App) -> String {
    let server = app.world().resource::<AssetServer>();
    let embedded = server.get_source("embedded").unwrap();
    // 沿用 Bevy 的 WESL 导入与 shader def 解析，探针直接链接两个已登记的生产资源。
    let mut cache = ShaderCache::new((), |_, source, _| match source {
        ShaderCacheSource::Wgsl(source) => Ok(source),
        _ => unreachable!("WESL 需要编译为 WGSL"),
    });
    let id = |index| AssetId::Uuid {
        uuid: Uuid::from_u128(index),
    };
    for (index, path) in [
        (1, "feathrise_vegetation/wind/field.wesl"),
        (2, "feathrise_environment/mesh_wind/shaders/wind.wesl"),
    ] {
        let source = block_on(async {
            let mut reader = embedded.reader().read(Path::new(path)).await.unwrap();
            let mut bytes = Vec::new();
            reader.read_to_end(&mut bytes).await.unwrap();
            String::from_utf8(bytes).unwrap()
        });
        cache.set_shader(
            id(index),
            Shader::from_wesl(source, format!("embedded://{path}")),
        );
    }
    let probe = id(3);
    cache.set_shader(
        probe,
        Shader::from_wesl(QUERY, "embedded://mesh_wind_test/probe.wesl"),
    );
    cache
        .get(
            0,
            probe,
            &[
                ShaderDefVal::Bool("TREE_WIND_DETAILED".into(), true),
                ShaderDefVal::UInt("MATERIAL_BIND_GROUP".into(), 3),
            ],
        )
        .unwrap()
        .as_ref()
        .clone()
}

#[test]
fn mesh_wind_preview_respects_the_shader_speed_limit_in_both_frames() {
    let mut app = App::new();
    app.add_plugins((TaskPoolPlugin::default(), AssetPlugin::default()))
        .init_asset::<Shader>()
        .register_asset_loader(ShaderLoader);
    app.insert_sub_app(RenderApp, SubApp::new()); // 让正式插件登记嵌入资源，设备由下面的测试探针接管。
    app.add_plugins(LocalWindPlugin);
    super::shaders::register_mesh_wind_shaders(&mut app);
    let source = phase_shader(&app);
    let module = wgpu::naga::front::wgsl::parse_str(&source)
        .unwrap_or_else(|error| panic!("{}", error.emit_to_string(&source)));
    wgpu::naga::valid::Validator::new(
        wgpu::naga::valid::ValidationFlags::all(),
        wgpu::naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .unwrap();

    let Ok(backend) = std::env::var("MESH_WIND_GPU_BACKEND") else {
        return;
    };
    let (backends, expected_backend) = match backend.as_str() {
        "dx12" => (wgpu::Backends::DX12, wgpu::Backend::Dx12),
        "vulkan" => (wgpu::Backends::VULKAN, wgpu::Backend::Vulkan),
        _ => panic!("MESH_WIND_GPU_BACKEND 必须是 dx12 或 vulkan"),
    };
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends,
        ..wgpu::InstanceDescriptor::new_without_display_handle()
    });
    let adapter =
        block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).unwrap();
    let info = adapter.get_info();
    assert_eq!(info.backend, expected_backend);
    eprintln!("Mesh 风相位回读设备：{} ({:?})", info.name, info.backend);
    let (device, queue) =
        block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).unwrap();
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("mesh-wind-phase"),
        source: wgpu::ShaderSource::Wgsl(source.into()),
    });
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: None,
        layout: None,
        module: &shader,
        entry_point: Some("probe"),
        compilation_options: Default::default(),
        cache: None,
    });

    // 正式发布系统为真实风场缓冲写入两次作者时间，历史槽由发布系统自己维护。
    app.remove_sub_app(RenderApp).unwrap();
    *app.world_mut().resource_mut::<LocalWindWeather>() = LocalWindWeather {
        direction: Vec2::X,
        strength: 0.15,
        tip_baseline: 0.16,
        background_tip: 0.16,
        background_speed: 1.10,
        author_seconds: 0.4,
        ..default()
    };
    app.update();
    app.world_mut()
        .resource_mut::<LocalWindWeather>()
        .author_seconds = 0.5;
    app.update();
    let assets = app.world().resource::<Assets<ShaderBuffer>>();
    let weather = assets
        .get(&WIND_WEATHER_BUFFER)
        .unwrap()
        .cast_slice::<u8>()
        .unwrap();
    let buffer = |contents| {
        device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None,
            contents,
            usage: wgpu::BufferUsages::STORAGE,
        })
    };
    let weather = buffer(weather);
    let empty_box = buffer(&[0; 16]);
    let output = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: 16,
        mapped_at_creation: false,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
    });
    let buffers = [&empty_box, &empty_box, &weather, &output];
    let bindings: [_; 4] = std::array::from_fn(|index| wgpu::BindGroupEntry {
        binding: 103 + index as u32,
        resource: buffers[index].as_entire_binding(),
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_compute_pass(&Default::default());
        pass.set_pipeline(&pipeline);
        for index in 0..4 {
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &pipeline.get_bind_group_layout(index),
                entries: if index == 3 { &bindings } else { &[] },
            });
            pass.set_bind_group(index, &group, &[]);
        }
        pass.dispatch_workgroups(1, 1, 1);
    }
    queue.submit([encoder.finish()]);
    let (send, receive) = mpsc::channel();
    DownloadBuffer::read_buffer(&device, &queue, &output.slice(..), move |result| {
        send.send(result).unwrap();
    });
    let timeout = Duration::from_secs(10);
    device
        .poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(timeout),
        })
        .unwrap();
    let values = receive.recv_timeout(timeout).unwrap().unwrap();
    // 高频按 8 而非 11 推进，虚拟时钟接管后仍为 8；普通频率维持晴天 1.10。
    for (bytes, expected) in values.chunks_exact(4).zip([3.2, 4.0, 4.8, 0.55]) {
        let actual = f32::from_le_bytes(bytes.try_into().unwrap());
        assert!((actual - expected).abs() < 1e-5, "{actual} vs {expected}");
    }
}
