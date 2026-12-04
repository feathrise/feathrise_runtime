//! 收集局部风输入变更，异步构建完整索引，并将当前和上一帧风同时交给渲染。

use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use bevy::{
    asset::RenderAssetUsages,
    prelude::*,
    render::{renderer::RenderDevice, storage::ShaderBuffer},
    tasks::{AsyncComputeTaskPool, Task, futures::check_ready},
};
use bytemuck::{Pod, Zeroable};

use super::{
    WIND_BOX_BUFFERS, WIND_WEATHER_BUFFER, WindBox, bvh,
    upload::{LocalWindUpload, WindUpload},
};

/// 天气风的原始输入和时钟，场景同步器每帧可设置一次。
#[derive(Resource, Default, Clone, Copy, PartialEq)]
pub struct LocalWindWeather {
    /// 背景天气的世界 X/Z 单位风向。
    pub direction: Vec2,
    /// 未转换为摆幅的零至一风强。
    pub strength: f32,
    /// 晴天基线草尖摆幅，单位为米。
    pub tip_baseline: f32,
    /// 已按天气换算的背景摆幅。盒外沿用相同结果，并跳过逐顶点风强曲线。
    pub background_tip: f32,
    /// 背景风的动画倍率和天气变速、虚拟时间回绕的相位补偿。
    pub background_speed: f32,
    pub background_phase_offset: f32,
    /// 局部风独立以晴天倍率推进，补偿虚拟时间回绕。
    pub local_phase_offset: f32,
    /// 作者模式累计附加到植被动画时钟的秒数，关闭时保留，以当前姿态接续。
    pub author_seconds: f32,
}

/// 宿主通过局部差分提交作者盒，渲染只采用完整后台结果。
#[derive(Resource, Default)]
pub struct LocalWindField {
    inputs: HashMap<Entity, WindBox>,
    pending: HashMap<Entity, Option<WindBox>>,
    worker_state: HashMap<Entity, WindBox>,
    worker: Option<Task<BuiltField>>,
    membership: u64,
    requested_revision: u64,
    revision: u64,
    zone_count: usize,
    published_words: Option<Arc<Vec<bvh::Word>>>,
    slot: usize,
    invalidated: bool,
}

/// 当前渲染风盒的不可变索引。后台点查询只复制 Arc，并使用原上传数据。
#[derive(Clone)]
pub struct LocalWindSnapshot {
    revision: u64,
    words: Arc<Vec<bvh::Word>>,
}

impl LocalWindSnapshot {
    /// 采用结果前，宿主用此修订和自己的场景、观察者身份拒收过期采样。
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// 查询世界位置受盒体影响的向量和权重。极端重叠仍可能访问多个分支，放在后台调用。
    pub fn sample(&self, position: Vec3) -> LocalWindInfluence {
        let (vector, weight) = bvh::sample(&self.words, position);
        LocalWindInfluence { vector, weight }
    }
}

/// 点位的局部盒影响与天气分开，天气过渡时可继续用同一份点查询结果。
#[derive(Clone, Copy, Default)]
pub struct LocalWindInfluence {
    vector: Vec2,
    weight: f32,
}

impl LocalWindInfluence {
    /// 返回当前有效风强，和植被共享向量混合。音量不依赖草尖摆幅设置。
    pub fn strength(self, weather: &LocalWindWeather) -> f32 {
        let background = weather.direction * weather.strength;
        let strength = if self.weight == 0.0 {
            weather.strength
        } else {
            background.lerp(self.vector, self.weight).length()
        };
        if strength.is_finite() && strength > 1e-6 { strength.min(1.0) } else { 0.0 }
    }
}

struct BuiltField {
    boxes: HashMap<Entity, WindBox>,
    words: Option<Vec<bvh::Word>>,
    membership: u64,
    revision: u64,
    count: usize,
}

impl LocalWindField {
    /// 更新单个来源。隐藏、移除或取消采用时传 None，未变化输入不启动任务。
    pub fn set_box(&mut self, id: Entity, wind_box: Option<WindBox>) {
        let old = self.inputs.get(&id).copied();
        if old == wind_box {
            return;
        }
        if old.is_some() != wind_box.is_some() {
            self.membership = self.membership.wrapping_add(1);
        }
        if let Some(wind_box) = wind_box {
            self.inputs.insert(id, wind_box);
        } else {
            self.inputs.remove(&id);
            self.invalidated = true; // 停放或删掉的场景不能继续向当前画面送风。
        }
        self.requested_revision = self.requested_revision.wrapping_add(1);
        self.pending.insert(id, wind_box);
    }

