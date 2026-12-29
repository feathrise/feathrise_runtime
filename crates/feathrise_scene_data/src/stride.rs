//! 离线测量原地行走或奔跑。输入是同一模型空间的左右脚踝，不依赖骨名、帧率或播放时钟。
use bevy::prelude::*;

/// 沿用动画图准备时每周期 48 个等相位区间，首尾都取样。
pub const STEPS: usize = 48;

/// 起止是周期占比，跨过循环接缝时保留同一个支撑段，end 可以大于 1。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Contact {
    pub start: f32,
    pub end: f32,
}

#[derive(Debug)]
pub struct Gait {
    pub front: Vec3,
    pub contacts: [Vec<Contact>; 2],
    /// 左右支撑速度不能互相印证时保留时间播放，不能拿单脚或动作名字猜双步距离。
    pub cycle_distance: Option<f32>,
}

impl Gait {
    /// 编辑器锁脚和运行时的支撑范围都按相邻异侧落脚点计算，不能把多周期片段当成双步。
    pub fn step_distance(&self) -> Option<f32> {
        Some(self.cycle_distance? / self.steps()? as f32)
    }

    /// 一个片段可包含多次左右循环。只有接地顺序确实交替时，才能把全片距离换成米/步。
    pub fn steps(&self) -> Option<usize> {
        self.cycle_distance?;
        let [mut a, mut b] = self.contacts.each_ref();
        if a.len() != b.len() || a.is_empty() {
            return None;
        }
        if a[0].start > b[0].start {
            std::mem::swap(&mut a, &mut b);
        }
        a.iter()
            .zip(b)
            .enumerate()
            .all(|(i, (left, right))| {
                left.start < right.start && a.get(i + 1).is_none_or(|next| right.start < next.start)
            })
            .then_some(a.len() + b.len())
    }
}

/// 脚踝和根运动按同一比例判定闭环。位移和静置腿长须位于同一空间。
pub fn cycle_closed(displacement: Vec3, leg_length: f32) -> bool {
    leg_length.is_finite() && leg_length > 0. && displacement.length() <= leg_length * 0.01
}

