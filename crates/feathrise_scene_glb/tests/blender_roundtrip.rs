//! 配合主仓验证主场景无损往返脚本，使用真实 SDK 复读保存结果，不依赖私有工程的固定路径。
use bevy::{gltf::gltf, prelude::*};
use feathrise_scene_data::SceneMotionAsset;
use feathrise_scene_glb::read_scene_placements;
use std::{collections::BTreeMap, env, fs, path::Path};

fn load(path: &Path) -> (BTreeMap<String, Transform>, SceneMotionAsset) {
    let bytes = fs::read(path).unwrap();
    let document = gltf::Gltf::from_slice(&bytes).unwrap();
    let scene = read_scene_placements(&bytes, "scene.glb").unwrap();
    let origins = scene.placements.iter().map(|p| {
        let trs = Transform::from_translation(p.translation.into())
            .with_rotation(p.rotation()).with_scale(p.scale.into());
        (p.id.clone(), trs)
    }).collect::<BTreeMap<_, _>>();
    assert_eq!(origins.len(), scene.placements.len());
    let motion = SceneMotionAsset::from_scene_glb(&document, scene);
    motion.tracks.as_ref().unwrap();
    (origins, motion)
}

#[test]
#[ignore = "需要 FEATHRISE_TEST_SCENES 原场景根目录和 FEATHRISE_BLENDER_RESULT 会话结果目录"]
fn actual_scene_roundtrip_keeps_membership_and_motion() {
    let source = env::var_os("FEATHRISE_TEST_SCENES").unwrap();
    let folder = env::var_os("FEATHRISE_BLENDER_RESULT").unwrap();
    let (mut scenes, mut objects, mut tracks, mut materials) = (0, 0, 0, 0);
    for entry in fs::read_dir(&source).unwrap() {
        let entry = entry.unwrap();
        let original = entry.path().join("scene.glb");
        if !original.is_file() { continue; }
        let saved = Path::new(&folder).join(entry.file_name()).join("scene.glb");
        let (from, before) = load(&original);
        let (to, after) = load(&saved);
        assert_eq!(from, to, "摆放成员或基础变换变化，文件为 {saved:?}");
        assert_eq!(before.clips.clips().len(), after.clips.clips().len());
        scenes += 1;
        objects += from.len();
        for (old, new) in before.clips.clips().iter().zip(after.clips.clips()) {
            assert_eq!((&old.id, old.duration, old.playback), (&new.id, new.duration, new.playback));
            assert_eq!((&old.name, old.auto_play), (&new.name, new.auto_play));
            assert_eq!(old.regions.len(), new.regions.len());
            for (a, b) in old.regions.iter().zip(&new.regions) {
                assert_eq!((a.center, a.half_extents, a.enter, a.exit), (b.center, b.half_extents, b.enter, b.exit));
            }
            assert_eq!(old.placements().count(), new.placements().count());
            for id in old.placements() {
                let (a, b) = (old.track(id).unwrap(), new.track(id).unwrap());
                tracks += 1;
                materials += usize::from(a.has_material());
                assert_eq!(a.has_material(), b.has_material());
                // 采完整片段和精确尾键。原先固定两秒会漏掉长动作的后半段。
                for frame in 0..=480 {
                    let seconds = old.duration * (frame as f64 / 480.0);
                    assert_eq!(a.sample_transform(seconds, from[id]), b.sample_transform(seconds, to[id]));
                    assert_eq!(a.sample_material(seconds), b.sample_material(seconds));
                }
            }
        }
    }
    assert!(scenes > 0 && objects > 0 && tracks > 0 && materials > 0);
    println!("{scenes} 个场景，{objects} 个摆放，{tracks} 条对象轨道，其中 {materials} 条含材质键，每条 481 个采样");
}
