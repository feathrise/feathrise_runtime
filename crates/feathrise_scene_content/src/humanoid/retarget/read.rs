//! glTF 加载钩子与 RPG 静态检查只适配输入格式。父级、场景可达性、蒙皮和角色由同一流程冻结。
use super::{Joint, MAPPINGS_KEY, Property, Skeleton, snapshot::Membership};
use bevy::{gltf::gltf, prelude::*};
use crate::humanoid;
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize, Default)]
#[serde(default)]
struct FileNode {
    name: Option<String>,
    children: Vec<usize>,
    mesh: Option<usize>,
    skin: Option<usize>,
    matrix: Option<[f32; 16]>,
    rotation: Option<[f32; 4]>,
    translation: Option<[f32; 3]>,
    scale: Option<[f32; 3]>,
    #[serde(skip)]
    role: Option<String>,
}

impl FileNode {
    fn rest(&self) -> Result<Transform, String> {
        if let Some(values) = self.matrix {
            let matrix = Mat4::from_cols_array(&values);
            if !matrix.is_finite() || matrix.determinant() == 0. {
                return Err("静置矩阵退化".into());
            }
            let transform = Transform::from_matrix(matrix);
            if !matrix.abs_diff_eq(transform.to_matrix(), 1e-5) {
                return Err("静置矩阵含剪切，无法安全分解为 TRS".into());
            }
            return Ok(transform);
        }
        let rotation = self.rotation.map_or(Quat::IDENTITY, Quat::from_array);
        if !rotation.is_finite() || rotation.length_squared() <= 1e-12 {
            return Err("静置旋转无效".into());
        }
        Ok(Transform {
            translation: self.translation.map_or(Vec3::ZERO, Vec3::from_array),
            rotation: rotation.normalize(),
            scale: self.scale.map_or(Vec3::ONE, Vec3::from_array),
        })
    }
}

impl Skeleton {
    /// 直接借加载器已解码的骨架字段，跳过网格、图片、访问器和与人形无关的扩展。
    pub(crate) fn from_gltf(file: &gltf::Gltf) -> Result<Self, String> {
        let root = file.as_json();
        let nodes = root.nodes.iter().map(|node| {
            let role = node.extras.as_ref().map(|raw| humanoid::parse_extras(raw.get())).transpose()?.flatten();
            Ok(FileNode {
                name: node.name.clone(),
                children: node.children.iter().flatten().map(|child| child.value()).collect(),
                mesh: node.mesh.map(|mesh| mesh.value()),
                skin: node.skin.map(|skin| skin.value()),
                matrix: node.matrix,
                rotation: node.rotation.map(|q| q.0),
                translation: node.translation,
                scale: node.scale,
                role,
            })
        }).collect::<Result<Vec<_>, String>>()?;
        let profiles = if let Some(raw) = &root.asset.extras {
            let mut extras: Value = serde_json::from_str(raw.get()).map_err(|e| e.to_string())?;
            extras.get_mut(MAPPINGS_KEY).map(Value::take).unwrap_or_default()
        } else { Value::Null };
        let scenes = root.scenes.iter().map(|scene| scene.nodes.iter().map(|i| i.value()).collect()).collect();
        let skins = root.skins.iter().map(|skin| skin.joints.iter().map(|i| i.value()).collect()).collect();
        let tracks = file.animations().flat_map(|a| a.channels())
            .map(|c| {
                use gltf::animation::Property as Path;
                let property = match c.target().property() {
                    Path::Translation => Property::Translation,
                    Path::Rotation => Property::Rotation,
                    Path::Scale => Property::Scale,
                    _ => Property::Other,
                };
                (c.target().node().index(), property)
            });
        freeze(nodes, scenes, skins, tracks, profiles)
    }

    /// 草稿沿用当前父级、静置姿势和蒙皮判定。来源可达性与 glTF 和 RPG 采用同一遍历。
    pub fn from_draft(nodes: Vec<Joint>, doc: &Value) -> Result<Self, String> {
        let profiles = doc["asset"]["extras"][MAPPINGS_KEY].clone();
        let scenes = indices(doc, "scenes", "nodes")?;
        let mut children = vec![Vec::new(); nodes.len()];
        let mut membership = vec![Membership::default(); nodes.len()];
        for (i, node) in nodes.iter().enumerate() {
            if let Some(parent) = node.parent {
                children.get_mut(parent).ok_or("草稿父节点越界")?.push(i);
            }
            membership[i].declared_joint = node.skin;
            membership[i].animated = true;
            membership[i].unnamed = !doc["nodes"][i]["name"].is_string();
            // 尚无场景的内存草稿仍可编辑，但缺失的原名同样不能拿来推断对应。
            membership[i].scene0 = scenes.is_empty();
            membership[i].reachable = scenes.is_empty();
        }
        visit_scenes(&mut membership, scenes, |i| &children[i])?;
        Self::freeze(nodes, profiles, membership)
    }

