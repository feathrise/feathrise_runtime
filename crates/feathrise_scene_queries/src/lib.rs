//! 在实际世界冻结的单对象快照上完成组合射线、世界竖直承托与连续吸附。
//! 查询工作量、缺页需求与换代判断沿用原有数据源，不重建实例表或扫描地形。
use avian3d::prelude::Collider;
use bevy::{ecs::system::SystemParam, prelude::*};
use feathrise_scene_content::{SceneId, TerrainId};
use feathrise_scene_core::residency::SceneSourceFrame;
use feathrise_scene_world::{ClipmapGroundHit, ClipmapGroundSnapshot, TerrainGroundEpoch, TerrainMeshQuery,
    TerrainQueryGeometry, TerrainQuerySources, TerrainSurfaceVersion};

pub mod paint_surface;
mod solve;

#[doc(hidden)]
pub fn install_ground_solver(app: &mut App) {
    app.insert_resource(feathrise_scene_world::SourceGroundSolver(solve::positions));
}

/// 现场取数和版本复核由同一个只读系统参数完成；仅将已冻结的几何转成交互快照。
#[derive(SystemParam)]
pub struct TerrainObjectQueries<'w, 's>(TerrainQuerySources<'w, 's>);

impl TerrainObjectQueries<'_, '_> {
    /// 无实例域的独立 World 可以没有批次；已有运行域必须同时通过正式地址和活动门。
    pub fn ground_epoch(&self, owner: &SceneId) -> Option<TerrainGroundEpoch> {
        self.0.ground_epoch(owner)
    }

    /// 批次与驻留在每帧采用前由 ground_epoch 统一校验。单行只借用现有内容，不复制查询窗口。
    pub fn is_surface_current(&self, owner: &SceneId, version: &TerrainSurfaceVersion) -> bool {
        self.0.is_surface_current(owner, version)
    }

    /// 整体子场景预览与取证只按稳定地址定位当前活动根，不扫描实体或借用候选批次。
    pub fn subscene_instance(&self, owner: &SceneId, id: &feathrise_scene_content::SceneInstanceId) -> Option<Entity> {
        self.0.subscene_instance(owner, id)
    }

    /// 内容仍属于场景容器；同源多实例通过完整路径查询，不能用TerrainId跨实例借姿态。
    pub fn binding_pose(&self, owner: &SceneId, scope: Option<Entity>, binding: &feathrise_scene_content::SceneTerrainBinding)
        -> Result<feathrise_scene_content::TerrainObjectTransform,String> {
        self.0.binding_pose(owner, scope, binding)
    }

    pub fn instance(&self, owner: &SceneId, id: &TerrainId) -> Option<Entity> {
        self.0.instance(owner, id)
    }

    /// 显式诊断只克隆已采用显示查询及小身份；三角摘要和射线仍须由调用方放入后台。
    #[cfg(feature = "test_panel")]
    pub fn voxel_diagnostic_snapshot(&self, owner: &SceneId, id: &TerrainId)
        -> Option<(Collider, SceneSourceFrame, serde_json::Value)> {
        self.0.voxel_diagnostic_snapshot(owner, id)
    }

    /// 仅报告该已采用地形实例的正式碰撞发布门；显示查询不能代替物理完成证据。
    pub fn collision_is_ready(&self, owner: &SceneId, id: &TerrainId) -> bool {
        self.0.collision_is_ready(owner, id)
    }

    /// 活动地址表可能晚于退役实体失效；父级查询须同时证明真实身份、启用状态和活动批次。
    /// 返回已采用定义与完整源矩阵，供作者比较类型和姿态，不能把旧父级冒充新作者框架。
    pub fn instance_source(&self, owner: &SceneId, id: &TerrainId)
        -> Option<(Entity, &feathrise_scene_content::SceneTerrainObject, SceneSourceFrame)> {
        self.0.instance_source(owner, id)
    }

    /// 作者预热与辅助显示复用已采用对象的几何；固定地址查询不扫描其他地形或子场景。
    /// 返回源框架与显示局部姿态的完整组合，调用方不得再叠加一次对象变换。
    pub fn render_mesh(&self, owner: &SceneId, id: &TerrainId) -> Option<(Handle<Mesh>, Mat4, feathrise_scene_content::SceneTerrainKind)> {
        self.0.render_mesh(owner, id)
    }

    /// 旧单地形也读取自己的固定运行地址；空容器不会提供隐式平面或另一对象后备。
    pub fn root_render_mesh(&self, owner: &SceneId) -> Option<(Handle<Mesh>, Mat4, feathrise_scene_content::SceneTerrainKind)> {
        self.0.root_render_mesh(owner)
    }

    /// 选择、取景和预热按已采用的场景地址共享同一显示实体。
    /// 旧单高度图沿用独立根地址，不能误取其他对象或候选批次。
    #[cfg(feature = "author_view")]
    pub fn height_render_entity(&self, owner: &SceneId, id: &TerrainId) -> Option<Entity> {
        self.0.height_render_entity(owner, id)
    }

