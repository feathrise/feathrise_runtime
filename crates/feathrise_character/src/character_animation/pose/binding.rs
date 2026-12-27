//! 仅在已采用图的实例或布局变化时重建映射。文件根是 GLB 实例的真实父空间，不能把角色根当作文件根。
use super::PoseRig;
use std::collections::HashMap;
use bevy::{ecs::system::SystemParam, prelude::*};
use crate::{humanoid::retarget::Skeleton, rig::RigLayout};

/// 只索引实际提供布局的放置实体。不同实例可以共享同一骨架，移除一份不能误删其余实例。
#[derive(Default)]
struct LayoutSources {
    placements: HashMap<Entity, usize>,
    counts: HashMap<usize, usize>,
}

impl LayoutSources {
    fn remove(&mut self, entity: Entity) {
        if let Some(token) = self.placements.remove(&entity) {
            let count = self.counts.get_mut(&token).unwrap();
            *count -= 1;
            if *count == 0 { self.counts.remove(&token); }
        }
    }
}

#[derive(SystemParam)]
pub(in crate::character_animation) struct Bindings<'w, 's> {
    layouts: Query<'w, 's, Ref<'static, RigLayout>>,
    changed: Query<'w, 's, (Entity, &'static RigLayout), Changed<RigLayout>>,
    removed: RemovedComponents<'w, 's, RigLayout>,
    sources: Local<'s, LayoutSources>,
    parents: Query<'w, 's, &'static ChildOf>,
    current: Query<'w, 's, &'static mut PoseRig>,
    instances: Query<'w, 's, &'static bevy::world_serialization::WorldInstance>,
}

impl Bindings<'_, '_> {
    pub(in crate::character_animation) fn refresh(&mut self) {
        for id in self.removed.read() { self.sources.remove(id); }
        for (id, layout) in &self.changed {
            self.sources.remove(id);
            let token = layout.source.plan.skeleton().asset_token();
            self.sources.placements.insert(id, token);
            *self.sources.counts.entry(token).or_default() += 1;
        }
        // 整个采样集合暂停多帧后，移除通知可能已过期。仅在数量异常时清理失效的布局索引。
        if self.sources.placements.len() > self.layouts.iter().len() {
            let stale: Vec<_> = self.sources.placements.keys().copied()
                .filter(|&id| !self.layouts.contains(id)).collect();
            for id in stale { self.sources.remove(id); }
        }
    }

    pub(in crate::character_animation) fn adopt(
        &mut self, commands: &mut Commands, actor: Entity, player: Entity, skeleton: Option<&Skeleton>,
    ) {
        let mut old = self.current.get_mut(actor).ok();
        if old.as_ref().is_some_and(|rig| rig.managed.is_none()) { return; }
        // 其他角色的约束不能让本模型每帧查询父链。仅有同源布局时才查它是否挂在当前播放器之上。
        let layout = skeleton.filter(|s| self.sources.counts.contains_key(&s.asset_token())).and_then(|skeleton| {
            self.parents.iter_ancestors(player).find_map(|placement| {
                let layout = self.layouts.get(placement).ok()?;
                layout.source.plan.skeleton().same_asset(skeleton).then_some((placement, layout))
            })
        });
        if let Some((placement, layout)) = layout {
            // 嵌套实例可能仅替换最外层。稳定帧只核对该播放器的父链，不重新捕获关节子树。
            let instances = || std::iter::once(player).chain(self.parents.iter_ancestors(player)).filter_map(|id| {
                self.instances.get(id).ok().map(|instance| (id, **instance))
            });
            // 动作图不是骨架身份。同一实例仅换图，不重新创建输入、暂停状态和求解历史。
            let tick = Some(layout.last_changed());
            if let Some(rig) = old.as_mut()
                && rig.managed == Some(player) && rig.placement == placement
                && rig.instances.iter().copied().eq(instances())
                && std::sync::Arc::ptr_eq(rig.pose.plan(), &layout.source.plan)
            {
                // 停播中的角色会跳过本系统若干帧，必须按本角色上次实际核对的布局判断。
                if rig.layout_tick == tick { return; }
                if rig.nodes.iter().map(|&(_, joint, _)| joint).eq(layout.nodes.iter().copied()) {
                    rig.layout_tick = tick;
                    return;
                }
            }
            let nodes = layout.source.plan.required().zip(layout.nodes.iter().copied());
            match PoseRig::from_source(&layout.source, placement, nodes) {
                Ok(mut rig) => {
                    rig.managed = Some(player);
                    rig.layout_tick = tick;
                    rig.instances.extend(instances());
                    commands.entity(actor).insert(rig);
                    return;
                }
                Err(error) => warn!("角色 {actor:?} 约束绑定失败：{error}"),
            }
        }
        // 换成无约束资产或来源代次不再匹配时，禁止复用上个模型的历史和实体号。
        if old.is_some() { commands.entity(actor).remove::<PoseRig>(); }
    }
}
