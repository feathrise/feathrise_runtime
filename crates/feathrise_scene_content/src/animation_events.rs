//! GLB 动画通知使用片段局部秒数。角色控制器和时间轴共用同一套校验。

use bevy::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::HashMap, sync::Arc};

/// 保存在每个 animations[i].extras 下，不占用 glTF 变换通道。
pub const EVENT_KEY: &str = "feathriseEvents";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AnimationEventMarker {
    pub name: String,
    pub start: f32,
    /// 缺省为单点；区间的起点包含在内，终点不包含在内。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<f32>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub params: Value,
}

pub fn validate_events(events: &[AnimationEventMarker], duration: f32) -> Result<(), String> {
    if !duration.is_finite() || duration < 0.0 {
        return Err("动画时长无效".into());
    }
    for (index, event) in events.iter().enumerate() {
        if event.name.trim().is_empty() {
            return Err(format!("第 {} 个动画事件缺少名称", index + 1));
        }
        if !(0.0..=duration).contains(&event.start)
            || event.end.is_some_and(|end| !(end > event.start && end <= duration))
        {
            return Err(format!("事件「{}」时间应在 0 到 {duration} 秒之间，区间结束须晚于起点", event.name));
        }
    }
    Ok(())
}

pub fn read_events(animation: &Value, duration: f32) -> Result<Vec<AnimationEventMarker>, String> {
    from_extras(&animation["extras"], duration)
}

pub(crate) fn from_extras(extras: &Value, duration: f32) -> Result<Vec<AnimationEventMarker>, String> {
    let Some(markers) = extras.get(EVENT_KEY) else { return Ok(Vec::new()); };
    let events = Vec::<AnimationEventMarker>::deserialize(markers)
        .map_err(|error| format!("动画事件格式无效：{error}"))?;
    validate_events(&events, duration)?;
    Ok(events)
}

/// 同一份 GLB 中各源场景共享事件索引，实例无需复制。只从已采用的源资产读取，
/// 避免另行请求子标签使加载器重载角色本体，导致预览反复换代。
#[derive(Component, Clone, Default)]
#[component(clone_behavior = Ignore)]
pub struct AnimationEventTracks {
    pub(crate) clips: Arc<HashMap<String, Result<Arc<[AnimationEventMarker]>, String>>>,
}

impl AnimationEventTracks {
    pub fn from_asset(asset: &bevy::world_serialization::WorldAsset) -> Option<&Self> {
        asset.world.try_query::<&Self>()?.single(&asset.world).ok()
    }

    /// 只有所选片段出错才拒绝该候选；未使用的片段仍可由作者单独修复。
    pub fn clip(&self, name: &str) -> Result<Option<Arc<[AnimationEventMarker]>>, String> {
        self.clips.get(name).cloned().transpose()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn animation_events_round_trip_and_validate() {
        let markers = json!([{"start":0.125,"end":1.0,"name":"拖尾","params":{"effect":7}},
                             {"start":0.0,"name":"音效"}]);
        let events = read_events(&json!({"extras":{EVENT_KEY:markers}}), 1.0).unwrap();
        assert_eq!(serde_json::to_value(&events).unwrap(), markers);
        assert!(read_events(&json!({"extras":{"other":1}}), 1.0).unwrap().is_empty());
        for marker in [json!({"name":" ","start":0}), json!({"name":"命中","start":1.1}),
                       json!({"name":"命中","start":0.5,"end":0.5}), json!({"name":"命中","start":0,"end":2})] {
            assert!(read_events(&json!({"extras":{EVENT_KEY:[marker]}}), 1.0).is_err());
        }
    }
}
