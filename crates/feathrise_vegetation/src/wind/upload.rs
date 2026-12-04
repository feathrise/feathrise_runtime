//! RenderApp 分帧填充空闲风场槽，末段提交后才发出可采用的完整快照回执。

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use bevy::{
    prelude::*,
    render::{
        RenderApp,
        extract_resource::ExtractResource,
        render_asset::{RenderAssetBytesPerFrameLimiter, RenderAssets},
        render_resource::BufferId,
        renderer::RenderQueue,
        storage::GpuShaderBuffer,
    },
};

use super::{WIND_BOX_BUFFERS, bvh::Word};

// 与项目 Mesh 和体素植被分帧上传同档。实际同时服从宿主的共享渲染资产额度，超量只增加准备帧数。
const WIND_UPLOAD_BYTES_PER_FRAME: usize = 8 * 1024 * 1024;

#[derive(Resource, Clone, ExtractResource)]
#[extract_app(RenderApp)]
pub(super) struct LocalWindUpload {
    pub(super) enabled: bool,
    pub(super) work: Option<WindUpload>,
}

#[derive(Clone)]
pub(super) struct WindUpload {
    pub(super) slot: usize,
    pub(super) membership: u64,
    pub(super) revision: u64,
    pub(super) count: usize,
    pub(super) words: Arc<Vec<Word>>,
    pub(super) ready: Arc<AtomicBool>,
}

#[derive(Default)]
pub(super) struct UploadCursor {
    backing: Option<(u64, BufferId)>,
    offset: usize,
}

pub(super) fn upload_wind_boxes(
    upload: Res<LocalWindUpload>,
    buffers: Res<RenderAssets<GpuShaderBuffer>>,
    queue: Res<RenderQueue>,
    limiter: Res<RenderAssetBytesPerFrameLimiter>,
    mut cursor: Local<UploadCursor>,
) {
    let Some(work) = upload.work.as_ref() else {
        return;
    };
    if work.ready.load(Ordering::Acquire) {
        return;
    }
    let Some(buffer) = buffers.get(WIND_BOX_BUFFERS[work.slot].id()) else {
        return;
    };
    let bytes = bytemuck::cast_slice(work.words.as_slice());
    if buffer.buffer.size() != bytes.len() as u64 {
        return; // 等待已按新尺寸准备好的资产，不能误写旧槽对象。
    }
    let backing = Some((work.revision, buffer.buffer.id()));
    if cursor.backing != backing {
        cursor.backing = backing;
        cursor.offset = 0;
    }
    let requested = (bytes.len() - cursor.offset).min(WIND_UPLOAD_BYTES_PER_FRAME);
    // wgpu write_buffer 的起点和长度必须按四字节对齐。
    let size = limiter.available_bytes(requested) & !3;
    if size == 0 {
        return;
    }
    let end = cursor.offset + size;
    queue.write_buffer(
        &buffer.buffer,
        cursor.offset as u64,
        &bytes[cursor.offset..end],
    );
    cursor.offset = end;
    if end == bytes.len() {
        // 上传与绘制同用 RenderQueue。下一帧切换槽位时，完整写入已经按队列次序生效。
        work.ready.store(true, Ordering::Release);
    }
}
