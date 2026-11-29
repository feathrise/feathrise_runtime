//! 已保存工程的轻量游戏入口：只读场景目录和所选清单，不扫描全部场景摆放或运行作者审计。

use crate::project::{ProjectContext, context};
use bevy::prelude::*;
use feathrise_scene_content::{
    MAX_SCENE_STARTUP_BYTES, SCENE_CATALOG_ASSET_PATH, SCENE_SCHEMA_VERSION,
    SCENE_STARTUP_FILE_NAME, SceneCatalogAsset, SceneId, SceneManifestAsset, SceneStartup,
};
#[cfg(feature = "validation")]
use feathrise_scene_content::SceneCatalogEntry;
use std::{
    collections::BTreeSet,
    fs::File,
    io::{BufReader, Read},
    path::Path,
};

#[derive(Resource)]
pub(crate) struct SavedGameStartup {
    pub scene_id: SceneId,
    pub name: String,
    pub spawn: Vec3,
    // 仅显式运行验收需要目录条目核对来源；正式启动只保留场景身份、名称与出生点。
    #[cfg(feature = "validation")]
    pub entry: SceneCatalogEntry,
}

/// 空工程可以启动空窗口；只有没有场景也没有显式选择时才为空，坏启动项仍报告错误。
pub(crate) fn load_optional(
    project: &ProjectContext,
    saved_play: bool,
) -> Result<Option<SavedGameStartup>, String> {
    let requested = saved_play
        .then(|| std::env::var("EDITOR_SAVED_PLAY_SCENE").ok())
        .flatten();
    resolve_startup(project, requested.as_deref(), &mut || Ok(()))
}

/// 导出在后台核对独立程序将使用的已保存启动场景，空工程同样是有效结果。
pub fn validate_saved_startup_with_check(
    project: &ProjectContext,
    mut check: impl FnMut() -> Result<(), String>,
) -> Result<(), String> {
    resolve_startup(project, None, &mut check).map(|_| ())
}

/// 宿主后台试玩复用游戏自己的目标校验；不读另一场景或预设，不写入作者文件。
pub fn validate_saved_scene(project: &ProjectContext, scene_id: &str) -> Result<(), String> {
    validate_saved_scene_with_check(project, scene_id, || Ok(()))
}

/// 目标清单可能很大；调用方的取消牌在每64KiB文件读取与目录身份检查之间生效。
pub fn validate_saved_scene_with_check(
    project: &ProjectContext,
    scene_id: &str,
    mut check: impl FnMut() -> Result<(), String>,
) -> Result<(), String> {
    resolve_startup(project, Some(scene_id), &mut check).map(|_| ())
}

fn resolve_startup(
    project: &ProjectContext,
    requested: Option<&str>,
    check: &mut impl FnMut() -> Result<(), String>,
) -> Result<Option<SavedGameStartup>, String> {
    check()?;
    let catalog = read_catalog(project, check)?;
    check()?;
    // 显式试玩只覆盖选择，工程中存在的启动文档仍必须有效。
    let saved = saved_selection(project)?;
    check()?;
    let entry = match requested.or(saved.as_ref().and_then(SceneStartup::selected)) {
        Some(id) => {
            SceneId::parse(id)?;
            catalog
                .scenes
                .into_iter()
                .find(|scene| scene.id.as_str() == id)
                .ok_or("已保存启动场景不属于本工程场景目录")?
        }
        None if catalog.scenes.is_empty() => return Ok(None),
        None => catalog
            .scenes
            .into_iter()
            .find(|scene| scene.published)
            .ok_or("工程没有已保存启动场景，请先创建/保存场景")?,
    };
    let path = context::checked_existing(
        project.asset_root(),
        Path::new(&entry.manifest_path()),
        false,
    )?;
    let manifest: SceneManifestAsset = read_json_checked(&path, check)?;
    if manifest.id != entry.id {
        return Err(format!("启动场景清单{}与目录登记的场景{}身份不一致", path.display(), entry.id));
    }
    manifest.validate_structure()
        .map_err(|error| format!("启动场景清单{}无效：{error}", path.display()))?;
    // 预检与运行时实例图共用范围判定，提前报告无法发布实例的场景。
    if manifest.world_bounds().is_none() {
        return Err(format!("启动场景{}的世界范围无效：{}", entry.id, path.display()));
    }
    if !manifest.default_spawn.iter().all(|value| value.is_finite()) {
        return Err("启动场景起始位置包含非有限数值".into());
    }
    check()?;
    Ok(Some(SavedGameStartup {
        scene_id: entry.id.clone(),
        name: manifest.display_name,
        spawn: Vec3::from_array(manifest.default_spawn),
        #[cfg(feature = "validation")]
        entry,
    }))
}

