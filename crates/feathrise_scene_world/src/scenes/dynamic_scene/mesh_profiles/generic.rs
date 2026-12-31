//! 开发者目录声明的通用 Mesh 预设资产请求、就绪检查和原型装配。
//!
//! 【功能设计】一个预设可以声明任意数量 LOD 与部件；加载事务只持有当前一个预设，
//! 完整原型成功后才原子登记。场景不保存加载顺序、材质句柄或运行时批次身份。

use bevy::asset::{DependencyLoadState, LoadState, RecursiveDependencyLoadState, UntypedHandle};
use bevy::camera::{primitives::Aabb, visibility::VisibilityRange};
use bevy::gltf::GltfMesh;
use bevy::prelude::*;
use feathrise_environment::mesh_wind::{
    MeshWindLodLevel, MeshWindPart, TreeWindMaterial, TreeWindNoiseTexture,
    bind_tree_wind_to_scene, create_tree_wind_material,
};
use feathrise_environment::vegetation::{
    VegetationHeightWeightedWind, VegetationMeshBatchVertexMode, VegetationMeshBillboard,
    VegetationMeshBillboardFrontAxis, VegetationMeshBillboardMaterial, VegetationMeshLod,
    VegetationMeshLodLevel, VegetationMeshPart, VegetationMeshPrototype, VegetationPrototypeId,
    create_vegetation_mesh_billboard_material,
};
use feathrise_scene_content::{
    MeshPresetLod, MeshPresetMaterialOverrides, MeshPresetMaterialSource, MeshPresetMeshDerivation,
    MeshPresetPart, MeshPresetPrimitive, MeshPresetWindPart, VegetationPresetBillboard, VegetationPresetDescriptor,
    VegetationPresetRuntime,
};

use super::mesh_proxy::{build_rock_ultra_proxy, build_shrub_ultra_proxy}; // 目录派生模式与既有正式景观共用同一确定性几何算法。

/// 当前通用预设中一个部件的开发者描述与强类型资产句柄。
pub(super) struct GenericMeshPartLoad {
    descriptor: MeshPresetPart,         // 完整纯值在目录热更期间保持冻结。
    mesh: Handle<Mesh>,                 // 强句柄保证装配前资产不会被回收。
    material: Option<Handle<StandardMaterial>>, // 跟随源图元时，等父网格就绪后再请求标准材质。
}

struct PendingMaterial {
    lod: usize,
    part: usize,
    source: MeshPresetPrimitive,
    mesh: Handle<GltfMesh>,
}

/// 当前通用预设的一档资产输入。
pub(super) struct GenericMeshLodLoad {
    descriptor: MeshPresetLod,       // 距离范围和稳定档位身份。
    parts: Vec<GenericMeshPartLoad>, // 数量由开发者内容决定，不设产品上限。
}

/// 串行加载槽当前拥有的一个通用 Mesh 预设。
pub(super) struct GenericMeshProfileLoad {
    pub(super) preset_id: String, // 规范稳定 ID；别名只在目录解析边界存在。
    pub(super) catalog_revision: u64, // 完成值只代表请求时的原子目录修订。
    pub(super) prototype_id: VegetationPrototypeId, // 场景层和注册表共享的稳定身份。
    pub(super) lods: Vec<GenericMeshLodLoad>, // 任意数量完整档位。
    handles: Vec<UntypedHandle>,  // 统一失败/依赖就绪检查，不猜具体资产类型。
    pending: Vec<PendingMaterial>,
}

/// 完整装配成功、等待原子登记的通用原型与会话材质所有权。
pub(super) struct BuiltGenericMeshProfile {
    pub(super) prototype: VegetationMeshPrototype,
    // 这些句柄承担完整结果的保活所有权；最后租约退出后drop，禁止按ID强删仍被旧渲染根引用的资产。
    pub(super) _billboards: Vec<Handle<VegetationMeshBillboardMaterial>>,
    pub(super) _generated_meshes: Vec<Handle<Mesh>>,
    pub(super) _generated_materials: Vec<Handle<StandardMaterial>>,
}

