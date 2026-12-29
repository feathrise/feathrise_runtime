//! 冻结文件内节点号、父级、静置姿势和角色方案。播放器实例、当前姿势与资产句柄均不入快照。
use super::humanoid_key;
use bevy::{animation::AnimationTargetId, prelude::*, world_serialization::WorldAsset};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{collections::HashMap, hash::{Hash, Hasher}, sync::{Arc, OnceLock}};

#[derive(Clone, Debug)]
pub struct Joint {
    pub name: String,
    pub parent: Option<usize>,
    pub rest: Transform,
    pub skin: bool,
    pub role: Option<String>,
    pub animated_rotation: bool,
}

/// 同一文件只构建一次。源资产、已实例化的播放器与后台请求共享只读数据。
#[derive(Component, Clone, Debug, Reflect)]
#[reflect(opaque)]
#[reflect(Component, Clone)]
#[type_path = "feathrise_scene_content::humanoid::retarget::snapshot"]
pub struct Skeleton(Arc<Snapshot>);

#[derive(Debug)]
struct Snapshot {
    nodes: Vec<Joint>,
    local: Vec<Transform>,
    world: Vec<Mat4>,
    profiles: Value,
    membership: Vec<Membership>,
    identity: [u8; 32],
    skin_ancestors: Vec<bool>,
    targets: OnceLock<HashMap<AnimationTargetId, Option<usize>>>,
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Membership {
    pub scene0: bool,
    pub reachable: bool,
    pub declared_joint: bool,
    pub scene0_skin_ancestor: bool,
    pub unnamed: bool,
    pub animated: bool,
    pub translation: bool,
    pub scale: bool,
}

/// 加载失败的角色需要和纯程序化播放器区分，避免误走无元数据回退。
#[derive(Component, Clone, Debug, Reflect)]
#[reflect(Component)]
#[type_path = "feathrise_scene_content::humanoid::retarget::snapshot"]
pub struct InvalidSkeleton(pub String);

/// 即使源 GLB 的骨架无效，也要保留具体原因供选中动作时反馈。
#[derive(Component)]
#[component(clone_behavior = Ignore)]
pub(crate) struct SourceSkeleton(pub Result<Skeleton, String>);

impl Hash for Skeleton {
    fn hash<H: Hasher>(&self, state: &mut H) { self.0.identity.hash(state); }
}

impl PartialEq for Skeleton {
    fn eq(&self, other: &Self) -> bool { self.0.identity == other.0.identity }
}

impl Eq for Skeleton {}

impl Skeleton {
    pub fn new(nodes: Vec<Joint>, profiles: Value) -> Result<Self, String> {
        let membership = nodes.iter().map(|node| Membership {
            scene0: true, reachable: true, declared_joint: node.skin, animated: true,
            ..Default::default()
        }).collect();
        Self::freeze(nodes, profiles, membership)
    }

    pub(super) fn freeze(nodes: Vec<Joint>, profiles: Value, mut membership: Vec<Membership>) -> Result<Self, String> {
        let mut digest = Sha256::new();
        // 映射算法或身份含义改变时递增。旧方案的骨名键只用于查表，不能命中这份缓存。
        digest.update(b"feathriseHumanoidMappings/v1");
        digest.update((nodes.len() as u64).to_le_bytes());
        let mut local = Vec::with_capacity(nodes.len());
        for (i, node) in nodes.iter().enumerate() {
            if let Some(role) = &node.role { crate::humanoid::validate(role)?; }
            if node.parent.is_some_and(|p| p >= nodes.len()) || !node.rest.is_finite()
                || !node.rest.rotation.is_normalized()
            {
                return Err(format!("节点 {i}「{}」的父级或静置变换无效", node.name));
            }
            let member = membership[i];
            digest.update([node.skin as u8, node.animated_rotation as u8, member.scene0 as u8,
                member.reachable as u8, member.declared_joint as u8, member.unnamed as u8,
                member.animated as u8, member.translation as u8, member.scale as u8]);
            digest.update(node.parent.map_or(u64::MAX, |p| p as u64).to_le_bytes());
            for text in [node.name.as_str(), node.role.as_deref().unwrap_or_default()] {
                digest.update((text.len() as u64).to_le_bytes());
                digest.update(text.as_bytes());
            }
            for value in node.rest.translation.to_array().into_iter()
                .chain(node.rest.rotation.to_array()).chain(node.rest.scale.to_array())
            {
                digest.update(value.to_le_bytes());
            }
            local.push(node.rest);
        }
        digest.update(serde_json::to_vec(&profiles).map_err(|e| e.to_string())?);
        let identity = digest.finalize().into();
        let (world, valid) = evaluate(|i| nodes[i].parent, &local, Mat4::IDENTITY);
        if !valid { return Err("骨架父链存在循环".into()); }
        // 纯动作的声明关节仍参与跨文件识别。同文件直放只认 Scene0 实际蒙皮的祖先。
        // 两者共用父链，先遇到未启用的皮肤时允许实际蒙皮再提升一次标记。
        let mut skin_ancestors = vec![false; nodes.len()];
        for (i, node) in nodes.iter().enumerate() {
            if !node.skin && !membership[i].declared_joint { continue; }
            let mut cursor = node.parent;
            while let Some(parent) = cursor {
                if skin_ancestors[parent] && (!node.skin || membership[parent].scene0_skin_ancestor) { break; }
                skin_ancestors[parent] = true;
                membership[parent].scene0_skin_ancestor |= node.skin;
                cursor = nodes[parent].parent;
            }
        }
        Ok(Self(Arc::new(Snapshot {
            nodes, local, world, profiles, membership, identity, skin_ancestors, targets: OnceLock::new(),
        })))
    }

