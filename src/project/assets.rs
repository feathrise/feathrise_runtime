//! 工程运行时的资产来源；沿用Bevy文件读取与监听，仅校验当前工程来源，不套原型内容预算。

use crate::project::{ProjectContext, context::checked_existing};
use bevy::{
    asset::{
        AssetApp, AssetMode, AssetPlugin,
        io::{
            AssetReader, AssetReaderError, AssetSourceBuilder, AssetSourceId, PathStream, Reader,
            file::FileAssetReader,
        },
    },
    prelude::App,
    tasks::IoTaskPool,
};
use std::{
    fs,
    path::{Component, Path},
    sync::Arc,
};

/// 每个工程的 Bevy App 固定自身资产来源；嵌入会话可在默认根覆盖完整作者快照，普通运行只读工程文件。
/// 两种入口都不向SDK或其它工程回退同名文件。
pub(super) fn install(app: &mut App, project: &ProjectContext) -> Result<AssetPlugin, String> {
    let overlay = app.world().get_resource::<crate::project::embedded::asset_overlay::AssetOverlay>().cloned();
    let first = project.asset_roots.first().ok_or("工程未登记默认资产根")?;
    #[cfg(feature = "asset_pak")]
    let asset_base = super::delivery::asset_base(project)?;
    #[cfg(not(feature = "asset_pak"))]
    let asset_base = project.root.clone();
    let mut sources = Vec::with_capacity(project.asset_roots.len());
    for (index, root) in project.asset_roots.iter().enumerate() {
        // 沿清单登记路径检查每级目录，避免把更换后的链接目标当作原资产根。
        let relative = root
            .strip_prefix(&asset_base)
            .map_err(|_| format!("工程资产根不属于当前工程：{}", root.display()))?;
        let root = checked_existing(&asset_base, relative, true)
            .map_err(|error| format!("工程资产根不可用：{}：{error}", root.display()))?;
        let root = Arc::<Path>::from(root);
        // 保留生产FileWatcher，替换的reader只负责来源归属，不再检查图片尺寸/GLB节点/文件容量。
        let overlay = (index == 0).then(|| overlay.clone()).flatten();
        let mut source = AssetSourceBuilder::platform_default(&root.to_string_lossy(), None)
            .with_reader(move || Box::new(ProductionProjectReader { root: root.clone(),
                inner: FileAssetReader::new(root.as_ref()), overlay: overlay.clone() }));
        source.writer = None;
        let id = if index == 0 {
            AssetSourceId::Default
        } else {
            AssetSourceId::from(format!("root{index}"))
        };
        sources.push((id, source));
    }
    // 先验证所有来源及作者配置，再一次登记。无效规则可修复重试，不会留下半绑定的 App。
    use feathrise_project_rules::{ProjectVariables, RULES_FILE};
    let variables = match checked_location(first, Path::new(RULES_FILE)) {
        Ok(()) => ProjectVariables::load(first)?,
        Err(AssetReaderError::NotFound(_)) => ProjectVariables::default(),
        Err(e) => return Err(format!("{RULES_FILE}：{e}")),
    };
    app.insert_resource(variables);
    app.insert_resource(crate::app::cinematic_runtime::CatalogSource::directory(first.clone()));
    for (id, source) in sources {
        app.register_asset_source(id, source);
    }
    Ok(AssetPlugin {
        file_path: first.to_string_lossy().into_owned(),
        mode: AssetMode::Unprocessed,
        // 作者可继续编辑当前工程。独立摄影进程保留已经载入的镜头、场景资源和动作版本。
        watch_for_changes_override: Some(std::env::var_os(feathrise_cinematic::movie::MOVIE_JOB_ENV).is_none()),
        ..Default::default()
    })
}

struct ProductionProjectReader {
    root: Arc<Path>,
    inner: FileAssetReader,
    overlay: Option<crate::project::embedded::asset_overlay::AssetOverlay>,
}

impl ProductionProjectReader {
    async fn check(&self, path: &Path) -> Result<(), AssetReaderError> {
        // 登记根在 App 生命周期内固定，各次 IO 校验共享这份路径。
        let root = self.root.clone();
        let path = path.to_owned();
        // 文件系统归属检查放在IO池；正式解码、格式支持和资源大小仍由生产loader与GPU决定。
        IoTaskPool::get()
            .spawn(async move { checked_location(&root, &path) })
            .await
    }
}

