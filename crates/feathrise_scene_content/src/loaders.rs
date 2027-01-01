//! 场景专用JSON与无Mip R8作者遮罩资产加载器。

use std::io::{Error, ErrorKind}; // 损坏作者资产使用标准IO错误进入Bevy资产失败事件。
use std::sync::Arc; // 解码结果直接转为后台消费者共享的不可变切片。

use bevy::asset::{AssetLoader, AsyncReadExt, LoadContext, io::Reader}; // 自定义复合扩展名与有界异步分块读取。
use bevy::ecs::error::BevyError; // 统一承载IO与Serde错误。
use bevy::prelude::*; // TypePath由Bevy预导出。

use crate::{
    BuildingPresetCatalogAsset, CourtyardPresetCatalogAsset, SceneBoundariesAsset, SceneCatalogAsset,
    SceneManifestAsset, ScenePlacementsAsset, ScenePortalsAsset, SceneSurfaceAsset, SceneVegetationAsset,
    SceneWaterAsset, SceneWaterMaskAsset, SurfacePresetCatalogAsset, VegetationPresetCatalogAsset,
    WaterPresetCatalogAsset, WorldEnvironmentAsset,
    authoring_io::parse_json_bytes,
};

const MAX_SCENE_WATER_MASK_BYTES: usize = usize::MAX; // 兼容读取入口；水R8不再设置内容字节总门。
const ASSET_READ_CHUNK_BYTES: usize = 8 * 1024; // 固定栈缓冲逐块读取，不按损坏文件声明预分配。

fn append_bounded(
    bytes: &mut Vec<u8>,
    chunk: &[u8],
    max_bytes: usize,
    label: &str,
) -> Result<(), Error> {
    if chunk.len() > max_bytes.saturating_sub(bytes.len()) {
        return Err(Error::new(
            ErrorKind::InvalidData,
            format!("{label}超过{max_bytes}字节硬上限"),
        ));
    }
    bytes.try_reserve(chunk.len()).map_err(|e| Error::other(format!("{label}读取内存分配失败：{e}")))?;
    bytes.extend_from_slice(chunk);
    Ok(())
}

pub(crate) async fn read_bounded(
    reader: &mut dyn Reader,
    max_bytes: usize,
    label: &str,
) -> Result<Vec<u8>, Error> {
    let mut bytes = Vec::new();
    let mut chunk = [0_u8; ASSET_READ_CHUNK_BYTES];
    loop {
        let read = reader.read(&mut chunk).await?;
        if read == 0 {
            return Ok(bytes);
        }
        append_bounded(&mut bytes, &chunk[..read], max_bytes, label)?; // 第max+1字节立即失败，Vec从不越过硬上限。
    }
}

/// 将IO任务拥有的R8读取缓冲冻结为共享切片，空文件不得进入运行时建网格。
fn freeze_water_mask_bytes(bytes: Vec<u8>) -> Result<Arc<[u8]>, Error> {
    if bytes.is_empty() {
        return Err(Error::new(
            ErrorKind::InvalidData,
            "R8水域作者源不能为空",
        ));
    }
    Ok(bytes.into()) // Vec转Arc切片发生在资产IO任务内，主世界只克隆Arc身份。
}

/// 只接管场景私有`.r8`水域作者源；KTX2派生纹理继续由标准Image加载器处理。
#[derive(Default, TypePath)]
pub(crate) struct SceneWaterMaskLoader;

impl AssetLoader for SceneWaterMaskLoader {
    type Asset = SceneWaterMaskAsset;
    type Settings = ();
    type Error = BevyError;

    async fn load(
        &self,
        reader: &mut dyn Reader,
        _settings: &Self::Settings,
        _load_context: &mut LoadContext<'_>,
    ) -> Result<Self::Asset, Self::Error> {
        let bytes = read_bounded(reader, MAX_SCENE_WATER_MASK_BYTES, "R8水域作者源").await?;
        Ok(SceneWaterMaskAsset::from_shared(freeze_water_mask_bytes(
            bytes,
        )?))
    }

    fn extensions(&self) -> &[&str] {
        &["r8"] // 水域JSON的mask_source_path是CPU权威输入，KTX2仅保留派生用途。
    }
}

