//! Blade 接收的已采用 Clipmap 高度快照；不持有场景 ECS 或整图高度数据。
use bevy::ecs::query::QueryItem; // 提取主世界只读组件。
use bevy::prelude::*; // 轻量句柄与数学类型。
use bevy::render::extract_component::ExtractComponent; // 将快照同步到渲染世界。
use bevy::render::sync_component::SyncComponent; // 保持目标组件生命周期一致。

/// GPU 草根和 CPU 作者查询共同支持的显示环带硬上限；倍率从1到2^15最多十六层。
pub const GPU_BLADE_CLIPMAP_MAX_BANDS: usize = 16;

/// 一个已经采用的矩形显示环带；局部格坐标与地形组合 Mesh 完全一致。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GpuBladeClipmapBand {
    pub inner_half_cells: UVec2, // 当前几何Mip格中的矩形洞口半径；首层为零。
    pub outer_half_cells: UVec2, // 当前几何Mip格中的矩形外边界半径。
    pub geometry_mip: u32,       // 相对作者基础格距的二次幂指数。
}

/// 地形和植被共同使用的完整已采用分页高度；三个修订依次为场景、高度、视图身份。
#[derive(Component, Clone, Debug, PartialEq)] // 每帧只复制两个资产句柄与固定参数。
pub struct GpuBladeClipmapHeight {
    pub stitches: std::sync::Arc<super::GpuBladeClipmapStitches>,
    /// 与地形所有pass相同的固定矩形裁切；洞内不会生成悬空草根。
    pub holes: [Vec4; 32],
    pub hole_count: u32,
    // Scene 负责原子发布；库不反向依赖具体场景实现。
    pub atlas: Handle<Image>, // R16Unorm 二维数组，各层是一张独立高度页。
    pub page_table: Handle<Image>, // RGBA32Uint 紧凑页表，编码 layer+1、minY、spanY。
    pub world_min: Vec2,      // 有限场景世界 X/Z 最小角。
    pub world_max: Vec2,      // 有限场景世界 X/Z 最大角。
    pub cell_size: Vec2,      // 最细层作者格距，地形显示使用同一格距。
    pub logical_cells: UVec2, // 两轴完整逻辑单元数，仅用于页寻址。
    pub max_mip: u32,         // 最高持久父页级别，与草叶 LOD 无关。
    pub fine_center: Vec2,    // 当前已采用视图最细层吸附中心。
    pub bands: [GpuBladeClipmapBand; GPU_BLADE_CLIPMAP_MAX_BANDS], // 从内向外的实际可变环带。
    pub band_count: u32,      // 有效前缀长度；不得超过固定十六槽。
    pub height_min: f32,      // 全图保守高度下界，用于草窗和瓦片剔除。
    pub height_max: f32,      // 全图保守高度上界，用于草窗和瓦片剔除。
    pub revision: [u64; 3],   // 场景代次、高度采用修订、视图修订共同拒绝旧输出。
    pub missing_pages: [UVec4; 16], // 每个实际采样Mip一个缺页掩码，草、水、笔刷和CPU地表查询共用。
    pub ready: bool,          // 仅完整已采用快照允许 Compute，未就绪不得回退平地。
} // 完成与场景无关的公共高度契约。

// 合法地形每轴最多256页，旧页键的最高位始终为零。扩大窗口时保留原有uniform布局。
const PAGE_BITMAP: u32 = 1 << 31;

fn unpack_tile(key: u32) -> UVec2 {
    UVec2::new(key & 0xffff, key >> 16)
}

#[doc(hidden)]
impl GpuBladeClipmapHeight {
    /// 四页以内保留原始页键。更大窗口用最小角、行宽和64位相对页位图，矩形内已驻留页仍然可见。
    pub fn encode_missing_pages(tiles: &[UVec2]) -> Option<UVec4> {
        let mut mask = UVec4::ZERO;
        let mut min = UVec2::splat(u32::MAX);
        let mut max = UVec2::ZERO;
        for (index, &tile) in tiles.iter().enumerate() {
            if tile.max_element() > 255 {
                return None;
            }
            if tiles.len() <= 4 {
                mask[index] = (tile.x | (tile.y << 16)) + 1;
            } else {
                min = min.min(tile);
                max = max.max(tile);
            }
        }
        if tiles.len() <= 4 {
            return Some(mask);
        }
        let size = max - min + UVec2::ONE;
        if size.x * size.y > 64 {
            return None; // 非法窗口不能截断缺页或让越界位回绕到另一页。
        }
        mask.x = PAGE_BITMAP | size.x;
        mask.y = min.x | (min.y << 16);
        for &tile in tiles {
            let offset = tile - min;
            let bit = offset.y * size.x + offset.x;
            mask[2 + (bit / 32) as usize] |= 1 << (bit % 32);
        }
        Some(mask)
    }