fn checked_location(root: &Path, relative: &Path) -> Result<(), AssetReaderError> {
    let denied = || {
        AssetReaderError::from(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "资产必须属于当前工程登记根，不能经过父跳转、符号链接或junction",
        ))
    };
    if relative
        .components()
        .any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err(denied());
    }
    let metadata = fs::symlink_metadata(root)?;
    if !metadata.is_dir() || !crate::project::context::ordinary(&metadata) {
        return Err(denied());
    }
    if root.canonicalize()? != root {
        return Err(denied());
    }
    let full = root.join(relative);
    let canonical = match full.canonicalize() {
        Ok(path) => path,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(AssetReaderError::NotFound(full));
        }
        Err(error) => return Err(error.into()),
    };
    if !canonical.starts_with(root) {
        return Err(denied());
    }
    let mut current = root.to_owned();
    for part in relative.components() {
        current.push(part);
        if !crate::project::context::ordinary(&fs::symlink_metadata(&current)?) {
            return Err(denied());
        }
    }
    Ok(())
}

impl AssetReader for ProductionProjectReader {
    async fn read<'a>(&'a self, path: &'a Path) -> Result<impl Reader + 'a, AssetReaderError> {
        if let Some(reader) = self.overlay.as_ref().and_then(|overlay| overlay.read(path)) {
            return Ok(Box::new(reader) as Box<dyn Reader>);
        }
        self.check(path).await?;
        self.inner.read(path).await.map(|reader| Box::new(reader) as Box<dyn Reader>)
    }

    async fn read_meta<'a>(&'a self, path: &'a Path) -> Result<impl Reader + 'a, AssetReaderError> {
        let mut meta = path.as_os_str().to_owned();
        meta.push(".meta");
        self.check(Path::new(&meta)).await?;
        self.inner.read_meta(path).await
    }

