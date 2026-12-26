//! GLB 加载线程只读取真实节点和蒙皮图元。静置索引属于源 World，同文件的所有实例共享。
use super::*;
use bevy::{
    camera::visibility::{DynamicSkinnedMeshBounds, NoFrustumCulling},
    asset::LoadContext,
    gltf::{extensions::{ErasedGltfExtensionHandler, GltfExtensionHandler, GltfExtensionHandlers}, gltf},
    mesh::{morph::{MeshMorphWeights, MorphWeights}, skinning::{SkinnedMesh, SkinnedMeshInverseBindposes}},
};
use feathrise_scene_content::{
    gltf_source::{EmbeddedNodeIndex, EmbeddedPrimitive},
    humanoid::{self, Bindings, JointRole},
    wearables::{Garment, InvalidGarment, rest_matches},
};
use std::{collections::HashSet, sync::atomic::{AtomicU64, Ordering}};

#[derive(Component)]
#[component(clone_behavior = Ignore)]
struct Source(Arc<Catalog>);

/// 与武器挂点相同，场景实例化时由 Bevy 自动把源实体替换成该实例的实际实体。
/// 根上的表只含真实节点和一个渲染图元，换装帧不再枚举实例或遍历节点树。
#[derive(Component, Clone, Reflect)]
#[reflect(Component)]
pub(super) struct InstanceNodes {
    pub revision: u64,
    #[entities]
    pub nodes: Vec<Entity>,
    #[entities]
    pub mesh: Option<Entity>,
}

pub(super) struct Catalog {
    pub revision: u64,
    slots: HashMap<usize, usize>,
    names: HashMap<String, Option<usize>>,
    bindings: Bindings<usize>,
    joints: HashMap<usize, (String, Mat4)>,
    garments: Result<Vec<GarmentNode>, String>,
}

struct GarmentNode {
    settings: Garment,
    pieces: Vec<Arc<Piece>>,
}

pub(super) struct Piece {
    pub mesh: Mesh3d,
    pub material: MeshMaterial3d<StandardMaterial>,
    pub bindposes: Handle<SkinnedMeshInverseBindposes>,
    pub morph: Option<MeshMorphWeights>,
    pub unculled: bool,
    pub dynamic_bounds: bool,
    pub transform: Transform,
    pub tint: Option<[f32; 4]>,
    pub name: String,
    joints: Vec<usize>,
}

pub(super) struct Plan {
    pub revision: u64,
    pub hidden: HashSet<usize>,
    /// 槽位、图元及按防具原 skin.joints 顺序排列的身体源节点下标。绝不跨实例保存实体。
    pub parts: Vec<(usize, Arc<Piece>, Vec<usize>)>,
}

pub(super) fn install(app: &mut App) {
    app.register_type::<InstanceNodes>();
    app.world().resource::<GltfExtensionHandlers>().0.try_write()
        .expect("GLTF 加载器启动前登记穿戴索引").push(Box::<Record>::default());
}

#[derive(Default)]
struct Record {
    unnamed: HashSet<usize>,
}
impl GltfExtensionHandler for Record {
    fn dyn_clone(&self) -> Box<dyn ErasedGltfExtensionHandler> { Box::<Self>::default() }

    fn on_gltf_node(&mut self, _: &mut LoadContext<'_>, node: &gltf::Node, _: &mut EntityWorldMut) {
        // 默认生成的 GltfNodeN 只在该文件内有意义，不能用于跨文件绑定或隐藏身体。
        if node.name().is_none_or(|name| name.trim().is_empty()) { self.unnamed.insert(node.index()); }
    }

    fn on_scene_completed(&mut self, _: &mut LoadContext<'_>, _: &gltf::Scene, root: Entity, world: &mut World) {
        static REVISION: AtomicU64 = AtomicU64::new(1);
        // 此时 Bevy 已写入完整 SkinnedMesh，公共来源插件已完成部位及服装标记解析。
        let mut skins = EntityHashSet::default();
        let mut mesh = None;
        for (entity, skin) in world.query::<(Entity, &SkinnedMesh)>().iter(world) {
            mesh.get_or_insert(entity);
            skins.extend(skin.joints.iter().copied());
        }
        if skins.is_empty() && world.query_filtered::<Entity, Or<(With<Garment>, With<InvalidGarment>)>>()
            .iter(world).next().is_none() { return; }
        let mut names = HashMap::new();
        let mut slots = HashMap::new();
        let mut nodes = Vec::new();
        let mut bindings = Bindings::default();
        let mut joints = HashMap::new();
        let mut garments = Vec::new();
        for (entity, index, name, role, garment, invalid) in world.query::<(Entity, &EmbeddedNodeIndex, &Name,
            Option<&JointRole>, Option<&Garment>, Option<&InvalidGarment>)>().iter(world) {
            slots.insert(index.0, nodes.len());
            nodes.push(entity);
            let name = if self.unnamed.contains(&index.0) { "" } else { name.as_str() };
            if !name.is_empty() {
                names.entry(name.to_owned()).and_modify(|entry| *entry = None).or_insert(Some(index.0));
            }
            if skins.contains(&entity) {
                let explicit = role.map(|r| r.0.as_str());
                bindings.insert(index.0, name, explicit);
                joints.insert(index.0, (humanoid::role(name, explicit), rest(world, entity)));
            }
            if let Some(invalid) = invalid {
                garments.push((index.0, Err(format!("节点 {name}：{}", invalid.0))));
            } else if let Some(settings) = garment {
                garments.push((index.0, record_garment(world, entity, name, settings)));
            }
        }
        garments.sort_by_key(|item| item.0);
        let garments = garments.into_iter().map(|(_, item)| item).collect();
        let revision = REVISION.fetch_add(1, Ordering::Relaxed);
        world.entity_mut(root).insert((InstanceNodes { revision, nodes, mesh },
            Source(Arc::new(Catalog { revision, slots, names, bindings, joints, garments }))));
    }
}