fn read_catalog(
    project: &ProjectContext,
    check: &mut impl FnMut() -> Result<(), String>,
) -> Result<SceneCatalogAsset, String> {
    let root = project.asset_roots.first().ok_or("工程未登记默认资产根")?;
    let path = context::checked_existing(
        root,
        Path::new(SCENE_CATALOG_ASSET_PATH),
        false,
    )?;
    let catalog: SceneCatalogAsset = read_json_checked(&path, check)?;
    if catalog.schema_version != SCENE_SCHEMA_VERSION {
        return Err("正式场景目录版本不兼容".into());
    }
    let mut ids = BTreeSet::new();
    for entry in &catalog.scenes {
        check()?;
        entry.validate_asset_paths()?;
        if !ids.insert(entry.id.0.as_str()) {
            return Err(format!("重复场景ID：{}", entry.id));
        }
    }
    Ok(catalog)
}

/// 沿用生产流式JSON/BOM语义，只在文件流下层加取消检查；不复制清单或维护另一份场景校验。
fn read_json_checked<T: serde::de::DeserializeOwned>(
    path: &Path,
    check: &mut impl FnMut() -> Result<(), String>,
) -> Result<T, String> {
    check()?;
    let file = File::open(path).map_err(|error| format!("读取{}失败：{error}", path.display()))?;
    let reader = BufReader::with_capacity(64 * 1024, CheckedReader { file, check });
    feathrise_scene_content::authoring_io::parse_json_reader(reader)
        .map_err(|error| format!("解析{}失败：{error}", path.display()))
}

struct CheckedReader<'a, F> {
    file: File,
    check: &'a mut F,
}

impl<F: FnMut() -> Result<(), String>> Read for CheckedReader<'_, F> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        (self.check)().map_err(std::io::Error::other)?;
        self.file.read(buffer)
    }
}

