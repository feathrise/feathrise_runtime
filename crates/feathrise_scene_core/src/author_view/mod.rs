//! 作者视图输入。编辑器写入相机和预览资源，工程视口与场景运行库直接读取同一份组件。

mod components;
mod resources;

pub use components::{GridView, SelectionOutline, ShadingView, supports_selection_outline};
pub use resources::{TerrainBackfacesPreview, TerrainGridPreview, TerrainShadingPreview};