/// 请求一个目录中的纯数据 Mesh 预设；只向 AssetServer 发布轻量异步句柄。
pub(super) fn request_generic_mesh_profile(
    asset_server: &AssetServer,
    preset: &VegetationPresetDescriptor,
    catalog_revision: u64,
) -> Result<GenericMeshProfileLoad, String> {
    let VegetationPresetRuntime::Mesh { lods, .. } = &preset.runtime else {
        return Err(format!("植被预设{}不是通用数据Mesh", preset.id));
    };
    let prototype_id = VegetationPrototypeId(
        preset
            .resolved_prototype_id()
            .ok_or_else(|| format!("Mesh预设{}缺少正式原型ID", preset.id))?,
    );
    let mut handles = Vec::new(); // 资产数量由真实部件决定，不用固定数组或最大计数。
    let mut pending = Vec::new();
    let mut levels = Vec::with_capacity(lods.len());
    for lod in lods {
        let mut parts = Vec::with_capacity(lod.parts.len());
        for part in &lod.parts {
            let mesh: Handle<Mesh> = asset_server.load(part.mesh_path.clone());
            handles.push(mesh.clone().untyped());
            let material = match part.material_source()? {
                MeshPresetMaterialSource::Explicit(path) => {
                    let handle = asset_server.load::<StandardMaterial>(path);
                    handles.push(handle.clone().untyped());
                    Some(handle)
                }
                MeshPresetMaterialSource::Primitive(source) => {
                    let parent = asset_server.load::<GltfMesh>(source.mesh.clone());
                    handles.push(parent.clone().untyped());
                    pending.push(PendingMaterial { lod: levels.len(), part: parts.len(), source, mesh: parent });
                    None
                }
            };
            parts.push(GenericMeshPartLoad { descriptor: part.clone(), mesh, material });
        }
        levels.push(GenericMeshLodLoad { descriptor: lod.clone(), parts });
    }
    Ok(GenericMeshProfileLoad {
        preset_id: preset.id.clone(),
        catalog_revision,
        prototype_id,
        lods: levels,
        handles,
        pending,
    })
}

impl GenericMeshProfileLoad {
    /// 父网格和现有请求都已完成后，每帧跟进一个图元。新材质及其纹理继续占用本次加载槽。
    pub(super) fn request_next_material(
        &mut self, server: &AssetServer, meshes: &Assets<GltfMesh>,
    ) -> Result<bool, String> {
        let Some(pending) = self.pending.pop() else { return Ok(false); };
        let mesh = meshes.get(&pending.mesh)
            .ok_or_else(|| format!("源网格 {} 未发布", pending.source.mesh))?;
        let path = pending.source.material_path(mesh)?;
        let material = server.get_handle::<StandardMaterial>(path.clone()).unwrap_or_else(|| server.load(path));
        self.handles.push(material.clone().untyped());
        self.lods[pending.lod].parts[pending.part].material = Some(material);
        Ok(true)
    }
}

/// 当前通用预设是否有任一根资产或递归依赖明确失败。
pub(super) fn generic_mesh_profile_failed(
    asset_server: &AssetServer,
    load: &GenericMeshProfileLoad,
) -> bool {
    load.handles.iter().any(|handle| {
        asset_server
            .get_load_states(handle)
            .is_some_and(|(direct, dependencies, recursive)| {
                matches!(direct, LoadState::Failed(_))
                    || matches!(dependencies, DependencyLoadState::Failed(_))
                    || matches!(recursive, RecursiveDependencyLoadState::Failed(_))
            })
    })
}

