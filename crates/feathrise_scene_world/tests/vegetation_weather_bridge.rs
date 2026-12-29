//! 独立编译天气植被桥，局部风与正式场景使用同一个已采用实例类型。

use feathrise_scene_world as placement_data;

#[path = "../src/shared/vegetation_weather/mod.rs"]
// 直接编译正式桥源码与邻接测试，不复制映射逻辑。
mod vegetation_weather; // 独立集成测试只用于验证当前桥行为。
