//! 按内置网格登记地址应用动画材质。游戏运行时与作者预览共用同一个逐实例投影。

use bevy::{ecs::system::SystemParam, prelude::*};
use feathrise_scene_content::SceneMotionMaterialSample;

use super::super::components::{AnimatedBuiltinMaterial, BuiltinPlacementVisual, BuiltinPlacementVisualRoot};

/// 纯材质动画只盖住场景播放器的材质输出，物理照常运行。
#[derive(Component)]
pub struct CinematicMotionMaterialOwner;

#[derive(SystemParam)]
pub struct SceneMotionMaterialOverrides<'w, 's> {
    roots: Query<'w, 's, &'static mut BuiltinPlacementVisualRoot>,
    visuals: Query<'w, 's, (&'static ChildOf, &'static mut MeshMaterial3d<StandardMaterial>), With<BuiltinPlacementVisual>>,
    materials: Option<ResMut<'w, Assets<StandardMaterial>>>,
}

impl SceneMotionMaterialOverrides<'_, '_> {
    pub fn current(&self, root: Entity) -> SceneMotionMaterialSample {
        self.roots.get(root).ok().and_then(|registered| {
            let value = registered.1.as_deref()?;
            let (parent, visual) = self.visuals.get(registered.0).ok()?;
            (parent.parent() == root && visual.0 == value.animated).then_some(value.sampled)
        }).unwrap_or_default()
    }

    pub fn apply(&mut self, root: Entity, sample: SceneMotionMaterialSample) {
        let Ok(mut registered) = self.roots.get_mut(root) else { return; };
        if sample.is_empty() && registered.1.is_none() { return; }
        let Ok((parent, mut visual)) = self.visuals.get_mut(registered.0) else { return; };
        if parent.parent() != root { return; }
        let owned = registered.1.as_deref().filter(|value| value.animated == visual.0);
        if sample.is_empty() {
            // 归还之前先确认可视节点仍使用本实例的句柄，保留同帧采用的新材质。
            if let Some(value) = owned { visual.0 = value.source.clone(); }
            registered.1 = None;
            return;
        }
        let Some(materials) = self.materials.as_mut() else { return; };
        let source = owned.map_or(&visual.0, |value| &value.source);
        let Some(base) = materials.get(source) else { return; };
        let color = sample.color.map_or(base.base_color, |[r, g, b]| Color::srgba(r, g, b, base.base_color.alpha()));
        let roughness = sample.roughness.unwrap_or(base.perceptual_roughness);
        if let Some(value) = owned {
            if value.sampled == sample && materials.contains(&value.animated) { return; }
            if let Some(mut animated) = materials.get_mut(&value.animated) {
                animated.base_color = color;
                animated.perceptual_roughness = roughness;
                registered.1.as_mut().expect("当前可视节点持有动画材质").sampled = sample;
                return;
            }
        }
        // 首次键控只复制当前对象的一份材质。共享缓存和同源兄弟根继续引用原材质。
        let source = source.clone();
        let mut animated = materials.get(&source).expect("已核对材质句柄").clone();
        animated.base_color = color;
        animated.perceptual_roughness = roughness;
        let animated = materials.add(animated);
        visual.0 = animated.clone();
        registered.1 = Some(Box::new(AnimatedBuiltinMaterial { source, animated, sampled: sample }));
    }
}
