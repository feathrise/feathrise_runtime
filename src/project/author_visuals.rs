//! 中性Scene0作者外观执行器；只执行领域工厂导出的变换、名称附件和动画，不解释RPG数据。
use bevy::{
    camera::visibility::{NoFrustumCulling, RenderLayers},
    prelude::*,
    world_serialization::{WorldInstance, WorldInstanceReady},
};
use feathrise_scene_content::author_visuals::*;
use feathrise_scene_content::gltf_source::{EmbeddedNodeIndex, install_gltf_source_identity};
use feathrise_character::{
    humanoid::{Bindings, JointRole},
    sockets::{self, AlignGrip, WeaponSocketError},
    wearables::{WearablesPlugin, Wearables, WearablesStatus},
};
use std::{
    collections::{HashSet, VecDeque},
    sync::Arc,
    time::Instant,
};
mod animation;

#[derive(Component)]
pub struct AuthorPrefabReady;
#[derive(Component)]
pub struct AuthorPrefabError(pub String);
#[derive(Component)]
struct GarmentError;
#[derive(Component)]
struct ModelOwner(Entity);
#[derive(Component)]
struct Preparing {
    prefab: Arc<AuthorPrefab>,
    layers: RenderLayers,
    body: Entity,
    expected: HashSet<Entity>,
    arrived: HashSet<Entity>,
    queue: VecDeque<Entity>,
    names: Bindings<Entity>,
    players: Vec<Entity>,
    attachments: bool,
    started: Instant,
    animation: Option<Handle<Gltf>>,
    animation_work: animation::Work,
}
pub struct AuthorVisualsPlugin;
impl Plugin for AuthorVisualsPlugin {
    fn build(&self, app: &mut App) {
        install_gltf_source_identity(app);
        WearablesPlugin::install(app);
        app.init_resource::<animation::Jobs>()
            .add_observer(ready)
            .add_systems(Update, (animation::invalidate, retry_garments, advance).chain());
    }
}
pub fn transform(p: &AuthorPose) -> Transform {
    Transform {
        translation: Vec3::from_array(p.translation),
        rotation: Quat::from_array(p.rotation),
        scale: Vec3::from_array(p.scale),
    }
}
pub fn line_mesh(lines: AuthorLines) -> Mesh {
    use bevy::{asset::RenderAssetUsages, mesh::PrimitiveTopology};
    Mesh::new(PrimitiveTopology::LineList, RenderAssetUsages::default())
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, lines.positions)
        .with_inserted_attribute(Mesh::ATTRIBUTE_COLOR, lines.colors)
}
fn model(
    world: &mut World,
    owner: Entity,
    parent: Entity,
    path: String,
    pose: Transform,
    layers: RenderLayers,
) -> Entity {
    let handle = world
        .resource::<AssetServer>()
        .load(GltfAssetLabel::Scene(0).from_asset(std::path::PathBuf::from(path)));
    world
        .spawn((
            Name::new("外部作者完整模型"),
            WorldAssetRoot(handle),
            pose,
            Visibility::Inherited,
            layers,
            ModelOwner(owner),
            ChildOf(parent),
        ))
        .id()
}
pub fn spawn_prefab(world: &mut World, prefab: Arc<AuthorPrefab>, layers: RenderLayers) -> Entity {
    let root = world
        .spawn((
            Name::new("外部作者角色预览"),
            Transform::default(),
            Visibility::Hidden,
            layers.clone(),
        ))
        .id();
    let mut expected = HashSet::new();
    let mut arrived = HashSet::new();
    let mut queue = VecDeque::new();
    let body = if let Some(path) = &prefab.model {
        let entity = model(
            world,
            root,
            root,
            path.clone(),
            transform(&prefab.transform),
            layers.clone(),
        );
        expected.insert(entity);
        entity
    } else {
        // 该几何来自领域正式内置胶囊合同；空工程也显示真实Mesh，不请求游戏私有模型。
        let mesh = world
            .resource_mut::<Assets<Mesh>>()
            .add(Capsule3d::new(0.5, 1.));
        let material = world
            .resource_mut::<Assets<StandardMaterial>>()
            .add(StandardMaterial {
                base_color: Color::srgb(0.65, 0.7, 0.78),
                perceptual_roughness: 0.8,
                ..default()
            });
        let entity = world
            .spawn((
                Mesh3d(mesh),
                MeshMaterial3d(material),
                transform(&prefab.transform),
                Visibility::Inherited,
                layers.clone(),
                NoFrustumCulling,
                ChildOf(root),
            ))
            .id();
        expected.insert(entity);
        arrived.insert(entity);
        queue.push_back(entity);
        entity
    };
    if !prefab.garments.is_empty() && prefab.model.is_some() {
        world.entity_mut(body).insert(Wearables(prefab.garments.clone()));
    }
    let animation = prefab
        .idle
        .as_ref()
        .map(|a| world.resource::<AssetServer>().load(std::path::PathBuf::from(&a.asset)));
    world.entity_mut(root).insert(Preparing {
        prefab,
        layers,
        body,
        expected,
        arrived,
        queue,
        names: Default::default(),
        players: vec![],
        attachments: false,
        started: Instant::now(),
        animation,
        animation_work: Default::default(),
    });
    root
}

