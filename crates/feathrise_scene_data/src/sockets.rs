//! 骨骼挂点使用 GLB 的真实子节点。角色端选父节点，武器端提供自身的握把坐标系。
use crate::humanoid::Bindings;
use bevy::{math::Affine3A, prelude::*, world_serialization::WorldInstanceReady};

pub const PREFIX: &str = "Socket_";
pub const RIGHT_HAND: &str = "Socket_RightHand";
pub const LEFT_HAND: &str = "Socket_LeftHand";
pub const WAIST: &str = "Socket_Waist";
pub const BACK: &str = "Socket_Back";
pub const SCABBARD: &str = "Socket_Scabbard";
pub const GRIP: &str = "Socket_Grip";
pub const OFF_HAND: &str = "Socket_OffHand";
pub const TIP: &str = "Socket_Tip";
pub const NAMES: &[&str] = &[RIGHT_HAND, LEFT_HAND, WAIST, BACK, SCABBARD, GRIP, OFF_HAND, TIP];

pub fn valid(name: &str) -> bool {
    name.strip_prefix(PREFIX).is_some_and(|s| !s.is_empty() && s.trim() == s && !s.chars().any(char::is_control))
}

/// 返回父节点与是否使用显式挂点。只有旧手骨配置可隐式升级，任意自定义骨名仍按原合同匹配。
pub fn resolve<T: Copy>(target: &str, body: &Bindings<T>) -> Option<(T, bool)> {
    let (socket, fallback) = match target {
        RIGHT_HAND | "RightHand" | "mixamorig:RightHand" => (RIGHT_HAND, "RightHand"),
        LEFT_HAND | "LeftHand" | "mixamorig:LeftHand" => (LEFT_HAND, "LeftHand"),
        other if valid(other) => return body.exact(other)?.map(|node| (node, true)),
        other => return body.get(other).map(|node| (node, false)),
    };
    match body.exact(socket) {
        Some(found) => found.map(|node| (node, true)),
        None => body.get(fallback).map(|node| (node, false)),
    }
}

pub fn mount<T: Copy>(target: &str, body: &Bindings<T>) -> Option<T> {
    resolve(target, body).map(|(node, _)| node)
}

/// 不能用分解 TRS 的近似结果掩盖剪切，避免换武器时出现肉眼可见的漂移。
pub fn inverse_grip(grip_from_weapon: Affine3A) -> Result<Transform, String> {
    let det = grip_from_weapon.matrix3.determinant();
    if !det.is_finite() || det == 0. || !grip_from_weapon.is_finite() {
        return Err("握把坐标系不可逆".into());
    }
    let inverse = grip_from_weapon.inverse();
    if !inverse.is_finite() { return Err("握把变换超出浮点范围".into()); }
    let (scale, rotation, translation) = inverse.to_scale_rotation_translation();
    let transform = Transform { scale, rotation: rotation.normalize(), translation };
    if !crate::wearables::rest_matches(Mat4::from(inverse), transform.to_matrix()) {
        return Err("握把的逆变换包含剪切，请检查上层非均匀缩放".into());
    }
    Ok(transform)
}

/// 挂在武器 WorldAssetRoot。无握把时恢复调用者指定的局部变换。
#[derive(Component, Clone, Copy)]
pub struct AlignGrip(pub Transform);

#[derive(Component, Clone, Copy, Default, Debug)]
pub struct WeaponSockets {
    #[entities]
    pub tip: Option<Entity>,
    #[entities]
    pub off_hand: Option<Entity>,
}

#[derive(Component, Clone, Debug)]
pub struct WeaponSocketError(pub String);

/// 在 GLB 加载线程解析静置握把。由 Bevy 在复制场景时重映射剑尖和副握把，
/// Ready 时只读本实例的场景根，避免再次扫描武器或误用别的实例实体号。
#[derive(Component, Clone, Default, Reflect)]
#[reflect(Component)]
#[type_path = "feathrise_scene_content::sockets"]
pub(crate) struct WeaponLayout {
    #[entities]
    tip: Option<Entity>,
    #[entities]
    off_hand: Option<Entity>,
    offset: Option<Transform>,
    error: Option<String>,
}

/// 预设检查登记节点下标，加载器登记源实体。三个挂点中任一重名都使整件武器的定位失效。
pub struct WeaponPoints<T> {
    grip: Option<T>,
    off_hand: Option<T>,
    tip: Option<T>,
    error: Option<String>,
}

impl<T> Default for WeaponPoints<T> {
    fn default() -> Self { Self { grip: None, off_hand: None, tip: None, error: None } }
}

impl<T: Copy> WeaponPoints<T> {
    pub fn record(&mut self, name: &str, node: T) {
        if self.error.is_some() { return; }
        let slot = match name {
            GRIP => &mut self.grip,
            OFF_HAND => &mut self.off_hand,
            TIP => &mut self.tip,
            _ => return,
        };
        if slot.replace(node).is_some() {
            self.error = Some(format!("武器挂点「{name}」重名"));
        }
    }

    /// 只有三处都无歧义，才区分显式握把与旧武器的默认偏移。
    pub fn checked_grip(&self) -> Result<Option<T>, String> {
        if let Some(error) = &self.error { return Err(error.clone()); }
        Ok(self.grip)
    }

