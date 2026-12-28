//! 从实际装配入口取回两阶段函数，覆盖完整块、已切洞口和越界输入。
use super::*;
use feathrise_scene_model::layered::ChunkKey;

#[test]
fn installed_chunk_jobs_preserve_openings_and_reject_out_of_bounds() {
    let mut app = bevy::prelude::App::new();
    crate::install(&mut app);
    let jobs = app.world().resource::<LayeredChunkJobs<GpuBladeClipmapStitches, Collider>>();
    let spec = SparseHeightSpec::new([0.; 2], [64.; 2], 1., 0., 32.).unwrap();
    let stitches = GpuBladeClipmapStitches::default();
    let mut plan = ChunkPlan {
        key: ChunkKey { level: 0, band: 0, cells_log2: 0, x: 0, z: 0 },
        finer_edges: 0,
        cells: None,
        signature: String::new(),
    };
    let chunk = (jobs.layout)(&spec, plan.clone(), &[], &stitches).unwrap().unwrap();
    assert_eq!(chunk.geometry.triangles.len(), 2);
    assert_eq!(chunk.tiles.len(), 1);
    (jobs.cook)(&spec, &chunk, &BTreeMap::new(), &Default::default(), &stitches).unwrap();
    let hole = feathrise_scene_content::SceneTerrainCutout { min: [0.; 2], max: [2.; 2] };
    assert!((jobs.layout)(&spec, plan.clone(), &[hole], &stitches).unwrap().is_none());
    plan.key.x = 100;
    assert!((jobs.layout)(&spec, plan, &[], &stitches).is_err());
}
