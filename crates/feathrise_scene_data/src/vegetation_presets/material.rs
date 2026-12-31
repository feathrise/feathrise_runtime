//! 植被预设只保存作者选择，预览、缩略图和运行时在装配时读取同一份 glTF 关联。

use super::{MeshPresetAlphaMode, MeshPresetMaterialOverrides, MeshPresetPart};
use bevy::{asset::AssetPath, gltf::{GltfAssetLabel, GltfMesh}, prelude::*, render::render_resource::Face};

/// 部件的标准材质来自固定路径，或来自异步加载的父网格。
pub enum MeshPresetMaterialSource {
    Explicit(AssetPath<'static>),
    Primitive(MeshPresetPrimitive),
}

/// 图元序号在父网格内有效，不得拿它当作材质序号。
pub struct MeshPresetPrimitive {
    pub mesh: AssetPath<'static>,
    index: usize,
}

impl MeshPresetPart {
    /// 旧目录即使固定了当前同名同号材质，也不能推断作者有意跟随后续改动。
    pub fn material_source(&self) -> Result<MeshPresetMaterialSource, String> {
        if !self.material_path.is_empty() {
            let path = AssetPath::try_parse(&self.material_path)
                .map_err(|_| format!("无效的材质路径：{}", self.material_path))?.into_owned();
            // 兼容早期记录的 glTF 包装标签。只转换加载目标，不改写作者字段。
            let path = match path.label() {
                Some(label) if label == "DefaultMaterial" || is_material(label) => {
                    path.clone().with_label(format!("{label}/std"))
                }
                _ => path,
            };
            return Ok(MeshPresetMaterialSource::Explicit(path));
        }
        let invalid = || format!("跟随材质需要 GLB/GLTF 的 #MeshN/PrimitiveP 路径：{}", self.mesh_path);
        let path = AssetPath::try_parse(&self.mesh_path).map_err(|_| invalid())?;
        let label = path.label().ok_or_else(invalid)?;
        let (mesh, primitive) = label.strip_prefix("Mesh").and_then(|s| s.split_once("/Primitive")).ok_or_else(invalid)?;
        let mesh = mesh.parse::<usize>().map_err(|_| invalid())?;
        let primitive = primitive.parse::<usize>().map_err(|_| invalid())?;
        if !path.path().extension().is_some_and(|ext| {
            ext.eq_ignore_ascii_case("glb") || ext.eq_ignore_ascii_case("gltf")
        }) || (GltfAssetLabel::Primitive { mesh, primitive }).to_string() != label
        {
            return Err(invalid());
        }
        Ok(MeshPresetMaterialSource::Primitive(MeshPresetPrimitive {
            mesh: GltfAssetLabel::Mesh(mesh).from_asset(path.into_owned()),
            index: primitive,
        }))
    }
}

fn is_material(label: &str) -> bool {
    label.strip_prefix("Material").is_some_and(|s| s.parse::<usize>().is_ok())
}

impl MeshPresetPrimitive {
    /// 只有图元本身省略 material 时才使用 glTF 默认材质。缺图元、路径丢失或串源均报错。
    pub fn material_path(&self, mesh: &GltfMesh) -> Result<AssetPath<'static>, String> {
        let path = self.mesh.clone().with_label(format!("Mesh{}/Primitive{}", mesh.index, self.index));
        let primitive = mesh.primitives.get(self.index).filter(|p| {
            p.index == self.index && p.parent_mesh_index == mesh.index
                && self.mesh.label() == Some(mesh.asset_label().to_string().as_str())
                && p.mesh.path() == Some(&path)
        }).ok_or_else(|| format!("找不到源图元 {}/Primitive{}", self.mesh, self.index))?;
        let label = match &primitive.material {
            None => "DefaultMaterial",
            Some(handle) => handle.path()
                .filter(|p| p.without_label() == self.mesh.without_label())
                .and_then(AssetPath::label).filter(|label| is_material(label))
                .ok_or_else(|| format!("{path} 的材质引用无效"))?,
        };
        Ok(self.mesh.clone().with_label(format!("{label}/std")))
    }
}

impl MeshPresetMaterialOverrides {
    /// 预览与运行时只在已选材质的副本上修改作者指定的属性。
    pub fn apply(&self, material: &mut StandardMaterial) {
        if let Some(alpha) = self.alpha_mode {
            material.alpha_mode = match alpha {
                MeshPresetAlphaMode::Opaque => AlphaMode::Opaque,
                MeshPresetAlphaMode::Mask { cutoff } => AlphaMode::Mask(cutoff),
                MeshPresetAlphaMode::Blend => AlphaMode::Blend,
            };
        }
        if let Some(double) = self.double_sided {
            material.double_sided = double;
            material.cull_mode = (!double).then_some(Face::Back);
        }
    }
}
