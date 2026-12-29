//! 次级动画只投影受控点。身体端点来自当前姿势，绝不改动物理碰撞体、挂点或命中数据。
use super::BodyCollider;
use bevy::{math::{DMat4, DVec3}, prelude::{Mat4, Vec3}};

/// 每个实例每帧采集一次。两端速度按最近点的线段参数插值，转身时也保留相对切向滑动。
#[derive(Debug)]
pub(super) struct Body {
    start: DVec3,
    axis: DVec3,
    radius: f64,
    velocity: DVec3,
    axis_velocity: DVec3,
}

impl Body {
    pub(super) fn sample(
        shape: BodyCollider, world: &[Mat4], previous: Option<&Self>, dt: f32, rebase: Option<&DMat4>,
    ) -> Result<Self, String> {
        let point = |node: usize| world[node].w_axis.truncate().as_dvec3();
        let start = point(shape.start);
        let axis = shape.end.map_or(DVec3::ZERO, |i| point(i) - start);
        let (velocity, axis_velocity) = match previous {
            Some(old) if dt > 0. => {
                let a = rebase.map_or(old.start, |m| m.transform_point3(old.start));
                let line = rebase.map_or(old.axis, |m| m.transform_vector3(old.axis));
                ((start - a) / f64::from(dt), (axis - line) / f64::from(dt))
            }
            _ => (DVec3::ZERO, DVec3::ZERO),
        };
        if !start.is_finite() || !axis.is_finite() || !velocity.is_finite() || !axis_velocity.is_finite() {
            return Err("身体碰撞端点或速度超出浮点范围".into());
        }
        Ok(Self { start, axis, radius: f64::from(shape.radius), velocity, axis_velocity })
    }

    fn nearest(&self, p: DVec3) -> (f64, DVec3) {
        let length_sq = self.axis.length_squared();
        // 没有末端、两端同号或本帧骨骼重合时统一退化为球。
        let t = if length_sq == 0. { 0. } else {
            ((p - self.start).dot(self.axis) / length_sq).clamp(0., 1.)
        };
        (t, self.start + t * self.axis)
    }

    // 世界位置相减会损失低位，尤其是长胶囊远端。按计算量级估算舍入带，避免误判刚退出的体。
    fn tolerance(&self, p: DVec3) -> f64 {
        let scale = self.start.abs().max(self.axis.abs()).max(p.abs()).max_element().max(self.radius);
        16. * f64::EPSILON * scale
    }

    /// 从体内沿射线找第一个出口。只跨过当前截面，不能把交叠处的微小修正放大成整段骨长。
    fn exit(&self, p: DVec3, dir: DVec3) -> DVec3 {
        let offset = p - self.start;
        let hit = |delta: DVec3, step: DVec3| {
            let a = step.length_squared();
            let b = delta.dot(step);
            let c = delta.length_squared() - self.radius * self.radius;
            let root = (b * b - a * c).max(0.).sqrt();
            // 向外且已贴面时避免两项相减损失有效位。
            if b > 0. { -c / (root + b) } else { (root - b) / a }
        };
        let Some(axis) = self.axis.try_normalize() else { return p + dir * hit(offset, dir); };
        let across = dir - axis * dir.dot(axis);
        let end = if across.length_squared() > f64::EPSILON {
            let distance = hit(offset - axis * offset.dot(axis), across);
            let along = (offset + dir * distance).dot(axis);
            if (0.0..=self.axis.length()).contains(&along) { return p + dir * distance; }
            along > 0.
        } else { dir.dot(axis) > 0. };
        let cap = if end { offset - self.axis } else { offset };
        p + dir * hit(cap, dir)
    }

    fn fallback_normal(&self, hint: DVec3) -> DVec3 {
        // 轴上没有唯一法线。优先延续上一帧所在侧，胶囊不能沿轴推回内部。
        let Some(axis) = self.axis.try_normalize() else {
            return hint.try_normalize().unwrap_or(DVec3::X);
        };
        axis.cross(hint).cross(axis).try_normalize().unwrap_or_else(|| axis.any_orthonormal_vector())
    }
}