macro_rules! json_asset_loader {
    ($loader:ident, $asset:ty, $extension:literal) => {
        #[derive(Default, TypePath)]
        pub(crate) struct $loader;

        impl AssetLoader for $loader {
            type Asset = $asset;
            type Settings = ();
            type Error = BevyError;

            async fn load(
                &self,
                reader: &mut dyn Reader,
                _settings: &Self::Settings,
                _load_context: &mut LoadContext<'_>,
            ) -> Result<Self::Asset, Self::Error> {
                // 与保存端一样按数据结构校验。资产任务逐块尝试扩容，只有读到 EOF 才解析完整文档。
                let bytes = read_bounded(reader, usize::MAX, $extension).await?;
                Ok(parse_json_bytes(&bytes)?)
            }

            fn extensions(&self) -> &[&str] {
                &[$extension]
            }
        }
    };
}

json_asset_loader!(SceneCatalogLoader, SceneCatalogAsset, "scene_catalog.json");
json_asset_loader!(
    BuildingPresetCatalogLoader,
    BuildingPresetCatalogAsset,
    "building_presets.json"
);
json_asset_loader!(
    CourtyardPresetCatalogLoader,
    CourtyardPresetCatalogAsset,
    "courtyard_presets.json"
); // 院落目录沿用有界异步 JSON 读取，不在主线程触发文件 I/O。
json_asset_loader!(
    VegetationPresetCatalogLoader,
    VegetationPresetCatalogAsset,
    "vegetation_presets.json"
);
json_asset_loader!(CollisionCatalogLoader, crate::CollisionCatalog, "collision_layers.json");
json_asset_loader!(
    SurfacePresetCatalogLoader,
    SurfacePresetCatalogAsset,
    "surface_presets.json"
);
json_asset_loader!(
    WaterPresetCatalogLoader,
    WaterPresetCatalogAsset,
    "water_presets.json"
);
/// 在资产加载任务中校验完整环境库，采用帧只发布已校验的共享索引。
#[derive(Default, TypePath)]
pub(crate) struct WorldEnvironmentLoader;

impl AssetLoader for WorldEnvironmentLoader {
    type Asset = WorldEnvironmentAsset;
    type Settings = ();
    type Error = BevyError;

    async fn load(
        &self,
        reader: &mut dyn Reader,
        _settings: &Self::Settings,
        _load_context: &mut LoadContext<'_>,
    ) -> Result<Self::Asset, Self::Error> {
        let bytes = read_bounded(reader, usize::MAX, "世界环境JSON").await?;
        let asset: WorldEnvironmentAsset = parse_json_bytes(&bytes)?;
        asset.validate().map_err(|error| Error::new(ErrorKind::InvalidData, error))?;
        Ok(asset)
    }

    fn extensions(&self) -> &[&str] {
        &["world_environment.json"]
    }
}
/// 引用图的局部结构在 IO 线程拒绝；间接循环由完整后台实例图继续核验。
#[derive(Default, TypePath)]
pub(crate) struct SceneManifestLoader;

fn parse_scene_manifest(bytes: &[u8]) -> Result<SceneManifestAsset, BevyError> {
    let manifest: SceneManifestAsset = parse_json_bytes(bytes)?;
    manifest.validate_structure()
        .map_err(|message| Error::new(ErrorKind::InvalidData, message))?;
    Ok(manifest)
}

impl AssetLoader for SceneManifestLoader {
    type Asset = SceneManifestAsset;
    type Settings = ();
    type Error = BevyError;

    async fn load(
        &self,
        reader: &mut dyn Reader,
        _settings: &Self::Settings,
        load_context: &mut LoadContext<'_>,
    ) -> Result<Self::Asset, Self::Error> {
        let bytes = read_bounded(reader, usize::MAX, "场景清单").await?;
        let manifest = parse_scene_manifest(&bytes)?;
        crate::scene_motion::load_with_manifest(load_context, &manifest.id).await;
        Ok(manifest)
    }