    async fn read_directory<'a>(
        &'a self,
        path: &'a Path,
    ) -> Result<Box<PathStream>, AssetReaderError> {
        self.check(path).await?;
        self.inner.read_directory(path).await
    }

    async fn is_directory<'a>(&'a self, path: &'a Path) -> Result<bool, AssetReaderError> {
        self.check(path).await?;
        self.inner.is_directory(path).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::{
        asset::{RenderAssetUsages, io::AssetSource, io::AssetSourceBuilders},
        prelude::Image,
        render::render_resource::{Extent3d, TextureDimension, TextureFormat},
        tasks::{TaskPoolBuilder, block_on},
    };
    use std::path::PathBuf;

    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let root = std::env::temp_dir().join(format!(
                "production-game-assets-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            fs::create_dir(&root).unwrap();
            Self(root.canonicalize().unwrap())
        }

        fn project(&self, name: &str, color: [u8; 4]) -> ProjectContext {
            let root = self.0.join(name);
            let assets = root.join("assets");
            fs::create_dir_all(&assets).unwrap();
            fs::create_dir(root.join("secondary")).unwrap();
            Image::new_fill(
                Extent3d {
                    width: 4096,
                    height: 1,
                    depth_or_array_layers: 1,
                },
                TextureDimension::D2,
                &color,
                TextureFormat::Rgba8UnormSrgb,
                RenderAssetUsages::MAIN_WORLD,
            )
            .try_into_dynamic()
            .unwrap()
            .save(assets.join("same.png"))
            .unwrap();
            ProjectContext {
                id: name.into(),
                name: name.into(),
                root: root.clone(),
                asset_roots: vec![assets, root.join("secondary")],
            }
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let temporary = std::env::temp_dir().canonicalize().unwrap();
            assert!(self.0.starts_with(temporary));
            assert!(
                self.0
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("production-game-assets-")
            );
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    fn source(project: &ProjectContext, id: AssetSourceId<'static>) -> AssetSource {
        let mut app = App::new();
        let assets = install(&mut app, project).unwrap();
        assert_eq!(assets.watch_for_changes_override, Some(true));
        let mut sources = app.world_mut().resource_mut::<AssetSourceBuilders>();
        assert!(sources.get_mut("hot").is_none());
        let source = sources.get_mut(&id).unwrap();
        assert!(source.watcher.is_some());
        assert!(source.writer.is_none());
        source.build(id, false, false) // CPU回归不实际启动监听线程。
    }

    fn read(source: &AssetSource, path: &str) -> Result<Vec<u8>, AssetReaderError> {
        block_on(async {
            let mut reader = source.reader().read(Path::new(path)).await?;
            let mut bytes = Vec::new();
            reader.read_to_end(&mut bytes).await?;
            Ok(bytes)
        })
    }

    #[test]
    fn example_assets_ship_the_default_collision_catalog() {
        use feathrise_scene_content::{COLLISION_CATALOG_PATH, CollisionCatalog};

        let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples");
        for name in ["support", "minimal_project", "minimal_project_plugin"] {
            let root = examples.join(name);
            // SDK 发布包只携带 support，两个工作区示例在源码检出中随各自的清单提供。
            if name != "support" && !root.is_dir() {
                continue;
            }
            let assets = root.join("assets");
            let path = assets.join(COLLISION_CATALOG_PATH);
            // 旧工程缺表时 read 会回退默认层，示例首次启动仍需让 AssetServer 读到真实文件。
            assert!(path.is_file(), "示例缺少碰撞表 {}", path.display());
            assert_eq!(CollisionCatalog::read(&assets).unwrap(), CollisionCatalog::default(), "{name}");
        }
    }

    #[test]
    fn project_rules_use_the_primary_asset_root_and_a_failed_open_can_be_retried() {
        use feathrise_project_rules::{ProjectVariables, Value, RULES_FILE};
        let fixture = Fixture::new();
        let project = fixture.project("rules", [0, 0, 0, 255]);
        let catalog = project.asset_root().join(feathrise_scene_content::SCENE_CATALOG_ASSET_PATH);
        fs::create_dir(catalog.parent().unwrap()).unwrap();
        fs::write(catalog, include_bytes!("../../examples/support/assets/scenes/catalog.scene_catalog.json")).unwrap();
        let path = project.asset_root().join(RULES_FILE);
        let mut app = App::new();
        fs::write(&path, b"{").unwrap();
        assert!(crate::prepare_project(&mut app, &project).err().unwrap().contains(RULES_FILE));
        assert!(!app.world().contains_resource::<AssetSourceBuilders>());
        assert!(!app.world().contains_resource::<ProjectVariables>());
        fs::write(project.asset_roots[1].join(RULES_FILE), b"ignored secondary document").unwrap();
        fs::write(path, br#"{"version":1,"variables":{"choice":{"default":"undecided"}}}"#).unwrap();
        crate::prepare_project(&mut app, &project).unwrap();
        assert_eq!(app.world().resource::<ProjectVariables>().get("choice"), Some(Value::Text("undecided".into())));
    }

    #[test]
    fn production_sources_read_large_images_from_own_project_without_prototype_or_snapshot() {
        IoTaskPool::get_or_init(|| TaskPoolBuilder::new().num_threads(1).build());
        let fixture = Fixture::new();
        let a = fixture.project("A", [255, 0, 0, 255]);
        let b = fixture.project("B", [0, 0, 255, 255]);
        let own_a = source(&a, AssetSourceId::Default);
        let own_b = source(&b, AssetSourceId::Default);
        let bytes_a = read(&own_a, "same.png").unwrap();
        let bytes_b = read(&own_b, "same.png").unwrap();
        assert_eq!(
            bytes_a,
            fs::read(a.asset_roots[0].join("same.png")).unwrap()
        );
        assert_eq!(
            bytes_b,
            fs::read(b.asset_roots[0].join("same.png")).unwrap()
        );
        assert_ne!(bytes_a, bytes_b);
        assert_eq!(
            u32::from_be_bytes(bytes_a[16..20].try_into().unwrap()),
            4096
        );
        let secondary = source(&a, AssetSourceId::from("root1"));
        assert!(matches!(
            read(&secondary, "same.png"),
            Err(AssetReaderError::NotFound(_))
        ));
        assert!(read(&own_a, "../secondary/same.png").is_err());
    }
}