fn rest(world: &World, mut entity: Entity) -> Mat4 {
    let mut matrix = Mat4::IDENTITY;
    loop {
        if let Some(local) = world.get::<Transform>(entity) { matrix = local.to_matrix() * matrix; }
        let Some(parent) = world.get::<ChildOf>(entity) else { break; };
        entity = parent.parent();
    }
    matrix
}

fn record_garment(world: &World, node: Entity, name: &str, settings: &Garment) -> Result<GarmentNode, String> {
    let mut pieces = Vec::new();
    for entity in world.get::<Children>(node).into_iter().flat_map(Children::iter) {
        if world.get::<EmbeddedPrimitive>(entity).is_none() { continue; }
        let skin = world.get::<SkinnedMesh>(entity).filter(|s| !s.joints.is_empty())
            .ok_or_else(|| format!("防具 {name} 的图元未绑定骨架"))?;
        let joints = skin.joints.iter().map(|&joint| world.get::<EmbeddedNodeIndex>(joint)
            .map(|id| id.0).ok_or_else(|| format!("防具 {name} 的关节不属于源模型"))).collect::<Result<_, _>>()?;
        // 源 World 的形态引用不能进入角色实例。独立服装按原模型默认权重初始化。
        let morph = match world.get::<MeshMorphWeights>(entity) {
            Some(MeshMorphWeights::Reference(parent)) => Some(MeshMorphWeights::Value {
                weights: world.get::<MorphWeights>(*parent).ok_or("防具形态引用缺少源节点")?.weights().to_vec(),
            }),
            value => value.cloned(),
        };
        pieces.push(Arc::new(Piece {
            mesh: world.get::<Mesh3d>(entity).ok_or("防具图元缺少网格")?.clone(),
            material: world.get::<MeshMaterial3d<StandardMaterial>>(entity).ok_or("防具图元缺少材质")?.clone(),
            bindposes: skin.inverse_bindposes.clone(),
            morph,
            unculled: world.get::<NoFrustumCulling>(entity).is_some(),
            dynamic_bounds: world.get::<DynamicSkinnedMeshBounds>(entity).is_some(),
            transform: Transform::from_matrix(rest(world, entity)),
            tint: settings.tint,
            name: name.to_owned(),
            joints,
        }));
    }
    if pieces.is_empty() { return Err(format!("防具节点 {name} 上没有可穿戴的蒙皮图元")); }
    Ok(GarmentNode { settings: settings.clone(), pieces })
}

pub(super) fn source(asset: &WorldAsset) -> Option<Arc<Catalog>> {
    Some(asset.world.try_query::<&Source>()?.single(&asset.world).ok()?.0.clone())
}

/// 后台只校验同规格静置骨架。保持服装的逆绑定矩阵和顶点索引顺序，替换其对应的关节实体。
pub(super) fn prepare(body: Arc<Catalog>, garments: Vec<Arc<Catalog>>) -> Result<Plan, String> {
    let mut plan = Plan { revision: body.revision, hidden: HashSet::new(), parts: Vec::new() };
    for (slot, source) in garments.iter().enumerate() {
        let pieces = source.garments.as_ref().map_err(Clone::clone)?;
        if pieces.is_empty() { return Err(format!("第 {} 件装备没有已标记的防具节点", slot + 1)); }
        // 只在已标记部件共同引用的关节中检查唯一性，未导出的备用骨架不参与配对。
        let mut assigned = HashMap::new();
        for garment in pieces {
            for name in &garment.settings.hide {
                let node = body.names.get(name).copied().flatten()
                    .ok_or_else(|| format!("需要隐藏的身体节点 {name} 不存在或重名"))?;
                plan.hidden.insert(body.slots[&node]);
            }
            for piece in &garment.pieces {
                let mut used = HashSet::new();
                let mut targets = Vec::with_capacity(piece.joints.len());
                for index in &piece.joints {
                    let (role, matrix) = source.joints.get(index).ok_or("防具没有完整关节身份")?;
                    if role.is_empty() || assigned.insert(role, index).is_some_and(|prior| prior != index) {
                        return Err(format!("防具 {} 的关节 {role} 有歧义或指派无效", piece.name));
                    }
                    let target = body.bindings.by_role(role).flatten()
                        .ok_or_else(|| format!("当前身体没有唯一关节 {role}，无法装配 {}", piece.name))?;
                    if !used.insert(target) || !rest_matches(body.joints[&target].1, *matrix) {
                        return Err(format!("防具 {} 的关节 {role} 与身体静置骨架不一致，请先完成绑定", piece.name));
                    }
                    targets.push(body.slots[&target]);
                }
                plan.parts.push((slot, Arc::clone(piece), targets));
            }
        }
    }
    Ok(plan)
}
