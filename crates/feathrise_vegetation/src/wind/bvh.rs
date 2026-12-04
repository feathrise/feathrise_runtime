//! 在后台将局部盒体编为紧凑的无栈 BVH，顶点只访问包含植株根部的分支。

use bevy::prelude::*;

pub(super) type Word = [u32; 4]; // 与 WESL vec4<u32> 一致，索引保留原始位。

/// 一个局部单位盒的仿射变换、归一化风强与世界米制边缘过渡。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WindBox {
    pub transform: GlobalTransform,
    pub strength: f32,
    pub edge_fade: f32,
}

struct Leaf {
    id: Entity,
    center: Vec3,
    half_extent: Vec3,
    planes: [Vec4; 3],
    wind: Vec2,
    fade: f32,
}

impl Leaf {
    fn new(id: Entity, wind_box: WindBox) -> Option<Self> {
        let transform = wind_box.transform.affine();
        let matrix = transform.matrix3;
        let center = Vec3::from(transform.translation);
        let half_extent =
            Vec3::from((matrix.x_axis.abs() + matrix.y_axis.abs() + matrix.z_axis.abs()) * 0.5);
        let det = matrix.determinant();
        if !det.is_finite()
            || det == 0.0
            || !(center.abs() + half_extent).is_finite()
            || !wind_box.strength.is_finite()
            || !wind_box.edge_fade.is_finite()
        {
            return None; // 退化盒没有可采样体积，损坏数据不能污染 GPU 场。
        }
        let inverse_rows = matrix.inverse().transpose();
        let plane = |row: Vec3A| {
            let length = row.length();
            let inverse_length = length.recip();
            (inverse_length.is_finite() && inverse_length > 0.0)
                .then(|| (Vec3::from(row) * inverse_length).extend(0.5 * inverse_length))
        };
        // 逆矩阵的行是局部坐标轴的世界梯度。归一化以后可直接计算到对应面的米制距离，含父级非均匀缩放。
        let planes = [
            plane(inverse_rows.x_axis)?,
            plane(inverse_rows.y_axis)?,
            plane(inverse_rows.z_axis)?,
        ];
        let forward = -Vec3::from(matrix.z_axis).try_normalize()?;
        let horizontal = forward.xz();
        let direction = if horizontal.length_squared() > 1e-12 {
            horizontal.normalize()
        } else {
            Vec2::ZERO
        };
        Some(Self {
            id,
            center,
            half_extent,
            planes,
            wind: direction * wind_box.strength.clamp(0.0, 1.0),
            fade: wind_box.edge_fade.max(0.0),
        })
    }
}

fn word(value: Vec4) -> Word {
    value.to_array().map(f32::to_bits)
}

/// 供世界点查询使用的原风盒索引。同一跳转、边距和权重规则也用于 field.wesl。
pub(super) fn sample(words: &[Word], point: Vec3) -> (Vec2, f32) {
    if !point.is_finite() {
        return (Vec2::ZERO, 0.0);
    }
    let unpack = |word: Word| Vec4::from_array(word.map(f32::from_bits));
    let mut cursor = 1;
    let mut sum = Vec2::ZERO;
    let mut total = 0.0;
    let mut strongest = 0.0_f32;
    while cursor < words.len() {
        let lower = words[cursor];
        let upper = words[cursor + 1];
        if point.cmplt(unpack(lower).truncate()).any() || point.cmpgt(unpack(upper).truncate()).any() {
            cursor = lower[3] as usize;
            continue; // 无须枚举不包含玩家位置的整棵子树。
        }
        cursor += 2;
        if upper[3] == 0 {
            continue;
        }
        let center = unpack(words[cursor]);
        let delta = point - center.truncate();
        let distance = words[cursor + 1..cursor + 4].iter().fold(f32::INFINITY, |nearest, &word| {
            let plane = unpack(word);
            nearest.min(plane.w - delta.dot(plane.truncate()).abs())
        });
        if distance >= 0.0 {
            let weight = if center.w > 0.0 {
                let t = (distance / center.w).min(1.0);
                t * t * (3.0 - 2.0 * t)
            } else {
                1.0
            };
            sum += unpack(words[cursor + 4]).xy() * weight;
            total += weight;
            strongest = strongest.max(weight);
        }
        cursor = lower[3] as usize;
    }
    if total > 0.0 { (sum / total, strongest) } else { (Vec2::ZERO, 0.0) }
}

pub(super) fn is_valid_box(id: Entity, wind_box: WindBox) -> bool {
    Leaf::new(id, wind_box).is_some()
}

