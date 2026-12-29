//! 限制只作用于求解或作者显式写入的旋转。原动画采样和未受控关节不参与投影。
use bevy::prelude::{EulerRot, Quat, Vec3};
use serde_json::Value;

pub const KEY: &str = "feathriseJointLimit";
pub const AXES: [&str; 3] = ["X", "Y", "Z"];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct JointLimit {
    pub axis: usize,
    pub min: f32,
    pub max: f32,
}

impl JointLimit {
    pub fn valid(self) -> bool {
        self.axis < 3 && -180. <= self.min && self.min <= self.max && self.max <= 180.
    }

    pub fn read(value: &Value) -> Option<Self> {
        // 不接管其他版本或附有未知信息的配方，保留原文直至作者处理源文件。
        if value.as_object()?.len() != 3 {
            return None;
        }
        let limit = Self {
            axis: AXES.iter().position(|&name| value["axis"] == name)?,
            min: value["min"].as_f64()? as f32,
            max: value["max"].as_f64()? as f32,
        };
        limit.valid().then_some(limit)
    }

    /// 关节限制和骨链扭转分配共用四元数投影。绕垂直轴纯半转时没有唯一扭转角。
    pub(crate) fn twist_radians(delta: Quat, axis: Vec3) -> Option<f32> {
        let along = delta.xyz().dot(axis);
        (along * along + delta.w * delta.w >= 1e-12).then(|| 2. * along.atan2(delta.w))
    }

    pub fn project(self, rest: Quat, rotation: Quat) -> Quat {
        let axis = Vec3::AXES[self.axis];
        let degrees = Self::twist_radians(rest.inverse() * rotation, axis).map_or(0., |angle| {
            // 以区间中点为中心展开一周，q 与 -q 始终落到相同方向，跨 ±180° 选最近的端点。
            nearest(angle.to_degrees(), self.min, self.max)
        });
        let angle = degrees.clamp(self.min, self.max).to_radians();
        (rest * Quat::from_axis_angle(axis, angle)).normalize()
    }
}

fn nearest(degrees: f32, min: f32, max: f32) -> f32 {
    let start = (min + max) * 0.5 - 180.;
    ((degrees - start).rem_euclid(360.) + start).clamp(min, max)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RotationLimit {
    Hinge(JointLimit),
    /// 相对于静置姿势，按局部 X、Y、Z 内旋，单位为度。等值上下界锁定该轴。
    Axes { min: Vec3, max: Vec3 },
}

impl RotationLimit {
    pub fn read(value: &Value) -> Option<Self> {
        if let Some(hinge) = JointLimit::read(value) { return Some(Self::Hinge(hinge)); }
        if value.as_object()?.len() != 3 || value["order"] != "XYZ" { return None; }
        let vector = |v: &Value| serde_json::from_value::<[f32; 3]>(v.clone()).ok().map(Vec3::from_array);
        let limit = Self::Axes { min: vector(&value["min"])?, max: vector(&value["max"])? };
        limit.valid().then_some(limit)
    }

    pub fn valid(self) -> bool {
        match self {
            Self::Hinge(h) => h.valid(),
            Self::Axes { min, max } => min.cmpge(Vec3::splat(-180.)).all()
                && min.cmple(max).all() && max.cmple(Vec3::splat(180.)).all(),
        }
    }

    pub fn project(self, rest: Quat, rotation: Quat) -> Quat {
        match self {
            Self::Hinge(h) => h.project(rest, rotation),
            Self::Axes { min, max } => {
                let relative = (rest.inverse() * rotation).normalize();
                let (x, y, z) = relative.to_euler(EulerRot::XYZ);
                // Y 在正负直角时，只有 X ± Z 可辨识。先投影合角，再从可行区间拆开，
                // 否则合法的 (15,90,45) 会因欧拉分解把 Z 归零而被错误裁剪。
                if y.cos().abs() <= 16. * f32::EPSILON {
                    let sign = y.signum();
                    let (lo, hi) = if sign > 0. { (min.z, max.z) } else { (-max.z, -min.z) };
                    let sum = nearest((x + sign * z).to_degrees(), min.x + lo, max.x + hi);
                    let a = (sum - hi).max(min.x).min(max.x);
                    let b = nearest(90. * sign, min.y, max.y);
                    let c = sign * (sum - a).clamp(lo, hi);
                    return (rest * Quat::from_euler(EulerRot::XYZ, a.to_radians(), b.to_radians(), c.to_radians())).normalize();
                }
                let clamp = |angles: [f32; 3]| {
                    let [a, b, c] = std::array::from_fn(|i| {
                        nearest(angles[i].to_degrees(), min[i], max[i]).to_radians()
                    });
                    Quat::from_euler(EulerRot::XYZ, a, b, c)
                };
                // 两组欧拉角能代表同一姿态。跨过 Y 的直角时选限制后旋转差更小的一组。
                let pi = std::f32::consts::PI;
                let a = clamp([x, y, z]);
                let b = clamp([x + pi, pi - y, z + pi]);
                let best = if b.dot(relative).abs() > a.dot(relative).abs() { b } else { a };
                (rest * best).normalize()
            }
        }
    }
}