    /// 点查询与共享着色器 clipmap_page_missing 使用相同的行边界和位序。
    pub fn page_missing(mask: UVec4, tile: UVec2) -> bool {
        if tile.max_element() > 255 {
            return true;
        }
        if mask.x & PAGE_BITMAP == 0 {
            return mask.to_array().contains(&((tile.x | (tile.y << 16)) + 1));
        }
        let min = unpack_tile(mask.y);
        let width = mask.x ^ PAGE_BITMAP;
        if !(1..=64).contains(&width) {
            return true;
        }
        if tile.cmplt(min).any() || tile.x - min.x >= width {
            return false;
        }
        let bit = (tile.y - min.y) * width + (tile.x - min.x);
        bit < 64 && mask[2 + (bit / 32) as usize] & (1 << (bit % 32)) != 0
    }

    /// 连续笔划只遍历确实缺失的页，不用整块外接矩形切断笔划。
    pub fn missing_tiles(mask: UVec4) -> impl Iterator<Item = UVec2> {
        let mut keys = mask.to_array().into_iter().filter(|&key| key != 0);
        let mut bits = u64::from(mask.z) | (u64::from(mask.w) << 32);
        std::iter::from_fn(move || {
            if mask.x & PAGE_BITMAP == 0 {
                return keys.next().map(|key| unpack_tile(key - 1));
            }
            let width = mask.x ^ PAGE_BITMAP;
            if bits == 0 || width == 0 {
                return None;
            }
            let bit = bits.trailing_zeros();
            bits &= bits - 1;
            Some(unpack_tile(mask.y) + UVec2::new(bit % width, bit / width))
        })
    }
}

impl ExtractComponent<bevy::render::RenderApp> for GpuBladeClipmapHeight {
    // 强句柄保证地形和草地使用同一资源生命期。
    type QueryData = &'static Self; // 主世界只读完整快照。
    type QueryFilter = (); // 所有分页草窗都需同步移除与更新。
    type Out = Self; // 渲染世界保留同型轻量数据。
    fn extract_component(item: QueryItem<'_, '_, Self::QueryData>) -> Option<Self::Out> {
        // 不复制页像素。
        Some(item.clone()) // 只克隆句柄和固定数量参数。
    } // 完成快照提取。
} // 完成 ExtractComponent 实现。
impl SyncComponent<bevy::render::RenderApp> for GpuBladeClipmapHeight {
    // 组件卸载时同步清理渲染副本。
    type Target = Self; // 不派生额外实体或资源。
} // 完成同步契约。

#[test]
fn clipmap_missing_pages_preserve_legacy_keys_and_sparse_bitmap_boundaries() {
    let legacy = [UVec2::ZERO, UVec2::X, UVec2::Y, UVec2::splat(255)];
    let mask = GpuBladeClipmapHeight::encode_missing_pages(&legacy).unwrap();
    assert_eq!(mask, UVec4::new(1, 2, 65537, 0xff0100));
    assert!(GpuBladeClipmapHeight::missing_tiles(mask).eq(legacy));

    // 覆盖低/高字分界、最后一位、最大地形页坐标及相邻行不能串位。
    for origin in [UVec2::new(5, 9), UVec2::splat(248)] {
        let tiles = [0, 7, 8, 31, 32, 63].map(|bit| origin + UVec2::new(bit % 8, bit / 8));
        let mask = GpuBladeClipmapHeight::encode_missing_pages(&tiles).unwrap();
        assert!(GpuBladeClipmapHeight::missing_tiles(mask).eq(tiles));
        for y in origin.y - 1..=(origin.y + 8).min(255) {
            for x in origin.x - 1..=(origin.x + 8).min(255) {
                let tile = UVec2::new(x, y);
                assert_eq!(GpuBladeClipmapHeight::page_missing(mask, tile), tiles.contains(&tile));
            }
        }
    }
    let oversized = [0, 1, 2, 3, 64].map(|x| UVec2::new(x, 0));
    assert!(GpuBladeClipmapHeight::encode_missing_pages(&oversized).is_none());
    assert!(GpuBladeClipmapHeight::encode_missing_pages(&[UVec2::splat(256)]).is_none());
}
