//! 场景保存与摆放加载共享同一份重建请求。
use bevy::prelude::Message;
use feathrise_scene_content::SceneId;

/// 请求当前场景用现有正式`ScenePlacementsAsset`重新建立一次隐藏候选。
///
/// 【功能设计】保存交接失败后的原样重试不能为了制造`Modified`而重写未变化资产；
/// 编辑器改为发送本消息，运行时仍走同一完整校验、隐藏候选和原子替换链路。
#[derive(Message, Clone, Debug)]
pub struct ScenePlacementRebuildRequest {
    pub scene_id: SceneId,
}
