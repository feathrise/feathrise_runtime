//! 空气墙分帧捕获、后台空间分块与不可变碰撞缓存；不按玩家距离卸载墙。


use avian3d::prelude::Collider;
use bevy::{
    prelude::*,
    tasks::{AsyncComputeTaskPool, Task, futures::check_ready},
};
use feathrise_scene_content::{SceneBoundariesAsset, SceneBoundaryCapture, SceneId};
use std::{collections::BTreeMap, sync::Arc};

const CAPTURE_POINTS: usize = 4096; // 单次Update只复制固定数量点，不在启动任务前深拷贝整图。
const CAPTURE_PATHS: usize = 64; // 空路径也占路径预算，避免空草稿数组绕过点预算。
const CHUNK_METERS: f32 = 128.0; // 空间局部三角网格供Avian静态宽相裁剪，全部场景角色共享。
const MAX_DERIVED_PARTS: usize = 2_000_000; // 长墙切分有独立内存保护，超限保留旧碰撞并报告错误。
pub(super) type ChunkKey = (i32, i32);

#[derive(Debug)]
pub(super) struct Chunk {
    pub specs: Vec<[Vec3; 3]>, // 几何精确比较，不用可能碰撞的hash决定复用。
    pub collider: Collider,               // 后台构造的共享三角碰撞，主线程只登记组件。
}

#[derive(Debug)]
struct Capture {
    generation: u64,              // 场景、目录、覆盖和资产事件共同推进的输入票据。
    source: SceneBoundaryCapture,
}

#[derive(Debug)]
pub(super) struct Completed {
    pub generation: u64,
    pub scene_id: SceneId,
    pub result: Result<Arc<BTreeMap<ChunkKey, Arc<Chunk>>>, String>,
    pub document: Option<Arc<SceneBoundariesAsset>>, // 保留原始作者点，显示层不读取物理切分端点。
    pub segments: usize,
    pub formal: bool,                     // 本次输入来自文件还是未保存覆盖。
    pub validation_error: Option<String>, // 草稿预览和关闭安全校验共享同一后台输入。
    pub changed: Vec<ChunkKey>,           // 后台生成差异，主线程不再整图扫描缓存。
    pub removed: Vec<ChunkKey>,
}

impl Completed {
    pub fn is_current(&self, scene_id: Option<&SceneId>, generation: u64) -> bool {
        self.generation == generation && scene_id == Some(&self.scene_id) // 成功、错误和取消结果统一拒绝迟到身份。
    }
}

#[derive(Debug, Default)]
pub(super) struct Derivation {
    capture: Option<Capture>,
    task: Option<Task<Completed>>, // 过期任务仍占槽直到完成，禁止拖动时堆积CPU任务。
    pub document: Option<Arc<SceneBoundariesAsset>>, // 完整采用的作者源，包含停用但可见墙。
    pub installed: Arc<BTreeMap<ChunkKey, Arc<Chunk>>>,
    pub entities: BTreeMap<ChunkKey, Entity>,
}

impl Derivation {
    pub(super) fn background_busy(&self) -> bool { self.capture.is_some() || self.task.is_some() }
    pub(super) fn background_finished(&self) -> bool { self.task.as_ref().is_none_or(|task| task.is_finished()) }

    /// 只轮询一次；调用方必须在当前场景/代次匹配后采用。
    pub fn poll(&mut self) -> Option<Completed> {
        let completed = self.task.as_mut().and_then(check_ready)?;
        self.task = None; // 真正完成才归还single-flight槽。
        Some(completed)
    }

    pub fn clear_installed(&mut self) {
        self.capture = None;
        self.document = None;
        self.installed = Arc::default();
        self.entities.clear(); // 实体由场景根生命周期统一回收，后台任务保留至完成。
    }

    /// 文档仍归Assets/编辑器所有，分帧复制期间每帧先验证来源代次。
    pub fn request(
        &mut self,
        source: &SceneBoundariesAsset,
        scene_id: &SceneId,
        generation: u64,
        bounds: Rect,
        formal: bool,
    ) {
        if self.task.is_some() {
            return;
        } // 合并为最新目标，不排队每次鼠标输入。
        if self.capture.as_ref().is_none_or(|capture| capture.generation != generation) {
            self.capture = Some(Capture { generation, source: SceneBoundaryCapture::default() });
        }
        let capture = self.capture.as_mut().expect("已建立捕获");
        if !capture.source.step(source, CAPTURE_POINTS, CAPTURE_PATHS) {
            return;
        }
        let document = self.capture.take().and_then(|mut capture| capture.source.take()).expect("完整捕获");
        self.start(
            Arc::new(document),
            scene_id.clone(),
            generation,
            bounds,
            formal,
        );
    }

