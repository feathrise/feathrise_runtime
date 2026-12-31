//! 作者试播、演出与正式播放器共用按实例登记的材质覆盖。只访问该实例拥有的图元。

use bevy::{ecs::system::SystemParam, prelude::*};
use feathrise_scene_content::SceneMotionMaterialSample;

use super::super::components::{
    AnimatedPlacementMaterial, BuiltinPlacementVisualRoot, PlacementDirectVisuals,
    PlacementMotionMaterial, ScenePlacementPrimitiveVisual,
};

/// 纯材质动画只盖住场景播放器的材质输出，物理照常运行。
#[derive(Component)]
pub struct CinematicMotionMaterialOwner;

#[derive(SystemParam)]
pub struct SceneMotionMaterialOverrides<'w, 's> {
    roots: Query<'w, 's, (Option<&'static BuiltinPlacementVisualRoot>, Option<&'static PlacementDirectVisuals>)>,
    visuals: Query<'w, 's, (&'static ChildOf, &'static mut MeshMaterial3d<StandardMaterial>,
        &'static mut PlacementMotionMaterial), With<ScenePlacementPrimitiveVisual>>,
    materials: Option<ResMut<'w, Assets<StandardMaterial>>>,
}

fn registered<'a>((builtin, direct): (Option<&'a BuiltinPlacementVisualRoot>, Option<&'a PlacementDirectVisuals>)) -> &'a [Entity] {
    match (builtin, direct) {
        (Some(root), None) => std::slice::from_ref(&root.0),
        (None, Some(mesh)) => &mesh.0,
        _ => &[],
    }
}

impl PlacementMotionMaterial {
    fn owned(&self, visual: &MeshMaterial3d<StandardMaterial>) -> Option<&AnimatedPlacementMaterial> {
        self.0.as_deref().filter(|value| value.animated == visual.0)
    }

    fn source<'a>(&'a self, visual: &'a MeshMaterial3d<StandardMaterial>) -> &'a Handle<StandardMaterial> {
        self.owned(visual).map_or(&visual.0, |value| &value.source)
    }
}

impl SceneMotionMaterialOverrides<'_, '_> {
    pub fn current(&self, root: Entity) -> SceneMotionMaterialSample {
        self.roots.get(root).ok().and_then(|binding| {
            let (parent, visual, state) = self.visuals.get(*registered(binding).first()?).ok()?;
            (parent.parent() == root).then_some(state.owned(visual)?.sampled)
        }).unwrap_or_default()
    }

    /// 首次插帧取首图元的原材质。不能把上一次试播结果或假定的白色当成基础值。
    pub fn base(&self, root: Entity) -> SceneMotionMaterialSample {
        self.roots.get(root).ok().and_then(|binding| {
            let (parent, visual, state) = self.visuals.get(*registered(binding).first()?).ok()?;
            let material = self.materials.as_ref()?.get(state.source(visual))?;
            let rgb = material.base_color.to_srgba();
            (parent.parent() == root).then_some(SceneMotionMaterialSample {
                color: Some([rgb.red, rgb.green, rgb.blue]),
                roughness: Some(material.perceptual_roughness),
            })
        }).unwrap_or_default()
    }

    pub fn apply(&mut self, root: Entity, sample: SceneMotionMaterialSample) {
        let Ok(binding) = self.roots.get(root) else { return; };
        let ids = registered(binding);
        if sample.is_empty() {
            // 单独归还仍由本实例持有的句柄。被重挂的图元、外部替换的新材质保持原样。
            for &entity in ids {
                let Ok((parent, mut visual, mut state)) = self.visuals.get_mut(entity) else { continue; };
                if parent.parent() != root || state.0.is_none() { continue; }
                if let Some(value) = state.owned(&visual) { visual.0 = value.source.clone(); }
                state.0 = None;
            }
            return;
        }
        let Some(materials) = self.materials.as_mut() else { return; };
        // 整组核对后再应用，防止来源换代或图元尚未就绪时只有部分面变色。
        if !ids.iter().all(|&entity| self.visuals.get(entity).is_ok_and(|(parent, visual, state)|
            parent.parent() == root && materials.contains(state.source(visual)))) { return; }
        for &entity in ids {
            let (_, mut visual, mut state) = self.visuals.get_mut(entity).expect("已核对图元目录");
            let owned = state.owned(&visual);
            if owned.is_some_and(|value| value.sampled == sample && materials.contains(&value.animated)) { continue; }
            let source = state.source(&visual);
            let base = materials.get(source).expect("已核对原材质");
            let color = sample.color.map_or(base.base_color, |[r, g, b]| Color::srgba(r, g, b, base.base_color.alpha()));
            let roughness = sample.roughness.unwrap_or(base.perceptual_roughness);
            if let Some(value) = owned && let Some(mut animated) = materials.get_mut(&value.animated) {
                animated.base_color = color;
                animated.perceptual_roughness = roughness;
                state.0.as_mut().unwrap().sampled = sample;
                continue;
            }
            // 只在首次键控时复制图元的原材质，保留纹理、透明度及未动画属性，不改写共享资产。
            let source = source.clone();
            let mut animated = materials.get(&source).expect("已核对原材质").clone();
            animated.base_color = color;
            animated.perceptual_roughness = roughness;
            let animated = materials.add(animated);
            visual.0 = animated.clone();
            state.0 = Some(Box::new(AnimatedPlacementMaterial { source, animated, sampled: sample }));
        }
    }
}
