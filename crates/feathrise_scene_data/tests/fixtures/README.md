# 公共内容测试夹具

`vegetation_presets.json` 包含七个稳定 ID，分别对应四种 Blade 和三种 Mesh，每种各有四档。默认工程目录为空。

`gltf/fixture_vegetation.gltf` 是带中性材质的合成四面体，内嵌 152 字节数据，用于测试 glTF 加载、异步失败恢复、近场碰撞和目录换代。

夹具通过 `#Material0/std` 加载 Bevy 生成的 `StandardMaterial`。`#Material0` 指向原始 glTF 材质描述。场景回归使用真实的 `PbrPlugin` 进行转换，并核对生成材质的颜色和粗糙度。
