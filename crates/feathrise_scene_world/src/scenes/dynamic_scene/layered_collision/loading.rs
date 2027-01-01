//! 源页按窗口与稀疏索引的交集增量接收，采样签名和形状只在后台构造。
use super::super::resources::DynamicSceneRuntimeStatus;
use super::{build, driver::LayeredAssets, lifecycle::fail, resources::*};
use bevy::{asset::LoadState, tasks::AsyncComputeTaskPool};
use feathrise_scene_content::sparse_height::{
    SparseHeightLiveOverride, SparseHeightSessionCrater, SparseHeightTileKey,
};
use feathrise_scene_content::{SceneCollisionLodStatus, SparseHeightManifest};
use feathrise_scene_model::layered::MAX_CHUNKS;
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Bound::{Excluded, Unbounded},
    sync::Arc,
};

const MAX_LOADING_PAGES: usize = 4;

// 仅轮询在途句柄。过期请求占用原槽直到 IO 真正结束，不能用另一地形的同内容页顶替。
fn receive(
    state: &mut LayeredCollisionRuntime,
    assets: &LayeredAssets,
    manifest: &SparseHeightManifest,
) -> Result<(), String> {
    let mut result = Ok(());
    state.leases.retain(|&key, lease| {
        let status = assets.server.load_state(lease.handle.id());
        if matches!(status, LoadState::NotLoaded | LoadState::Loading) {
            return true;
        }
        if lease.ticket != state.ticket {
            return false;
        }
        if matches!(status, LoadState::Failed(_)) {
            result = Err(format!("碰撞源页({}, {})加载失败", key.x, key.z));
            return false;
        }
        let Some(asset) = assets.tiles.get(&lease.handle) else {
            return true; // 完整资产进入主世界后才能释放槽。
        };
        let checked = manifest
            .tile_ref(key)
            .ok_or_else(|| "碰撞源页不在当前清单".to_string())
            .and_then(|reference| asset.validate_against(manifest, reference));
        if let Err(error) = checked {
            result = Err(error);
        } else {
            state.pages.sources.insert(key, asset.tile.clone());
            state
                .pages
                .ready
                .insert(key, (lease.handle.clone(), asset.sha256.clone()));
        }
        false
    });
    result
}

// 稀疏清单、浅坑和窗口页都按同一个世界键排序。交替跳过空区间，空白图不扫描整套依赖。
fn next_source(
    needed: &BTreeSet<SparseHeightTileKey>,
    after: Option<SparseHeightTileKey>,
    manifest: &SparseHeightManifest,
    craters: Option<&SparseHeightSessionCrater>,
) -> Option<SparseHeightTileKey> {
    let start = *needed
        .range((after.map_or(Unbounded, Excluded), Unbounded))
        .next()?;
    let index = manifest.tiles.partition_point(|page| page.key < start);
    let formal = manifest.tiles.get(index).map(|page| page.key);
    let crater = craters.and_then(|session| session.tiles().range(start..).next().map(|(&k, _)| k));
    formal.into_iter().chain(crater).min()
}

fn gather(
    state: &mut LayeredCollisionRuntime,
    assets: &LayeredAssets,
    manifest: &SparseHeightManifest,
    live: Option<&SparseHeightLiveOverride>,
    craters: Option<&SparseHeightSessionCrater>,
) -> bool {
    let needed = &state.layout.as_ref().expect("布局存在").tiles;
    let pages = &mut state.pages;
    // 每帧最多推进一轮管理块同量级的索引操作，游标跨帧继续，不限制源页总数。
    for _ in 0..MAX_CHUNKS {
        let Some(key) = next_source(needed, pages.after, manifest, craters) else {
            return state
                .leases
                .values()
                .all(|lease| lease.ticket != state.ticket);
        };
        if needed.contains(&key) {
            if let Some(reference) = manifest
                .tile_ref(key)
                .filter(|_| live.is_none_or(|l| l.tile(key).is_none()))
            {
                let cached = state.applied_pages.ready.get(&key).and_then(|(handle, _)| {
                    let asset = assets.tiles.get(handle)?;
                    // 场景、地形、页坐标、摘要和有限尾页形状必须全部匹配。
                    asset.validate_against(manifest, reference).ok()?;
                    Some((handle, asset))
                });
                if let Some((handle, asset)) = cached {
                    pages.sources.insert(key, asset.tile.clone());
                    pages
                        .ready
                        .insert(key, (handle.clone(), reference.sha256.clone()));
                } else {
                    if state.leases.len() >= MAX_LOADING_PAGES || state.leases.contains_key(&key) {
                        return false; // 旧票据的同键页还在途，游标停在上一个已处理键。
                    }
                    let handle = assets
                        .server
                        .load(std::path::PathBuf::from(manifest.tile_asset_path(key, &reference.sha256)));
                    state.leases.insert(
                        key,
                        Lease {
                            ticket: state.ticket,
                            handle,
                        },
                    );
                }
            }
            if let Some(stamps) = craters.and_then(|c| c.tiles().get(&key)) {
                pages.craters.insert(key, stamps.clone());
            }
        }
        pages.after = Some(key);
    }
    false
}