    /// BTreeMap游标只访问本帧固定数量的上下文；不会反复从头跳过整个实体查询。
    pub fn next_instance(&self, after: Option<Entity>) -> Option<Entity> {
        self.0.next_instance(after)
    }

    pub fn snapshot(&self, entity: Entity, owner: &SceneId) -> Option<(TerrainId, TerrainObjectRaySnapshot)> {
        self.snapshot_versioned(entity, owner).map(|(object, snapshot, _)| (object.id.clone(), snapshot))
    }
    pub fn snapshot_versioned(&self, entity: Entity, owner: &SceneId) -> Option<(std::sync::Arc<feathrise_scene_content::SceneTerrainObject>, TerrainObjectRaySnapshot, TerrainSurfaceVersion)> {
        let (object, geometry, version) = self.0.capture_versioned(entity, owner)?;
        Some((object, geometry.into(), version))
    }

    /// 只允许当前激活路径捕获的表面参与落笔。
    pub fn paint_surface_snapshot(&self, path: &feathrise_scene_content::SceneInstancePath) -> Option<crate::paint_surface::PaintSurfaceSnapshot> {
        let (geometry, version) = self.0.capture_paint_surface(path)?;
        Some(paint_surface::PaintSurfaceSnapshot {
            instance_path: path.clone(), geometry_revision: version.geometry_revision(), geometry: geometry.into(),
        })
    }
}

#[derive(Clone)]
pub enum TerrainObjectRaySnapshot {
    Clipmap(ClipmapGroundSnapshot, SceneSourceFrame),
    Mesh(Collider, SceneSourceFrame),
}
impl From<TerrainQueryGeometry> for TerrainObjectRaySnapshot {
    fn from(geometry: TerrainQueryGeometry) -> Self {
        match geometry {
            TerrainQueryGeometry::Clipmap(ground, frame) => Self::Clipmap(ground, frame),
            TerrainQueryGeometry::Mesh(shape, frame) => Self::Mesh(shape, frame),
        }
    }
}

impl TerrainObjectRaySnapshot {
    /// 作者载体分类只针对同次最近命中；公共表面可命中并不等于需要三维字段。
    pub fn ray_hit_is_three_dimensional(&self, origin: Vec3, direction: Vec3, point: Vec3) -> bool {
        match self {
            // 直接读取公共最近面选择的来源；后方即使只差半毫米也不能获得三维资格。
            // 查询仍在原单飞后台槽，局部最大交距与公共法线查询使用相同缩放。
            Self::Clipmap(ground, frame) => {
                let Some(direction) = direction.try_normalize() else { return false; };
                let local_origin = frame.to_local(origin);
                let local_direction = frame.world_to_source.transform_vector3(direction);
                let scale = local_direction.length();
                ground.ray_surface_with_kind(local_origin, local_direction / scale, 1_000_000.0 * scale)
                    .is_some_and(|(surface, _, volume)| volume && frame.to_world(surface).distance(point) < 0.05)
            }
            Self::Mesh(..) => self.ray_surface(origin, direction, 1_000_000.0)
                .is_some_and(|(surface, _)| surface.distance(point) < 0.05),
        }
    }
    /// 垂直承托只接受朝上的真实面；对象缩放时法线按逆转置矩阵换回世界。
    pub fn support_below(&self, origin: Vec3, distance: f32) -> Option<Vec3> {
        match self.support_below_status(origin, distance) { ClipmapGroundHit::Hit(point) => Some(point), _ => None }
    }
    pub fn ray(&self, origin: Vec3, direction: Vec3) -> Option<Vec3> {
        match self.ray_status(origin, direction) {
            ClipmapGroundHit::Hit(point) => Some(point),
            _ => None,
        }
    }
}

mod snapshot;
use feathrise_scene_world::terrain_ray::{Geometry, TerrainSolver};