/// 只触达该作者根已经冻结的至多32个播放器；不扫描场景或安装任何玩法系统。
pub fn set_prefab_playback(world: &mut World, root: Entity, playing: bool, speed: f32) -> bool {
    if !speed.is_finite() || !(0.05..=4.0).contains(&speed)
        || world.get::<AuthorPrefabReady>(root).is_none()
    {
        return false;
    }
    let Some(state) = world.get::<Preparing>(root) else { return false; };
    if state.players.len() > 32 { return false; }
    let players = state.players.clone();
    for entity in players {
        if let Some(mut player) = world.get_mut::<AnimationPlayer>(entity) {
            for (_, animation) in player.playing_animations_mut() {
                animation.set_speed(speed);
                if playing { animation.resume(); } else { animation.pause(); }
            }
        }
    }
    true
}
fn ready(event: On<WorldInstanceReady>, owners: Query<&ModelOwner>, mut commands: Commands) {
    let Ok(owner) = owners.get(event.entity) else {
        return;
    };
    let owner = owner.0;
    let entity = event.entity;
    let instance = event.instance_id;
    commands.queue(move |world: &mut World| {
        // 排队期间身体或武器可能已换根。旧回执不能隐藏新预览或撤下新挂件。
        if world.get::<WorldInstance>(entity).is_none_or(|current| **current != instance) {
            return;
        }
        model_ready(world, owner, entity);
    });
}
fn model_ready(world: &mut World, owner: Entity, entity: Entity) {
    if world.get_entity(owner).is_err() {
        return;
    }
    let finished = world.get::<AuthorPrefabReady>(owner).is_some()
        || world.get::<AuthorPrefabError>(owner).is_some();
    let Some(mut state) = world.entity_mut(owner).take::<Preparing>() else {
        return;
    };
    if !state.expected.contains(&entity) {
        world.entity_mut(owner).insert(state);
        return;
    }
    if entity == state.body {
        // 身体热更使旧骨骼/武器和动画根失效；只撤回至多32个附件根，完整扫描仍按原128节点预算。
        for old in state.expected.iter().copied().filter(|e| *e != state.body) {
            world.despawn(old);
        }
        state.expected.clear();
        state.expected.insert(state.body);
        state.arrived.clear();
        state.queue.clear();
        state.attachments = false;
    } else if finished {
        state.queue.clear();
    }
    if entity == state.body || finished {
        animation::reset_skeleton(&mut state.animation_work);
        let retired = (
            std::mem::take(&mut state.names),
            std::mem::take(&mut state.players),
        );
        if !retired.0.is_empty() || !retired.1.is_empty() {
            bevy::tasks::AsyncComputeTaskPool::get()
                .spawn(async move {
                    drop(retired);
                })
                .detach();
        }
    }
    state.arrived.insert(entity);
    state.queue.push_back(if entity == state.body || !finished {
        entity
    } else {
        owner
    });
    state.started = Instant::now();
    world
        .entity_mut(owner)
        .remove::<(AuthorPrefabReady, AuthorPrefabError, GarmentError)>()
        .insert((Visibility::Hidden, state));
}

