//! 真实 Bevy 剪辑的输入与输出适配。关节判定、父链折叠和静置校正由作者端共用的映射完成。

pub use feathrise_scene_content::humanoid::retarget::*;

use bevy::{
    animation::{AnimationTargetId, VariableCurve, animated_field, animation_curves::EvaluatorId},
    prelude::*,
    reflect::{TypeInfo, Typed},
};
use std::{any::TypeId, collections::HashMap, sync::Arc};

#[cfg(test)]
pub(crate) mod tests;
mod fields;
pub use fields::{BaseGraphClips, DrivenFields};

fn record_tracks(tracks: &mut Vec<Track>, node: usize, curves: &[VariableCurve]) -> Option<usize> {
    let mut rotation = None;
    for (slot, curve) in curves.iter().enumerate() {
        let property = property(curve);
        if property == Property::Rotation { rotation = Some(slot); }
        tracks.push(Track { node, property });
    }
    rotation
}

/// 控制器复用原句柄时也走公共轨道校验，不能仅因道具节点的目标 ID 命中就认作角色动作。
pub(crate) fn validate_native_clip(clip: &AnimationClip, rig: &Skeleton) -> Result<(), String> {
    let mut tracks = Vec::new();
    for (id, curves) in clip.curves().iter() {
        let _ = record_tracks(&mut tracks, rig.node_for_target(*id)?, curves);
    }
    resolve_clip(rig, rig, &tracks, false).map(|_| ())
}

/// 由控制器、作者预览及游戏动画图的准备任务调用。只消费当前候选，失败时不会发布半张图。
pub fn adapt_clip(
    clip: AnimationClip,
    source: &Skeleton,
    target: &Skeleton,
    targets: &[(Vec<String>, AnimationTargetId)],
    partial_bones: bool,
) -> Result<AnimationClip, String> {
    Ok(adapt_graph_clip(clip, source, target, targets, partial_bones)?.0)
}

/// 组图时同时交付转换后实际写入的字段。独立试播不需要收集跨片段信息。
pub fn adapt_graph_clip(
    clip: AnimationClip,
    source: &Skeleton,
    target: &Skeleton,
    targets: &[(Vec<String>, AnimationTargetId)],
    partial_bones: bool,
) -> Result<(AnimationClip, DrivenFields), String> {
    adapt(clip, source, target, targets, partial_bones, None)
}

