//! 构造或解码时验证拓扑、坐标和实际三角。相交的表面仍按原索引独立编辑。

use super::{EDITABLE_CUBOID_EDGES, MeshFace, spatial::TriangleIndex, triangulation::visit_face_triangles};
use bevy::math::{DVec3, Vec3};
use std::collections::{HashMap, HashSet};
use std::num::NonZeroU32;

pub(super) struct DerivedMesh {
    pub(super) edges: Vec<[usize; 2]>,
    pub(super) edge_faces: Vec<[usize; 2]>,
    pub(super) triangles: Vec<[usize; 3]>,
    pub(super) surface: Vec<(usize, [usize; 3])>,
    pub(super) face_starts: Vec<usize>,
    pub(super) points: Vec<DVec3>,
    pub(super) bounds: ([i32; 3], [i32; 3]),
    pub(super) spatial: TriangleIndex,
}

pub(super) fn validate(vertices: &[[i32; 3]], faces: &[MeshFace], open_surface: bool) -> Result<DerivedMesh, String> {
    let (points, render_points, bounds) = points(vertices)?;
    let (edges, edge_faces) = validate_topology(vertices.len(), faces, open_surface)?;
    let mut triangles = Vec::with_capacity(2 * vertices.len() - 4);
    let mut surface = Vec::with_capacity(triangles.capacity());
    let mut face_starts = Vec::with_capacity(faces.len() + 1);
    // 穿透会让闭壳不同部分的有向体积互相抵消，整面越过对面还会改变符号。
    // 保留原绕序，按每个实际渲染三角判断是否退化，不能通过总体积推断几何无效。
    for (face_index, face) in faces.iter().enumerate() {
        face_starts.push(triangles.len());
        visit_face_triangles(face, &points, |triangle| {
            validate_triangle(triangle, &points, &render_points)?;
            triangles.push(triangle);
            surface.push((face_index, triangle));
            Ok(())
        })?;
    }
    face_starts.push(triangles.len());
    let spatial = TriangleIndex::build(&triangles, &points);
    Ok(DerivedMesh { edges, edge_faces, triangles, surface, face_starts, points, bounds, spatial })
}

fn point_coordinates(point: [i32; 3]) -> Result<(DVec3, Vec3), String> {
    if point.iter().any(|value| !(-20_000_000..=20_000_000).contains(value)) {
        return Err("可编辑网格顶点必须位于本地各轴±10000米范围内".into());
    }
    Ok((DVec3::from_array(point.map(f64::from)), Vec3::from_array(point.map(|v| v as f32 * 0.0005))))
}

fn validate_triangle(triangle: [usize; 3], points: &[DVec3], render_points: &[Vec3]) -> Result<(), String> {
    let [a, b, c] = triangle.map(|index| points[index]);
    if (b - a).cross(c - a).length_squared() < 0.5 {
        return Err("可编辑网格不能包含退化三角形".into());
    }
    let [a, b, c] = triangle.map(|index| render_points[index]);
    if (b.as_dvec3() - a.as_dvec3()).cross(c.as_dvec3() - a.as_dvec3()).length_squared() == 0.0
        || (b - a).cross(c - a).length_squared() == 0.0
    {
        return Err("可编辑网格三角形在当前坐标精度下退化".into());
    }
    Ok(())
}

const DUPLICATE_POINT: &str = "可编辑网格顶点重合或在当前坐标精度下塌缩";

/// 固定八点配方在场景校验时直接使用栈数组，无需为每个对象重建邻接和拾取索引。
pub(crate) fn validate_cuboid(vertices: &[[i32; 3]; 8]) -> Result<(), String> {
    let mut points = [DVec3::ZERO; 8];
    let mut render_points = [Vec3::ZERO; 8];
    for (i, &point) in vertices.iter().enumerate() {
        let (local, render) = point_coordinates(point)?;
        if render_points[..i].contains(&render) { return Err(DUPLICATE_POINT.into()); }
        points[i] = local;
        render_points[i] = render;
    }
    for triangle in crate::EDITABLE_CUBOID_TRIANGLES {
        validate_triangle(triangle, &points, &render_points)?;
    }
    Ok(())
}

type LocalPoints = (Vec<DVec3>, Vec<Vec3>, ([i32; 3], [i32; 3]));

