//! 从外部调用场景作者门面与独立实现，核对函数身份、跨库写项和失败后的正式文件。

use feathrise_scene_content::{self as content, authoring_transaction as legacy};
use feathrise_scene_data as data;
use feathrise_scene_glb as glb;
use feathrise_scene_save::authoring_transaction as save;
use std::{fs, path::Path};

#[test]
fn legacy_exports_are_the_same_glb_and_save_functions() {
    // 每个函数项具有独立类型。借用原项直接核对，避免转成同签名的函数指针后放过重复实现。
    fn same<T>(_: &T, _: &T) {}
    type Check = fn(usize, &Path) -> Result<(), String>;

    same(&content::read_scene_author_mesh_node, &glb::read_scene_author_mesh_node);
    same(&content::read_scene_placements, &glb::read_scene_placements);
    same(&content::rebind_scene_animation_geometry_hash, &glb::rebind_scene_animation_geometry_hash);
    same(&content::rebind_scene_native_geometry_hash, &glb::rebind_scene_native_geometry_hash);
    same(&content::replace_scene_author_mesh, &glb::replace_scene_author_mesh);
    same(&content::replace_scene_author_placements, &glb::replace_scene_author_placements);
    same(&content::scene_node_has_valid_author_recipe, &glb::scene_node_has_valid_author_recipe);
    same(&content::verify_scene_author_geometry_preserved, &glb::verify_scene_author_geometry_preserved);
    same(&content::write_scene_placements_glb, &glb::write_scene_placements_glb);
    same(&legacy::commit_owned_files, &save::commit_owned_files);
    same(&legacy::commit_prepared_writes, &save::commit_prepared_writes);
    same(&legacy::commit_prepared_writes_checked::<Check>, &save::commit_prepared_writes_checked::<Check>);
    same(&legacy::commit_with_replace_hook::<Check>, &save::commit_with_replace_hook::<Check>);
    same(&legacy::encode_json_bytes::<content::SceneId>, &save::encode_json_bytes::<data::SceneId>);
}

#[test]
fn both_legacy_globs_resolve_sparse_save_methods() {
    // 两个作用域独立解析旧调用，防止根入口提前引入扩展 trait，掩盖子模块漏导。
    {
        use feathrise_scene_content::*;
        let _: fn(&mut SparseHeightDocument) -> Result<(), String> = SparseHeightDocument::save_dirty;
        let _: fn(&mut SparseTerrainAuthorSession) -> Result<usize, String> = SparseTerrainAuthorSession::save_dirty;
    }
    {
        use feathrise_scene_content::sparse_height::*;
        let _: fn(&mut SparseHeightDocument) -> Result<(), String> = SparseHeightDocument::save_dirty;
        let _: fn(&mut SparseTerrainAuthorSession) -> Result<usize, String> = SparseTerrainAuthorSession::save_dirty;
    }
}

#[test]
fn glb_stage_failure_and_late_rejection_preserve_both_author_files() {
    const ASSET: &str = "scenes/test-author/scene.glb";
    let scene: content::ScenePlacementsAsset = serde_json::from_value(serde_json::json!({
        "schema_version": content::SCENE_SCHEMA_VERSION, "scene_id": "test-author",
        "placements": [{
            "id": "block", "translation": [0, 0, 0], "yaw_degrees": 0, "scale": [1, 1, 1],
            "asset_target": {"kind": "cuboid", "size_mm": [1000, 1000, 1000],
                "color_srgb": [110, 130, 150], "roughness_milli": 750, "collision": true}
        }]
    }))
    .unwrap();
    let original = content::write_scene_placements_glb(&scene, ASSET, None).unwrap();
    let mut draft: data::ScenePlacementsAsset = glb::read_scene_placements(&original, ASSET).unwrap();
    draft.placements[0].translation[0] = 3.0;

    let root = std::env::temp_dir().join(format!("feathrise-content-author-{}", std::process::id()));
    fs::create_dir(&root).unwrap(); // 独占新目录，已有目录及其内容一概不动。
    let model = root.join("scene.glb");
    let index = root.join("placements.json");
    let previous = save::encode_json_bytes(&index, &scene).unwrap();
    legacy::commit_owned_files(vec![(model.clone(), original.clone()), (index.clone(), previous.clone())]).unwrap();
    let unchanged = || {
        assert_eq!(fs::read(&model).unwrap(), original);
        assert_eq!(fs::read(&index).unwrap(), previous);
        assert_eq!(fs::read_dir(&root).unwrap().count(), 2);
    };

    // 第一份已写入临时文件，第二份的 GLB 旧版本被截断，整批不得开始发布。
    let invalid = &original[..4];
    let expected = content::read_scene_placements(invalid, ASSET).unwrap_err();
    let early = legacy::commit_prepared_writes(vec![
        save::PreparedWrite::json(index.clone(), &draft),
        save::PreparedWrite::deferred(model.clone(), || glb::write_scene_placements_glb(&draft, ASSET, Some(invalid))),
    ])
    .unwrap_err();
    assert!(early.message().contains(expected.as_str()));
    assert!(early.rollback_targets().is_empty() && early.rollback_complete());
    unchanged();

    // 另一次在第一份新 GLB 已可从正式路径读取、第二份尚未替换时拒绝提交。
    let writes: Vec<data::authoring_transaction::PreparedWrite<'_>> = vec![
        legacy::PreparedWrite::deferred(model.clone(), || {
            glb::replace_scene_author_placements(&original, ASSET, &draft)?.ok_or("未生成修改".into())
        }),
        // 旧入口用不同大小写引用同批 GLB。派生必须读到前一项的新临时文件，不能退回正式旧文件。
        legacy::PreparedWrite::from_staged_file(index.clone(), root.join("Scene.glb"), |source, output| {
            let staged = glb::read_scene_placements(&fs::read(source).unwrap(), ASSET)?;
            assert_eq!(staged.placements, draft.placements);
            assert_eq!(fs::read(&model).unwrap(), original);
            fs::write(output, save::encode_json_bytes(&index, &staged)?).map_err(|e| e.to_string())
        }),
    ];
    let late: legacy::TransactionFailure = save::commit_prepared_writes_checked(writes, |n, target| {
        if n == 2 {
            assert_eq!(target, index.as_path());
            let published = content::read_scene_placements(&fs::read(&model).unwrap(), ASSET)?;
            assert_eq!(published.placements, draft.placements);
            assert_eq!(fs::read(&index).unwrap(), previous);
            return Err("拒绝第二项".into());
        }
        Ok(())
    })
    .unwrap_err();
    assert!(late.message().contains("拒绝第二项"));
    assert!(late.rollback_complete());
    assert_eq!(late.rollback_targets(), std::slice::from_ref(&model));
    unchanged();
    fs::remove_file(model).unwrap();
    fs::remove_file(index).unwrap();
    fs::remove_dir(root).unwrap();
}
