//! 单个活动作者文档的临时运行时输入；磁盘资产句柄和目录权威保持独立。

use crate::{SceneBoundariesAsset, SceneId, ScenePlacementsAsset, ScenePortalsAsset};
use bevy::{prelude::*, world_serialization::WorldAsset};
use std::collections::BTreeMap;

/// 【功能设计】切回未保存场景时，正式加载链使用完整的内存快照重新建立世界。
/// 非活动标签只持有CPU作者源；保存成功或关闭标签后撤销这些临时句柄。
#[derive(Clone)]
pub struct SceneAuthorPreviewHandles {
    pub scene_id: SceneId,
    pub placements: Handle<ScenePlacementsAsset>,
    pub portals: Handle<ScenePortalsAsset>,
    pub boundaries: Option<Handle<SceneBoundariesAsset>>,
}

#[derive(Resource, Default)]
pub struct SceneAuthorPreview {
    pub active: Option<SceneAuthorPreviewHandles>,
}

impl SceneAuthorPreview {
    pub fn for_scene(&self, map: &SceneId) -> Option<&SceneAuthorPreviewHandles> {
        self.active.as_ref().filter(|input| &input.scene_id == map)
    }
}

/// 场景作者提供的完整冻结来源，正式摆放仍按原路径保存，只在加载时选择这里的同源快照。
/// 资源按场景隔离修订；调用方持有并退休旧句柄，不能在帧内销毁整份来源表。
#[derive(Resource, Default)]
pub struct SceneSourcePreviews {
    serial: u64,
    scenes: BTreeMap<SceneId, SourceScene>,
}

#[derive(Default)]
struct SourceScene {
    revision: u64,
    sources: BTreeMap<String, Handle<WorldAsset>>,
}

impl SceneSourcePreviews {
    /// 零代表该场景尚无来源记录；移除最后一项仍保留代次，防止跨帧 set/remove 回到旧票据。
    pub fn revision(&self, scene: &SceneId) -> u64 {
        self.scenes.get(scene).map_or(0, |value| value.revision)
    }

    pub fn source(&self, scene: &SceneId, path: &str) -> Option<&Handle<WorldAsset>> {
        self.scenes.get(scene)?.sources.get(path)
    }

    /// 完整 Scene 和直接图元必须能从同一个资产路径加载；替换时把旧强句柄交还调用方回收。
    pub fn set(&mut self, scene: SceneId, path: String, world: Handle<WorldAsset>) -> Result<Option<Handle<WorldAsset>>, &'static str> {
        if world.path().is_none() { return Err("冻结场景来源缺少可加载的资产路径"); }
        if self.source(&scene, &path).is_some_and(|old| old.id() == world.id()) { return Ok(None); }
        self.serial = self.serial.wrapping_add(1).max(1);
        let scope = self.scenes.entry(scene).or_default();
        scope.revision = self.serial;
        Ok(scope.sources.insert(path, world))
    }

    pub fn remove(&mut self, scene: &SceneId, path: &str) -> Option<Handle<WorldAsset>> {
        let scope = self.scenes.get_mut(scene)?;
        let old = scope.sources.remove(path)?;
        self.serial = self.serial.wrapping_add(1).max(1);
        scope.revision = self.serial;
        Some(old)
    }

    /// 场景关闭时不遍历来源项；保留空表代次直到正式候选和活动根均已撤销。
    pub fn take_scene(&mut self, scene: &SceneId) -> Option<BTreeMap<String, Handle<WorldAsset>>> {
        let scope = self.scenes.get_mut(scene)?;
        self.serial = self.serial.wrapping_add(1).max(1);
        scope.revision = self.serial;
        Some(std::mem::take(&mut scope.sources))
    }

    /// 只在调用方确认场景全部候选与活动根已关闭后移除空代次；新写入会使旧关闭回执失效。
    pub fn forget_closed_scene(&mut self, scene: &SceneId, revision: u64) -> bool {
        if self.scenes.get(scene).is_none_or(|scope| scope.revision != revision || !scope.sources.is_empty()) {
            return false;
        }
        self.scenes.remove(scene);
        true
    }
}

#[cfg(test)]
mod source_tests {
    use super::*;
    use bevy::asset::{AssetApp, AssetPlugin};

    #[test]
    fn source_preview_revisions_are_scoped_and_never_reuse_retired_identity() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default())).init_asset::<WorldAsset>();
        let server = app.world().resource::<AssetServer>();
        let first: Handle<WorldAsset> = server.load("models/first.glb#Scene0");
        let second: Handle<WorldAsset> = server.load("models/second.glb#Scene0");
        let a = SceneId::parse("source-a").unwrap();
        let b = SceneId::parse("source-b").unwrap();
        let mut sources = SceneSourcePreviews::default();
        assert!(sources.set(a.clone(), "model.glb".into(), first.clone()).unwrap().is_none());
        let original = sources.revision(&a);
        assert_ne!(original, 0);
        assert!(sources.set(a.clone(), "model.glb".into(), first.clone()).unwrap().is_none());
        assert_eq!(sources.revision(&a), original);
        assert!(sources.set(b.clone(), "model.glb".into(), second.clone()).unwrap().is_none());
        assert_eq!(sources.revision(&a), original);
        let b_revision = sources.revision(&b);
        assert_eq!(sources.remove(&a, "model.glb").unwrap().id(), first.id());
        let removed = sources.revision(&a);
        assert_ne!(removed, 0, "来源增删发生在同一帧也必须使旧无覆盖候选失效");
        assert_ne!(removed, original);
        assert_eq!(sources.revision(&b), b_revision);
        assert!(sources.set(a.clone(), "model.glb".into(), first.clone()).unwrap().is_none());
        assert_ne!(sources.revision(&a), original);
        assert_eq!(sources.take_scene(&a).unwrap()["model.glb"].id(), first.id());
        let closing = sources.revision(&a);
        assert_ne!(closing, 0);
        assert!(!sources.forget_closed_scene(&a, removed));
        assert!(sources.forget_closed_scene(&a, closing));
        assert_eq!(sources.revision(&a), 0);
        assert_eq!(sources.source(&b, "model.glb").unwrap().id(), second.id());
    }
}