/// 句柄释放前保留首个真实资产错误；失败回执必须包含路径和依赖原因，不能只报“加载失败”。
pub(super) fn generic_mesh_profile_failure_detail(
    asset_server: &AssetServer,
    load: &GenericMeshProfileLoad,
) -> Option<String> {
    load.handles.iter().find_map(|handle| {
        let (direct, dependencies, recursive) = asset_server.get_load_states(handle)?;
        let error = match (direct, dependencies, recursive) {
            (LoadState::Failed(error), _, _)
            | (_, DependencyLoadState::Failed(error), _)
            | (_, _, RecursiveDependencyLoadState::Failed(error)) => error,
            _ => return None,
        };
        let path = handle.path().map_or_else(|| format!("{:?}", handle.id()), ToString::to_string);
        Some(format!("{path}：{error}"))
    })
}

/// 当前通用预设全部 Mesh、材质及纹理依赖是否已经进入 Assets。
pub(super) fn generic_mesh_profile_loaded(
    asset_server: &AssetServer,
    load: &GenericMeshProfileLoad,
) -> bool {
    load.handles
        .iter()
        .all(|handle| asset_server.is_loaded_with_dependencies(handle))
}

/// 一个部件失败不能冒充整份预设结束；其他GLTF根仍在加载时继续占有共享single-flight槽。
pub(super) fn generic_mesh_profile_finished(
    asset_server: &AssetServer,
    load: &GenericMeshProfileLoad,
) -> bool {
    if generic_mesh_profile_loaded(asset_server, load) { return true; }
    load.handles.iter().all(|handle| {
        asset_server.is_loaded_with_dependencies(handle)
            || asset_server.get_load_states(handle).is_some_and(|(direct, dependencies, recursive)| {
                matches!(direct, LoadState::Failed(_))
                    || matches!(dependencies, DependencyLoadState::Failed(_))
                    || matches!(recursive, RecursiveDependencyLoadState::Failed(_))
            })
    })
}

fn mesh_aabb(meshes: &Assets<Mesh>, handle: &Handle<Mesh>, label: &str) -> Result<Aabb, String> {
    use bevy::camera::primitives::MeshAabb; // `get_aabb` 由 MeshAabb trait 提供。

    meshes
        .get(handle)
        .ok_or_else(|| format!("{label} Mesh尚未进入Assets"))?
        .get_aabb()
        .ok_or_else(|| format!("{label} Mesh缺少可计算AABB的位置属性"))
}

fn billboard_mode(mode: VegetationPresetBillboard) -> Option<VegetationMeshBillboard> {
    match mode {
        VegetationPresetBillboard::Fixed => Some(VegetationMeshBillboard::Fixed),
        VegetationPresetBillboard::Cylindrical => Some(VegetationMeshBillboard::Cylindrical {
            front_axis: VegetationMeshBillboardFrontAxis::NegativeZ,
        }),
        VegetationPresetBillboard::Spherical => Some(VegetationMeshBillboard::Spherical {
            front_axis: VegetationMeshBillboardFrontAxis::NegativeZ,
        }),
    } // 目录平面统一按 Bevy 负 Z 正面；未来需要其他轴时扩展数据字段而非猜资产名。
}

fn billboard_culling_aabb(source: Aabb) -> Aabb {
    let center = Vec3::from(source.center);
    let half = Vec3::from(source.half_extents);
    let radius = (center.abs() + half).length(); // 任意三维转向都落在以局部原点为中心的包围球内。
    Aabb::from_min_max(Vec3::splat(-radius), Vec3::splat(radius))
}

fn wind_lod(level: u8) -> MeshWindLodLevel {
    match level {
        0 => MeshWindLodLevel::High,
        1 => MeshWindLodLevel::Medium,
        _ => MeshWindLodLevel::Low,
    } // 任意更多远档继续复用低成本风分支，不限制档位数量。
}