fn points(vertices: &[[i32; 3]]) -> Result<LocalPoints, String> {
    let mut seen_render = HashSet::with_capacity(vertices.len());
    let mut points = Vec::with_capacity(vertices.len());
    let mut render_points = Vec::with_capacity(vertices.len());
    let [mut min, mut max] = [vertices[0]; 2];
    for &point in vertices {
        let (local, render) = point_coordinates(point)?;
        // 相同的整数坐标一定映射到相同的渲染坐标，这里同时检查量化后重合的不同点。
        if !seen_render.insert(render.to_array().map(f32::to_bits)) {
            return Err(DUPLICATE_POINT.into());
        }
        min = std::array::from_fn(|i| min[i].min(point[i]));
        max = std::array::from_fn(|i| max[i].max(point[i]));
        points.push(local);
        render_points.push(render);
    }
    Ok((points, render_points, (min, max)))
}

#[derive(Clone, Copy)]
struct EdgeUse {
    endpoints: [usize; 2],
    sides: [Option<NonZeroU32>; 2],
}

fn ordered(a: usize, b: usize) -> [usize; 2] { [a.min(b), a.max(b)] }

type EdgesWithFaces = (Vec<[usize; 2]>, Vec<[usize; 2]>);

fn validate_topology(count: usize, faces: &[MeshFace], open_surface: bool) -> Result<EdgesWithFaces, String> {
    let mut canonical_faces = HashSet::with_capacity(faces.len());
    // 无柄曲面的 Euler 值为 2 - 边界环数。每个边界环至少消耗三个不同的边界点。
    let closed_edges = count + faces.len() - 2;
    let edge_budget = closed_edges + if open_surface { count / 3 } else { 0 };
    let topology_error = if open_surface { "开口网格必须保持连续，边界须分别组成闭环" } else { "当前编辑网格必须保持单一无孔闭壳" };
    let mut edge_lookup = HashMap::with_capacity(closed_edges);
    let mut edges = Vec::<EdgeUse>::with_capacity(closed_edges);
    let mut incident = vec![Vec::new(); count];

    for (face_index, face) in faces.iter().enumerate() {
        face.validate(count)?;
        let mut canonical = face.vertices;
        canonical[..face.indices().len()].sort_unstable();
        if !canonical_faces.insert((face.vertex_count, canonical)) {
            return Err("可编辑网格不能包含重复面".into());
        }
        let side_index = NonZeroU32::new(face_index as u32 + 1).expect("作者面数低于u32上界");
        let boundary = face.indices();
        for (&from, &to) in boundary.iter().zip(boundary.iter().cycle().skip(1)) {
            let [from, to] = [from as usize, to as usize];
            let index = match edge_lookup.entry(ordered(from, to)) {
                std::collections::hash_map::Entry::Occupied(entry) => *entry.get(),
                std::collections::hash_map::Entry::Vacant(entry) => {
                    // 及早拒绝不能满足当前 Euler 值的输入，限制临时邻接占用。
                    if edges.len() == edge_budget {
                        return Err(topology_error.into());
                    }
                    let index = edges.len();
                    edges.push(EdgeUse { endpoints: [from, to], sides: [None; 2] });
                    incident[from].push(index);
                    incident[to].push(index);
                    *entry.insert(index)
                }
            };
            let edge = &mut edges[index];
            let direction = usize::from(edge.endpoints[0] != from);
            if edge.sides[direction].replace(side_index).is_some() {
                return Err("共享边需要两面反向连接，每个方向至多一个面".into());
            }
        }
    }
    drop(canonical_faces);
    if incident.iter().any(Vec::is_empty) {
        return Err("可编辑网格不能保留无关联顶点".into());
    }
    if edges.iter().any(|edge| edge.sides.contains(&None)) != open_surface {
        return Err(topology_error.into());
    }
    // 耳切边界最多16点，理论边数也已由Euler约束；临时邻接与校验哈希可先释放。
    validate_connected(&incident, &edges)?;
    validate_one_rings(&incident, &edges, faces.len())?;
    let boundary_loops = if open_surface { count_boundary_loops(&incident, &edges) } else { 0 };
    if closed_edges + boundary_loops != edges.len() {
        return Err(topology_error.into());
    }
    drop(incident);

    let mut ordered_edges = Vec::with_capacity(edges.len());
    let mut ordered_faces = Vec::with_capacity(edges.len());
    let mut old_indices = [usize::MAX; EDITABLE_CUBOID_EDGES.len()];
    let mut push = |edge: EdgeUse, endpoints| {
        ordered_edges.push(endpoints);
        let mut sides = edge.sides.map(|face| face_index(face));
        if endpoints != edge.endpoints {
            sides.swap(0, 1); // 旧八点保留历史边方向，关联面仍与发布边的正反一致。
        }
        ordered_faces.push(sides);
    };
    // 旧八基础边保留原来在面遍历之前的特定顺序；其余边按照首次遇到的方向和面顺序。
    for (slot, endpoints) in EDITABLE_CUBOID_EDGES.into_iter().enumerate() {
        if let Some(&index) = edge_lookup.get(&endpoints) {
            old_indices[slot] = index;
            push(edges[index], endpoints);
        }
    }
    for (index, edge) in edges.into_iter().enumerate() {
        if !old_indices.contains(&index) {
            push(edge, edge.endpoints);
        }
    }
    Ok((ordered_edges, ordered_faces))
}

