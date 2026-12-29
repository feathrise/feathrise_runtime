//! 从原 GLB 加载任务读取约束和限制。静态计划随来源共享，实例只拿自己的节点和控制量。
use super::{Drive, LIMIT_KEY, Plan, RigDefinition, RotationLimit, Rule};
use crate::humanoid::retarget::Skeleton;
use bevy::{gltf::gltf, prelude::*, world_serialization::WorldAsset};
use serde_json::Value;
use std::sync::Arc;

/// 没有控制器的独立武器预览也要遵守同一份限位。组件只挂在明确提供限制的关节上。
#[derive(Component, Clone, Copy, Debug, Reflect)]
#[reflect(opaque)]
#[reflect(Component, Clone)]
#[type_path = "feathrise_scene_content::rig::source"]
pub struct JointProjection {
    rest: Quat,
    limit: RotationLimit,
}

impl JointProjection {
    /// 程序化骨架可把同一份限制挂到语义关节，供独立足底与副手阶段读取。
    pub fn new(rest: Quat, limit: RotationLimit) -> Option<Self> {
        (rest.is_normalized() && limit.valid()).then_some(Self { rest, limit })
    }

    pub(crate) fn read(extras: &Value, rest: Quat) -> Option<Self> {
        Self::new(rest, RotationLimit::read(&extras[LIMIT_KEY])?)
    }

    pub fn project(&self, rotation: Quat) -> Quat { self.limit.project(self.rest, rotation) }
}

/// 实例重映射实体表，计划与默认值仍指向资产的只读数据。顺序由 Plan::required 固定。
#[derive(Component, Clone, Reflect)]
#[reflect(Component)]
#[type_path = "feathrise_scene_content::rig::source"]
pub struct RigLayout {
    pub source: RigSource,
    #[entities]
    pub nodes: Vec<Entity>,
}

#[derive(Clone, Reflect)]
#[reflect(opaque)]
#[reflect(Clone)]
#[type_path = "feathrise_scene_content::rig::source"]
pub struct RigSource {
    pub plan: Arc<Plan>,
    pub defaults: Arc<[Drive]>,
}

impl RigSource {
    pub fn from_asset(asset: &WorldAsset) -> Option<&Self> {
        Some(&asset.world.try_query::<&RigLayout>()?.single(&asset.world).ok()?.source)
    }

    pub(crate) fn read(file: &gltf::Gltf, skeleton: &Skeleton) -> Result<Option<Self>, String> {
        let Some(raw) = &file.as_json().extras else { return Ok(None) };
        let extras: Value = serde_json::from_str(raw.get()).map_err(|e| e.to_string())?;
        let definition = RigDefinition::decode(&serde_json::json!({ "extras": extras }))?;
        if definition.constraints.is_empty() {
            // 允许作者先保存碰撞体，空控制器也不能把越界引用留给下一次绑定。
            for shape in definition.colliders { shape.validate(skeleton.nodes().len())?; }
            return Ok(None);
        }
        let mut limits = Vec::with_capacity(skeleton.nodes().len());
        for node in file.nodes() {
            let extras = node.extras().as_ref().map(|v| serde_json::from_str::<Value>(v.get()))
                .transpose().map_err(|e| e.to_string())?;
            let limit = extras.as_ref().and_then(|v| v.get(LIMIT_KEY)).map(|raw| {
                RotationLimit::read(raw).ok_or_else(|| format!("关节 {} 的角度限制无效", node.index()))
            }).transpose()?;
            limits.push(limit);
        }
        // 明确停用的旧行保留原作者语义。启用且初始权重为零的行可由角色渐变到 IK。
        let rules = definition.constraints.iter().map(|&row| Rule::from_row(row, true))
            .collect::<Result<_, _>>()?;
        let defaults = definition.constraints.into_iter().map(Drive::from).collect();
        let plan = Arc::new(Plan::with_colliders(skeleton.clone(), rules, limits, definition.colliders)?);
        plan.check_phases()?;
        Ok(Some(Self { plan, defaults }))
    }
}