/// 把目录部件语义转换成共享 Mesh 风材质的稳定语义。
fn wind_part(part: MeshPresetWindPart) -> MeshWindPart {
    match part {
        MeshPresetWindPart::Stem => MeshWindPart::Stem, // 树干禁用叶簇局部细摆。
        MeshPresetWindPart::Foliage => MeshWindPart::Foliage, // 树冠、灌木和花叶保留细摆。
    }
}

/// 根据目录声明直接复用或确定性生成一个当前会话 Mesh。
fn resolve_runtime_mesh(
    descriptor: &MeshPresetPart,
    source: &Handle<Mesh>,
    meshes: &mut Assets<Mesh>,
    generated: &mut Vec<Handle<Mesh>>,
    label: &str,
) -> Result<Handle<Mesh>, String> {
    let derived = match &descriptor.mesh_derivation {
        MeshPresetMeshDerivation::Direct => return Ok(source.clone()), // 常规档位保持零拷贝强句柄。
        MeshPresetMeshDerivation::DispersedTriangles { max_triangles } => {
            let source_mesh = meshes
                .get(source)
                .ok_or_else(|| format!("{label}源Mesh尚未进入Assets"))?;
            build_shrub_ultra_proxy(source_mesh, *max_triangles)? // 保留真实薄片属性和空间轮廓。
        }
        MeshPresetMeshDerivation::ConvexHull { max_sample_points } => {
            let source_mesh = meshes
                .get(source)
                .ok_or_else(|| format!("{label}源Mesh尚未进入Assets"))?;
            build_rock_ultra_proxy(source_mesh, *max_sample_points)? // 生成封闭超远岩石代理。
        }
    };
    let handle = meshes.add(derived); // 派生网格只属于当前动态场景会话。
    generated.push(handle.clone()); // 成功替换或失败回滚都由调用者精确释放。
    Ok(handle)
}