fn face_index(face: Option<NonZeroU32>) -> usize {
    face.map_or(usize::MAX, |index| (index.get() - 1) as usize)
}

fn count_boundary_loops(incident: &[Vec<usize>], edges: &[EdgeUse]) -> usize {
    let mut visited = vec![false; incident.len()];
    let mut pending = Vec::new();
    let mut loops = 0;
    for (start, adjoining) in incident.iter().enumerate() {
        if visited[start] || !adjoining.iter().any(|&i| edges[i].sides.contains(&None)) {
            continue;
        }
        loops += 1;
        visited[start] = true;
        pending.push(start);
        while let Some(vertex) = pending.pop() {
            for edge in incident[vertex].iter().map(|&i| &edges[i]).filter(|edge| edge.sides.contains(&None)) {
                let [a, b] = edge.endpoints;
                let next = if a == vertex { b } else { a };
                if !std::mem::replace(&mut visited[next], true) {
                    pending.push(next);
                }
            }
        }
    }
    loops
}

fn validate_connected(incident: &[Vec<usize>], edges: &[EdgeUse]) -> Result<(), String> {
    let mut reached = vec![false; incident.len()];
    reached[0] = true;
    let mut pending = vec![0];
    while let Some(vertex) = pending.pop() {
        for &edge in &incident[vertex] {
            let [a, b] = edges[edge].endpoints;
            let neighbor = if a == vertex { b } else { a };
            if !std::mem::replace(&mut reached[neighbor], true) {
                pending.push(neighbor);
            }
        }
    }
    if reached.contains(&false) {
        return Err("可编辑网格包含分离的几何".into());
    }
    Ok(())
}

fn validate_one_rings(incident: &[Vec<usize>], edges: &[EdgeUse], faces: usize) -> Result<(), String> {
    // 不为每个点扫描全部面。在该点的双面边上连通并查集；时间只随已登记的边/面邻接增长。
    let mut parent = vec![0; faces];
    let mut size = vec![0; faces];
    for adjoining in incident {
        let mut boundary_edges = 0;
        for &edge in adjoining {
            for side in edges[edge].sides {
                let Some(face) = side else { boundary_edges += 1; continue; };
                let face = (face.get() - 1) as usize;
                parent[face] = face;
                size[face] = 1;
            }
        }
        let mut joins = 0;
        for &edge in adjoining {
            let [Some(a), Some(b)] = edges[edge].sides else { continue; };
            let [mut a, mut b] = [root(&mut parent, (a.get() - 1) as usize), root(&mut parent, (b.get() - 1) as usize)];
            if a != b {
                if size[a] < size[b] {
                    std::mem::swap(&mut a, &mut b);
                }
                parent[b] = a;
                size[a] += size[b];
                joins += 1;
            }
        }
        // 内点的一环为闭合圈，边界点必须恰有两条开口边，一环为连续的面链。
        if !matches!(boundary_edges, 0 | 2) || joins + 1 != adjoining.len() - boundary_edges / 2 {
            return Err("可编辑网格顶点的一环面必须连通，不能把多个壳粘在一点".into());
        }
    }
    Ok(())
}

fn root(parent: &mut [usize], mut face: usize) -> usize {
    while parent[face] != face {
        parent[face] = parent[parent[face]];
        face = parent[face];
    }
    face
}
