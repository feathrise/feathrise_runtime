//! 场景地形的窗口规划与后台计算。可见性和事务提交由场景实例调度。
pub mod pages;
pub mod layered;
pub mod volume;

/// 只装配无状态计算入口。后台额度、请求票据和采用时机仍由实例持有。
pub fn install(app: &mut bevy::prelude::App) {
    app.insert_resource(pages::HEIGHT_PAGE_JOBS);
    app.insert_resource(layered::CHUNK_JOBS);
    app.insert_resource(volume::VOLUME_JOBS);
}
