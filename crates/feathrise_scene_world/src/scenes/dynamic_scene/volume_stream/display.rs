//! 已采用体积字段由世界登记、检查与退役。
use bevy::{prelude::*, tasks::AsyncComputeTaskPool};
use feathrise_scene_model::volume::VolumePayload;
use feathrise_terrain::volume::sparse::paged::VolumeFieldSnapshot;
use std::sync::Arc;

/// 作者块与实际采用网格一起发布；候选根隐藏期间不能驱动植被或水体。
#[derive(Component, Clone, Default)]
#[component(on_remove=retire_fields)]
pub struct VolumeSurfaceFields(
    pub Arc<VolumeFieldSnapshot>,
    pub Arc<std::sync::Mutex<Option<bevy::render::storage::ShaderBuffer>>>,
);
impl VolumeSurfaceFields {
    /// 只检查当前RenderDevice真实绑定上限；显存总量大也不能越过单个storage绑定的格式边界。
    pub fn validate_storage_limit(&self, limit: Option<u64>) -> Result<(), String> {
        if let Some(limit) = limit {
            let buffer = self.1.try_lock().map_err(|_| "三维材质缓冲尚未交接")?;
            let bytes = buffer
                .as_ref()
                .and_then(|b| b.cast_slice::<u8>())
                .map_or(0, <[u8]>::len) as u64;
            if bytes > limit {
                return Err(format!(
                    "三维材质缓冲{:.1}MiB超过当前设备单绑定上限{:.1}MiB",
                    bytes as f64 / 1048576.,
                    limit as f64 / 1048576.
                ));
            }
        }
        Ok(())
    }
}

#[derive(Resource, Default)]
pub(super) struct FieldGarbage {
    queue: Vec<VolumeSurfaceFields>,
    task: Option<bevy::tasks::Task<()>>,
    in_flight: usize,
}
impl FieldGarbage {
    pub(super) fn saturated(&self) -> bool {
        self.queue.len() + self.in_flight >= 128
    }
}
fn retire_fields(
    mut world: bevy::ecs::world::DeferredWorld,
    context: bevy::ecs::lifecycle::HookContext,
) {
    let fields = world.get::<VolumeSurfaceFields>(context.entity).cloned(); // 同时保留尚未移交GPU的ShaderBuffer，取消时也不能在主帧析构大字节数组。
    if let Some(fields) = fields
        && let Some(mut garbage) = world.get_resource_mut::<FieldGarbage>()
    {
        debug_assert!(
            garbage.queue.len() + garbage.in_flight < 384,
            "体积根退役信用超限"
        );
        garbage.queue.push(fields);
    }
}
pub(super) fn release_fields(mut garbage: ResMut<FieldGarbage>) {
    if garbage
        .task
        .as_mut()
        .and_then(bevy::tasks::futures::check_ready)
        .is_some()
    {
        garbage.task = None;
        garbage.in_flight = 0;
    }
    if garbage.task.is_none() && !garbage.queue.is_empty() {
        let retired = std::mem::take(&mut garbage.queue);
        garbage.in_flight = retired.len();
        garbage.task = Some(AsyncComputeTaskPool::get().spawn(async move { drop(retired) }));
    }
}

pub type VolumeDisplayBuild = feathrise_scene_model::volume::VolumeDisplayBuild<VolumeSurfaceFields>;

impl From<VolumePayload<VolumeFieldSnapshot>> for VolumeSurfaceFields {
    fn from((fields, buffer): VolumePayload<VolumeFieldSnapshot>) -> Self {
        Self(fields, buffer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn volume_field_limit_uses_real_device_capacity_instead_of_a_fixed_cpu_budget() {
        let buffer = bevy::render::storage::ShaderBuffer::from(vec![UVec4::ZERO; 16]);
        let bytes = buffer.cast_slice::<u8>().unwrap().len() as u64;
        let fields = VolumeSurfaceFields(
            default(),
            std::sync::Arc::new(std::sync::Mutex::new(Some(buffer))),
        );
        assert!(fields.validate_storage_limit(Some(bytes)).is_ok());
        assert!(fields.validate_storage_limit(None).is_ok());
        assert!(
            fields
                .validate_storage_limit(Some(bytes - 1))
                .unwrap_err()
                .contains("设备单绑定上限")
        );
    }
}