/// rest 的每条腿按大腿根、膝、踝排序，必须与采样点处于相同的米制空间。
pub fn measure(samples: &[[Vec3; 2]], rest: [[Vec3; 3]; 2]) -> Option<Gait> {
    let mut lengths = [0.; 2];
    for (length, [hip, knee, foot]) in lengths.iter_mut().zip(rest) {
        let (upper, lower) = (hip.distance(knee), knee.distance(foot));
        *length = upper + lower;
        if upper <= 0. || lower <= 0. || !length.is_finite() {
            return None;
        }
    }
    if samples.len() < 3 || samples.iter().flatten().any(|p| !p.is_finite()) {
        return None;
    }
    let front = (rest[0][0] - rest[1][0])
        .cross(Vec3::Y)
        .try_normalize()
        .unwrap_or(Vec3::Z);
    let steps = samples.len() - 1;
    let floor = [0, 1].map(|i| samples.iter().map(|p| p[i].y).fold(f32::INFINITY, f32::min));
    // 沿用原步幅判据。两脚各自的鞋底厚度、骨长可能不同，不能混用同一侧的高度阈值。
    let low = |p: &[Vec3; 2], i: usize| p[i].y <= floor[i] + lengths[i] * 0.01;
    let swings = [0, 1].map(|i| {
        samples
            .iter()
            .any(|p| p[i].y > floor[i] + lengths[i] * 0.03 && low(p, 1 - i))
    });
    let mut contacts = [Vec::new(), Vec::new()];
    let mut distances = [0.; 2];
    let mut reliable = true;
    for i in 0..2 {
        if !swings[1 - i] {
            reliable = false;
            continue;
        }
        let speed = |j: usize| (samples[j][i] - samples[j + 1][i]).dot(front) * steps as f32;
        let grounded = |j: usize| low(&samples[j], i) && low(&samples[j + 1], i);
        let mut speeds: Vec<_> = (0..steps).filter(|&j| grounded(j)).map(speed).collect();
        speeds.sort_unstable_by(f32::total_cmp);
        let distance = speeds.get(speeds.len() / 2).copied().unwrap_or_default();
        let moving = distance.is_finite() && distance > lengths[i] * 0.05;
        let closed = cycle_closed(samples[0][i] - samples[steps][i], lengths[i]);
        reliable &= moving && closed;
        distances[i] = distance;

        // 触地和离地附近有少数仍很低但已反向的摆动样本。只裁掉两端的转折，
        // 支撑段内的横滑或短暂停顿留给编辑器修复，不切碎成许多小段。
        let turn = |j: usize| moving && (speed(j % steps) - distance).abs() > 0.2 * distance;
        let spans = &mut contacts[i];
        // 从离地处切开循环，先跨接缝合并再修整两端。接缝处的一次打滑仍属于同一支撑段。
        let mut j = if closed {
            (0..steps).find(|&i| !grounded(i)).unwrap_or(0)
        } else {
            0
        };
        let limit = j + steps;
        while j < limit {
            if !grounded(j % steps) {
                j += 1;
                continue;
            }
            let mut start = j;
            while j < limit && grounded(j % steps) {
                j += 1;
            }
            let mut end = j;
            while start < end && turn(start) {
                start += 1;
            }
            while end > start && turn(end - 1) {
                end -= 1;
            }
            if end > start {
                let length = end - start;
                let start = start % steps;
                spans.push(Contact {
                    start: start as f32 / steps as f32,
                    end: (start + length) as f32 / steps as f32,
                });
            }
        }
        if spans.len() > 1 && spans[0].start > spans.last()?.start {
            spans.rotate_right(1);
        }
        reliable &= !spans.is_empty();
    }
    let [left, right] = distances;
    let mean = (left + right) * 0.5;
    let cycle_distance =
        (reliable && mean.is_finite() && (left - right).abs() < 0.2 * mean).then_some(mean);
    Some(Gait {
        front,
        contacts,
        cycle_distance,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loop_tolerance_scales_with_the_leg_and_includes_the_boundary() {
        assert!(cycle_closed(Vec3::X * 0.01, 1.));
        assert!(!cycle_closed(Vec3::X * 0.01_f32.next_up(), 1.));
        assert!(cycle_closed(Vec3::Z * 0.001, 0.84));
        assert!(!cycle_closed(Vec3::Z * 0.001, 0.05));
    }

    fn legs() -> [[Vec3; 3]; 2] {
        [0.1, -0.1].map(|x| [0.9, 0.45, 0.].map(|height| Vec3::new(x, height, 0.)))
    }

    fn walking(offset: usize) -> [[Vec3; 2]; 17] {
        std::array::from_fn(|i| {
            [0, 1].map(|side| {
                let phase = ((i + offset + side * 8) % 16) as f32 / 16.;
                let mut foot = if phase <= 0.5 {
                    Vec3::Z * (0.4 - phase * 1.6)
                } else {
                    Vec3::new(0., 0.12, (phase - 0.75) * 1.6)
                };
                foot.y += side as f32 * 0.05; // 鞋底不等高仍需各自识别低位。
                foot
            })
        })
    }

    #[test]
    fn stance_speed_recovers_the_two_step_distance_and_rejects_one_sided_motion() {
        let mut samples = walking(0);
        let gait = measure(&samples, legs()).unwrap();
        assert!((gait.cycle_distance.unwrap() - 1.6).abs() < 1e-5);
        assert_eq!(
            gait.contacts[0],
            [Contact {
                start: 0.,
                end: 0.5
            }]
        );
        assert_eq!(
            gait.contacts[1],
            [Contact {
                start: 0.5,
                end: 1.
            }]
        );
        for pair in &mut samples {
            pair[1].z *= 0.45;
        }
        assert_eq!(measure(&samples, legs()).unwrap().cycle_distance, None);
        for pair in &mut samples {
            pair[1] = Vec3::ZERO;
        }
        let one = measure(&samples, legs()).unwrap();
        assert_eq!(one.cycle_distance, None);
        assert!(one.contacts[0].is_empty());
        assert_eq!(one.contacts[1], [Contact { start: 0., end: 1. }]);
    }

    #[test]
    fn stance_across_seam_is_one_contact_and_uses_rotated_character_front() {
        let turn = Quat::from_rotation_y(1.4);
        let rest = legs().map(|leg| leg.map(|p| turn * p));
        let mut samples = walking(4).map(|pair| pair.map(|p| turn * p));
        let gait = measure(&samples, rest).unwrap();
        assert!((gait.cycle_distance.unwrap() - 1.6).abs() < 1e-5);
        assert_eq!(
            gait.contacts[0],
            [Contact {
                start: 0.75,
                end: 1.25
            }]
        );
        assert_eq!(
            gait.contacts[1],
            [Contact {
                start: 0.25,
                end: 0.75
            }]
        );
        samples[16][0].x += 0.5;
        assert!(measure(&samples, rest).unwrap().cycle_distance.is_none());
    }

    #[test]
    fn full_clip_distance_counts_alternating_steps_across_multiple_loops() {
        let walk = walking(4);
        let samples: Vec<_> = (0..=32).map(|i| walk[i % 16]).collect();
        let mut gait = measure(&samples, legs()).unwrap();
        assert_eq!(gait.steps(), Some(4));
        assert!((gait.cycle_distance.unwrap() - 3.2).abs() < 1e-5);
        assert!((gait.step_distance().unwrap() - 0.8).abs() < 1e-5);
        gait.contacts[0][0].start = 0.05;
        gait.contacts[0][1].start = 0.1;
        assert_eq!(gait.steps(), None);
        assert_eq!(gait.step_distance(), None);
        gait.contacts[0].pop();
        assert_eq!(gait.steps(), None);
    }

    #[test]
    fn degenerate_skeleton_idle_synchronous_jump_and_invalid_samples_never_suggest_a_stride() {
        let mut pair = walking(0);
        assert!(measure(&[], legs()).is_none());
        assert!(measure(&pair, [[Vec3::ZERO; 3]; 2]).is_none());
        let mut collapsed = legs();
        collapsed[0][1] = collapsed[0][0];
        assert!(measure(&pair, collapsed).is_none());
        assert!(
            measure(&[[Vec3::ZERO; 2]; 17], legs())
                .unwrap()
                .cycle_distance
                .is_none()
        );
        for feet in &mut pair {
            feet[1] = feet[0];
        }
        assert!(measure(&pair, legs()).unwrap().cycle_distance.is_none());
        pair[2][0] = Vec3::NAN;
        assert!(measure(&pair, legs()).is_none());
    }
}