    fn extensions(&self) -> &[&str] {
        &["scene_manifest.json"]
    }
}
json_asset_loader!(ScenePortalsLoader, ScenePortalsAsset, "scene_portals.json");
/// 密度块索引完整校验只发生在资产IO任务，运行帧不逐帧扫描整张作者表。
#[derive(Default, TypePath)]
pub(crate) struct SceneVoxelTerrainSourceLoader;
impl AssetLoader for SceneVoxelTerrainSourceLoader {
    type Asset = crate::SceneVoxelTerrainSource;
    type Settings = ();
    type Error = BevyError;
    async fn load(&self, reader: &mut dyn Reader, _: &Self::Settings, _: &mut LoadContext<'_>) -> Result<Self::Asset, Self::Error> {
        let bytes = read_bounded(reader, usize::MAX, "体素作者清单").await?;
        let source: Self::Asset = parse_json_bytes(&bytes)?;
        source.validate().map_err(|message| Error::new(ErrorKind::InvalidData, message))?;
        Ok(source)
    }
    fn extensions(&self) -> &[&str] { &["scene_voxel_source.json"] }
}
/// GLB 的摆放信息通过类型读取，标准 GltfLoader 仍负责同一文件的网格与材质子资产。
#[derive(Default, TypePath)]
pub(crate) struct ScenePlacementsLoader;
impl AssetLoader for ScenePlacementsLoader {
    type Asset = ScenePlacementsAsset;
    type Settings = ();
    type Error = BevyError;

    async fn load(
        &self, reader: &mut dyn Reader, _: &Self::Settings, context: &mut LoadContext<'_>,
    ) -> Result<Self::Asset, Self::Error> {
        let bytes = read_bounded(reader, usize::MAX, "场景摆放").await?;
        let path = normalized_placement_path(context)?;
        Ok(crate::read_scene_placements(&bytes, &path).map_err(|error| Error::new(ErrorKind::InvalidData, error))?)
    }

    fn extensions(&self) -> &[&str] { &["scene_placements.json"] }
}
pub(crate) fn normalized_placement_path(context: &LoadContext<'_>) -> Result<String, Error> {
    // Windows 文件监听传入原生分隔符，内嵌网格仍须使用目录登记的统一资产路径。
    let path = context.path().path().to_str()
        .ok_or_else(|| Error::new(ErrorKind::InvalidData, "场景摆放路径不是 UTF-8"))?
        .replace('\\', "/");
    Ok(path)
}