/// 先解穿入，再去掉相对于移动表面的向内速度。没有碰撞时保持原积分的位模式。
pub(super) fn project(
    bodies: &[Body], position: Vec3, velocity: Vec3, hint: Vec3,
) -> Result<(Vec3, Vec3), String> {
    if bodies.is_empty() { return Ok((position, velocity)); }
    let mut p = position.as_dvec3();
    let mut last = None;
    for body in bodies {
        let (_, center) = body.nearest(p);
        let offset = p - center;
        if offset.length_squared() > body.radius * body.radius { continue; }
        let normal = offset.try_normalize().unwrap_or_else(|| body.fallback_normal(hint.as_dvec3() - center));
        p = center + normal * body.radius;
        // 模型坐标的最小可表示间距可能比半径还大，不能将仍在球心的 f32 结果当成成功。
        if p.as_vec3() == center.as_vec3() { return Err("身体碰撞修正超出浮点范围".into()); }
        last = Some(normal);
    }
    let Some(normal) = last else { return Ok((position, velocity)); };

    // 重叠体的后一次投影可能把点送回先前的体内。只在确实重入时沿固定方向退出。
    // 沿同一射线离开凸体后不会重入该体，最多需要逐个退出所有碰撞体。
    let mut escape = None;
    for _ in 0..bodies.len() {
        let Some(body) = bodies.iter().find(|body| {
            let (_, center) = body.nearest(p);
            p.distance(center) < body.radius - body.tolerance(p)
        }) else { break; };
        let (_, center) = body.nearest(p);
        let dir = *escape.get_or_insert_with(|| {
            let other = (p - center).try_normalize().unwrap_or(normal);
            (normal + other).try_normalize().unwrap_or_else(|| normal.any_orthonormal_vector())
        });
        p = body.exit(p, dir);
    }

    let (position, velocity) = (p.as_vec3(), slide(bodies, p, velocity.as_dvec3()).as_vec3());
    if !position.is_finite() || !velocity.is_finite() {
        return Err("身体碰撞修正超出浮点范围".into());
    }
    Ok((position, velocity))
}

/// 速度应在所有接触面的外向半空间中。逐面求离入射速度最近的解。
/// 新增一面发生穿入时，最优解在该面上。再违反旧面则收窄到交线，沿线只需检查更早的面。
/// 每层只扫描已经经过的前缀，最多三层，不依赖迭代次数或收敛阈值。
fn slide(bodies: &[Body], p: DVec3, incoming: DVec3) -> DVec3 {
    let contact = |body: &Body| {
        let (t, center) = body.nearest(p);
        let offset = p - center;
        if offset.length() > body.radius + body.tolerance(p) { return None; }
        Some((offset.try_normalize()?, body.velocity + t * body.axis_velocity))
    };
    let mut v = incoming;
    for (i, body) in bodies.iter().enumerate() {
        let Some((n, surface)) = contact(body) else { continue };
        if n.dot(surface - v) <= 0. { continue; }
        let plane = incoming + n * n.dot(surface - incoming);
        v = plane;
        for (j, other) in bodies[..i].iter().enumerate() {
            let Some((m, speed)) = contact(other) else { continue };
            if m.dot(speed - v) <= 0. { continue; }
            let axis = n.cross(m);
            let shared = (surface + speed) * 0.5;
            if axis.length_squared() <= f64::EPSILON {
                // 平行时同向取较严的一面，相向挤压无解时只随两面共同移动。
                if n.dot(m) < 0. { v += n * n.dot(shared - v); }
                continue;
            }
            let both = plane + axis.cross(n) * (m.dot(speed - plane) / axis.length_squared());
            let line = axis.normalize();
            // 相向挤压时，交线可远快于任一骨骼。只保留表面与入射本身能提供的速度。
            let available = incoming.distance_squared(shared) + surface.distance_squared(speed);
            if n.dot(m) < 0. && both.distance_squared(shared) > available {
                v = shared + line * line.dot(incoming - shared);
                continue;
            }
            v = both;
            for prior in &bodies[..j] {
                let Some((normal, motion)) = contact(prior) else { continue };
                let gap = normal.dot(motion - v);
                let slope = normal.dot(line);
                if gap <= 0. || slope.abs() <= f64::EPSILON { continue; }
                // 三面也可能几乎平行于同一条线。无安全交点时保留前两面的滑动，不向该轴注入高速。
                let hit = v + line * (gap / slope);
                let limit = available + motion.distance_squared(surface) + motion.distance_squared(speed);
                if hit.distance_squared(shared) <= limit { v = hit; }
            }
        }
    }
    v
}

#[cfg(test)]
mod tests;
