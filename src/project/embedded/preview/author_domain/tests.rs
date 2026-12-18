//! 各局部预览域在提交到运行时之前共用场景身份校验。
use super::*;
use feathrise_scene_content::embedded_author_preview::encode;

#[test]
fn author_domain_rejects_wrong_scene_before_any_runtime_write() {
    let map = SceneId::parse("MAP-live-height").unwrap();
    let wrong = SceneId::parse("MAP-other").unwrap();
    let bytes = encode(&AuthorPreview::Height {
        scene_id: map.clone(),
        terrain_id: None,
        revision: 1,
        reset: true,
        tiles: Vec::new(),
    })
    .unwrap();
    assert!(prepare(AUTHOR_PREVIEW_FORMAT, &bytes, &map).is_ok());
    assert!(prepare(AUTHOR_PREVIEW_FORMAT, &bytes, &wrong).is_err());
}
