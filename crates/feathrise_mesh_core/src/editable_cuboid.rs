//! 可编辑立方体的固定共享拓扑与半毫米坐标转换。几何校验与普通编辑网格共用。

/// 顶点索引按XYZ正向位排列：0---、1+--、2-+-、3++-、4--+、5+-+、6-++、7+++。
pub const EDITABLE_CUBOID_EDGES: [[usize; 2]; 12] = [
    [0, 1], [2, 3], [4, 5], [6, 7],
    [0, 2], [1, 3], [4, 6], [5, 7],
    [0, 4], [1, 5], [2, 6], [3, 7],
];

/// 六个外向四边面，依次为-X、+X、-Y、+Y、-Z、+Z；相邻面复用真实共享顶点。
pub const EDITABLE_CUBOID_FACES: [[usize; 4]; 6] = [
    [0, 4, 6, 2], [1, 3, 7, 5], [0, 1, 5, 4],
    [2, 6, 7, 3], [0, 2, 3, 1], [4, 5, 7, 6],
];

/// 每面固定沿0→2三角化，显示、碰撞和面选择必须消费完全相同的十二个三角形。
pub const EDITABLE_CUBOID_TRIANGLES: [[usize; 3]; 12] = [
    [0, 4, 6], [0, 6, 2], [1, 3, 7], [1, 7, 5],
    [0, 1, 5], [0, 5, 4], [2, 6, 7], [2, 7, 3],
    [0, 2, 3], [0, 3, 1], [4, 5, 7], [4, 7, 6],
];

/// 输入为完整毫米边长，在半毫米坐标系中恰为半长，奇数尺寸也能保持中心不变。
/// 这里只检查坐标能否表示，场景参数限制与几何有效性仍由调用方按原入口核验。
pub fn cuboid_vertices_half_mm(size_mm: [u32; 3]) -> Option<[[i32; 3]; 8]> {
    let [Ok(x), Ok(y), Ok(z)] = size_mm.map(i32::try_from) else { return None; };
    Some(std::array::from_fn(|index| [
        if index & 1 == 0 { -x } else { x },
        if index & 2 == 0 { -y } else { y },
        if index & 4 == 0 { -z } else { z },
    ]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::validate_cuboid;

    #[test]
    fn editable_fixed_topology_is_closed_outward_and_allows_warped_faces() {
        let mut vertices = cuboid_vertices_half_mm([2_000; 3]).unwrap();
        vertices[7] = [2_500, 2_800, 1_700];
        validate_cuboid(&vertices).unwrap();
        // 内凹角仍是合法闭壳；不能把点编辑偷换成只允许凸包的尺寸调整。
        vertices[7] = [500, 500, 500];
        validate_cuboid(&vertices).unwrap();
        for edge in EDITABLE_CUBOID_EDGES {
            assert_eq!(EDITABLE_CUBOID_FACES.iter().filter(|face| (0..4).any(|i| [face[i], face[(i+1)%4]] == edge || [face[(i+1)%4], face[i]] == edge)).count(), 2);
        }
    }
}