    pub fn from_json(doc: &Value) -> Result<Self, String> {
        let nodes = doc["nodes"].as_array().ok_or("骨架缺少节点列表")?.iter().enumerate()
            .map(|(i, raw)| {
                let mut node = FileNode::deserialize(raw).map_err(|e| format!("节点 {i} 无效：{e}"))?;
                node.role = humanoid::explicit(&raw["extras"])?.map(str::to_owned);
                Ok(node)
            }).collect::<Result<Vec<_>, String>>()?;
        let tracks = doc["animations"].as_array().into_iter().flatten()
            .flat_map(|clip| clip["channels"].as_array().into_iter().flatten())
            .filter_map(|channel| {
                let node = channel["target"]["node"].as_u64()?.try_into().ok()?;
                Some((node, Property::from_target(&channel["target"])))
            });
        freeze(nodes, indices(doc, "scenes", "nodes")?, indices(doc, "skins", "joints")?,
            tracks, doc["asset"]["extras"][MAPPINGS_KEY].clone())
    }
}

fn indices(doc: &Value, list: &str, field: &str) -> Result<Vec<Vec<usize>>, String> {
    doc[list].as_array().into_iter().flatten().map(|item| {
        if list == "scenes" && item.get(field).is_none() { return Ok(Vec::new()); }
        Vec::<usize>::deserialize(&item[field]).map_err(|e| format!("{list}.{field} 无效：{e}"))
    }).collect::<Result<Vec<_>, _>>()
}

fn visit_scenes<'a>(
    membership: &mut [Membership], scenes: Vec<Vec<usize>>, children: impl Fn(usize) -> &'a [usize],
) -> Result<(), String> {
    // 身体只采用 Scene0 真实蒙皮，外部动作的目标则可能出现在其他场景。
    for (scene, mut pending) in scenes.into_iter().enumerate() {
        while let Some(i) = pending.pop() {
            let member = membership.get_mut(i).ok_or("场景根节点越界")?;
            if member.reachable { continue; }
            member.reachable = true;
            member.scene0 = scene == 0;
            pending.extend_from_slice(children(i));
        }
    }
    Ok(())
}

fn freeze(
    nodes: Vec<FileNode>, scenes: Vec<Vec<usize>>, skins: Vec<Vec<usize>>,
    tracks: impl Iterator<Item = (usize, Property)>, profiles: Value,
) -> Result<Skeleton, String> {
    if scenes.is_empty() { return Err("骨架缺少可加载的 scenes".into()); }
    let mut parents = vec![None; nodes.len()];
    for (i, node) in nodes.iter().enumerate() {
        for &child in &node.children {
            if parents.get_mut(child).ok_or("骨架子节点越界")?.replace(i).is_some() {
                return Err(format!("骨架节点 {child} 的父级不唯一"));
            }
        }
    }
    let mut membership = vec![Membership::default(); nodes.len()];
    visit_scenes(&mut membership, scenes, |i| &nodes[i].children)?;
    let mut active = vec![false; skins.len()];
    for (member, node) in membership.iter().zip(&nodes) {
        if member.scene0 && node.mesh.is_some() && let Some(skin) = node.skin {
            *active.get_mut(skin).ok_or("蒙皮引用无效")? = true;
        }
    }
    let mut joints = nodes.into_iter().enumerate().map(|(i, node)| {
        let rest = node.rest().map_err(|e| format!("节点 {i}：{e}"))?;
        membership[i].unnamed = node.name.is_none();
        Ok(Joint {
            // 旧方案按编辑器回退名查找。仅 Bevy 动画路径使用 GltfNode{i}。
            name: node.name.unwrap_or_else(|| format!("节点 {i}")),
            parent: parents[i], rest, role: node.role, skin: false, animated_rotation: false,
        })
    }).collect::<Result<Vec<_>, String>>()?;
    for (skin, indices) in skins.into_iter().enumerate() {
        for i in indices {
            let member = membership.get_mut(i).ok_or("蒙皮关节索引越界")?;
            member.declared_joint = true;
            // 目标身体只取 Scene0 内关节，独立动作仍允许从其它场景读取其可达关节。
            if active[skin] && member.scene0 { joints[i].skin = true; }
        }
    }
    for (i, property) in tracks {
        let member = membership.get_mut(i).ok_or("动作轨道节点越界")?;
        member.animated = true;
        match property {
            Property::Translation => member.translation = true,
            Property::Rotation => joints[i].animated_rotation = true,
            Property::Scale => member.scale = true,
            Property::Other => {}
        }
    }
    Skeleton::freeze(joints, profiles, membership)
}