pub(super) fn load_and_cook(
    jobs: ChunkJobs,
    assets: &LayeredAssets,
    state: &mut LayeredCollisionRuntime,
    desired: Arc<Request>,
    manifest: &SparseHeightManifest,
    live: Option<&SparseHeightLiveOverride>,
    craters: Option<&SparseHeightSessionCrater>,
    feedback: &mut SceneCollisionLodStatus,
    status: &mut DynamicSceneRuntimeStatus,
) {
    if super::retirement::busy(state) {
        return;
    }
    if let Err(error) = receive(state, assets, manifest) {
        // 末页失败也必须归还已收齐的页面。仍在途的句柄留在原槽，失败票据不重派。
        let candidate = state.layout.take();
        super::retirement::candidate(state, candidate);
        fail(state, feedback, status, error);
        return;
    }
    if !gather(state, assets, manifest, live, craters) {
        return;
    }

    let ticket = state.ticket;
    let layout = state.layout.take().expect("完整候选布局");
    let mut pages = std::mem::take(&mut state.pages);
    let live = live.cloned(); // 持久索引只克隆根，实际覆盖页在后台读取。
    let previous: BTreeMap<_, _> = layout
        .chunks
        .iter()
        .filter_map(|(&key, chunk)| {
            let old = state.resident.get(&key)?;
            (old.plan == chunk.plan).then(|| (key, old.stamp.clone()))
        })
        .collect();

    state.task = Some(AsyncComputeTaskPool::get().spawn(async move {
        let complete = |result| TaskResult {
            ticket,
            request: desired.clone(),
            completion: Completion::Cooked(result),
        };
        if let Some(live) = live {
            for &key in &layout.tiles {
                if let Some(tile) = live.tile(key) {
                    // 增量拿到的正式页不能和晚到的实时覆盖混作同一来源。坏尾页保留原物理地面。
                    if tile.key != key || desired.spec.tile_shape(key) != Some(tile.shape) {
                        return complete(Err("碰撞实时高度页的键或形状与当前地形不一致".into()));
                    }
                    if pages.ready.contains_key(&key) {
                        return complete(Err("碰撞实时覆盖在源页准备期间已变化".into()));
                    }
                    pages.sources.insert(key, tile.clone());
                }
            }
        }
        let mut stamps = BTreeMap::new();
        let mut reusable = BTreeSet::new();
        for (&key, chunk) in &layout.chunks {
            // 同版拓扑已确定全部采样键。未出现的键都是隐式平地，无需创建空摘要。
            let stamp = SourceStamp {
                sources: chunk
                    .tiles
                    .iter()
                    .filter_map(|k| {
                        let crater = pages.craters.get(k).map_or(0, |p| Arc::as_ptr(p) as usize);
                        let (hash, live) = if let Some((_, hash)) = pages.ready.get(k) {
                            (hash.clone(), 0)
                        } else if let Some(tile) = pages.sources.get(k) {
                            (String::new(), Arc::as_ptr(tile) as usize)
                        } else if crater != 0 {
                            (String::new(), 0)
                        } else {
                            return None;
                        };
                        Some((*k, hash, live, crater))
                    })
                    .collect(),
            };
            if previous.get(&key).is_some_and(|old| **old == stamp) {
                reusable.insert(key);
            } else {
                stamps.insert(key, stamp);
            }
        }
        let cooked = build::cook_parallel(
            jobs,
            desired.clone(),
            layout,
            stamps,
            reusable,
            pages,
            AsyncComputeTaskPool::get(),
            super::parallel::MAX_WORKERS,
        )
        .await;
        complete(cooked)
    }));
}

#[cfg(test)]
#[test]
fn sparse_cursor_skips_gaps_and_continues_beyond_one_metadata_batch() {
    use feathrise_scene_content::{SceneId, SparseHeightSpec, SparseHeightTileRef};

    let key = |n: u32| SparseHeightTileKey {
        x: n / 32,
        z: n % 32,
    };
    let spec = SparseHeightSpec::new([0.; 2], [2048., 1024.], 0.125, -8., 16.).unwrap();
    let mut manifest =
        SparseHeightManifest::empty(SceneId::parse("MAP-cursor").unwrap(), spec).unwrap();
    let needed = (0..1800)
        .filter(|x| x % 3 != 1)
        .map(key)
        .collect::<BTreeSet<_>>();
    assert_eq!(next_source(&needed, None, &manifest, None), None);
    manifest.tiles = (0..1800)
        .step_by(2)
        .map(|x| SparseHeightTileRef {
            key: key(x),
            sha256: "a".repeat(64),
        })
        .collect();
    manifest.validate().unwrap();
    let mut after = None;
    let mut found = Vec::new();
    for _ in 0..MAX_CHUNKS {
        let page = next_source(&needed, after, &manifest, None).unwrap();
        if needed.contains(&page) {
            found.push(page);
        }
        after = Some(page);
    }
    assert!(next_source(&needed, after, &manifest, None).is_some());
    while let Some(page) = next_source(&needed, after, &manifest, None) {
        if needed.contains(&page) {
            found.push(page);
        }
        assert!(Some(page) > after);
        after = Some(page);
    }
    let expected: Vec<_> = manifest
        .tiles
        .iter()
        .map(|page| page.key)
        .filter(|key| needed.contains(key))
        .collect();
    assert!(expected.len() > MAX_CHUNKS);
    assert_eq!(found, expected);
}