    /// 编辑器已经发布不可变Arc草稿时直接共享，不进行第二次整图捕获。
    pub fn request_shared(
        &mut self,
        source: Arc<SceneBoundariesAsset>,
        scene_id: &SceneId,
        generation: u64,
        bounds: Rect,
    ) {
        if self.task.is_some() {
            return;
        }
        self.capture = None;
        self.start(source, scene_id.clone(), generation, bounds, false);
    }

    fn start(
        &mut self,
        document: Arc<SceneBoundariesAsset>,
        scene_id: SceneId,
        generation: u64,
        bounds: Rect,
        formal: bool,
    ) {
        let previous = Arc::clone(&self.installed); // 大型旧缓存零深拷贝交给worker比较。
        self.task = Some(AsyncComputeTaskPool::get().spawn(async move {
            let validation = document.validate(&scene_id, bounds); // 关闭门只读后台结果，不在主线程遍历全部墙。
            let validation_error = validation.as_ref().err().cloned();
            let result = if formal {
                validation.and_then(|()| derive(&document, &previous))
            } else {
                derive(&document, &previous) // 开放草稿可缺点，但仍过滤非有限与退化线段。
            };
            let segments = result.as_ref().map_or(0, |chunks| {
                chunks.values().map(|chunk| chunk.specs.len()).sum()
            });
            let changed = result.as_ref().map_or_else(
                |_| Vec::new(),
                |chunks| {
                    chunks
                        .iter()
                        .filter_map(|(key, chunk)| {
                            (!previous.get(key).is_some_and(|old| Arc::ptr_eq(old, chunk)))
                                .then_some(*key)
                        })
                        .collect()
                },
            );
            let removed = result.as_ref().map_or_else(
                |_| Vec::new(),
                |chunks| {
                    previous
                        .keys()
                        .filter(|key| !chunks.contains_key(key))
                        .copied()
                        .collect()
                },
            );
            Completed {
                document: Some(document),
                generation,
                scene_id,
                result,
                segments,
                formal,
                validation_error,
                changed,
                removed,
            }
        }));
    }
}

/// 旧直段切成同一平面上的小段；编辑网格直接使用共享三角剖分。
fn derive(
    document: &SceneBoundariesAsset,
    previous: &BTreeMap<ChunkKey, Arc<Chunk>>,
) -> Result<Arc<BTreeMap<ChunkKey, Arc<Chunk>>>, String> {
    let mut grouped = BTreeMap::<ChunkKey, Vec<[Vec3; 3]>>::new();
    let mut count = 0;
    let mut push = |triangle: [Vec3; 3]| -> Result<(), String> {
        count += 1;
        if count > MAX_DERIVED_PARTS * 2 {
            return Err("空气墙物理三角超过场景安全内存预算".into());
        }
        let center = (triangle[0] + triangle[1] + triangle[2]) / 3.0;
        let key = ((center.x / CHUNK_METERS).floor() as i32, (center.z / CHUNK_METERS).floor() as i32);
        grouped.entry(key).or_default().push(triangle);
        Ok(())
    };
    for segment in document.collision_segments() {
        let parts = (segment.start.distance(segment.end) / CHUNK_METERS).ceil().max(1.0) as usize;
        for part in 0..parts {
            let a = segment.start.lerp(segment.end, part as f32 / parts as f32);
            let b = segment.start.lerp(segment.end, (part + 1) as f32 / parts as f32);
            let at = |point: Vec2, y| Vec3::new(point.x, y, point.y);
            let [a, b, c, d] = [
                at(a, segment.bottom_y), at(b, segment.bottom_y),
                at(b, segment.top_y), at(a, segment.top_y),
            ];
            push([a, b, c])?;
            push([a, c, d])?;
        }
    }
    for surface in document.paths.iter().filter(|path| path.enabled).filter_map(|path| path.surface.as_ref()) {
        for triangle in surface.geometry.triangles() {
            push(triangle.map(|vertex| surface.world_point(vertex)))?;
        }
    }
    let mut chunks = BTreeMap::new();
    for (key, specs) in grouped {
        let chunk = if let Some(old) = previous.get(&key).filter(|old| old.specs == specs) {
            Arc::clone(old)
        } else {
            // 零厚度的双面静态三角网格。同一空间块的共享点由 Parry 合并。
            // 不使用 ORIENTED，空气墙两侧都能接触角色。
            let vertices = specs.iter().flatten().copied().collect();
            let indices = (0..specs.len() as u32).map(|i| [i * 3, i * 3 + 1, i * 3 + 2]).collect();
            let collider = Collider::try_trimesh_with_config(
                vertices, indices, avian3d::prelude::TrimeshFlags::MERGE_DUPLICATE_VERTICES,
            ).map_err(|error| format!("无法构建空气墙碰撞：{error}"))?;
            Arc::new(Chunk { specs, collider })
        };
        chunks.insert(key, chunk);
    }
    Ok(Arc::new(chunks))
}