    pub fn from_asset(asset: &WorldAsset) -> Result<&Self, String> {
        let source = asset.world.try_query::<&SourceSkeleton>()
            .and_then(|mut query| query.single(&asset.world).ok())
            .ok_or("动作来源缺少已加载的骨架快照")?;
        source.0.as_ref().map_err(Clone::clone)
    }

    /// 仅同一源资产实例能按节点号直连。内容摘要相等的独立文件仍须核对路径。
    pub fn same_asset(&self, other: &Self) -> bool { Arc::ptr_eq(&self.0, &other.0) }
    /// 仅用于同时强持有快照的进程内缓存，区分同内容不同文件是否与来源共享同一实例。
    pub fn asset_token(&self) -> usize { Arc::as_ptr(&self.0) as usize }

    pub fn nodes(&self) -> &[Joint] { &self.0.nodes }
    pub fn local(&self) -> &[Transform] { &self.0.local }
    pub fn world(&self) -> &[Mat4] { &self.0.world }
    pub fn profiles(&self) -> &Value { &self.0.profiles }
    pub(super) fn member(&self, i: usize) -> Membership { self.0.membership[i] }

    /// 目标文件有位移或缩放轨时，外部原地动作要把这些通道混回本地静置值。
    pub fn animated_fields(&self, node: usize) -> (bool, bool) {
        let member = self.member(node);
        (member.translation, member.scale)
    }

    pub(super) fn is_skin_ancestor(&self, i: usize) -> bool { self.0.skin_ancestors[i] }

    pub(crate) fn can_host_player(&self, i: usize) -> bool {
        self.nodes()[i].parent.is_none() || self.is_skin_ancestor(i) || self.nodes()[i].skin
    }

    pub fn key(&self, choices: &[usize]) -> String {
        humanoid_key(choices.iter().map(|&i| self.nodes()[i].name.as_str()))
    }

    pub fn world_for(&self, local: &[Transform]) -> Result<Vec<Mat4>, String> {
        if local.len() != self.nodes().len() {
            return Err("局部姿势与目标骨架节点数不一致".into());
        }
        Ok(world_matrices_under(|i| self.nodes()[i].parent, local, Mat4::IDENTITY))
    }

    pub(super) fn ancestors(&self, index: usize) -> Vec<usize> {
        let mut chain = Vec::new();
        let mut cursor = Some(index);
        while let Some(i) = cursor {
            chain.push(i);
            cursor = self.nodes()[i].parent;
        }
        chain.reverse();
        chain
    }

    pub fn path(&self, index: usize) -> Vec<String> {
        self.ancestors(index).into_iter().map(|i| {
            if self.member(i).unnamed { format!("GltfNode{i}") } else { self.nodes()[i].name.clone() }
        }).collect()
    }

    /// 在首次后台转换时按 Bevy 的完整 glTF 路径建反查表，避免为每段动作重复建表。
    pub fn node_for_target(&self, id: AnimationTargetId) -> Result<usize, String> {
        let targets = self.0.targets.get_or_init(|| {
            let mut entries = HashMap::new();
            for i in 0..self.nodes().len() {
                let member = self.member(i);
                if !member.reachable || !member.animated { continue; }
                let key: AnimationTargetId = self.path(i).iter().map(String::as_str).collect();
                entries.entry(key).and_modify(|slot| *slot = None).or_insert(Some(i));
            }
            entries
        });
        match targets.get(&id) {
            Some(Some(i)) => Ok(*i),
            Some(None) => Err(format!("来源动画目标路径重复，无法唯一确定节点 {id:?}")),
            None => Err(format!("来源动画目标不在已加载的场景中 {id:?}")),
        }
    }
}

/// 共享编辑器 joint_pose 的非递归父链计算。草稿中的断链可预览，冻结映射时拒绝环。
pub fn world_matrices_under(
    parent: impl Fn(usize) -> Option<usize>, local: &[Transform], root: Mat4,
) -> Vec<Mat4> {
    evaluate(parent, local, root).0
}

fn evaluate(parent: impl Fn(usize) -> Option<usize>, local: &[Transform], root: Mat4) -> (Vec<Mat4>, bool) {
    let mut world = vec![Mat4::IDENTITY; local.len()];
    let mut state = vec![0u8; local.len()];
    let mut chain = Vec::new();
    let mut valid = true;
    for start in 0..local.len() {
        if state[start] == 2 { continue; }
        let mut cursor = Some(start);
        while let Some(i) = cursor {
            if state[i] != 0 {
                valid &= state[i] == 2;
                break;
            }
            state[i] = 1;
            chain.push(i);
            cursor = parent(i).filter(|&p| p < local.len());
        }
        while let Some(i) = chain.pop() {
            let base = parent(i).filter(|&p| p < local.len() && state[p] == 2);
            world[i] = base.map_or(root, |p| world[p]) * local[i].to_matrix();
            state[i] = 2;
        }
    }
    (world, valid)
}
