//! Bevy 不写本段缺失的字段。只在组图任务中收集实际转移的轨道，不能用全骨架静置姿势覆盖别的层。
use super::{AnimationTargetId, Property, animated_field, property};
use bevy::prelude::*;
use std::{collections::{BTreeMap, HashMap}, sync::Arc};

#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
struct Fields {
    translation: bool,
    rotation: bool,
    scale: bool,
}

impl Fields {
    fn read(clip: &AnimationClip, id: AnimationTargetId) -> Self {
        let mut fields = Self::default();
        for curve in clip.curves().get(&id).into_iter().flatten() {
            match property(curve) {
                Property::Translation => fields.translation = true,
                Property::Rotation => fields.rotation = true,
                Property::Scale => fields.scale = true,
                Property::Other => {}
            }
        }
        fields
    }

    fn missing(self, present: Self) -> bool {
        (self.translation && !present.translation) || (self.rotation && !present.rotation)
            || (self.scale && !present.scale)
    }

    fn restore(self, clip: &mut AnimationClip, id: AnimationTargetId, rest: &Transform) -> bool {
        let present = Self::read(clip, id);
        let mut changed = false;
        if self.rotation && !present.rotation {
            clip.add_curve_to_target(id, AnimatableCurve::new(
                animated_field!(Transform::rotation), ConstantCurve::new(Interval::EVERYWHERE, rest.rotation),
            ));
            changed = true;
        }
        if self.translation && !present.translation {
            clip.add_curve_to_target(id, AnimatableCurve::new(
                animated_field!(Transform::translation), ConstantCurve::new(Interval::EVERYWHERE, rest.translation),
            ));
            changed = true;
        }
        if self.scale && !present.scale {
            clip.add_curve_to_target(id, AnimatableCurve::new(
                animated_field!(Transform::scale), ConstantCurve::new(Interval::EVERYWHERE, rest.scale),
            ));
            changed = true;
        }
        changed
    }
}

pub(super) fn restore_embedded(clip: &mut AnimationClip, id: AnimationTargetId, target: &super::Skeleton, node: usize) {
    let (translation, scale) = target.animated_fields(node);
    let rotation = target.nodes()[node].animated_rotation;
    Fields { translation, rotation, scale }.restore(clip, id, &target.local()[node]);
}

/// 只在同一份目标骨架、同一组真实播放器路径之间合并。键使用重定向后的 ID，而非来源骨名。
#[derive(Clone, Debug, Default, Hash, PartialEq, Eq)]
pub struct DrivenFields(BTreeMap<AnimationTargetId, (usize, Fields)>);

impl DrivenFields {
    pub fn is_empty(&self) -> bool { self.0.is_empty() }

    pub(super) fn record(&mut self, clip: &AnimationClip, id: AnimationTargetId, node: usize) {
        let fields = Fields::read(clip, id);
        if fields != Fields::default() { self.0.insert(id, (node, fields)); }
    }

    pub fn include(&mut self, other: &Self, allowed: impl Fn(AnimationTargetId) -> bool) {
        for (&id, &(node, fields)) in &other.0 {
            if !allowed(id) { continue; }
            let (_, out) = self.0.entry(id).or_insert((node, Fields::default()));
            out.rotation |= fields.rotation;
            out.translation |= fields.translation;
            out.scale |= fields.scale;
        }
    }

    /// 补到待发布的副本。原轨、时长和事件保留，返回 false 时仍可直接使用原句柄。
    pub fn complete(&self, clip: &mut AnimationClip, target: &super::Skeleton,
        allowed: impl Fn(AnimationTargetId) -> bool) -> bool {
        let mut changed = false;
        for (&id, &(node, fields)) in &self.0 {
            if allowed(id) && let Some(rest) = target.local().get(node) {
                changed |= fields.restore(clip, id, rest);
            }
        }
        changed
    }

    /// 基图的各槽已在宿主组图时覆盖自身全集。只有控制器引入新字段时才可能需要重做其副本。
    pub(crate) fn extends(&self, covered: &Self) -> bool {
        self.0.iter().any(|(id, (_, fields))| {
            covered.0.get(id).is_none_or(|(_, known)| fields.missing(*known))
        })
    }

    /// 仅后台组图时检查。没有缺失字段时既不复制曲线，也不分配新句柄。
    pub fn completed_copy(&self, clip: &AnimationClip, target: &super::Skeleton) -> Option<AnimationClip> {
        if !self.0.iter().any(|(&id, &(_, fields))| fields.missing(Fields::read(clip, id))) {
            return None;
        }
        let mut copy = clip.clone();
        self.complete(&mut copy, target, |_| true).then_some(copy)
    }
}

/// 技能基图与控制器的普通节点共用一套补偿规则，只在同图同骨架的后台候选中借用首次转换结果。
#[derive(Component, Clone)]
pub struct BaseGraphClips {
    // 控制器采样会把播放器当前句柄换回派生图。保留装配器实际发布的基图，直至技能冻结结束。
    pub graph: Handle<AnimationGraph>,
    /// 只有宿主知道独立技能的真实来源。原节点号对应补轨前的基图片段，防止同句柄重载后误认新节点。
    pub baked: Arc<HashMap<AnimationNodeIndex, AssetId<AnimationClip>>>,
    pub rig: Arc<crate::character_animation::ControllerRig>,
    pub driven: Arc<DrivenFields>,
    pub clips: Arc<HashMap<AssetId<AnimationClip>, Arc<AnimationClip>>>,
}
