//! 用同一套已装配任务核对视图换档、页边和实时来源修订，避免相机平移重新收集全部依赖。

use super::{HEIGHT_PAGE_JOBS, PageDemand, SparseHeightSpec, level_window_pages};
use bevy::prelude::{Vec2, Vec3};
use feathrise_scene_model::pages::DisplayRefresh;

#[test]
fn display_refresh_reuses_the_current_envelope_but_not_after_reload() {
    let jobs = HEIGHT_PAGE_JOBS;
    let spec = SparseHeightSpec::new([-64.0; 2], [64.0; 2], 0.25, -64.0, 128.0).unwrap();
    let plan = (jobs.authored)(&spec, None).unwrap();
    let refresh = |camera, previous, changed| {
        (jobs.refresh)(&spec, &plan, camera, [0.0; 2], previous, changed)
    };
    let camera = Some(Vec3::Y * 10.0);
    let DisplayRefresh::Rebuild {
        key,
        plan: Ok(near),
        ..
    } = refresh(camera, None, true)
    else {
        panic!("首个有效视图必须使用相机计划");
    };
    assert!(matches!(
        refresh(Some(Vec3::new(0.25, 10.0, 0.0)), Some(key), false),
        DisplayRefresh::Follow(focus) if focus == Vec2::new(0.25, 0.0)
    ));
    assert!(matches!(
        refresh(None, Some(key), false),
        DisplayRefresh::Hold
    ));
    assert!(matches!(
        refresh(None, Some(key), true),
        DisplayRefresh::UseAuthored
    ));
    assert!(matches!(
        refresh(camera, Some(key), true),
        DisplayRefresh::Rebuild { .. }
    ));
    let DisplayRefresh::Rebuild { plan: Ok(far), .. } =
        refresh(Some(Vec3::Y * 640.0), Some(key), false)
    else {
        panic!("拉远越过档位必须重新计算覆盖");
    };
    assert!(far.bands.len() < near.bands.len());
    assert_eq!(far.authored_lods, near.authored_lods);
}

#[test]
fn page_refresh_tracks_all_mip_boundaries_and_in_place_edits() {
    let jobs = HEIGHT_PAGE_JOBS;
    let spec = SparseHeightSpec::new([0.0; 2], [8192.0; 2], 0.125, -64.0, 128.0).unwrap();
    let plan = (jobs.authored)(&spec, None).unwrap();
    let start = PageDemand {
        focus: [0; 2],
        display_revision: 8,
        manifest_revision: 1,
        live_revision: None,
        crater_revision: None,
    };
    let changed = |old, new| (jobs.needs_pages)(&spec, &plan, old, new);
    assert!(!changed(start, start));
    assert!(!changed(
        start,
        PageDemand {
            focus: [1, 1],
            ..start
        }
    ));
    let mut moved = false;
    for axis in 0..2 {
        for cell in (0..1024).chain(65533..65536) {
            let mut old = start;
            old.focus[axis] = cell;
            let mut new = old;
            new.focus[axis] += 1;
            let crossed = plan.sample_ranges.iter().any(|range| {
                let pages =
                    |f| level_window_pages(&spec, f, range.mip_level, range.half_cells).unwrap();
                pages(old.focus) != pages(new.focus)
            });
            assert_eq!(changed(old, new), crossed, "轴 {axis} 格 {cell}");
            moved |= crossed;
        }
    }
    assert!(moved);
    let draft = PageDemand {
        live_revision: Some(9),
        ..start
    };
    assert!(changed(start, draft));
    assert!(changed(draft, start));
    assert!(changed(
        draft,
        PageDemand {
            manifest_revision: 2,
            ..draft
        }
    ));
    assert!(changed(
        draft,
        PageDemand {
            live_revision: Some(10),
            ..draft
        }
    ));
    assert!(changed(
        draft,
        PageDemand {
            crater_revision: Some(7),
            ..draft
        }
    ));
    assert!(changed(
        draft,
        PageDemand {
            display_revision: 9,
            ..draft
        }
    ));
}