#[cfg(test)]
mod tests {
    use super::*;
    use feathrise_scene_content::{SCENE_SCHEMA_VERSION, SceneBoundaryPath, SceneBoundaryRole};

    fn document() -> SceneBoundariesAsset {
        SceneBoundariesAsset {
            schema_version: SCENE_SCHEMA_VERSION,
            scene_id: SceneId::parse("MAP-wall-runtime").unwrap(),
            paths: vec![SceneBoundaryPath {
                id: "internal".to_owned(),
                label: "挡墙".to_owned(),
                role: SceneBoundaryRole::Internal,
                enabled: true,
                visible: true,
                closed: false,
                bottom_y: -10.0,
                top_y: 30.0,
                surface: None,
                points: vec![[0.0, 0.0], [512.0, 0.0]],
            }],
        }
    }

    #[test]
    fn long_internal_wall_uses_spatial_chunks_and_reuses_unchanged_geometry() {
        let mut doc = document();
        let first = derive(&doc, &BTreeMap::new()).unwrap();
        assert_eq!(first.len(), 4); // 长墙不会成为覆盖整个场景的单个宽相盒。
        assert!(
            first
                .values()
                .flat_map(|chunk| &chunk.specs)
                .all(|[a, b, c]| a.x.max(b.x).max(c.x) - a.x.min(b.x).min(c.x) <= CHUNK_METERS)
        );
        doc.paths[0].label = "改名".to_owned();
        doc.paths[0].visible = false;
        let second = derive(&doc, &first).unwrap();
        assert!(
            first
                .iter()
                .all(|(key, chunk)| Arc::ptr_eq(chunk, &second[key]))
        ); // 改名/隐藏辅助线不重新派生碰撞。
        doc.paths[0].enabled = false;
        assert!(derive(&doc, &second).unwrap().is_empty()); // 只有停用碰撞才移除墙。
    }

    #[test]
    fn collision_has_zero_thickness_from_both_sides_and_follows_edited_surface() {
        use avian3d::parry::{math::Pose, query::{ShapeCastOptions, cast_shapes}};
        let capsule = Collider::capsule(0.4, 1.0);
        let mut doc = document();
        doc.paths[0].points[1][0] = 10.0;
        let verify = |chunks: &BTreeMap<ChunkKey, Arc<Chunk>>, center: Vec3, axis: Vec3| {
            assert_eq!(chunks.len(), 1);
            let chunk = chunks.values().next().unwrap();
            for normal in [axis, -axis] {
                let from = center + normal * 2.0;
                let (distance, _) = chunk.collider
                    .cast_ray(Vec3::ZERO, Quat::IDENTITY, from, -normal, 4.0, true)
                    .expect("墙体两侧都应阻挡");
                assert!((distance - 2.0).abs() < 1.0e-4);
                assert!(!chunk.collider.contains_point(Vec3::ZERO, Quat::IDENTITY, from));
                // 使用 Avian 角色探测同样的形状扫掠，核对不是只有光线能撞到墙。
                let hit = cast_shapes(
                    &Pose::IDENTITY, Vec3::ZERO, chunk.collider.shape().as_ref(),
                    &Pose::from_translation(from), -normal, capsule.shape().as_ref(),
                    ShapeCastOptions { max_time_of_impact: 4.0, ..default() },
                ).unwrap().expect("角色胶囊应被墙面阻挡");
                assert!((hit.time_of_impact - 1.6).abs() < 0.005);
            }
        };
        let first = derive(&doc, &BTreeMap::new()).unwrap();
        verify(&first, Vec3::new(4.0, 2.0, 0.0), Vec3::Z);
        let mut surface = doc.paths[0].editable_surface().unwrap();
        surface.origin.z += 20.0;
        surface.yaw_degrees = 90.0;
        surface.scale.x = 2.0;
        doc.paths[0].surface = Some(surface);
        doc.paths[0].points.clear();
        verify(&derive(&doc, &first).unwrap(), Vec3::new(5.0, 2.0, 18.0), Vec3::X);
    }