json_asset_loader!(SceneSurfaceLoader, SceneSurfaceAsset, "scene_surface.json");
json_asset_loader!(SceneVegetationLoader, SceneVegetationAsset, "scene_vegetation.json");
json_asset_loader!(SceneWaterLoader, SceneWaterAsset, "scene_water.json");
json_asset_loader!(
    SceneBoundariesLoader,
    SceneBoundariesAsset,
    "scene_boundaries.json"
);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{SCENE_SCHEMA_VERSION, SCENE_SURFACE_SCHEMA_VERSION};
    use serde::{Serialize, de::DeserializeOwned};
    use serde_json::{Value, json};

    #[test]
    fn scene_json_loaders_read_to_eof_across_former_limits() {
        use bevy::asset::{AssetApp, AssetPlugin, LoadState};
        use crate::{SceneId, SparseHeightManifest, SparseHeightManifestAsset, SparseHeightSpec,
            SparseTerrainAuthorSession, sparse_height_manifest_asset_path, sparse_height_loaders::SparseHeightManifestLoader};
        use std::{fs, time::{Duration, Instant, SystemTime, UNIX_EPOCH}};

        // 在本轮独占的资产根用正式加载器读磁盘。最后一字节决定成功或失败，不能截断为合法前缀。
        fn load<A: Asset + Clone>(app: &mut App, path: &str) -> Option<A> {
            let server = app.world().resource::<AssetServer>().clone();
            let handle = server.load::<A>(path.to_owned());
            let deadline = Instant::now() + Duration::from_secs(30);
            loop {
                app.update();
                let asset = app.world().resource::<Assets<A>>().get(&handle);
                if let Some(LoadState::Failed(_)) = server.get_load_state(handle.id()) {
                    assert!(asset.is_none(), "读取失败不能发布半份资产");
                    return None;
                }
                if asset.is_some() { return asset.cloned(); }
                assert!(Instant::now() < deadline, "等待 {path} 加载超时");
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        let root = std::env::temp_dir().join(format!("feathrise-json-{}-{}", std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        fs::create_dir(&root).unwrap();
        let mut app = App::new();
        app.add_plugins((TaskPoolPlugin::default(), AssetPlugin {
            file_path: root.to_str().unwrap().to_owned(), watch_for_changes_override: Some(false), ..default()
        }))
        .init_asset::<SceneCatalogAsset>().init_asset_loader::<SceneCatalogLoader>()
        .init_asset::<SparseHeightManifestAsset>().init_asset_loader::<SparseHeightManifestLoader>();

        let limit = 8 * 1024 * 1024;
        let mut bytes = b"\xef\xbb\xbf".to_vec();
        serde_json::to_writer(&mut bytes, &SceneCatalogAsset::default()).unwrap();
        for size in [limit - 1, limit, limit + 1, limit + 2] {
            let name = format!("{size}.scene_catalog.json");
            let valid = size <= limit + 1;
            bytes.resize(size, if valid { b' ' } else { b'!' });
            fs::write(root.join(&name), &bytes).unwrap();
            assert_eq!(load::<SceneCatalogAsset>(&mut app, &name).is_some(), valid, "{size}");
            fs::remove_file(root.join(name)).unwrap();
        }

        let id = SceneId::parse("SCENE-large").unwrap();
        let name = sparse_height_manifest_asset_path(&id);
        let path = root.join(&name);
        let terrain = path.parent().unwrap();
        fs::create_dir_all(terrain).unwrap();
        let spec = SparseHeightSpec::new([-1.; 2], [1.; 2], 1., -1., 2.).unwrap();
        let height = SparseHeightManifest::empty(id.clone(), spec).unwrap();
        bytes.truncate(3);
        serde_json::to_writer(&mut bytes, &height).unwrap();
        bytes.resize(32 * 1024 * 1024, b' ');
        fs::write(&path, &bytes).unwrap();
        let old = SparseTerrainAuthorSession::load(&root, &id).unwrap();
        old.verify_source_version().unwrap();
        bytes.push(b'\n');
        fs::write(&path, &bytes).unwrap();
        assert!(old.verify_source_version().is_err(), "超出旧上限的空白仍参与原件摘要");
        SparseTerrainAuthorSession::load(&root, &id).unwrap().verify_source_version().unwrap();
        assert_eq!(load::<SparseHeightManifestAsset>(&mut app, &name).unwrap().manifest, height);
        *bytes.last_mut().unwrap() = b'!';
        fs::write(&path, &bytes).unwrap();
        assert!(SparseTerrainAuthorSession::load(&root, &id).is_err());
        assert!(fs::read(&path).unwrap() == bytes);
        fs::remove_file(&path).unwrap();
        fs::remove_dir(terrain).unwrap();
        fs::remove_dir(root.join("scenes/SCENE-large")).unwrap();
        fs::remove_dir(root.join("scenes")).unwrap();
        fs::remove_dir(root).unwrap();
    }

    #[test]
    fn short_read_then_io_failure_rejects_even_a_complete_json_prefix() {
        use bevy::asset::io::{ReaderNotSeekableError, SeekableReader};
        use bevy::tasks::{block_on, futures_lite::AsyncRead};
        use std::{pin::Pin, task::{Context, Poll}};

        struct ShortReader(&'static [u8]);
        impl AsyncRead for ShortReader {
            fn poll_read(mut self: Pin<&mut Self>, _: &mut Context<'_>, out: &mut [u8]) -> Poll<std::io::Result<usize>> {
                if out.is_empty() { return Poll::Ready(Ok(0)); }
                let Some((&next, rest)) = self.0.split_first() else {
                    return Poll::Ready(Err(Error::other("尾部读取失败")));
                };
                out[0] = next;
                self.0 = rest;
                Poll::Ready(Ok(1))
            }
        }
        impl Reader for ShortReader {
            fn seekable(&mut self) -> Result<&mut dyn SeekableReader, ReaderNotSeekableError> {
                Err(ReaderNotSeekableError)
            }
        }
        let mut reader = ShortReader(b"{}");
        let error = block_on(read_bounded(&mut reader, usize::MAX, "场景JSON")).unwrap_err();
        assert_eq!(error.to_string(), "尾部读取失败");
    }

    #[test]
    fn manifest_loader_accepts_only_the_scene_runtime_name() {
        for (runtime, accepted) in [("data_driven", true), ("DynamicMapScene", false),
            ("KaifengScene", false), ("FutureRuntime", false), ("", false)] {
            let bytes = serde_json::to_vec(&json!({
                "schema_version": SCENE_SCHEMA_VERSION, "id": "SCENE-loader", "display_name": "类型验收",
                "runtime_scene": runtime, "world_min": [0, 0], "world_max": [1, 1],
                "default_spawn": [0, 0, 0], "terrains": []
            })).unwrap();
            let result = parse_scene_manifest(&bytes);
            assert_eq!(result.is_ok(), accepted, "{runtime}");
            if let Ok(manifest) = result {
                assert_eq!(manifest.runtime_scene, runtime); // 加载不是格式迁移操作。
            }
        }
    }

    #[test]
    fn scene_motion_uses_the_registered_manifest_asset_root_and_allows_missing_sidecar() {
        use bevy::asset::{AssetApp, AssetPlugin, io::{AssetSourceBuilder, AssetSourceId,
            memory::{Dir, MemoryAssetReader}}};
        use std::{path::Path, time::{Duration, Instant}};
        use crate::SceneMotionAsset;

        let files = Dir::default();
        let manifest = serde_json::to_vec(&json!({
            "schema_version":SCENE_SCHEMA_VERSION, "id":"SCENE-lift", "display_name":"电梯",
            "runtime_scene":"data_driven", "world_min":[0,0], "world_max":[10,10],
            "default_spawn":[0,0,0], "terrains":[]
        })).unwrap();
        for directory in ["custom/test-lift", "custom/legacy"] {
            files.insert_asset(Path::new(&format!("{directory}/a.scene_manifest.json")), manifest.clone());
        }
        files.insert_asset(Path::new("custom/test-lift/motion.scene_motion.json"), br#"{
            "schema_version":1,"scene_id":"SCENE-lift","tracks":[{
                "placement_id":"platform","end_offset":[0,2,0],"travel_seconds":2,"hold_seconds":1,
                "collider":{"center":[0,0,0],"half_extents":[2,1,2]}
            }]
        }"#.to_vec());
        let mut app = App::new();
        app.register_asset_source(AssetSourceId::from("motion-test"), AssetSourceBuilder::new(move || {
            Box::new(MemoryAssetReader { root: files.clone() })
        }))
        .add_plugins((TaskPoolPlugin::default(), AssetPlugin {
            watch_for_changes_override: Some(false), ..Default::default()
        }))
        .init_asset::<SceneManifestAsset>()
        .init_asset::<SceneMotionAsset>()
        .init_asset_loader::<SceneManifestLoader>();
        let server = app.world().resource::<AssetServer>().clone();
        let manifests = ["test-lift", "legacy"].map(|dir| {
            server.load::<SceneManifestAsset>(format!("motion-test://custom/{dir}/a.scene_manifest.json"))
        });
        let handles = manifests.each_ref().map(|manifest| {
            server.load::<SceneMotionAsset>(SceneMotionAsset::path(manifest).unwrap())
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            app.update();
            let assets = app.world().resource::<Assets<SceneMotionAsset>>();
            if let (Some(current), Some(legacy)) = (assets.get(&handles[0]), assets.get(&handles[1])) {
                let track = &current.tracks.as_ref().unwrap()["platform"];
                assert!(legacy.tracks.as_ref().unwrap().is_empty());
                for (second, y) in [(0.5, 0.), (2., 1.), (3.5, 2.), (5., 1.), (6., 0.)] {
                    assert_eq!(track.sample(second, Transform::IDENTITY).0, Vec3::Y * y);
                }
                break;
            }
            assert!(Instant::now() < deadline, "运动资产加载状态：{:?}, {:?}",
                server.get_load_state(handles[0].id()), server.get_load_state(handles[1].id()));
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[cfg(windows)]
    #[test]
    fn private_placement_glb_reloads_without_native_path_separators_in_records() {
        use bevy::asset::{AssetApp, AssetPlugin, io::{AssetSourceBuilder, AssetSourceId,
            memory::{Dir, MemoryAssetReader}}};
        use std::{path::{Path, PathBuf}, time::{Duration, Instant}};

        const PATH: &str = "scenes/SCENE-private-reload/scene.glb";
        let native_path = ["scenes", "SCENE-private-reload", "scene.glb"].into_iter().collect::<PathBuf>();
        assert_ne!(native_path.as_os_str(), Path::new(PATH).as_os_str()); // 原生监听器按组件重组路径。
        let mut records: ScenePlacementsAsset = serde_json::from_value(json!({
            "schema_version":SCENE_SCHEMA_VERSION,"scene_id":"SCENE-private-reload","placements":[{
                "id":"bridge","translation":[0.,1.,0.],"yaw_degrees":0.,"scale":[1.,1.,1.],
                "asset_target":{"kind":"cuboid","size_mm":[1000,100,1000],
                    "color_srgb":[80,100,120],"roughness_milli":800,"collision":false}
            },{"id":"shared","translation":[0.,1.,0.],"yaw_degrees":0.,"scale":[1.,1.,1.],
                "asset_path":"scene/shared.glb"}]
        })).unwrap();
        let initial = crate::write_scene_placements_glb(&records, PATH, None).unwrap();
        // 移除作者配方可信标记，使该内嵌网格按真实 Primitive 解析，和外部模型共用一个摆放文档。
        let mut initial = initial;
        let key = b"feathrise_geometry_hash";
        let offset = initial.windows(key.len()).position(|window| window == key).unwrap();
        initial[offset] = b'x';
        records = crate::read_scene_placements(&initial, PATH).unwrap();
        assert!(matches!(records.placements[0].asset_target, crate::ScenePlacementAssetTarget::Primitive { .. }));

        let assets = Dir::default();
        assets.insert_asset(Path::new(PATH), initial.clone());
        let source = assets.clone();
        let mut app = App::new();
        app.register_asset_source(AssetSourceId::Default, AssetSourceBuilder::new(move || {
            Box::new(MemoryAssetReader { root: source.clone() })
        }))
        .add_plugins((TaskPoolPlugin::default(), AssetPlugin {
            watch_for_changes_override: Some(false), ..Default::default()
        }))
        .init_asset::<ScenePlacementsAsset>()
        .init_asset_loader::<ScenePlacementsLoader>();

        let server = app.world().resource::<AssetServer>().clone();
        let handle = server.load::<ScenePlacementsAsset>(PATH);
        fn read_after(app: &mut App, handle: &Handle<ScenePlacementsAsset>, x: f32) -> ScenePlacementsAsset {
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline {
                app.update();
                if let Some(record) = app.world().resource::<Assets<ScenePlacementsAsset>>().get(handle)
                    && record.placements[0].translation[0] == x {
                    return record.clone();
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            panic!("等待原摆放加载器采用 {x} 超时");
        }
        let loaded = read_after(&mut app, &handle, 0.);
        assert_eq!(loaded.placements, records.placements);

        records.placements[0].translation[0] = 2.;
        let changed = crate::write_scene_placements_glb(&records, PATH, Some(&initial)).unwrap();
        assets.insert_asset(Path::new(PATH), changed);
        // 向真实 AssetServer 传入与 Windows 监听事件相同的 PathBuf，必须采用新值且保留规范资产身份。
        server.reload(native_path);
        let reloaded = read_after(&mut app, &handle, 2.);
        assert_eq!(reloaded.placements[0].id, "bridge");
        assert_eq!(reloaded.placements[0].asset_path, PATH);
        assert_eq!(reloaded.placements, records.placements);
    }

    #[test]
    fn previous_asset_versions_are_rejected_even_with_current_field_names() {
        fn verify<T: DeserializeOwned>(mut value: Value, version: u32) {
            assert!(
                serde_json::from_value::<T>(value.clone()).is_err(),
                "磁盘文件必须显式声明版本"
            );
            value["schema_version"] = version.into();
            assert!(serde_json::from_value::<T>(value.clone()).is_ok());
            value["schema_version"] = (version - 1).into();
            let error = serde_json::from_value::<T>(value).err().unwrap();
            assert!(error.to_string().contains(&format!("需要版本 {version}")));
        }
        verify::<SceneCatalogAsset>(json!({"scenes":[]}), SCENE_SCHEMA_VERSION);
        verify::<SceneManifestAsset>(json!({
            "id":"SCENE-test", "display_name":"版本校验", "runtime_scene":"data_driven",
            "world_min":[0,0], "world_max":[1,1], "default_spawn":[0,0,0], "terrains":[]
        }), SCENE_SCHEMA_VERSION);
        verify::<ScenePortalsAsset>(json!({"scene_id":"SCENE-test","portals":[]}), SCENE_SCHEMA_VERSION);
        verify::<ScenePlacementsAsset>(json!({"scene_id":"SCENE-test","placements":[]}), SCENE_SCHEMA_VERSION);
        verify::<SceneVegetationAsset>(json!({"scene_id":"SCENE-test","layers":[]}), SCENE_SCHEMA_VERSION);
        verify::<SceneWaterAsset>(json!({"scene_id":"SCENE-test","layers":[]}), SCENE_SCHEMA_VERSION);
        verify::<SceneBoundariesAsset>(json!({"scene_id":"SCENE-test","paths":[]}), SCENE_SCHEMA_VERSION);
        verify::<SceneSurfaceAsset>(json!({
            "scene_id":"SCENE-test", "layers":[], "resolution":[1,1],
            "weight_source_path":"weights.rgba8", "weight_texture_path":"weights.ktx2",
            "index_source_path":"indices.rgba32", "index_texture_path":"indices.ktx2"
        }), SCENE_SURFACE_SCHEMA_VERSION);
    }

    #[test]
    fn default_scene_assets_serialize_with_the_current_schema() {
        fn verify<T: Default + Serialize + DeserializeOwned>() {
            let mut json = serde_json::to_value(T::default()).unwrap();
            assert_eq!(json["schema_version"], SCENE_SCHEMA_VERSION);
            if let Some(scene_id) = json.get_mut("scene_id") {
                *scene_id = json!("SCENE-test"); // 私有资产仍由调用方指定所属场景。
            }
            assert!(serde_json::from_value::<T>(json).is_ok());
        }
        verify::<SceneCatalogAsset>();
        verify::<ScenePortalsAsset>();
        verify::<ScenePlacementsAsset>();
        verify::<SceneVegetationAsset>();
        verify::<SceneWaterAsset>();
    }

    #[test]
    fn r8_freezer_preserves_bytes_and_rejects_empty_author_source() {
        let frozen = freeze_water_mask_bytes(vec![0, 17, 255]).expect("非空R8作者源必须可冻结");
        assert_eq!(frozen.as_ref(), &[0, 17, 255]); // 像素字节不得经过颜色或纹理解码。
        let asset = SceneWaterMaskAsset::from_shared(Arc::clone(&frozen)); // 模拟加载器登记后的资产值。
        assert!(Arc::ptr_eq(&frozen, &asset.shared_pixels())); // 主世界冻结必须只克隆Arc而非整图。
        assert!(freeze_water_mask_bytes(Vec::new()).is_err()); // 空画布文件必须发布资产失败。
    }

    #[test]
    fn bounded_reader_append_rejects_the_first_byte_over_budget() {
        let mut bytes = Vec::new();
        append_bounded(&mut bytes, &[1, 2, 3, 4], 4, "测试资产").expect("正好达到上限合法");
        assert_eq!(bytes, [1, 2, 3, 4]);
        assert!(append_bounded(&mut bytes, &[5], 4, "测试资产").is_err());
        assert_eq!(bytes, [1, 2, 3, 4]); // 拒绝前不追加任何字节，内存永远不越过硬上限。
    }
}