/// 部件只共享身体的关节，热修不会产生新的身体 WorldInstanceReady。
/// 仅重试因该组衣物失败的预览，不能顺带清除动作或武器的诊断。
fn retry_garments(
    mut commands: Commands,
    bodies: Query<(Entity, &ModelOwner, &WearablesStatus), Changed<WearablesStatus>>,
    mut failed: Query<&mut Preparing, (With<AuthorPrefabError>, With<GarmentError>)>,
) {
    for (body, owner, status) in &bodies {
        if status.ready && let Ok(mut state) = failed.get_mut(owner.0)
            && state.body == body && status.active == state.prefab.garments
        {
            state.started = Instant::now();
            commands.entity(owner.0).remove::<(AuthorPrefabError, GarmentError)>();
        }
    }
}

fn advance(world: &mut World) {
    animation::poll(world);
    let roots: Vec<_> = world
        .query_filtered::<Entity, (
            With<Preparing>,
            Without<AuthorPrefabReady>,
            Without<AuthorPrefabError>,
        )>()
        .iter(world)
        .take(4)
        .collect();
    for root in roots {
        let Some(mut state) = world.entity_mut(root).take::<Preparing>() else {
            continue;
        };
        let result = step(world, root, &mut state);
        match result {
            Ok(true) => {
                // 保留不可变来源及已建索引，稳定帧不查询；下一次真实WorldInstanceReady可重新进入原准备流程。
                world.entity_mut(root).insert((AuthorPrefabReady, state));
            }
            Ok(false) => {
                world.entity_mut(root).insert(state);
            }
            Err(error) => {
                world
                    .entity_mut(root)
                    .insert((AuthorPrefabError(error), state));
            }
        }
    }
}
fn step(world: &mut World, root: Entity, state: &mut Preparing) -> Result<bool, String> {
    if state.prefab.model.is_none() && !state.prefab.garments.is_empty() {
        return Err("服装需要已蒙皮的身体模型".into());
    }
    if state.started.elapsed().as_secs() > 60 {
        return Err("作者模型、附件或动画60秒内未完整就绪".into());
    }
    // Scene0和附件后代仅在Ready后按128节点预算隔离，稳定帧完全不遍历骨架。
    for _ in 0..128 {
        let Some(entity) = state.queue.pop_front() else {
            break;
        };
        if world.get_entity(entity).is_err() {
            continue;
        }
        if state.prefab.idle.is_some() {
            animation::capture(world, entity, &mut state.animation_work)?;
        }
        // 只有原始节点是挂点。Bevy 生成的图元也能与父节点同名，不能把它算作第二个候选。
        if !state.attachments && !state.prefab.attachments.is_empty() && world.get::<EmbeddedNodeIndex>(entity).is_some() {
            let name = world.get::<Name>(entity).map_or("", Name::as_str);
            let role = world.get::<JointRole>(entity).map(|role| role.0.as_str());
            state.names.insert(entity, name, role);
        }
        if world.get::<AnimationPlayer>(entity).is_some() {
            state.players.push(entity);
        }
        if let Some(mut camera) = world.get_mut::<Camera>(entity) {
            camera.is_active = false;
        }
        if let Some(children) = world.get::<Children>(entity) {
            state.queue.extend(children.iter());
        }
        world
            .entity_mut(entity)
            .insert((state.layers.clone(), NoFrustumCulling));
    }
    if !state.queue.is_empty() || !state.expected.is_subset(&state.arrived) {
        return Ok(false);
    }
    if !state.attachments {
        for attachment in &state.prefab.attachments {
            let (parent, authored) = sockets::resolve(&attachment.parent_node, &state.names)
                .ok_or_else(|| format!("附件节点「{}」缺失或不唯一", attachment.parent_node))?;
            let offset = if authored { Transform::IDENTITY } else { transform(&attachment.transform) };
            let entity = model(
                world,
                root,
                parent,
                attachment.model.clone(),
                offset,
                state.layers.clone(),
            );
            world.entity_mut(entity).insert(AlignGrip(offset));
            state.expected.insert(entity);
        }
        state.attachments = true;
        if !state.expected.is_subset(&state.arrived) {
            return Ok(false);
        }
    }
    for &entity in &state.expected {
        if let Some(error) = world.get::<WeaponSocketError>(entity) { return Err(error.0.clone()); }
    }
    if !state.prefab.garments.is_empty() {
        let Some(status) = world.get::<WearablesStatus>(state.body) else { return Ok(false); };
        if status.target != state.prefab.garments { return Ok(false); }
        if let Some(error) = status.error.clone() {
            world.entity_mut(root).insert(GarmentError);
            return Err(error);
        }
        if !status.ready || status.active != status.target { return Ok(false); }
        world.entity_mut(root).remove::<GarmentError>();
    }
    animation::prepare(world, root, state)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scene_exports_and_author_preview_share_character_plugins_in_either_order() {
        use bevy::gltf::extensions::GltfExtensionHandlers;
        use feathrise_character::character_animation::AnimationControllerPlugin;

        for legacy_first in [false, true] {
            let mut app = App::new();
            app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()));
            if legacy_first {
                // 旧工程可以直接装插件，作者预览和工作台随后复用它们。
                app.add_plugins((
                    feathrise_scene::character_animation::AnimationControllerPlugin,
                    feathrise_scene::wearables::WearablesPlugin,
                    AuthorVisualsPlugin,
                ));
                AnimationControllerPlugin::install(&mut app);
            } else {
                app.add_plugins((AuthorVisualsPlugin, AnimationControllerPlugin));
                feathrise_scene::character_animation::AnimationControllerPlugin::install(&mut app);
                feathrise_scene::wearables::WearablesPlugin::install(&mut app);
            }
            assert_eq!(app.get_added_plugins::<crate::character_animation::AnimationControllerPlugin>().len(), 1);
            assert_eq!(app.get_added_plugins::<crate::wearables::WearablesPlugin>().len(), 1);
            assert!(app.world().contains_resource::<Assets<crate::character_animation::ControllerAsset>>());
            // 这里只装来源身份和服装索引。两个宿主不能重复登记 glTF 加载回调。
            let handlers = app.world().resource::<GltfExtensionHandlers>();
            assert_eq!(handlers.0.try_read().unwrap().len(), 2);
        }
    }

    #[test]
    fn legacy_payload_does_not_request_parts_and_new_paths_are_checked() {
        let mut prefab: AuthorPrefab = serde_json::from_value(serde_json::json!({
            "model": null, "attachments": [], "idle": null,
            "transform": {"translation": [0,0,0], "rotation": [0,0,0,1], "scale": [1,1,1]}
        })).unwrap();
        assert!(prefab.garments.is_empty() && prefab.validate().is_ok());
        assert!(serde_json::to_value(&prefab).unwrap().get("garments").is_none());
        prefab.garments.push("armor/body.glb".into());
        assert!(prefab.validate().is_err(), "胶囊没有可装配的骨骼");
        prefab.model = Some("hero.glb".into());
        assert!(prefab.validate().is_ok());
        prefab.garments[0] = "../armor.glb".into();
        assert!(prefab.validate().is_err());
    }

    #[test]
    fn body_hot_reload_reisolates_new_nodes_and_recreates_attachment_before_ready() {
        use bevy::world_serialization::{WorldAsset, WorldSerializationPlugin};
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default(), WorldSerializationPlugin))
            .add_observer(ready);
        let [first, second] = [(); 2].map(|_| {
            app.world_mut().resource_mut::<Assets<WorldAsset>>().add(WorldAsset::new(World::new()))
        });
        let body = app.world_mut().spawn(WorldAssetRoot(first)).id();
        app.update();
        let old = **app.world().get::<WorldInstance>(body).unwrap();
        app.world_mut().entity_mut(body).insert(WorldAssetRoot(second));
        app.update();
        let current = **app.world().get::<WorldInstance>(body).unwrap();
        assert_ne!(old, current);
        let world = app.world_mut();
        let root = world
            .spawn((
                Transform::default(),
                Visibility::Inherited,
                AuthorPrefabReady,
            ))
            .id();
        world.entity_mut(body).insert((ModelOwner(root), Name::new("body"), Transform::default(), ChildOf(root)));
        let old_bone = world
            .spawn((Name::new("old_socket"), Transform::default(), ChildOf(body)))
            .id();
        let old_weapon = world.spawn((Transform::default(), ChildOf(old_bone))).id();
        let bone = world
            .spawn((EmbeddedNodeIndex(3), Name::new("socket"), Transform::default(), ChildOf(body)))
            .id();
        // 网格与节点同名、没有材质名时，加载器会给合成图元也取名 socket。
        world.spawn((Name::new("socket"), Transform::default(), ChildOf(bone)));
        let prefab = Arc::new(AuthorPrefab {
            model: Some("body.glb".into()),
            garments: vec![],
            transform: AuthorPose {
                translation: [0.; 3],
                rotation: [0., 0., 0., 1.],
                scale: [1.; 3],
            },
            attachments: vec![AuthorAttachment {
                model: "weapon.glb".into(),
                parent_node: "socket".into(),
                transform: AuthorPose {
                    translation: [0.; 3],
                    rotation: [0., 0., 0., 1.],
                    scale: [1.; 3],
                },
            }],
            idle: None,
        });
        world.entity_mut(root).insert(Preparing {
            prefab,
            layers: RenderLayers::layer(31),
            body,
            expected: [body, old_weapon].into_iter().collect(),
            arrived: [body, old_weapon].into_iter().collect(),
            queue: Default::default(),
            names: {
                let mut nodes = Bindings::default();
                nodes.insert(old_bone, "socket", None);
                nodes
            },
            players: vec![],
            attachments: true,
            started: Instant::now(),
            animation: None,
            animation_work: Default::default(),
        });
        // 新一代已经可见时，迟到通知不能提前撤下武器，当前实例的热重载仍须重新装配。
        world.trigger(WorldInstanceReady { entity: body, instance_id: old });
        world.flush();
        assert!(world.get::<AuthorPrefabReady>(root).is_some());
        assert_eq!(*world.get::<Visibility>(root).unwrap(), Visibility::Inherited);
        assert!(world.get_entity(old_weapon).is_ok());
        world.trigger(WorldInstanceReady { entity: body, instance_id: current });
        world.flush();
        assert!(world.get::<AuthorPrefabReady>(root).is_none());
        assert_eq!(*world.get::<Visibility>(root).unwrap(), Visibility::Hidden);
        assert!(world.get_entity(old_weapon).is_err());
        advance(world);
        assert_eq!(
            world.get::<RenderLayers>(bone).unwrap(),
            &RenderLayers::layer(31)
        );
        assert!(
            world.get::<AuthorPrefabReady>(root).is_none(),
            "新武器尚未真实Ready不能发布"
        );
        let state = world.get::<Preparing>(root).unwrap();
        let weapon = *state.expected.iter().find(|e| **e != body).unwrap();
        assert_eq!(world.get::<ChildOf>(weapon).unwrap().parent(), bone);
        assert!(world.get::<AlignGrip>(weapon).is_some());
        model_ready(world, root, weapon);
        advance(world);
        assert!(world.get::<AuthorPrefabReady>(root).is_some());
        // 武器已到达不代表衣物就绪，旧组也不能放行。失败应返回具体诊断。
        let mut state = world.entity_mut(root).take::<Preparing>().unwrap();
        Arc::make_mut(&mut state.prefab).garments.push("new.glb".into());
        world.entity_mut(body).insert(WearablesStatus {
            target: vec!["old.glb".into()], ready: true, ..default()
        });
        assert!(!step(world, root, &mut state).unwrap());
        world.entity_mut(body).insert(WearablesStatus {
            target: vec!["new.glb".into()], error: Some("骨架不匹配".into()), ..default()
        });
        assert_eq!(step(world, root, &mut state).unwrap_err(), "骨架不匹配");
        world.entity_mut(root).remove::<AuthorPrefabReady>()
            .insert((state, AuthorPrefabError("骨架不匹配".into())));
        world.entity_mut(body).insert((ModelOwner(root), WearablesStatus {
            target: vec!["new.glb".into()], active: vec!["new.glb".into()], ready: true, ..default()
        }));
        app.add_systems(Update, (retry_garments, advance).chain());
        app.update();
        let world = app.world_mut();
        assert!(world.get::<AuthorPrefabReady>(root).is_some());
        assert!(world.get::<AuthorPrefabError>(root).is_none());
        world.despawn(root);
        model_ready(world, root, weapon);
        assert!(world.get_entity(weapon).is_err());
    }
}
