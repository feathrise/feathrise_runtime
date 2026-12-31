//! 一个后台配对槽按源场景版本复用装配结果。临时失败、取消和热更都不发布半套衣物。
use super::{*, catalog::{Catalog, Plan}};
use bevy::{
    asset::{LoadState, RecursiveDependencyLoadState},
    camera::visibility::{DynamicSkinnedMeshBounds, NoFrustumCulling},
    ecs::system::SystemParam,
    mesh::skinning::{SkinnedMesh, SkinnedMeshInverseBindposes},
    tasks::{AsyncComputeTaskPool, Task, futures::check_ready},
    world_serialization::{WorldInstance, WorldInstanceSpawner},
};
use feathrise_scene_content::gltf_source::EmbeddedNodeIndex;
use feathrise_scene_content::mesh::has_complete_skinning_attributes;
use std::sync::Weak;

type ResultPlan = Result<Arc<Plan>, String>;

#[derive(Resource, Default)]
pub(super) struct Plans {
    task: Option<(Entity, Vec<u64>, Task<ResultPlan>)>,
    cache: HashMap<Vec<u64>, Weak<Plan>>,
}

#[derive(SystemParam)]
pub(super) struct AssetsAndNodes<'w, 's> {
    server: Res<'w, AssetServer>,
    scenes: Res<'w, Assets<WorldAsset>>,
    spawner: Res<'w, WorldInstanceSpawner>,
    meshes: Res<'w, Assets<Mesh>>,
    poses: Res<'w, Assets<SkinnedMeshInverseBindposes>>,
    materials: ResMut<'w, Assets<StandardMaterial>>,
    indices: Query<'w, 's, &'static EmbeddedNodeIndex>,
    children: Query<'w, 's, &'static Children>,
    instances: Query<'w, 's, &'static catalog::InstanceNodes>,
    unculled: Query<'w, 's, (), With<NoFrustumCulling>>,
    visibility: Query<'w, 's, &'static Visibility>,
    mesh_layers: Query<'w, 's, &'static RenderLayers, With<SkinnedMesh>>,
}

impl AssetsAndNodes<'_, '_> {
    fn sources(&self, root: &WorldAssetRoot, state: &Dressing, status: &WearablesStatus)
        -> Result<Option<(Arc<Catalog>, Vec<Arc<Catalog>>)>, String> {
        let Some(scene) = self.scenes.get(&root.0) else { return Ok(None); };
        let body = catalog::source(scene).ok_or("身体场景没有可绑定的蒙皮关节")?;
        let mut garments = Vec::with_capacity(state.requested.len());
        for (path, handle) in status.target.iter().zip(&state.requested) {
            let id = handle.id();
            if let LoadState::Failed(error) = self.server.load_state(id) {
                return Err(format!("防具 {path} 加载失败：{error}"));
            }
            if let RecursiveDependencyLoadState::Failed(error) = self.server.recursive_dependency_load_state(id) {
                return Err(format!("防具 {path} 的依赖加载失败：{error}"));
            }
            if !self.server.is_loaded_with_dependencies(id) { return Ok(None); }
            let Some(scene) = self.scenes.get(handle) else { return Ok(None); };
            garments.push(catalog::source(scene).ok_or_else(|| format!("防具 {path} 的 Scene0 没有蒙皮图元"))?);
        }
        Ok(Some((body, garments)))
    }