// 旧快照和只读索引借用同一份几何，以下是唯一的射线和承托实现。
impl TerrainSolver for TerrainObjectRaySnapshot {
    /// 字段投射也使用真实三维面与逆转置法线；调用方在worker中执行密集射线。
    fn ray_surface(source: Geometry<'_>, origin: Vec3, direction: Vec3, maximum: f32) -> Option<(Vec3,Vec3)> {
        let direction = direction.try_normalize()?;
        match source {
            Geometry::Mesh(collider, frame) => {
                let query = TerrainMeshQuery::new(collider.clone(), frame.source_to_world).ok()?;
                query.ray_normal(origin, direction, maximum).map(|(distance,normal)| (origin+direction*distance,normal))
            }
            Geometry::Clipmap(ground, frame) => {
                let local_direction = frame.world_to_source.transform_vector3(direction);
                let scale = local_direction.length();
                let (point,normal) = ground.ray_surface(frame.to_local(origin), local_direction/scale, maximum*scale)?;
                Some((frame.to_world(point), frame.world_to_source.transpose().transform_vector3(normal).try_normalize()?))
            }
        }
    }
    fn support_below_status(source: Geometry<'_>, origin: Vec3, distance: f32) -> ClipmapGroundHit {
        match source {
            Geometry::Clipmap(ground, frame) => {
                if !source_up_is_world_up(*frame) {
                    return ground.support_below_in_frame(origin, distance, *frame);
                }
                let local = frame.to_local(origin);
                let scale = frame.world_to_source.transform_vector3(Vec3::NEG_Y).length();
                match ground.sample_support_below(local, distance * scale) {
                    ClipmapGroundHit::Hit(point) => ClipmapGroundHit::Hit(frame.to_world(point)),
                    status => status,
                }
            }
            Geometry::Mesh(collider, frame) => {
                let Ok(query) = TerrainMeshQuery::new(collider.clone(), frame.source_to_world) else { return ClipmapGroundHit::Failed; };
                match query.ray_normal(origin,Vec3::NEG_Y,distance) {
                    Some((distance,normal)) if normal.y > 0.05 => ClipmapGroundHit::Hit(origin + Vec3::NEG_Y*distance),
                    _ => ClipmapGroundHit::Miss,
                }
            }
        }
    }
    /// 【功能设计】网格吸附沿实际对象的原承托层移动；输入与返回均为世界坐标。
    /// 只在调用方唯一后台查询槽执行，共享原BVH并仅收集XZ线段穿越的真实三角面。
    fn sample_support_along_surface(source: Geometry<'_>, point: Vec3, target_xz: Vec2) -> ClipmapGroundHit {
        if !point.is_finite() || !target_xz.is_finite() {
            return ClipmapGroundHit::Failed;
        }
        match source {
            Geometry::Mesh(collider, frame) => {
                let Ok(query) = TerrainMeshQuery::new(collider.clone(), frame.source_to_world) else {
                    return ClipmapGroundHit::Failed;
                };
                let mut triangles = Vec::new();
                query.append_surface_triangles(point.xz(), target_xz, &mut triangles);
                feathrise_terrain::follow_terrain_surface(point, target_xz, triangles)
                    .map_or(ClipmapGroundHit::Miss, ClipmapGroundHit::Hit)
            }
            Geometry::Clipmap(ground, frame) => {
                if !source_up_is_world_up(*frame) {
                    return ground.support_along_surface_in_frame(point, target_xz, *frame);
                }
                // 水平对象沿用源XZ快路径；倾斜对象必须在完整世界三角面上找目标高度。
                let local = frame.to_local(point);
                let local_target = frame.to_local(Vec3::new(target_xz.x, point.y, target_xz.y));
                match ground.sample_support_along_surface(local, local_target.xz()) {
                    ClipmapGroundHit::Hit(hit) => ClipmapGroundHit::Hit(frame.to_world(hit)),
                    status => status,
                }
            }
        }
    }
    /// 真实三角范围只供后台索引构建；不按源码初始高度截断洞底或边界体素盖印。
    fn mesh_bounds(source: Geometry<'_>) -> Option<(Vec3, Vec3)> {
        match source {
            Geometry::Mesh(shape,frame) => TerrainMeshQuery::new(shape.clone(),frame.source_to_world).ok().map(|query|query.bounds()),
            Geometry::Clipmap(ground,frame) => ground.surface_bounds().map(|(min,max)| {
                let center=frame.to_world((min+max)*0.5); let half=(max-min)*0.5;
                let matrix=frame.source_to_world; let world_half=matrix.transform_vector3(Vec3::X).abs()*half.x
                    +matrix.transform_vector3(Vec3::Y).abs()*half.y+matrix.transform_vector3(Vec3::Z).abs()*half.z;
                (center-world_half,center+world_half)
            }),
        }
    }
    /// 悬停可以忽略缺页，正式落笔必须知道上层是否已完成。同一次世界射线保留完整四态。
    fn ray_status(source: Geometry<'_>, origin: Vec3, direction: Vec3) -> ClipmapGroundHit {
        if !origin.is_finite() { return ClipmapGroundHit::Failed; }
        let Some(direction) = direction.try_normalize() else { return ClipmapGroundHit::Failed; };
        match source {
            Geometry::Clipmap(ground, frame) => {
                let Some(local) = frame.world_to_source.transform_vector3(direction).try_normalize() else {
                    return ClipmapGroundHit::Failed;
                };
                match ground.ray_intersection(frame.to_local(origin), local) {
                    ClipmapGroundHit::Hit(point) => ClipmapGroundHit::Hit(frame.to_world(point)),
                    status => status,
                }
            }
            // 无效变换不能作为空命中放行后层。距离与法线仍共用同一真实三角面查询。
            Geometry::Mesh(collider, frame) => {
                let Ok(query) = TerrainMeshQuery::new(collider.clone(), frame.source_to_world)
                    else { return ClipmapGroundHit::Failed; };
                query.ray(origin, direction, 1_000_000.0).map_or(ClipmapGroundHit::Miss,
                    |distance| ClipmapGroundHit::Hit(origin + direction * distance))
            }
        }
    }
}

#[cfg(test)]
#[path = "terrain_surface_kind_tests.rs"]
mod surface_kind_tests;

fn source_up_is_world_up(frame: SceneSourceFrame) -> bool {
    frame.source_to_world.transform_vector3(Vec3::Y).try_normalize()
        .is_some_and(|up| up.distance_squared(Vec3::Y) < 1.0e-12)
}

#[cfg(test)]
mod tests;
