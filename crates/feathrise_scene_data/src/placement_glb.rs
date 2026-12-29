//! 节点身份由场景动作绑定和 GLB 读写共用。共享数据不引入文件编解码或作者写入逻辑。

/// Blender 新增网格按名称派生身份，首次保存后沿用稳定节点属性。
pub fn placement_node_id(custom_id: Option<&str>, name: Option<&str>, mesh: bool) -> Option<String> {
    custom_id.map(str::to_owned).or_else(|| {
        mesh.then_some(name).flatten().filter(|name| !name.is_empty())
            .map(|name| format!("glb-{}", crate::authoring_io::bytes_hash(name.as_bytes())))
    })
}
