//! 单位质量的阻尼弹簧。速度与位置使用模型世界坐标，避免父骨运动被重复计入。
use super::{Clock, RigKind};
use bevy::prelude::Vec3;
use std::collections::HashMap;

#[derive(Debug, Default)]
pub(super) struct Springs {
    springs: HashMap<usize, Spring>,
}

#[derive(Clone, Copy, Debug)]
struct Spring {
    position: Vec3,
    velocity: Vec3,
}

impl Springs {
    pub(super) fn clear(&mut self) { self.springs.clear(); }

    pub(super) fn follow(
        &mut self,
        previous: &Self,
        row: usize,
        kind: RigKind,
        goal: Vec3,
        clock: Clock,
    ) -> Result<Vec3, String> {
        let RigKind::Spring { stiffness, damping } = kind else { unreachable!() };
        let dt = match clock {
            Clock::Advance(dt) => dt,
            Clock::Paused | Clock::Reset => 0.,
        };
        let mut spring = Spring { position: goal, velocity: Vec3::ZERO };
        if let Some(old) = previous.springs.get(&row).filter(|_| clock != Clock::Reset) {
            if dt == 0. {
                self.springs.insert(row, *old);
                return Ok(old.position);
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
            let offset = old.position.as_dvec3() - goal.as_dvec3();
            let velocity = old.velocity.as_dvec3();
            spring.position = (goal.as_dvec3() + (cos + h * sin) * offset + sin * velocity).as_vec3();
            spring.velocity = ((cos - h * sin) * velocity - k * sin * offset).as_vec3();
            if !spring.position.is_finite() || !spring.velocity.is_finite() {
                return Err("弹簧运动超出浮点范围，请检查目标与参数".into());
            }
        }
        let position = spring.position;
        self.springs.insert(row, spring);
        Ok(position)
    }
}