fn node(leaves: &mut [Leaf], words: &mut Vec<Word>) {
    let index = words.len();
    words.extend([[0; 4]; 2]);
    let (min, max, center_min, center_max) = leaves.iter().fold(
        (
            Vec3::splat(f32::INFINITY),
            Vec3::splat(f32::NEG_INFINITY),
            Vec3::splat(f32::INFINITY),
            Vec3::splat(f32::NEG_INFINITY),
        ),
        |(min, max, center_min, center_max), leaf| {
            (
                min.min(leaf.center - leaf.half_extent),
                max.max(leaf.center + leaf.half_extent),
                center_min.min(leaf.center),
                center_max.max(leaf.center),
            )
        },
    );
    let leaf = leaves.len() == 1;
    if leaf {
        let item = &leaves[0];
        words.push(word(item.center.extend(item.fade)));
        words.extend(item.planes.map(word));
        words.push(word(item.wind.extend(0.0).extend(0.0)));
    } else {
        // 中位数保证索引深度随作者盒体数量对数增长，重叠盒无须复制到许多空间网格。
        let extent = (center_max - center_min).to_array();
        let axis = (0..3)
            .max_by(|&a, &b| extent[a].total_cmp(&extent[b]))
            .unwrap();
        let mid = leaves.len() / 2;
        leaves.select_nth_unstable_by(mid, |a, b| {
            a.center[axis]
                .total_cmp(&b.center[axis])
                .then(a.id.cmp(&b.id))
        });
        let (left, right) = leaves.split_at_mut(mid);
        node(left, words);
        node(right, words);
    }
    // 深度优先顺序让包围盒未命中的着色器直接跳过整棵子树。下一条是左子树或叶负载。
    words[index] = word(min.map(f32::next_down).extend(0.0));
    words[index][3] = words.len() as u32;
    words[index + 1] = word(max.map(f32::next_up).extend(0.0));
    words[index + 1][3] = u32::from(leaf);
}

pub(super) fn build(
    boxes: impl Iterator<Item = (Entity, WindBox)>,
    storage_limit: u64,
) -> (usize, Option<Vec<Word>>) {
    let mut leaves: Vec<_> = boxes
        .filter_map(|(id, wind_box)| Leaf::new(id, wind_box))
        .collect();
    if leaves.is_empty() {
        return (0, Some(vec![[1, 0, 0, 0]]));
    }
    // 双缓冲各自只受设备 storage binding 字节限制，不截断作者列表或逐帧扫描实体。
    let word_count = 9_u64 * leaves.len() as u64 - 1;
    if word_count * 16 > storage_limit {
        return (leaves.len(), None);
    }
    let mut words = Vec::with_capacity(word_count as usize);
    words.push([word_count as u32, 0, 0, 0]);
    node(&mut leaves, &mut words);
    debug_assert_eq!(words.len(), word_count as usize);
    (leaves.len(), Some(words))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transformed_face_distance_and_forward_are_in_world_space() {
        let entity = World::new().spawn_empty().id();
        let transform = GlobalTransform::from(
            Transform::from_xyz(16.0, 3.0, -9.0)
                .with_rotation(Quat::from_rotation_y(std::f32::consts::FRAC_PI_2))
                .with_scale(Vec3::new(8.0, 4.0, 2.0)),
        );
        let leaf = Leaf::new(
            entity,
            WindBox {
                transform,
                strength: 0.8,
                edge_fade: 0.5,
            },
        )
        .unwrap();
        let sample = transform.transform_point(Vec3::new(0.0, 0.0, 0.25));
        let face = leaf.planes[2];
        assert!((face.w - face.truncate().dot(sample - leaf.center).abs() - 0.5).abs() < 1e-5);
        assert!(leaf.wind.abs_diff_eq(Vec2::NEG_X * 0.8, 1e-6));
        assert_eq!(leaf.fade, 0.5);
    }

    #[test]
    fn overlapping_leaves_are_preserved_and_subtrees_have_escape_offsets() {
        let mut world = World::new();
        let left = world.spawn_empty().id();
        let right = world.spawn_empty().id();
        let region = WindBox {
            transform: GlobalTransform::IDENTITY,
            strength: 0.5,
            edge_fade: 0.25,
        };
        let opposing = WindBox {
            transform: GlobalTransform::from(Transform::from_rotation(Quat::from_rotation_y(
                std::f32::consts::PI,
            ))),
            ..region
        };
        let (count, words) = build([(left, region), (right, opposing)].into_iter(), 4096);
        let words = words.unwrap();
        assert_eq!(count, 2);
        assert_eq!(words[0][0] as usize, words.len());
        assert_eq!(words[1][3] as usize, words.len());
        assert_eq!(words[3][3], 10); // 左分支之后保留右分支，即使两个盒完全重叠。
        assert_eq!(words[10][3] as usize, words.len());
        assert_eq!(words[4][3], 1);
        assert_eq!(words[11][3], 1);
        assert!((f32::from_bits(words[9][1]) + f32::from_bits(words[16][1])).abs() < 1e-6);
    }
}