    fn apply(&mut self, commands: &mut Commands, body: Entity, layers: Option<&RenderLayers>,
        state: &mut Dressing, status: &mut WearablesStatus, plan: Arc<Plan>) -> Result<(), String> {
        if state.plan.as_ref().is_some_and(|active| Arc::ptr_eq(active, &plan)) { return Ok(()); }
        let instance = self.children.get(body).ok().and_then(|children| children.iter().find_map(|node| {
            self.instances.get(node).ok().filter(|instance| instance.revision == plan.revision)
        })).ok_or("身体实例没有已采用版本的关节映射")?;
        let layers = layers.or_else(|| self.mesh_layers.get(instance.mesh?).ok());
        let resolve = |index: &usize| {
            instance.nodes.get(*index).copied().filter(|&e| self.indices.contains(e))
                .ok_or_else(|| format!("身体实例已缺少节点 {index}"))
        };
        let mut pieces = Vec::with_capacity(plan.parts.len());
        for (slot, piece, targets) in &plan.parts {
            let joints = targets.iter().map(resolve).collect::<Result<Vec<_>, _>>()?;
            let mesh = self.meshes.get(&piece.mesh.0).ok_or("防具网格未就绪")?;
            let poses = self.poses.get(&piece.bindposes).ok_or("防具逆绑定矩阵未就绪")?;
            if poses.len() != joints.len() || !has_complete_skinning_attributes(mesh).unwrap_or(false) {
                return Err(format!("防具 {} 的蒙皮属性或逆绑定矩阵不完整", piece.name));
            }
            // 只查加载线程按非零权重收集的槽位。标准和宽关节索引分别为 u16、u32，
            // 转为切片下标前不可窄化，否则高位无效槽会误指向已有骨骼。
            if mesh.skinned_mesh_bounds().is_some_and(|bounds| bounds.aabb_index_to_joint_index.iter()
                .any(|index| index.0 as usize >= joints.len())) {
                return Err(format!("防具 {} 的顶点引用了不存在的关节", piece.name));
            }
            let material = self.materials.get(&piece.material.0).ok_or("防具材质未就绪")?;
            let tint = piece.tint.map(|[r, g, b, a]| {
                let mut copy = material.clone();
                let color = copy.base_color.to_srgba();
                copy.base_color = Color::srgba(color.red * r, color.green * g, color.blue * b, color.alpha * a);
                copy
            });
            pieces.push((*slot, piece, joints, tint));
        }
        let mut hidden = Vec::with_capacity(plan.hidden.len());
        for index in &plan.hidden {
            let entity = resolve(index)?;
            let original = state.hidden.iter().find(|(e, _)| *e == entity).map(|(_, value)| *value)
                .or_else(|| self.visibility.get(entity).ok().copied()).ok_or("身体节点没有可恢复的可见性")?;
            hidden.push((entity, original));
        }
        // 从此处起不再有失败分支。同一命令队列先还原旧隐藏，再应用新组共享的遮挡关系。
        state.clear(status, commands);
        for &(entity, _) in &hidden { commands.entity(entity).insert(Visibility::Hidden); }
        state.hidden = hidden;
        for (slot, piece, joints, tint) in pieces {
            let material = tint.map_or_else(|| piece.material.clone(), |copy| MeshMaterial3d(self.materials.add(copy)));
            let mut part = commands.spawn((
                WearablePart { body, slot }, ChildOf(body), Name::new(piece.name.clone()),
                piece.transform, Visibility::Inherited, piece.mesh.clone(), material,
                SkinnedMesh { inverse_bindposes: piece.bindposes.clone(), joints },
            ));
            if let Some(layers) = layers { part.insert(layers.clone()); }
            if self.unculled.contains(body) || piece.unculled { part.insert(NoFrustumCulling); }
            if piece.dynamic_bounds { part.insert(DynamicSkinnedMeshBounds); }
            if let Some(morph) = &piece.morph { part.insert(morph.clone()); }
            status.parts.push(part.id());
        }
        state.shown.clone_from(&state.requested);
        state.plan = Some(plan);
        status.active.clone_from(&status.target);
        Ok(())
    }
}

pub(super) fn drive(
    mut commands: Commands, mut work: ResMut<Requests>, mut plans: ResMut<Plans>, mut assets: AssetsAndNodes,
    mut owners: Query<(&WorldAssetRoot, &WorldInstance, Option<&RenderLayers>, &mut Dressing, &mut WearablesStatus), With<Wearables>>,
) {
    let completed = plans.task.as_mut().and_then(|(_, _, task)| check_ready(task)).map(|result| {
        let (owner, key, _) = plans.task.take().unwrap();
        // 首个需求者优先持有完成项，避免队列长于本帧预算时弱缓存提前失效。
        if work.pending.insert(owner) { work.order.push_front(owner); }
        plans.cache.retain(|_, value| value.strong_count() > 0);
        if let Ok(plan) = &result { plans.cache.insert(key.clone(), Arc::downgrade(plan)); }
        (key, result)
    });
    // 与作者预览相同，每帧轮转至多四个请求。等待 IO 或后台的挂到队尾，不阻塞其他角色。
    for _ in 0..work.order.len().min(4) {
        let Some(entity) = work.order.pop_front() else { break; };
        if !work.pending.remove(&entity) { continue; }
        let Ok((root, instance, layers, mut state, mut status)) = owners.get_mut(entity) else { continue; };
        if state.requested.is_empty() || !assets.spawner.instance_is_ready(**instance) { continue; }
        status.ready = false;
        status.error = None;
        let result = match assets.sources(root, &state, &status) {
            Err(error) => Err(error),
            Ok(None) => { work.enqueue(entity); continue; }
            Ok(Some((body, garments))) => {
                // 采用前按当前身体与所有目标重新生成身份，已撤回或过期任务不能落到新实例上。
                let key: Vec<_> = std::iter::once(body.revision).chain(garments.iter().map(|g| g.revision)).collect();
                let plan = if let Some(plan) = plans.cache.get(&key).and_then(Weak::upgrade) {
                    Ok(plan)
                } else if let Some((_, result)) = completed.as_ref().filter(|(done, _)| *done == key) {
                    result.clone()
                } else {
                    if plans.task.is_none() {
                        plans.task = Some((entity, key, AsyncComputeTaskPool::get().spawn(async move {
                            catalog::prepare(body, garments).map(Arc::new)
                        })));
                    } else {
                        work.enqueue(entity);
                    }
                    continue;
                };
                plan.and_then(|plan| assets.apply(&mut commands, entity, layers, &mut state, &mut status, plan))
            }
        };
        match result {
            Ok(()) => status.ready = true,
            Err(error) => status.error = Some(error),
        }
    }
}
