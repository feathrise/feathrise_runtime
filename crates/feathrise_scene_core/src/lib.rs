//! 场景基础契约：固定通道、视图资格、生命周期、输入许可和驻留所有权。
//!
//! 五个功能域保持各自模块与原调度行为；底座不依赖场景实现、设置或厂商后端。

pub mod constants;
pub mod cinematic;
pub mod author_view; // 作者相机与地形显示输入，渲染和材质接入仍由场景运行库负责。
pub mod view;
pub mod state;
pub mod input;
pub mod residency;
pub mod placement;
pub mod mesh_asset_versions; // 场景采用和编辑器共享同一组资产代次与事件收口。
