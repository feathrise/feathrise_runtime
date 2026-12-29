//! 单位质量的阻尼弹簧。速度与位置使用模型世界坐标，避免父骨运动被重复计入。
mod contact;
use super::{BodyCollider, Clock, RigKind};
use bevy::{math::DMat4, prelude::{Mat4, Vec3}};
use contact::Body;
use std::collections::HashMap;

#[derive(Debug, Default)]
pub(super) struct Springs {
    springs: HashMap<usize, Spring>,
    bodies: Vec<Body>,
    model_to_world: Mat4,
    rebase: Option<DMat4>,
}

#[derive(Clone, Copy, Debug)]
struct Spring {
    position: Vec3,
    velocity: Vec3,
}

impl Springs {
    pub(super) fn clear(&mut self) {
        self.springs.clear();
        self.bodies.clear();
        self.rebase = None;
    }

    /// 只在首条真实生效的弹簧采集一次。父链与握把均已求值，不能再读取上一帧的全局变换。
    pub(super) fn sample(
        &mut self, previous: &Self, clock: Clock, model: Mat4, shapes: &[BodyCollider], world: &[Mat4],
    ) -> Result<(), String> {
        if !self.springs.is_empty() { return Ok(()); }
        if !model.is_finite() || model.determinant() == 0. {
            return Err("弹簧的模型外部变换不可逆".into());
        }
        self.model_to_world = model;
        let dt = match clock { Clock::Advance(dt) => dt, _ => 0. };
        if dt > 0. && !previous.springs.is_empty() && previous.model_to_world != model {
            // 只抵消模型外的实例放置。模型内根骨的动画已经包含在工作姿势中。
            self.rebase = Some(model.as_dmat4().inverse() * previous.model_to_world.as_dmat4());
        }
        self.bodies.reserve(shapes.len());
        for (i, &shape) in shapes.iter().enumerate() {
            self.bodies.push(Body::sample(shape, world, previous.bodies.get(i), dt, self.rebase.as_ref())?);
        }
        Ok(())
    }

    pub(super) fn follow(
        &mut self,
        previous: &Self,
        row: usize,
        kind: RigKind,
        goal: Vec3,
        clock: Clock,
        fk: Vec3,
        weight: f32,
    ) -> Result<Vec3, String> {
        let RigKind::Spring { stiffness, damping } = kind else { unreachable!() };
        let dt = match clock {
            Clock::Advance(dt) => dt,
            Clock::Paused | Clock::Reset => 0.,
        };
        let mut spring = Spring { position: goal, velocity: Vec3::ZERO };
        let mut hint = fk;
        let old = previous.springs.get(&row).filter(|_| clock != Clock::Reset);
        if let Some(old) = old {
            if dt == 0. {
                // 暂停时身体仍可能移动。按当帧表面修正显示，不能用投影结果覆盖原位置和速度。
                self.springs.insert(row, *old);
                return self.display(old.position, fk, weight, true);
            }
            // 对本段固定目标精确积分 x'' + d x' + k x = 0，长帧和高刚度不依赖数值步长。
            let (k, h, t) = (f64::from(stiffness), 0.5 * f64::from(damping), f64::from(dt));
            let (cos, sin) = if h * h < k {
                let w = (k - h * h).sqrt();
                let decay = (-h * t).exp();
                (decay * (w * t).cos(), decay * (w * t).sin() / w)
            } else if h * h > k {
                let w = (h * h - k).sqrt();
                // 分开计算两个非正指数，避免直接计算双曲函数时产生无穷大。
                let slow = (-k * t / (h + w)).exp();
                let fast = (-(h + w) * t).exp();
                ((slow + fast) * 0.5, (slow - fast) * 0.5 / w)
            } else {
                let decay = (-h * t).exp();
                (decay, decay * t)
            };
            let mut position = old.position.as_dvec3();
            let mut velocity = old.velocity.as_dvec3();
            if let Some(m) = &self.rebase {
                position = m.transform_point3(position);
                velocity = m.transform_vector3(velocity);
            }
            hint = position.as_vec3();
            let offset = position - goal.as_dvec3();
            spring.position = (goal.as_dvec3() + (cos + h * sin) * offset + sin * velocity).as_vec3();
            spring.velocity = ((cos - h * sin) * velocity - k * sin * offset).as_vec3();
        }
        if !spring.position.is_finite() || !spring.velocity.is_finite() {
            return Err("弹簧运动超出浮点范围，请检查目标与参数".into());
        }
        // 换目标或重启时仅借用当前接触面，不把其他仍在运动的行采得的表面速度带进首帧。
        (spring.position, spring.velocity) =
            contact::project(&self.bodies, spring.position, spring.velocity, hint)?;
        if old.is_none() { spring.velocity = Vec3::ZERO; }
        let position = self.display(spring.position, fk, weight, false)?;
        self.springs.insert(row, spring);
        Ok(position)
    }

    fn display(&self, position: Vec3, fk: Vec3, weight: f32, paused: bool) -> Result<Vec3, String> {
        if !self.bodies.is_empty() && (paused || weight < 1.) {
            // 混合两侧的安全位置仍可能穿入。只投影显示点，不将 FK 权重累积到运动历史。
            let point = if weight < 1. { fk.lerp(position, weight) } else { position };
            return Ok(contact::project(&self.bodies, point, Vec3::ZERO, position)?.0);
        }
        Ok(position)
    }
}
