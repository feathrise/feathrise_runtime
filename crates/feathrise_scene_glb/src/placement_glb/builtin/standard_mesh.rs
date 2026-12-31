//! 作者配方不在场景几何摘要里。允许顶点表重排，索引展开后的面角顺序仍须与作者边界一一对应。
use super::*;
use feathrise_scene_data::mesh::{builtin_uv0, expand_triangles};

struct Rows<'a> {
    bytes: &'a [u8],
    width: usize,
    stride: usize,
    count: usize,
}

impl<'a> Rows<'a> {
    fn read(document: &Value, bin: &'a [u8], reference: &Value, shape: &str) -> Result<Self, String> {
        let accessor = &document["accessors"][index(reference)?];
        let view = &document["bufferViews"][index(&accessor["bufferView"])?];
        if accessor["type"] != shape || accessor.get("sparse").is_some()
            || accessor.get("normalized").is_some_and(|v| v != false)
            || view["buffer"] != 0 || document["buffers"][0].get("uri").is_some()
            || view.get("extensions").is_some()
        { return Err("内置网格访问器布局不受支持".into()); }
        let width = match (shape, index(&accessor["componentType"])?) {
            ("VEC3", 5126) => 12,
            ("VEC2", 5126) => 8,
            ("SCALAR", 5121) => 1,
            ("SCALAR", 5123) => 2,
            ("SCALAR", 5125) => 4,
            _ => return Err("内置网格顶点或索引分量类型不受支持".into()),
        };
        let count = index(&accessor["count"])?;
        let stride = view.get("byteStride").map(index).transpose()?.unwrap_or(width);
        let offset = view.get("byteOffset").map(index).transpose()?.unwrap_or(0);
        let start = accessor.get("byteOffset").map(index).transpose()?.unwrap_or(0);
        let length = index(&view["byteLength"])?;
        let bytes = bin.get(..index(&document["buffers"][0]["byteLength"])?)
            .and_then(|b| b.get(offset..)).and_then(|b| b.get(..length)).and_then(|b| b.get(start..))
            .ok_or("内置网格缓冲视图越界")?;
        if count == 0 || stride < width || bytes.len() < width || count - 1 > (bytes.len() - width) / stride {
            return Err("内置网格访问器越界".into());
        }
        Ok(Self { bytes, width, stride, count })
    }

    fn row(&self, i: usize) -> &[u8] {
        let start = i * self.stride;
        &self.bytes[start..start + self.width]
    }

    fn index(&self, i: usize) -> usize {
        let mut value = [0; 4];
        value[..self.width].copy_from_slice(self.row(i));
        u32::from_le_bytes(value) as usize
    }

    fn matches(&self, i: usize, expected: &[f32]) -> bool {
        // 正负零表示同一坐标；其他分量逐项精确比较，不能用容差丢掉实际顶点编辑。
        self.row(i).chunks_exact(4).zip(expected).all(|(bytes, &value)|
            f32::from_le_bytes(bytes.try_into().unwrap()) == value)
    }
}

pub(super) fn verify(
    document: &Value, bin: &[u8], primitive: &Value, target: &ScenePlacementAssetTarget, legacy: bool,
) -> Result<(), String> {
    if primitive.get("mode").is_some_and(|v| v != 4) {
        return Err("内置网格图元必须为三角列表".into());
    }
    let attributes = &primitive["attributes"];
    let positions = Rows::read(document, bin, &attributes["POSITION"], "VEC3")?;
    let normals = Rows::read(document, bin, &attributes["NORMAL"], "VEC3")?;
    let uv = attributes.get("TEXCOORD_0").map(|attr| Rows::read(document, bin, attr, "VEC2")).transpose()?;
    let indices = primitive.get("indices").map(|attr| Rows::read(document, bin, attr, "SCALAR")).transpose()?;
    let geometry = target.editable_geometry().ok_or("内置几何无效")?;
    let count = geometry.triangles().len() * 3;
    if positions.count != normals.count || uv.as_ref().map_or(!legacy, |uv| uv.count != positions.count)
        || indices.as_ref().map_or(positions.count, |v| v.count) != count || positions.count > count
    { return Err("内置网格的顶点、索引或 UV 数量与配方不一致".into()); }
    let surface = expand_triangles(&geometry);
    let mut seen = vec![false; positions.count];
    // 编辑器按三角和角序号重建多边面，单纯比较三角集合会把边界套到其他表面。
    for (i, generated) in builtin_uv0(&geometry, is_cuboid(target)).enumerate() {
        let vertex = indices.as_ref().map_or(i, |v| v.index(i));
        *seen.get_mut(vertex).ok_or("内置网格三角索引越界")? = true;
        if !positions.matches(vertex, &surface.positions[i]) || !normals.matches(vertex, &surface.normals[i])
            || uv.as_ref().is_some_and(|v| !v.matches(vertex, &generated))
        {
            return Err(format!("标准网格面角 {i} 的位置、法线、拓扑或 UV 与内置配方不一致"));
        }
    }
    if seen.contains(&false) { return Err("标准网格包含内置配方未使用的孤立点".into()); }
    Ok(())
}