    /// 离线试播与装配共用三处挂点的唯一性检查，不能在副握把重名时任选其一。
    pub fn checked_off_hand(&self) -> Result<Option<T>, String> {
        self.checked_grip()?;
        Ok(self.off_hand)
    }
}

impl WeaponPoints<Entity> {
    pub(crate) fn finish(self, root: Entity, world: &mut World) {
        let offset = (|| {
            let Some(mut node) = self.checked_grip()? else { return Ok(None); };
            let mut frame = Affine3A::IDENTITY;
            while node != root {
                let local = world.get::<Transform>(node).ok_or("握把缺少变换")?;
                frame = local.compute_affine() * frame;
                node = world.get::<ChildOf>(node).ok_or("握把不属于当前场景")?.parent();
            }
            inverse_grip(frame).map(Some)
        })();
        let layout = match offset {
            Ok(None) if self.tip.is_none() && self.off_hand.is_none() => return,
            Ok(offset) => WeaponLayout { tip: self.tip, off_hand: self.off_hand, offset, error: None },
            Err(error) => WeaponLayout { error: Some(error), ..default() },
        };
        world.entity_mut(root).insert(layout);
    }
}

pub(crate) fn align_ready(
    event: On<WorldInstanceReady>, mut commands: Commands,
    mut weapons: Query<(&AlignGrip, &mut Transform, Option<&Children>)>,
    layouts: Query<&WeaponLayout>,
) {
    let Ok((fallback, mut pose, children)) = weapons.get_mut(event.entity) else { return; };
    let layout = children.and_then(|nodes| nodes.iter().find_map(|node| layouts.get(node).ok()));
    let mut entity = commands.entity(event.entity);
    // 同一根热重载时从原局部值重算，旧场景的实体和偏移都不能沿用。
    *pose = fallback.0;
    if let Some(error) = layout.and_then(|v| v.error.as_ref()) {
        warn!("无法装配武器：{error}");
        entity.insert((WeaponSocketError(error.clone()), WeaponSockets::default()));
        return;
    }
    if let Some(offset) = layout.and_then(|v| v.offset) { *pose = fallback.0 * offset; }
    entity.remove::<WeaponSocketError>().insert(WeaponSockets {
        tip: layout.and_then(|v| v.tip),
        off_hand: layout.and_then(|v| v.off_hand),
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hand_socket_overrides_legacy_but_ambiguity_never_picks_one() {
        let mut body = Bindings::default();
        body.insert(1, "腕", Some("RightHand"));
        assert_eq!(resolve(RIGHT_HAND, &body), Some((1, false)));
        body.insert(2, RIGHT_HAND, None);
        assert_eq!(resolve("mixamorig:RightHand", &body), Some((2, true)));
        body.insert(3, RIGHT_HAND, None);
        assert_eq!(mount("RightHand", &body), None);
        assert_eq!(mount("腕", &body), Some(1));
        assert_eq!(mount(WAIST, &body), None);
        assert!(NAMES.iter().all(|name| valid(name)));
        assert!(!valid("Socket_  "));
    }

    #[test]
    fn plain_and_legacy_hands_share_both_socket_fallbacks() {
        for (socket, role) in [(RIGHT_HAND, "RightHand"), (LEFT_HAND, "LeftHand")] {
            let legacy = format!("mixamorig:{role}");
            for name in [role, legacy.as_str()] {
                let mut body = Bindings::default();
                body.insert(1, name, None);
                let targets = [role, legacy.as_str(), socket];
                for target in targets {
                    assert_eq!(resolve(target, &body), Some((1, false)));
                }
                body.insert(2, socket, None);
                for target in targets {
                    assert_eq!(resolve(target, &body), Some((2, true)));
                }
            }
        }
    }

    #[test]
    fn repeated_weapon_points_invalidate_the_whole_layout() {
        let mut world = World::new();
        let root = world.spawn_empty().id();
        let grip = world.spawn((Transform::from_xyz(1., 0., 0.), ChildOf(root))).id();
        let tip = world.spawn_empty().id();
        let off = world.spawn_empty().id();
        for duplicate in [None, Some(GRIP), Some(TIP), Some(OFF_HAND)] {
            let mut points = WeaponPoints::default();
            points.record(GRIP, grip);
            points.record(TIP, tip);
            points.record(OFF_HAND, off);
            if let Some(name) = duplicate { points.record(name, root); }
            points.finish(root, &mut world);
            let layout = world.get::<WeaponLayout>(root).unwrap();
            if let Some(name) = duplicate {
                assert!(layout.error.as_deref().unwrap().contains(name));
                assert!(layout.tip.is_none() && layout.off_hand.is_none() && layout.offset.is_none());
            } else {
                assert_eq!(layout.tip, Some(tip));
                assert_eq!(layout.off_hand, Some(off));
                assert_eq!(layout.offset.unwrap().translation, Vec3::NEG_X);
            }
        }
    }

    #[test]
    fn inverse_grip_rejects_shear_and_degenerate_frames() {
        let frame = |scale| Affine3A::from_scale_rotation_translation(scale, Quat::from_rotation_y(0.8), Vec3::X);
        let grip = frame(Vec3::splat(2.));
        assert!((inverse_grip(grip).unwrap().compute_affine() * grip).abs_diff_eq(Affine3A::IDENTITY, 1e-5));
        assert!(inverse_grip(frame(Vec3::ZERO)).is_err());
        assert!(inverse_grip(frame(Vec3::new(2.,1.,1.))).is_err());
    }
}
