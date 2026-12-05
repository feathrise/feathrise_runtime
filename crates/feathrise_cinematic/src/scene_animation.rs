//! 场景动画引用场景资产内已有的片段，演出只编排播放状态和片段时间。
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SceneAnimationTrack {
    /// 沿演出绑定实例向下解析的相对路径，省略时使用绑定实例本身。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance: Option<String>,
    pub clip_id: String,
    #[serde(default)]
    pub cues: Vec<SceneAnimationCue>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SceneAnimationCue {
    pub time: f32,
    pub action: SceneAnimationAction,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SceneAnimationAction {
    #[default]
    Play,
    Pause,
    Resume,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SceneAnimationSample {
    pub seconds: f32,
    pub playing: bool,
    /// 同一实例同时受多个片段影响时，使用最近生效的播放或继续键。
    pub activated_at: f32,
}

#[derive(Clone, Copy, Debug)]
struct Checkpoint {
    time: f32,
    sample: SceneAnimationSample,
}

impl Checkpoint {
    fn sample_at(self, time: f32) -> SceneAnimationSample {
        let mut sample = self.sample;
        if sample.playing {
            sample.seconds += time - self.time;
        }
        sample
    }
}

#[derive(Clone, Debug)]
pub struct PreparedSceneAnimationTrack {
    checkpoints: Vec<Checkpoint>,
}

impl SceneAnimationTrack {
    /// 资产校验通过后，按已排序的动作键预计算状态。暂停保留当前姿态，再次播放从头开始。
    pub fn prepare(&self) -> PreparedSceneAnimationTrack {
        let mut checkpoints: Vec<Checkpoint> = Vec::with_capacity(self.cues.len());
        for cue in &self.cues {
            let previous = checkpoints.last().map(|key| key.sample_at(cue.time));
            let sample = match cue.action {
                SceneAnimationAction::Play => SceneAnimationSample {
                    seconds: 0.,
                    playing: true,
                    activated_at: cue.time,
                },
                SceneAnimationAction::Pause => {
                    let Some(mut sample) = previous.filter(|sample| sample.playing) else {
                        continue;
                    };
                    sample.playing = false;
                    sample
                }
                SceneAnimationAction::Resume => {
                    let Some(mut sample) = previous.filter(|sample| !sample.playing) else {
                        continue;
                    };
                    sample.playing = true;
                    sample.activated_at = cue.time;
                    sample
                }
            };
            checkpoints.push(Checkpoint {
                time: cue.time,
                sample,
            });
        }
        PreparedSceneAnimationTrack { checkpoints }
    }
}

impl PreparedSceneAnimationTrack {
    /// 任意时刻均以最后一个有效动作键取样，保证反向定位与顺序播放一致。
    pub fn sample(&self, time: f32) -> Option<SceneAnimationSample> {
        let index = self.checkpoints.partition_point(|key| key.time <= time);
        let checkpoint = self.checkpoints.get(index.checked_sub(1)?)?;
        Some(checkpoint.sample_at(time))
    }
}