pub(crate) fn adapt(
    mut clip: AnimationClip, source: &Skeleton, target: &Skeleton,
    targets: &[(Vec<String>, AnimationTargetId)], partial_bones: bool,
    additive: Option<&mut Option<AnimationClip>>,
) -> Result<(AnimationClip, DrivenFields), String> {
    let mut fields = DrivenFields::default();
    let mut fill = Vec::new();
    let mut channels = HashMap::new();
    let mut tracks = Vec::new();
    let mut rotation_slots = HashMap::new();
    for (id, curves) in clip.curves_mut().drain() {
        let node = source.node_for_target(id)?;
        if let Some(slot) = record_tracks(&mut tracks, node, &curves) {
            rotation_slots.insert(node, slot);
        }
        if channels.insert(node, curves).is_some() {
            return Err(format!("动作节点「{}」有多个目标路径", source.nodes()[node].name));
        }
    }
    let plan = resolve_clip(source, target, &tracks, partial_bones)?;
    let mut paths = HashMap::new();
    let mut available = HashMap::new();
    for (path, id) in targets {
        paths.entry(path.as_slice()).and_modify(|slot| *slot = None).or_insert(Some(*id));
        // 两个实体即使路径不同，也不能让同一 ID 接收两次赋值或顺带驱动无关实体。
        available.entry(*id).and_modify(|unique| *unique = false).or_insert(true);
    }
    let mut bind = |node: usize| {
        let path = target.path(node);
        // 实例从 AnimationPlayer 开始命名，文件路径可能还包含其上层静置包装。
        let mut hits = (0..path.len()).filter_map(|start| paths.get(&path[start..]));
        let id = hits.next().copied().flatten().ok_or_else(|| {
            format!("当前播放器找不到唯一的动画目标「{}」", path.join("/"))
        })?;
        if hits.next().is_some() || available.remove(&id) != Some(true) {
            return Err(format!("多个关节对应同一动画目标「{}」", path.join("/")));
        }
        Ok(id)
    };
    let restore = match plan {
        ClipPlan::Direct { pairs, rotation_only, rest_helpers } => {
            // 同源或严格兼容才保留原平移和缩放。旧动作只换外包装时沿用骨长保护。
            for (from, to) in pairs {
                let id = bind(to)?;
                if let Some(mut curves) = channels.remove(&from) {
                    if !rotation_only {
                        clip.curves_mut().insert(id, curves);
                    } else if let Some(slot) = rotation_slots.remove(&from) {
                        clip.add_variable_curve_to_target(id, curves.swap_remove(slot));
                    }
                }
                if !source.same_asset(target) {
                    fields.record(&clip, id, to);
                    fill.push((id, to, None));
                }
            }
            rest_helpers
        }
        ClipPlan::Mapped(mapping) => {
            // 先移走整个源剪辑的曲线，避免目标恰好同名时外层位移或未映射的轨道漏写到模型。
            let contributors = mapping.pairs().iter()
                .flat_map(|pair| pair.bridges.iter().copied().chain([pair.source]));
            let rotations: HashMap<_, _> = contributors.filter_map(|node| {
                let index = rotation_slots.remove(&node)?;
                Some((node, Arc::new(channels.remove(&node)?.swap_remove(index))))
            }).collect();
            for pair in mapping.pairs() {
                let id = bind(pair.target)?;
                let field = animated_field!(Transform::rotation);
                if rotations.contains_key(&pair.source)
                    || pair.bridges.iter().any(|node| rotations.contains_key(node))
                {
                    // 准备时一次性按公共映射的求值顺序绑定，稳定帧无需按节点查找轨道。
                    let inputs = pair.bridges.iter().copied().chain([pair.source]).map(|node| {
                        (source.local()[node].rotation, rotations.get(&node).cloned())
                    }).collect();
                    let curve = MappedRotation { pair: pair.clone(), inputs };
                    clip.add_curve_to_target(id, AnimatableCurve::new(field, curve));
                    fields.record(&clip, id, pair.target);
                    fill.push((id, pair.target, None));
                } else {
                    // A/T 姿势校正也可能改变无键关节。仅普通混合需要这个绝对姿势。
                    let rotation = pair.rotation(|node| source.local()[node].rotation);
                    fill.push((id, pair.target, Some(rotation)));
                }
            }
            mapping.rest_helpers
        }
    };
    // 同源动作可能转动过包装根或内部辅助骨。跨文件的两种路径都按目标自己的静置 TRS 复位。
    for node in restore {
        fill.push((bind(node)?, node, None));
    }
    // 加法层只取真实输入。所有绝对姿势补偿都在分流之后追加，包括未打键的静置旋转。
    if let Some(additive) = additive {
        *additive = Some(clip.clone());
    }
    for (id, node, rotation) in fill {
        if let Some(rotation) = rotation {
            clip.add_curve_to_target(id, AnimatableCurve::new(
                animated_field!(Transform::rotation), ConstantCurve::new(Interval::EVERYWHERE, rotation),
            ));
            let rest = target.local()[node].rotation;
            if !rotation.abs_diff_eq(rest, 1e-6) && !rotation.abs_diff_eq(-rest, 1e-6) {
                fields.record(&clip, id, node);
            }
        }
        fields::restore_embedded(&mut clip, id, target, node);
    }
    Ok((clip, fields))
}

/// 保留 Bevy 已读取的原曲线。跨多个子骨复用同一条辅助轨，不把 STEP 或三次曲线离散化。
#[derive(Clone, Debug, Reflect)]
#[reflect(opaque)]
#[reflect(Clone)]
struct MappedRotation {
    pair: MappedJoint,
    inputs: Vec<(Quat, Option<Arc<VariableCurve>>)>,
}

impl Curve<Quat> for MappedRotation {
    fn domain(&self) -> Interval {
        // 外层保留原片段长度，每个分量仍按自己的首末键夹取。
        Interval::EVERYWHERE
    }

    fn sample_unchecked(&self, time: f32) -> Quat {
        let mut inputs = self.inputs.iter();
        self.pair.rotation(|_| {
            let (rest, curve) = inputs.next().expect("每条辅助骨与自身各冻结一项");
            let Some(curve) = curve else { return *rest; };
            let Ok(value) = curve.0.sample_clamped(time).downcast::<Quat>() else { return *rest; };
            if value.is_finite() && value.length_squared() > 1e-12 {
                value.normalize()
            } else {
                *rest
            }
        })
    }
}

fn property(curve: &VariableCurve) -> Property {
    let EvaluatorId::ComponentField(field) = curve.0.evaluator_id() else {
        return Property::Other;
    };
    if **field == transform_field_id("rotation") {
        Property::Rotation
    } else if **field == transform_field_id("translation") {
        Property::Translation
    } else if **field == transform_field_id("scale") {
        Property::Scale
    } else {
        Property::Other
    }
}

pub(crate) fn transform_field_id(name: &str) -> (TypeId, usize) {
    let TypeInfo::Struct(info) = Transform::type_info() else {
        unreachable!("Transform is expected to be a reflected struct");
    };
    (
        TypeId::of::<Transform>(),
        info.index_of(name)
            .expect("Transform animation field should exist"),
    )
}
