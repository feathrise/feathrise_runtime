//! 可中断淡入淡出和 Bevy 播放节点权重。相位由控制器时间或技能条块提供。

/// 保存从当前实际权重出发的一次混合。频繁反向切换时也不会跳回旧端点。
pub(super) struct Blend<T> {
    target: Option<T>,
    weights: Vec<(T, f32)>,
    start: Vec<(T, f32)>,
    elapsed: f32,
    duration: f32,
}

impl<T: Copy + Eq> Blend<T> {
    pub fn new(target: Option<T>) -> Self {
        Self {
            target,
            weights: target.map(|target| (target, 1.0)).into_iter().collect(),
            start: Vec::new(),
            elapsed: 0.0,
            duration: 0.0,
        }
    }
    pub fn weights(&self) -> &[(T, f32)] {
        &self.weights
    }
    pub fn progress(&self) -> f32 {
        if self.duration > 0.0 {
            (self.elapsed / self.duration).min(1.0)
        } else {
            1.0
        }
    }
    /// 图换代仅重映射状态身份，保留本次混合的起点、实际权重及剩余时间。
    pub fn remap(&self, mut map: impl FnMut(T) -> Option<T>) -> Option<Self> {
        Some(Self {
            target: match self.target { Some(target) => Some(map(target)?), None => None },
            weights: self.weights.iter().map(|&(state, weight)| Some((map(state)?, weight)))
                .collect::<Option<Vec<_>>>()?,
            start: self.start.iter().map(|&(state, weight)| Some((map(state)?, weight)))
                .collect::<Option<Vec<_>>>()?,
            elapsed: self.elapsed,
            duration: self.duration,
        })
    }
    pub fn redirect(&mut self, target: Option<T>, seconds: f32) {
        self.target = target;
        self.elapsed = 0.0;
        self.duration = seconds;
        self.start.clone_from(&self.weights);
        self.advance(0.0);
    }
    pub fn advance(&mut self, delta: f32) {
        if self.elapsed > self.duration {
            return;
        }
        self.elapsed += delta;
        let progress = self.progress();
        self.weights.clear();
        if progress < 1.0 {
            self.weights.extend(
                self.start
                    .iter()
                    .map(|&(node, weight)| (node, weight * (1.0 - progress))),
            );
        }
        if let Some(target) = self.target {
            if let Some((_, weight)) = self.weights.iter_mut().find(|(node, _)| *node == target) {
                *weight += progress;
            } else {
                self.weights.push((target, progress));
            }
        }
        if progress == 1.0 {
            self.duration = -1.0; // 已完成后稳定帧不重复改写权重表。
            self.start.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interrupted_fade_starts_from_visible_weights() {
        let mut blend = Blend::new(Some(0));
        blend.redirect(Some(1), 0.2);
        blend.advance(0.1);
        assert_eq!(blend.weights(), &[(0, 0.5), (1, 0.5)]);
        blend.redirect(Some(0), 0.2);
        assert_eq!(blend.weights(), &[(0, 0.5), (1, 0.5)]);
        blend.advance(0.1);
        assert_eq!(blend.weights(), &[(0, 0.75), (1, 0.25)]);
        blend.advance(0.1);
        assert_eq!(blend.weights(), &[(0, 1.0)]);
    }
}