    /// 渲染提取前已发布的完整场修订。
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// 当前完整场包含的有效体积数量。
    pub fn zone_count(&self) -> usize {
        if self.invalidated { 0 } else { self.zone_count }
    }

    /// 返回已采用的局部盒索引。退役空窗只保留天气风，过期索引不能重新采样。
    pub fn sampling_snapshot(&self) -> Option<LocalWindSnapshot> {
        if self.invalidated {
            return None;
        }
        self.published_words.as_ref().map(|words| LocalWindSnapshot {
            revision: self.revision,
            words: words.clone(),
        })
    }

    /// 完整风场已采用这个根的同一份数据，供宿主验收场景采用状态。
    pub fn has_adopted_box(&self, entity: Entity, wind_box: WindBox) -> bool {
        self.revision == self.requested_revision
            && self.zone_count() != 0
            && self.inputs.get(&entity) == Some(&wind_box)
            && bvh::is_valid_box(entity, wind_box)
    }

    fn prepare(
        &mut self,
        result: BuiltField,
        buffers: &mut Assets<ShaderBuffer>,
        upload: &mut LocalWindUpload,
    ) {
        self.worker_state = result.boxes;
        if result.membership != self.membership {
            return; // 采用、停放或热替换已换代，迟到场不得引用弃用来源。
        }
        let Some(words) = result.words else {
            warn!(
                zones = result.count,
                "局部风场超出设备单缓冲绑定容量，继续使用上一完整风场"
            );
            return;
        };
        let slot = self.slot ^ 1;
        let handle = WIND_BOX_BUFFERS[slot].id();
        if !upload.enabled || result.count == 0 {
            let words = (result.count != 0).then(|| Arc::new(words));
            self.adopt(slot, result.revision, result.count, words);
            return; // 无窗口测试验证 CPU 采用，空场只更新天气缓冲即可。
        }
        let size = (words.len() * std::mem::size_of::<bvh::Word>()) as u64;
        if buffers
            .get(handle)
            .is_none_or(|buffer| buffer.buffer_size() != size)
        {
            buffers
                .insert(
                    handle,
                    ShaderBuffer::with_size(size, RenderAssetUsages::RENDER_WORLD),
                )
                .expect("固定局部风缓冲");
        }
        upload.work = Some(WindUpload {
            slot,
            membership: result.membership,
            revision: result.revision,
            count: result.count,
            words: Arc::new(words),
            ready: Arc::new(AtomicBool::new(false)),
        });
    }

    fn adopt(&mut self, slot: usize, revision: u64, count: usize, words: Option<Arc<Vec<bvh::Word>>>) {
        // 同一来源集里允许连续移动的盒按已完成快照顺序更新，下一轮合并剩余差分。
        self.slot = slot;
        self.revision = revision;
        self.zone_count = count;
        self.published_words = words; // 画面切换槽位与后台点查询开放新索引使用同一回执。
        self.invalidated = false;
    }

    fn consume_upload(&mut self, upload: &mut LocalWindUpload) {
        let Some(work) = upload.work.as_ref() else {
            return;
        };
        let still_valid = work.membership == self.membership;
        if !still_valid || work.ready.load(Ordering::Acquire) {
            let work = upload.work.take().expect("存在已结束的风场上传");
            if still_valid {
                self.adopt(work.slot, work.revision, work.count, Some(work.words));
            }
        }
    }

    fn start(&mut self, limit: u64) {
        if self.worker.is_some() || self.pending.is_empty() {
            return;
        }
        let mut boxes = std::mem::take(&mut self.worker_state);
        let pending = std::mem::take(&mut self.pending);
        let membership = self.membership;
        let revision = self.requested_revision;
        // 转交已有索引源与合并差分，不在调度帧克隆所有盒。双方始终只保留一个在途任务。
        self.worker = Some(AsyncComputeTaskPool::get().spawn(async move {
            for (id, wind_box) in pending {
                if let Some(wind_box) = wind_box {
                    boxes.insert(id, wind_box);
                } else {
                    boxes.remove(&id);
                }
            }
            let (count, words) =
                bvh::build(boxes.iter().map(|(&id, &wind_box)| (id, wind_box)), limit);
            BuiltField {
                boxes,
                words,
                membership,
                revision,
                count,
            }
        }));
    }
}