fn saved_selection(project: &ProjectContext) -> Result<Option<SceneStartup>, String> {
    match std::fs::symlink_metadata(project.root.join(SCENE_STARTUP_FILE_NAME)) {
        Ok(_) => (),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("已保存启动场景不可读：{error}")),
    }
    let path = context::checked_existing(&project.root, Path::new(SCENE_STARTUP_FILE_NAME), false)?;
    let bytes = context::read_small_file(&path, MAX_SCENE_STARTUP_BYTES as u64)?;
    SceneStartup::parse(&bytes, &project.id).map(Some)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use bevy::asset::LoadState;
    use feathrise_scene_content::{SceneContentPlugin, SceneContentRegistry};
    use serde_json::json;
    use std::{
        fs, io::Write, thread,
        time::{Duration, Instant},
    };

    pub struct Fixture(pub ProjectContext);
    impl Fixture {
        pub fn new() -> Self {
            let root = std::env::temp_dir().join(format!(
                "runtime-startup-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            fs::create_dir(&root).unwrap();
            let root = root.canonicalize().unwrap();
            let asset_root = root.join("assets");
            fs::create_dir_all(asset_root.join("scenes/SELECTED")).unwrap();
            fs::write(asset_root.join(SCENE_CATALOG_ASSET_PATH), serde_json::to_vec(&json!({"schema_version":2,"scenes":[
                {"id":"SELECTED","display_name":"已保存图","folder":"scenes/SELECTED","published":true},
                {"id":"OTHER","display_name":"未选坏图","folder":"scenes/OTHER","published":false}
            ]})).unwrap()).unwrap();
            fs::write(asset_root.join("scenes/SELECTED").join(feathrise_scene_content::SCENE_MANIFEST_FILE_NAME), serde_json::to_vec(&json!({
                "schema_version":2,"id":"SELECTED","display_name":"已保存图","runtime_scene":"data_driven",
                "world_min":[-32.,-32.],"world_max":[32.,32.],"default_spawn":[0.,2.,6.],"terrains":[],"asset_roots":["scene"]
            })).unwrap()).unwrap();
            Self(ProjectContext {
                root,
                id: "startup-fixture".into(),
                name: "启动回归".into(),
                asset_roots: vec![asset_root],
            })
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let temporary = std::env::temp_dir().canonicalize().unwrap();
            assert!(self.0.root.starts_with(temporary));
            assert!(
                self.0
                    .root
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("runtime-startup-")
            );
            fs::remove_dir_all(&self.0.root).unwrap();
        }
    }

    fn start_content_loading(project: &ProjectContext) -> App {
        let mut app = App::new();
        let assets = crate::prepare_project(&mut app, project).unwrap();
        app.add_plugins((MinimalPlugins, assets, SceneContentPlugin));
        let id = SceneId::parse("SELECTED").unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            app.update();
            let world = app.world();
            let registry = world.resource::<SceneContentRegistry>();
            assert!(registry.last_error.is_none(), "{:?}", registry.last_error);
            if let Some(handles) = registry.handles(&id) {
                if let Some(LoadState::Failed(error)) = world
                    .resource::<AssetServer>()
                    .get_load_state(handles.manifest.id())
                {
                    panic!("场景清单加载失败：{error}");
                }
                if world
                    .resource::<Assets<SceneManifestAsset>>()
                    .get(&handles.manifest)
                    .is_some()
                {
                    return app;
                }
            }
            assert!(Instant::now() < deadline, "场景清单未从实际工程目录加载");
            thread::sleep(Duration::from_millis(1));
        }
    }

    fn reload_catalog_until(app: &mut App, mut ready: impl FnMut(&World) -> bool) {
        app.world()
            .resource::<AssetServer>()
            .reload(SCENE_CATALOG_ASSET_PATH);
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            app.update();
            if ready(app.world()) {
                return;
            }
            assert!(Instant::now() < deadline, "场景目录热更新没有产生预期结果");
            thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn saved_play_accepts_scene_runtime_and_rejects_legacy_names_without_rewriting() {
        let fixture = Fixture::new();
        let path = fixture.0.asset_root().join("scenes/SELECTED")
            .join(feathrise_scene_content::SCENE_MANIFEST_FILE_NAME);
        let mut value: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        for (name, accepted) in [("data_driven", true), ("DynamicMapScene", false),
            ("KaifengScene", false), ("FutureRuntime", false)] {
            value["runtime_scene"] = name.into();
            let bytes = serde_json::to_vec(&value).unwrap();
            fs::write(&path, &bytes).unwrap();
            assert_eq!(validate_saved_scene(&fixture.0, "SELECTED").is_ok(), accepted, "{name}");
            assert_eq!(load_optional(&fixture.0, false).is_ok(), accepted, "{name}");
            assert_eq!(fs::read(&path).unwrap(), bytes); // F12校验和独立启动均只有读权限语义。
        }
    }

    #[test]
    fn launch_and_export_reject_the_same_self_reference_as_the_manifest_loader() {
        let fixture = Fixture::new();
        let project = &fixture.0;
        let relative = format!("scenes/SELECTED/{}", feathrise_scene_content::SCENE_MANIFEST_FILE_NAME);
        let path = project.asset_root().join(&relative);
        let original = fs::read(&path).unwrap();
        let mut manifest: serde_json::Value = serde_json::from_slice(&original).unwrap();
        manifest["subscenes"] = json!([{ "id": "self", "source_scene_id": "SELECTED" }]);
        let invalid = serde_json::to_vec(&manifest).unwrap();

        // 在初次预检后替换磁盘文件，让正式 AssetServer 独立校验同一份错误清单。
        let mut running = App::new();
        let assets = crate::prepare_project(&mut running, project).unwrap();
        fs::write(&path, &invalid).unwrap();
        running.add_plugins((MinimalPlugins, assets, SceneContentPlugin));
        let server = running.world().resource::<AssetServer>().clone();
        let handle = server.load::<SceneManifestAsset>(relative);
        let deadline = Instant::now() + Duration::from_secs(5);
        let detail = "子场景循环引用：SELECTED → SELECTED（实例self）";
        loop {
            running.update();
            if let Some(LoadState::Failed(error)) = server.get_load_state(handle.id()) {
                assert!(error.to_string().contains(detail), "{error}");
                break;
            }
            assert!(Instant::now() < deadline, "正式加载未报告错误清单");
            thread::sleep(Duration::from_millis(1));
        }

        let mut retry = App::new();
        let launch = crate::prepare_project(&mut retry, project).err().expect("启动预检误收自引用清单");
        let export = validate_saved_startup_with_check(project, || Ok(())).unwrap_err();
        let saved_play = validate_saved_scene(project, "SELECTED").unwrap_err();
        assert!(launch.contains(detail), "{launch}");
        assert_eq!(launch, export);
        assert_eq!(launch, saved_play);
        assert_eq!(fs::read(&path).unwrap(), invalid);

        fs::write(path, original).unwrap();
        crate::prepare_project(&mut retry, project).unwrap();
        validate_saved_startup_with_check(project, || Ok(())).unwrap();
    }

    #[test]
    fn launch_and_export_reject_bounds_rejected_by_the_live_scene_graph() {
        use feathrise_scene_content::{SceneInstanceGraph, SceneInstanceGraphPhase, SceneInstanceRootRequest};
        use std::sync::Arc;

        let fixture = Fixture::new();
        let project = &fixture.0;
        let scene = SceneId::parse("SELECTED").unwrap();
        let relative = format!("scenes/{scene}/{}", feathrise_scene_content::SCENE_MANIFEST_FILE_NAME);
        let path = project.asset_root().join(&relative);
        let original = fs::read(&path).unwrap();
        let mut manifest: serde_json::Value = serde_json::from_slice(&original).unwrap();
        manifest["world_min"][0] = manifest["world_max"][0].clone();
        let invalid = serde_json::to_vec(&manifest).unwrap();

        let mut running = start_content_loading(project);
        running.world_mut().resource_mut::<SceneInstanceRootRequest>().scene_id = Some(scene.clone());
        let wait_for_phase = |app: &mut App, phase| {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                app.update();
                let graph = app.world().resource::<SceneInstanceGraph>();
                if graph.phase == phase && graph.root_scene_id.as_ref() == Some(&scene) {
                    break;
                }
                assert!(Instant::now() < deadline, "实例图未达到{phase:?}：{:?}", graph.last_error);
                thread::sleep(Duration::from_millis(1));
            }
        };
        wait_for_phase(&mut running, SceneInstanceGraphPhase::Ready);
        let published = running.world().resource::<SceneInstanceGraph>().instances.clone();

        // 真实热更将退化清单送入实例展开，失败期间继续使用上一完整树。
        fs::write(&path, &invalid).unwrap();
        running.world().resource::<AssetServer>().reload(relative.clone());
        wait_for_phase(&mut running, SceneInstanceGraphPhase::Failed);
        let graph = running.world().resource::<SceneInstanceGraph>();
        assert!(Arc::ptr_eq(&graph.instances, &published));
        assert!(graph.last_error.as_ref().unwrap().contains(scene.as_str()));

        let mut retry = App::new();
        let launch = crate::prepare_project(&mut retry, project).err().expect("启动预检误收退化范围");
        assert!(launch.contains("世界范围"), "{launch}");
        assert_eq!(validate_saved_startup_with_check(project, || Ok(())).unwrap_err(), launch);
        assert_eq!(validate_saved_scene(project, scene.as_str()).unwrap_err(), launch);
        assert_eq!(fs::read(&path).unwrap(), invalid);

        fs::write(&path, original).unwrap();
        crate::prepare_project(&mut retry, project).unwrap();
        validate_saved_startup_with_check(project, || Ok(())).unwrap();
        running.world().resource::<AssetServer>().reload(relative);
        wait_for_phase(&mut running, SceneInstanceGraphPhase::Ready);
    }

    #[test]
    fn malformed_descendant_reload_keeps_the_complete_tree_until_fresh_content_is_published() {
        use feathrise_scene_content::{
            SceneInstanceGraph, SceneInstanceGraphPhase, SceneInstanceRootRequest,
        };
        use std::sync::Arc;

        let fixture = Fixture::new();
        let root = fixture.0.asset_root();
        let manifest_path = |scene| format!("scenes/{scene}/{}", feathrise_scene_content::SCENE_MANIFEST_FILE_NAME);
        let catalog_path = root.join(SCENE_CATALOG_ASSET_PATH);
        let mut catalog: serde_json::Value = serde_json::from_slice(&fs::read(&catalog_path).unwrap()).unwrap();
        catalog["scenes"].as_array_mut().unwrap().extend([
            json!({"id":"NESTED","display_name":"第三层场景","folder":"scenes/NESTED","published":false}),
            json!({"id":"ISOLATED","display_name":"独立场景","folder":"scenes/ISOLATED","published":false}),
        ]);
        fs::write(catalog_path, serde_json::to_vec(&catalog).unwrap()).unwrap();

        let root_manifest = fs::read(root.join(manifest_path("SELECTED"))).unwrap();
        let mut nested: serde_json::Value = serde_json::from_slice(&root_manifest).unwrap();
        for (scene, instances) in [
            ("ISOLATED", json!([])),
            ("SELECTED", json!([{ "id":"branch", "source_scene_id":"OTHER" }])),
            ("OTHER", json!([{ "id":"leaf", "source_scene_id":"NESTED" }])),
            ("NESTED", json!([])),
        ] {
            let path = root.join(manifest_path(scene));
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            nested["id"] = scene.into();
            nested["subscenes"] = instances;
            fs::write(path, serde_json::to_vec(&nested).unwrap()).unwrap();
        }

        let relative = manifest_path("NESTED");
        let path = root.join(&relative);
        let mut running = App::new();
        let mut assets = crate::prepare_project(&mut running, &fixture.0).unwrap();
        // 显式驱动正式重载，避免监听和回归同时发出请求，遮住作者原位发布的结果。
        assets.watch_for_changes_override = Some(false);
        running.add_plugins((MinimalPlugins, assets, SceneContentPlugin));
        running.world_mut().resource_mut::<SceneInstanceRootRequest>().scene_id =
            Some(SceneId::parse("SELECTED").unwrap());

        fn wait_for(
            app: &mut App, phase: SceneInstanceGraphPhase,
            mut ready: impl FnMut(&SceneInstanceGraph) -> bool,
        ) {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                app.update();
                let graph = app.world().resource::<SceneInstanceGraph>();
                if graph.phase == phase && ready(graph) { return; }
                assert!(Instant::now() < deadline, "实例图未达到{phase:?}：当前{:?}，{:?}", graph.phase, graph.last_error);
                thread::sleep(Duration::from_millis(1));
            }
        }
        let wait_for_ready = |app: &mut App, bound: f32| {
            wait_for(app, SceneInstanceGraphPhase::Ready, |graph| {
                assert_eq!(graph.instances.len(), 3);
                assert_eq!(graph.instances[2].path.to_string(), "SELECTED/branch/leaf");
                assert!(graph.last_error.is_none());
                graph.instances[2].local_bounds.max.x == bound
            });
        };
        wait_for_ready(&mut running, 32.);
        let server = running.world().resource::<AssetServer>().clone();
        let descendant = SceneId::parse("NESTED").unwrap();
        let handle = running.world().resource::<SceneContentRegistry>()
            .handles(&descendant).unwrap().manifest.clone();

        let corrupt_and_check = |app: &mut App| {
            let graph = app.world().resource::<SceneInstanceGraph>();
            let old_revision = graph.revision;
            let old_structural = graph.structural_revision;
            let old_tree = graph.instances.clone();
            fs::write(&path, b"{").unwrap();
            server.reload(relative.clone());
            let deadline = Instant::now() + Duration::from_secs(5);
            let error = loop {
                app.update();
                if let Some(LoadState::Failed(error)) = server.get_load_state(handle.id()) {
                    break error;
                }
                assert!(Instant::now() < deadline, "生产加载器未报告坏清单");
                thread::sleep(Duration::from_millis(1));
            };
            println!("{descendant} 的真实加载错误：{error}");
            wait_for(app, SceneInstanceGraphPhase::Failed, |_| true);
            let graph = app.world().resource::<SceneInstanceGraph>();
            let diagnostic = graph.last_error.as_deref().unwrap();
            assert!(diagnostic.contains(descendant.as_str()) && diagnostic.contains(&error.to_string()), "{diagnostic}");
            assert_eq!((graph.revision, graph.structural_revision), (old_revision, old_structural));
            assert!(Arc::ptr_eq(&graph.instances, &old_tree));
            assert!(app.world().resource::<Assets<SceneManifestAsset>>().get(&handle).is_some());
            assert_eq!(fs::read(&path).unwrap(), b"{");
        };
        corrupt_and_check(&mut running);

        nested["world_max"][0] = json!(48.);
        fs::write(&path, serde_json::to_vec(&nested).unwrap()).unwrap();
        server.reload(relative.clone());
        wait_for_ready(&mut running, 48.);
        corrupt_and_check(&mut running);

        // 模拟作者保存回执：磁盘已更新，再用 AssetMut 原位发布同一份规范化清单。
        nested["world_max"][0] = json!(64.);
        let bytes = serde_json::to_vec(&nested).unwrap();
        fs::write(&path, &bytes).unwrap();
        let snapshot: SceneManifestAsset = serde_json::from_slice(&bytes).unwrap();
        let projections = {
            let mut manifests = running.world_mut().resource_mut::<Assets<SceneManifestAsset>>();
            // 先用真正的资产通知填满旧前缀预算，再原位发布目录唯一权威清单。
            let projections: Vec<_> = (0..129).map(|_| manifests.add(snapshot.clone())).collect();
            *manifests.get_mut(&handle).unwrap() = snapshot;
            projections
        };
        wait_for_ready(&mut running, 64.);
        assert!(matches!(server.get_load_state(handle.id()), Some(LoadState::Failed(_))));
        assert_eq!(fs::read(&path).unwrap(), bytes);
        drop(projections);

        // 批量退役引发重扫时，仍应采用已发布值，即使 Bevy 还记着较早的 IO 错误。
        let published = running.world().resource::<SceneInstanceGraph>().revision;
        wait_for(&mut running, SceneInstanceGraphPhase::Ready, |graph| {
            graph.revision > published && graph.instances[2].local_bounds.max.x == 64.
        });

        // 先前采用了直接发布的版本，新的真实加载失败仍必须生效。
        corrupt_and_check(&mut running);

        let isolated = SceneId::parse("ISOLATED").unwrap();
        running.world_mut().resource_mut::<SceneInstanceRootRequest>().scene_id = Some(isolated.clone());
        wait_for(&mut running, SceneInstanceGraphPhase::Ready, |graph| {
            graph.root_scene_id.as_ref() == Some(&isolated) && graph.instances.len() == 1
                && graph.last_error.is_none()
        });
        assert!(matches!(server.get_load_state(handle.id()), Some(LoadState::Failed(_))));
    }

    #[test]
    fn selected_scene_startup_does_not_open_unrelated_scenes_presets_or_placements() {
        let fixture = Fixture::new();
        // 没有任何预设、placements、portals或OTHER图文件；这些由生产加载器按实际需求处理。
        let path = fixture
            .0
            .asset_root()
            .join("scenes/SELECTED")
            .join(feathrise_scene_content::SCENE_MANIFEST_FILE_NAME);
        fs::OpenOptions::new()
            .append(true)
            .open(path)
            .unwrap()
            .write_all(&vec![b' '; 2 * 1024 * 1024 + 1])
            .unwrap();
        assert_eq!(
            load_optional(&fixture.0, false).unwrap().unwrap().scene_id.0,
            "SELECTED"
        );
        assert!(validate_saved_scene(&fixture.0, "OTHER").is_err());
        assert!(validate_saved_scene(&fixture.0, "ANOTHER-PROJECT").is_err());
    }

    #[test]
    fn catalog_paths_accept_embedded_dots_and_keep_the_previous_registry_on_bad_hot_reload() {
        let fixture = Fixture::new();
        let root = fixture.0.asset_root();
        let folder = "scenes/版本..试验";
        fs::rename(root.join("scenes/SELECTED"), root.join(folder)).unwrap();
        let catalog_path = root.join(SCENE_CATALOG_ASSET_PATH);
        let mut catalog: SceneCatalogAsset =
            serde_json::from_slice(&fs::read(&catalog_path).unwrap()).unwrap();
        let id = catalog.scenes[0].id.clone();
        // 合法名称的连续句点属于同一段；旧目录也可能保留末尾的分隔符。
        catalog.scenes[0].folder = format!("{folder}/");
        catalog.scenes[0].characters_path = Some(format!("{folder}/角色..配置.json"));
        fs::write(&catalog_path, serde_json::to_vec(&catalog).unwrap()).unwrap();

        let mut app = start_content_loading(&fixture.0);
        let registry = app.world().resource::<SceneContentRegistry>();
        let handle = registry.catalog.clone();
        let revision = registry.revision;
        let manifest = registry.handles(&id).unwrap().manifest.clone();

        // 无效热更须保留上一套完整句柄，随后独立启动也须报告同一目录错误。
        catalog.scenes[0].characters_path = Some("scenes/../角色配置.json".into());
        let mut catalogs = app.world_mut().resource_mut::<Assets<SceneCatalogAsset>>();
        *catalogs.get_mut(&handle).unwrap() = catalog.clone();
        app.world_mut().write_message(AssetEvent::Modified { id: handle.id() });
        app.update();
        let registry = app.world().resource::<SceneContentRegistry>();
        assert!(registry.last_error.is_some());
        assert_eq!(registry.revision, revision);
        assert_eq!(registry.handles(&id).unwrap().manifest, manifest);
        fs::write(&catalog_path, serde_json::to_vec(&catalog).unwrap()).unwrap();
        assert_eq!(
            validate_saved_startup_with_check(&fixture.0, || Ok(())).unwrap_err(),
            *registry.last_error.as_ref().unwrap(),
        );
    }

    #[test]
    fn scene_catalog_hot_reload_rejects_ids_the_saved_startup_cannot_use() {
        let fixture = Fixture::new();
        let catalog_path = fixture.0.asset_root().join(SCENE_CATALOG_ASSET_PATH);
        let mut catalog: SceneCatalogAsset =
            serde_json::from_slice(&fs::read(&catalog_path).unwrap()).unwrap();
        let id = catalog.scenes[0].id.clone();
        // 历史清单仍按原字符串格式登记带短横线和下划线的合法身份。
        let legacy_id = SceneId::parse("MAP-legacy_01").unwrap();
        catalog.scenes[1].id = legacy_id.clone();
        fs::write(&catalog_path, serde_json::to_vec(&catalog).unwrap()).unwrap();
        let mut app = start_content_loading(&fixture.0);
        let registry = app.world().resource::<SceneContentRegistry>();
        let previous_manifest = registry.handles(&id).unwrap().manifest.clone();
        assert!(registry.handles(&legacy_id).is_some());

        // 把显示名误填为 ID 后，通过生产 AssetServer 重读文件并继续保留原场景。
        let invalid_id = SceneId("场景显示名".into());
        let mut invalid_catalog = catalog.clone();
        invalid_catalog.scenes[0].id = invalid_id.clone();
        fs::write(&catalog_path, serde_json::to_vec(&invalid_catalog).unwrap()).unwrap();
        let expected_error = SceneId::parse(invalid_id.as_str()).unwrap_err();
        let startup_error = validate_saved_startup_with_check(&fixture.0, || Ok(())).unwrap_err();
        assert!(startup_error.contains(&expected_error), "{startup_error}");
        reload_catalog_until(&mut app, |world| {
            let registry = world.resource::<SceneContentRegistry>();
            assert!(registry.handles(&invalid_id).is_none(), "热重载采用了非法场景 ID");
            let Some(error) = &registry.last_error else {
                return false;
            };
            assert!(error.contains(&expected_error), "{error}");
            assert_eq!(registry.handles(&id).unwrap().manifest, previous_manifest);
            assert!(registry.handles(&legacy_id).is_some());
            let catalogs = world.resource::<Assets<SceneCatalogAsset>>();
            assert_eq!(catalogs.get(&registry.catalog).unwrap().scenes[0].id, id);
            true
        });

        // 合法修正版清除诊断，并采用同一场景的最新目录登记。
        let characters_path = "scenes/SELECTED/characters.scene_characters.json";
        catalog.scenes[0].characters_path = Some(characters_path.into());
        fs::write(&catalog_path, serde_json::to_vec(&catalog).unwrap()).unwrap();
        reload_catalog_until(&mut app, |world| {
            let registry = world.resource::<SceneContentRegistry>();
            let handles = registry.handles(&id).unwrap();
            if handles.characters_path.as_deref() != Some(characters_path) {
                return false;
            }
            assert!(registry.last_error.is_none());
            assert_eq!(handles.manifest, previous_manifest);
            true
        });
    }

    #[test]
    fn utf8_bom_does_not_block_the_catalog_or_scene_manifest() {
        let fixture = Fixture::new();
        let root = fixture.0.asset_root();
        for path in [
            root.join(SCENE_CATALOG_ASSET_PATH),
            root.join("scenes/SELECTED")
                .join(feathrise_scene_content::SCENE_MANIFEST_FILE_NAME),
        ] {
            let mut bytes = b"\xEF\xBB\xBF".to_vec();
            bytes.extend(fs::read(&path).unwrap());
            fs::write(&path, bytes).unwrap();
        }
        drop(start_content_loading(&fixture.0));
    }

    #[test]
    fn utf8_bom_startup_selection_is_honored_by_launch_and_export() {
        let fixture = Fixture::new();
        let project = &fixture.0;
        let mut catalog = read_catalog(project, &mut || Ok(())).unwrap();
        // 夹具没有默认场景，成功启动必须采用显式保存的选择。
        catalog.scenes[0].published = false;
        fs::write(
            project.asset_root().join(SCENE_CATALOG_ASSET_PATH),
            serde_json::to_vec(&catalog).unwrap(),
        )
        .unwrap();
        let path = project.root.join(SCENE_STARTUP_FILE_NAME);
        let mut selection = SceneStartup::empty(&project.id);
        selection.select_scene("SELECTED").unwrap();
        let mut bytes = b"\xEF\xBB\xBF".to_vec();
        serde_json::to_writer(&mut bytes, &selection).unwrap();
        fs::write(&path, &bytes).unwrap();

        let startup = load_optional(project, false).unwrap().unwrap();
        assert_eq!(startup.scene_id.as_str(), "SELECTED");
        validate_saved_startup_with_check(project, || Ok(())).unwrap();
        assert_eq!(fs::read(&path).unwrap(), bytes);
    }

    #[test]
    fn saved_selection_is_local_and_override_never_rewrites_it() {
        let fixture = Fixture::new();
        let file = fixture.0.root.join(SCENE_STARTUP_FILE_NAME);
        let bytes = serde_json::to_vec(
            &json!({"format":2,"project_id":fixture.0.id,"revision":1,"startup_scene_id":"OTHER"}),
        )
        .unwrap();
        fs::write(&file, &bytes).unwrap();
        assert!(load_optional(&fixture.0, false).is_err());
        validate_saved_scene(&fixture.0, "SELECTED").unwrap();
        assert_eq!(fs::read(&file).unwrap(), bytes);
        fs::write(&file, b"invalid JSON").unwrap();
        assert!(load_optional(&fixture.0, false).is_err());
        assert!(validate_saved_scene(&fixture.0, "SELECTED").is_err());
        fs::write(
            &file,
            br#"{"format":2,"project_id":"different-project","revision":1,"startup_scene_id":"SELECTED"}"#,
        )
        .unwrap();
        assert!(load_optional(&fixture.0, false).is_err());
    }

    #[test]
    fn saved_selection_rejects_duplicate_ids_and_previous_document_versions() {
        let fixture = Fixture::new();
        let file = fixture.0.root.join(SCENE_STARTUP_FILE_NAME);
        for document in [
            br#"{"format":2,"project_id":"startup-fixture","revision":1,"startup_scene_id":"OTHER","startup_scene_id":"SELECTED"}"#.as_slice(),
            br#"{"format":1,"project_id":"startup-fixture","revision":1,"startup_scene_id":"SELECTED"}"#,
        ] {
            fs::write(&file, document).unwrap();
            assert!(load_optional(&fixture.0, false).is_err());
            assert_eq!(fs::read(&file).unwrap(), document);
        }
    }

    #[test]
    fn export_startup_validation_matches_runtime_without_a_selection() {
        let fixture = Fixture::new();
        let project = &fixture.0;
        let path = project.asset_root().join(SCENE_CATALOG_ASSET_PATH);
        let mut catalog: SceneCatalogAsset = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        catalog.scenes.swap(0, 1); // 先遇到没有正式清单的草稿，也必须选随后发布的场景。
        fs::write(&path, serde_json::to_vec(&catalog).unwrap()).unwrap();
        validate_saved_startup_with_check(project, || Ok(())).unwrap();
        assert_eq!(
            load_optional(project, false).unwrap().unwrap().scene_id.as_str(),
            "SELECTED"
        );

        catalog.scenes.truncate(1);
        fs::write(&path, serde_json::to_vec(&catalog).unwrap()).unwrap();
        assert!(validate_saved_startup_with_check(project, || Ok(())).is_err());
        assert!(load_optional(project, false).is_err());

        catalog.scenes.clear();
        fs::write(&path, serde_json::to_vec(&catalog).unwrap()).unwrap();
        validate_saved_startup_with_check(project, || Ok(())).unwrap();
        assert!(load_optional(project, false).unwrap().is_none());

        fs::write(&path, br#"{"schema_version":1,"maps":[]}"#).unwrap();
        assert!(validate_saved_startup_with_check(project, || Ok(())).is_err());
        assert!(load_optional(project, false).is_err());
    }

    #[test]
    fn cancelling_large_target_json_can_retry_without_modifying_the_saved_selection() {
        let fixture = Fixture::new();
        let path = fixture
            .0
            .asset_root()
            .join("scenes/SELECTED")
            .join(feathrise_scene_content::SCENE_MANIFEST_FILE_NAME);
        fs::OpenOptions::new()
            .append(true)
            .open(path)
            .unwrap()
            .write_all(&vec![b' '; 2 * 1024 * 1024 + 1])
            .unwrap();
        let saved = serde_json::to_vec(
            &json!({"format":2,"project_id":fixture.0.id,"revision":1,"startup_scene_id":"SELECTED"}),
        )
        .unwrap();
        fs::write(fixture.0.root.join(SCENE_STARTUP_FILE_NAME), &saved).unwrap();
        let mut checks = 0;
        let error = validate_saved_scene_with_check(&fixture.0, "SELECTED", || {
            checks += 1;
            if checks > 20 {
                Err("目标清单取消回归".into())
            } else {
                Ok(())
            }
        })
        .unwrap_err();
        assert!(error.contains("目标清单取消回归"));
        validate_saved_scene(&fixture.0, "SELECTED").unwrap();
        assert_eq!(
            fs::read(fixture.0.root.join(SCENE_STARTUP_FILE_NAME)).unwrap(),
            saved
        );
    }
}