    #[test]
    fn editing_one_internal_wall_preserves_distant_chunk_shape() {
        let mut doc = document();
        let mut other = doc.paths[0].clone();
        other.id = "second".to_owned();
        other.points = vec![[2048.0, 0.0], [2058.0, 0.0]];
        doc.paths.push(other);
        let first = derive(&doc, &BTreeMap::new()).unwrap();
        doc.paths[1].top_y = 90.0;
        let second = derive(&doc, &first).unwrap();
        assert!(Arc::ptr_eq(&first[&(0, 0)], &second[&(0, 0)]));
        assert!(!Arc::ptr_eq(&first[&(16, 0)], &second[&(16, 0)]));
    }

    #[test]
    fn capture_is_bounded_and_restarts_when_author_revision_changes() {
        let mut doc = document();
        doc.paths[0].points = (0..10_000).map(|index| [index as f32, 0.0]).collect();
        let mut state = Derivation::default();
        let bounds = Rect::new(-1.0, -1.0, 20_000.0, 20_000.0);
        state.request(&doc, &doc.scene_id, 1, bounds, false);
        assert_eq!(state.capture.as_ref().unwrap().generation, 1);
        assert!(state.task.is_none()); // 未捕获完整不能启动或发布半套墙。
        doc.paths[0].points[0][1] = 20.0;
        state.request(&doc, &doc.scene_id, 2, bounds, false);
        let capture = state.capture.as_ref().unwrap();
        assert_eq!(capture.generation, 2);
        assert!(state.task.is_none()); // 新修订从头分帧捕获，不提前发布。
    }

    #[test]
    fn completed_failure_and_success_share_scene_and_generation_guard() {
        let doc = document();
        let mut completed = Completed {
            generation: 7,
            scene_id: doc.scene_id.clone(),
            result: Err("失败".to_owned()),
            segments: 0,
            formal: true,
            validation_error: None,
            document: None,
            changed: vec![],
            removed: vec![],
        };
        assert!(completed.is_current(Some(&doc.scene_id), 7));
        assert!(!completed.is_current(Some(&doc.scene_id), 8));
        assert!(!completed.is_current(None, 7));
        assert!(!completed.is_current(Some(&SceneId::parse("MAP-other").unwrap()), 7));
        completed.result = Ok(Arc::default());
        assert!(!completed.is_current(Some(&doc.scene_id), 8)); // 取消/退出后即使成功也不能发布。
    }

    #[test]
    fn leaving_scene_keeps_inflight_slot_until_worker_really_finishes() {
        let pool = AsyncComputeTaskPool::get_or_init(bevy::tasks::TaskPool::new);
        let mut state = Derivation::default();
        state.task = Some(pool.spawn(std::future::pending::<Completed>()));
        state.clear_installed();
        assert!(state.task.is_some()); // 退图不能靠drop句柄假装抢占CPU。
        assert!(state.background_busy());
        assert!(!state.background_finished()); // 子场景退役也须等真实worker结清，再后台释放结果。
        let doc = document();
        state.request(
            &doc,
            &doc.scene_id,
            8,
            Rect::new(-1000.0, -1000.0, 1000.0, 1000.0),
            false,
        );
        assert!(state.capture.is_none()); // 旧任务仍在途时连新快照也不积压。
        assert!(state.poll().is_none()); // 暂停未完成的worker不阻塞主线程。
        assert!(state.task.is_some());
    }
}