/// 把一个已完整加载的目录预设装配成通用原型；失败会回收本次生成的扩展材质。
pub(super) fn build_generic_mesh_profile(
    load: &GenericMeshProfileLoad,
    meshes: &mut Assets<Mesh>,
    standard_materials: &mut Assets<StandardMaterial>,
    wind_materials: &mut Assets<TreeWindMaterial>,
    billboard_materials: &mut Assets<VegetationMeshBillboardMaterial>,
    noise: &TreeWindNoiseTexture,
) -> Result<BuiltGenericMeshProfile, String> {
    let mut wind = Vec::new();
    let mut billboards = Vec::new();
    let mut generated_meshes = Vec::new();
    let mut generated_materials = Vec::new();
    let result = (|| {
        let lods = load
            .lods
            .iter()
            .map(|lod| {
                let parts = lod
                    .parts
                    .iter()
                    .map(|part| {
                        let label = format!(
                            "预设{} LOD{} 部件{}",
                            load.preset_id, lod.descriptor.level, part.descriptor.part_id
                        );
                        let runtime_mesh = resolve_runtime_mesh(
                            &part.descriptor,
                            &part.mesh,
                            meshes,
                            &mut generated_meshes,
                            &label,
                        )?;
                        let source_aabb = mesh_aabb(meshes, &runtime_mesh, &label)?;
                        let material = part.material.as_ref().ok_or_else(|| format!("{label} 尚未解析源材质"))?;
                        let mut base = standard_materials
                            .get(material)
                            .cloned()
                            .ok_or_else(|| format!("{label} StandardMaterial尚未进入Assets"))?;
                        part.descriptor.material_overrides.apply(&mut base);
                        let billboard = billboard_mode(part.descriptor.billboard);
                        let dynamic_billboard = billboard.is_some_and(|mode| mode.requires_camera());
                        if dynamic_billboard && part.descriptor.wind.is_some() {
                            return Err(format!(
                                "{label}不能同时启用动态公告板与高度权重风；二者都需要唯一顶点扩展管线"
                            ));
                        }
                        let local_transform = Transform {
                            translation: Vec3::from_array(part.descriptor.transform.translation),
                            rotation: Quat::from_rotation_y(part.descriptor.transform.yaw_degrees.to_radians()),
                            scale: Vec3::from_array(part.descriptor.transform.scale),
                        };
                        let (material, culling_aabb, batch_vertex_mode, wind_metadata) =
                            if let Some(spec) = part.descriptor.wind.as_ref() {
                                let lod_level = wind_lod(lod.descriptor.level);
                                let part_role = wind_part(spec.part);
                                let mut material = create_tree_wind_material(base, source_aabb, noise, lod_level, part_role);
                                let wind_spec = VegetationHeightWeightedWind {
                                    root_height: spec.root_height,
                                    tip_height: spec.tip_height,
                                    strength: spec.strength,
                                    frequency: spec.frequency,
                                };
                                // 普通画面、阴影和运动矢量使用相同部件设定与虚拟风时钟。
                                let culling_aabb = bind_tree_wind_to_scene(
                                    &mut material, lod_level, part_role, local_transform, wind_spec, source_aabb,
                                );
                                let handle = wind_materials.add(material);
                                wind.push(handle.clone()); // 仅用于装配失败回收；成功后原型的强句柄即提供所有权。
                                (
                                    handle.into(),
                                    culling_aabb,
                                    VegetationMeshBatchVertexMode::Wind,
                                    Some(wind_spec),
                                )
                            } else if let Some(mode) = billboard.filter(|mode| mode.requires_camera())
                            {
                                let handle = billboard_materials.add(
                                    create_vegetation_mesh_billboard_material(base, mode),
                                );
                                billboards.push(handle.clone());
                                (
                                    handle.into(),
                                    billboard_culling_aabb(source_aabb),
                                    VegetationMeshBatchVertexMode::Billboard,
                                    None,
                                )
                            } else {
                                let material = if part.descriptor.material_overrides
                                    == MeshPresetMaterialOverrides::default()
                                {
                                    material.clone() // 无覆盖时继续复用 GLTF 原材质句柄。
                                } else {
                                    let handle = standard_materials.add(base); // 静态覆盖材质由当前预设会话拥有。
                                    generated_materials.push(handle.clone()); // 热替换和离场精确回收。
                                    handle
                                };
                                (
                                    material.into(),
                                    source_aabb,
                                    VegetationMeshBatchVertexMode::Static,
                                    None,
                                )
                            };
                        Ok(VegetationMeshPart {
                            part_id: part.descriptor.part_id,
                            mesh: runtime_mesh,
                            material,
                            local_transform,
                            culling_aabb: Some(culling_aabb),
                            casts_shadow: part.descriptor.casts_shadow,
                            billboard,
                            wind: wind_metadata,
                            batch_vertex_mode,
                        })
                    })
                    .collect::<Result<Vec<_>, String>>()?;
                Ok(VegetationMeshLod {
                    level: VegetationMeshLodLevel(lod.descriptor.level),
                    visibility_range: VisibilityRange {
                        start_margin: lod.descriptor.start[0]..lod.descriptor.start[1],
                        end_margin: lod.descriptor.end[0]..lod.descriptor.end[1],
                        use_aabb: false, // 全部档位按稳定实例根测距，部件局部偏移不改变 LOD 身份。
                    },
                    parts,
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        Ok(VegetationMeshPrototype {
            id: load.prototype_id,
            lods,
        })
    })();
    match result {
        Ok(prototype) => Ok(BuiltGenericMeshProfile {
            prototype,
            _billboards: billboards,
            _generated_meshes: generated_meshes,
            _generated_materials: generated_materials,
        }),
        Err(error) => {
            for handle in wind {
                wind_materials.remove(handle.id());
            }
            for handle in billboards {
                billboard_materials.remove(handle.id());
            }
            for handle in generated_meshes {
                meshes.remove(handle.id());
            }
            for handle in generated_materials {
                standard_materials.remove(handle.id());
            }
            Err(error)
        }
    }
}