#[derive(Default, Clone, Copy, PartialEq, Pod, Zeroable)]
#[repr(C)]
pub(super) struct GpuWeather {
    wind: [f32; 4],       // xy 为背景世界 XZ 风向，z 为原始风强，w 为晴天基线摆幅。
    phase: [f32; 4],      // x/y 背景时钟，z 局部相位补偿，w 为盒槽（1 或 2），3 表示纯天气。
    background: [f32; 4], // x 为盒外摆幅，y 为作者累计秒，其余留空对齐。
}

fn encode_weather(frames: [GpuWeather; 2]) -> ShaderBuffer {
    ShaderBuffer::new(Vec::from(frames), RenderAssetUsages::RENDER_WORLD)
}

pub(super) fn empty_weather() -> ShaderBuffer {
    encode_weather([GpuWeather::default(); 2])
}

pub(super) fn publish_wind_field(
    mut field: ResMut<LocalWindField>,
    weather: Res<LocalWindWeather>,
    device: Option<Res<RenderDevice>>,
    mut buffers: ResMut<Assets<ShaderBuffer>>,
    mut upload: ResMut<LocalWindUpload>,
    mut last_frames: Local<Option<[GpuWeather; 2]>>,
) {
    if upload.work.is_some() {
        field.consume_upload(&mut upload);
    }
    if let Some(result) = field.worker.as_mut().and_then(check_ready) {
        field.worker = None;
        field.prepare(result, &mut buffers, &mut upload);
    }
    if field.worker.is_none() && upload.work.is_none() && !field.pending.is_empty() {
        let limit = device.as_ref().map_or(128 << 20, |device| {
            let limits = device.limits();
            limits
                .max_buffer_size
                .min(limits.max_storage_buffer_binding_size)
        });
        field.start(limit);
    }
    // 本帧和上一帧只切换控制缓冲内的槽位。只有成功上传的新场才会成为当前槽。
    let slot = if field.zone_count() != 0 {
        field.slot + 1
    } else {
        3
    };
    let current = GpuWeather {
        wind: [
            weather.direction.x,
            weather.direction.y,
            weather.strength,
            weather.tip_baseline,
        ],
        phase: [
            weather.background_speed,
            weather.background_phase_offset,
            weather.local_phase_offset,
            if weather.direction == Vec2::ZERO {
                0.0
            } else {
                slot as f32
            },
        ],
        background: [weather.background_tip, weather.author_seconds, 0.0, 0.0],
    };
    let frames = [current, last_frames.map_or(current, |frames| frames[0])];
    if *last_frames != Some(frames) {
        *last_frames = Some(frames);
        buffers
            .insert(WIND_WEATHER_BUFFER.id(), encode_weather(frames))
            .expect("固定植被天气风缓冲");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn author_time_is_packed_in_both_wind_weather_frames() {
        let mut app = App::new();
        app.add_plugins(super::super::LocalWindPlugin);
        let mut check_frame = |seconds, expected| {
            let mut weather = app.world_mut().resource_mut::<LocalWindWeather>();
            weather.direction = Vec2::X;
            weather.author_seconds = seconds;
            app.update();
            let assets = app.world().resource::<Assets<ShaderBuffer>>();
            let frames = assets
                .get(&WIND_WEATHER_BUFFER)
                .unwrap()
                .cast_slice::<[f32; 12]>()
                .unwrap();
            // 共享 WESL 依次读取当前和上一帧，各帧第三个 vec4 的 y 为作者累计秒。
            assert_eq!(frames.len(), 2);
            assert_eq!([frames[0][9], frames[1][9]], expected);
        };
        check_frame(0.4, [0.4, 0.4]);
        check_frame(0.5, [0.5, 0.4]);
        check_frame(0.5, [0.5, 0.5]);
    }

    fn fixture_result(field: &LocalWindField) -> BuiltField {
        let boxes = field.inputs.clone();
        let (count, words) = bvh::build(boxes.iter().map(|(&id, &region)| (id, region)), 4096);
        BuiltField {
            boxes,
            words,
            membership: field.membership,
            revision: field.requested_revision,
            count,
        }
    }

    #[test]
    fn only_complete_current_gpu_upload_advances_the_active_slot() {
        let mut field = LocalWindField::default();
        let mut buffers = Assets::default();
        let mut upload = LocalWindUpload {
            enabled: true,
            work: None,
        };
        let entity = World::new().spawn_empty().id();
        let region = WindBox {
            transform: GlobalTransform::IDENTITY,
            strength: 0.0,
            edge_fade: 0.25,
        };
        field.set_box(entity, Some(region));
        field.prepare(fixture_result(&field), &mut buffers, &mut upload);
        field.consume_upload(&mut upload);
        assert_eq!(field.zone_count(), 0);
        assert!(field.sampling_snapshot().is_none());
        let pending_words = upload.work.as_ref().unwrap().words.clone();
        upload
            .work
            .as_ref()
            .unwrap()
            .ready
            .store(true, Ordering::Release);
        field.consume_upload(&mut upload);
        assert_eq!(field.slot, 1);
        assert_eq!(field.zone_count(), 1); // 零强度仍是一只合法的静风盒。
        assert!(field.has_adopted_box(entity, region));
        let adopted = field.sampling_snapshot().unwrap();
        assert!(Arc::ptr_eq(&adopted.words, &pending_words));
        assert_eq!(adopted.revision(), field.revision());

        field.set_box(
            entity,
            Some(WindBox {
                strength: 0.8,
                ..region
            }),
        );
        field.prepare(fixture_result(&field), &mut buffers, &mut upload);
        let stale_ack = upload.work.as_ref().unwrap().ready.clone();
        assert_eq!(field.slot, 1); // 新几何未上传完整，之前的快照仍可采样。
        assert!(Arc::ptr_eq(&field.sampling_snapshot().unwrap().words, &adopted.words));
        field.set_box(entity, None);
        stale_ack.store(true, Ordering::Release);
        field.consume_upload(&mut upload);
        assert_eq!(field.zone_count(), 0);
        assert_eq!(field.revision(), 1); // 删除后到达的上传回执不能复活旧盒。
        assert!(field.sampling_snapshot().is_none());
        assert!(upload.work.is_none());
    }

    #[test]
    fn audio_point_sampling_uses_world_box_edges_and_vector_cancellation() {
        let mut world = World::new();
        let first = world.spawn_empty().id();
        let second = world.spawn_empty().id();
        let mut field = LocalWindField::default();
        let mut buffers = Assets::default();
        let mut upload = LocalWindUpload { enabled: false, work: None };
        let weather = LocalWindWeather {
            direction: Vec2::X,
            strength: 0.2,
            ..default()
        };
        let wind_box = |yaw| WindBox {
            transform: GlobalTransform::from(
                Transform::from_rotation(Quat::from_rotation_y(yaw)).with_scale(Vec3::splat(4.0)),
            ),
            strength: 0.8,
            edge_fade: 1.0,
        };
        field.set_box(first, Some(wind_box(-std::f32::consts::FRAC_PI_2)));
        field.prepare(fixture_result(&field), &mut buffers, &mut upload);
        let present = field.sampling_snapshot().unwrap();
        assert_eq!(present.sample(Vec3::X * 3.0).strength(&weather), 0.2);
        assert!((present.sample(Vec3::X * 1.5).strength(&weather) - 0.5).abs() < 1e-5);
        assert!((present.sample(Vec3::ZERO).strength(&weather) - 0.8).abs() < 1e-5);

        field.set_box(second, Some(wind_box(std::f32::consts::FRAC_PI_2)));
        field.prepare(fixture_result(&field), &mut buffers, &mut upload);
        let opposing = field.sampling_snapshot().unwrap();
        assert_eq!(opposing.sample(Vec3::ZERO).strength(&weather), 0.0);

        field.set_box(second, None);
        field.set_box(first, Some(WindBox {
            strength: 0.0,
            ..wind_box(-std::f32::consts::FRAC_PI_2)
        }));
        field.prepare(fixture_result(&field), &mut buffers, &mut upload);
        let shelter = field.sampling_snapshot().unwrap();
        assert!((shelter.sample(Vec3::X * 1.5).strength(&weather) - 0.1).abs() < 1e-5);
        assert_eq!(shelter.sample(Vec3::ZERO).strength(&weather), 0.0);
    }

    #[test]
    fn retired_worker_result_does_not_publish_or_lose_pending_removal() {
        let mut field = LocalWindField::default();
        let mut buffers = Assets::default();
        let mut upload = LocalWindUpload {
            enabled: false,
            work: None,
        };
        let entity = World::new().spawn_empty().id();
        field.set_box(
            entity,
            Some(WindBox {
                transform: GlobalTransform::IDENTITY,
                strength: 1.0,
                edge_fade: 0.0,
            }),
        );
        let stale = fixture_result(&field);
        field.set_box(entity, None);
        field.prepare(stale, &mut buffers, &mut upload);
        assert_eq!(field.revision(), 0);
        assert_eq!(field.pending.get(&entity), Some(&None));
        let latest = fixture_result(&field);
        field.prepare(latest, &mut buffers, &mut upload);
        assert_eq!(field.revision(), 2);
        assert_eq!(field.zone_count(), 0);
    }
}
