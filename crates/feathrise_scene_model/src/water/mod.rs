//! 水面任务的输入和结果契约。世界库保留批次身份和 GPU 队列，造面库只在同一宿主装配。

use bevy::{camera::primitives::Aabb, prelude::*, tasks::Task};
use feathrise_scene_content::{
    SceneId, SceneManifestAsset, SceneWaterAsset, SceneWaterLayer, SceneWaterMaskAsset,
    SceneWaterRiver, SceneWaterfall, WaterPresetRegistry,
};
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

mod descriptor;
mod footprint;
mod ribbon;

pub use descriptor::*;
pub use footprint::{PaintedWaterFootprint, painted_water_footprint_contains};
pub use ribbon::{RibbonWaterFootprint, RibbonWaterSample, footprint_cell};

/// 单上传块的逐帧工作额度；完整水体可以包含任意数量的块。
pub const MAX_WATER_GPU_UPLOAD_BYTES_PER_FRAME: usize = 8 * 1024 * 1024;

/// 一个已编码的上传块。移交所有权时不复制顶点或足迹，GPU 尚未登记。
pub struct PreparedWaterMesh {
    pub mesh: Mesh,
    pub local_aabb: Option<Aabb>,
    pub footprint: PaintedWaterFootprint,
    pub ribbon_footprint: Option<RibbonWaterFootprint>,
    pub triangle_count: usize,
    pub estimated_gpu_bytes: usize,
}

impl PreparedWaterMesh {
    pub fn is_empty(&self) -> bool {
        self.triangle_count == 0
    }

    pub fn estimated_gpu_bytes(&self) -> usize {
        self.estimated_gpu_bytes
    }
}

pub struct PreparedWaterSurface {
    pub descriptor: WaterSurfaceDescriptor,
    pub mesh: PreparedWaterMesh,
}

/// F12完整Clipmap水网快照；定义、CPU R8和全部GPU图片只能整批发布。
#[derive(Clone)]
pub struct DynamicClipmapWaterDraftSnapshot {
    pub source_revision: u64,
    pub definition: SceneWaterAsset,
    pub sources: BTreeMap<String, Arc<[u8]>>,
    pub masks: BTreeMap<String, Handle<Image>>,
}

/// 只在准备期间借用宿主资源。独立水层与 Clipmap 草稿对 GPU 图片的要求不同。
pub struct WaterSources<'a> {
    pub layers: &'a [SceneWaterLayer],
    pub enabled: &'a dyn Fn(&str) -> bool,
    pub asset_server: &'a AssetServer,
    pub masks: &'a Assets<SceneWaterMaskAsset>,
    pub presets: Option<&'a WaterPresetRegistry>,
    pub draft: Option<&'a DynamicClipmapWaterDraftSnapshot>,
    pub clipmap: bool,
    pub mask_handles: &'a mut BTreeMap<String, Handle<SceneWaterMaskAsset>>,
    pub mask_paths: &'a mut BTreeMap<String, String>,
    pub mask_asset_ids: &'a mut HashSet<AssetId<SceneWaterMaskAsset>>,
}

pub struct FrozenWaterLayer {
    pub layer: SceneWaterLayer,
    pub descriptor: WaterSurfaceDescriptor,
    pub pixels: Arc<[u8]>,
    pub draft_image: Option<Handle<Image>>,
}

#[derive(Debug)]
pub enum WaterPreparation {
    Loading(String),
    Failed(String),
}

/// 后台任务返回场景、输入代次和全部层的原子结果。
pub type DynamicWaterTaskResult = (
    SceneId,                                   // 场景身份阻止切换场景后的迟到结果进入新场景。
    u64, // 输入代次覆盖水JSON、全部遮罩、清单参数与内存高度内容。
    u64, // 独立画布保持原有地形代次 0，沿用世界侧的迟到结果检查。
    Result<Vec<PreparedWaterSurface>, String>, // 静水、河流或瀑布任一失败时整批拒绝采用。
);

/// 函数指针按宿主安装一次。切场、失败、代次核验和原子采用只由世界库推进。
#[derive(Resource, Clone, Copy)]
pub struct WaterJobs {
    pub prepare: fn(WaterSources<'_>) -> Result<Vec<FrozenWaterLayer>, WaterPreparation>,
    pub start: fn(
        &SceneManifestAsset,
        &SceneWaterAsset,
        Vec<FrozenWaterLayer>,
        u64,
    ) -> Task<DynamicWaterTaskResult>,
    pub splines:
        fn(Vec<SceneWaterRiver>, Vec<SceneWaterfall>) -> Result<Vec<PreparedWaterSurface>, String>,
}
