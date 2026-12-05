# feathrise_runtime

[简体中文](README.md) · **English**

The Bevy runtime library shared by the Feathrise (羽立) editor and Rust projects. It provides scenes, assets, rendering, terrain, water, vegetation, physics, and shared data formats. Each project supplies its own gameplay, characters, content presets, UI, and save policies through plugins.

Feathrise source code is available under either [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option. Third-party components retain their original licenses. [Third-party notices](THIRD_PARTY_NOTICES.md)

## Getting Started and Public API

The scene-based SDK uses Cargo package version `0.2.0`, Bevy 0.20.1, wgpu 30.0.1, and Rust 1.97.1 or later. [Quick Start](docs/quickstart.md) · [Using a Published Release](docs/crates-io.md)

`feathrise_plugin_api` is published separately from this repository. Its default feature set provides just the protocol and works independently of the editor and Bevy. You can develop plugins with the API package alone. [Standalone Plugin API and Examples](docs/native-plugins.md)

Open `examples/minimal_project/` for SDK-managed startup or `examples/minimal_project_plugin/` for a Bevy app that adds the runtime plugin. Each directory is a Cargo project. Run `cargo run --locked` from its directory. [Example Guide](docs/quickstart.md)

For local development, add the SDK as a path dependency.

```toml
[dependencies]
feathrise_runtime = { version = "0.2.0", path = "../feathrise_runtime" }
```

External projects configure patches that match their SDK version. The crates in this repository declare both `version` and `path`. Local builds use the source checkout, and published archives use the corresponding registry versions.

Configure rendering patches in the consuming project's root `Cargo.toml` or in an explicit Cargo configuration. A library's `[patch]` section applies only within its own workspace. The Bevy 0.20.1 source uses patches for `avian3d`, `bevy_anti_alias`, `bevy_render`, `bevy_core_pipeline`, `bevy_extract`, `wgpu-hal`, `dlss_wgpu`, and `wgpu-ffx`. The current source uses `tag = "0.3.0"` from the standalone patches repository, with the exact commit pinned in `Cargo.lock`. With the crates.io SDK, select the patches matching that release.

Feathrise uses `sdk-source.toml` to select the source for scene projects. For older projects that use the registry, `version` selects the published SDK version, and `git` and `rev` select the matching patches repository and revision.

The editor can use a local SDK source checkout. [Local SDK Development](docs/crates-io.md#本地修改)

Use `prepare_project` and `ProjectRuntimePlugin` to integrate the SDK into your own Bevy `App`. Register the project's asset sources first, then add the returned `AssetPlugin` and the runtime plugin. Your entry point configures the window, renderer, and task pools and calls `App::run`. `run(project, project_plugin)` provides the default launcher with editor preview support. See the [minimal project](docs/quickstart.md).

The crate root also exposes `ProjectContext`, `GameView`, `validate_saved_scene`, and the cancellable `validate_saved_scene_with_check`. `game_plugins::SceneRuntimePlugin` sets up scenes, environment, and rendering. The scene lifecycle uses `ScenePhase`.

- `project::ProjectViewOrigin` marks the spawn reference point in the saved scene being loaded.
- `project::SceneRuntimeObserver` is the anchor for nearby physics and streaming.
- `project::PrimarySceneView` marks the main camera created by the scene lifecycle for the environment and graphics quality systems.

Project plugins implement player creation and controls such as movement, jumping, and follow cameras. The current empty project loads a saved scene and presents its scene view. Third-person and fixed top-down `GameView` values carry 3D metadata. The editor and the project runtime each use their own Bevy `World`.

The shared settings library takes runtime inputs through `RenderSettings`, `SceneDisplaySettings`, and `EnvironmentPreviewSettings`. Projects manage their own configuration and persistence. They can reuse the FPS/F3 panel and LOD status and use reports to collect their own metrics.

## Scene Project Format

Look up the scene by `id` in the `scenes` array of `scenes/catalog.scene_catalog.json` under the primary asset root. Each entry's `folder` is relative to that root. Read the manifest at `<folder>/scene.scene_manifest.json`. A manifest's `subscenes` entries refer to scenes in the same catalog by `source_scene_id`.

New scenes set `placements_glb` to `true` and store placements in `<folder>/scene.glb`. If the field is absent or `false`, use `<folder>/placements.scene_placements.json`. The catalog, manifests, legacy placement JSON, and portal, vegetation, water and boundary JSON files use format version 2. Terrain surface JSON uses format version 3.

At the project root, `startup.scene.json` uses format version 2 to store the project identity, revision, and optional `startup_scene_id`. When no startup scene is specified, the runtime uses the first published scene. An empty catalog can start an empty world.

## Cargo Features

| Feature | Purpose |
| --- | --- |
| `raytracing` (default) | Compiles in ray tracing support. Activation depends on project settings and device support. |
| `default_font` (default) | Embeds the default Noto Sans CJK font and its OFL license text. |
| `asset_pak` | Loads base PAK archives and incremental asset snapshots exported by the editor. |
| `embedded_assets` | Embeds the current export's assets through `bevy_embedded_assets`; also enables `asset_pak`. |
| `dlss`, `dlss_frame_generation`, `rtx_rendering` | Integrate DLSS with Vulkan and ray tracing. [NGX and Streamline build requirements](crates/feathrise_frame_generation/README.md) |
| `fsr`, `fsr3_upscaling`, `fsr3_frame_generation` | Enable FSR upscaling and frame generation. Frame generation requires an explicitly supplied native ZIP or a native package explicitly built from source with the bundled scripts. |
| `test_panel` | Provides debugging tools that projects can enable. |
| `physics_debug`, `initial_items` | Retain compatibility with older feature names. |
| `validation` | Enables project validation and reporting. |

Enable `feathrise_runtime/validation` in project builds that need validation reports. The root crate's `project` and `app` modules share this flag for project startup and shared runtime setup, respectively.

The editor enables `feathrise_runtime/asset_pak` or `feathrise_runtime/embedded_assets` for the selected export mode. External assets need neither feature. Both modes verify and extract a complete snapshot into the system temporary directory before Bevy starts, then reuse the existing file asset source. First launch requires writable cache space for that snapshot. Projects pinned to an older Git revision must update both the SDK revision and their Cargo lockfile; adding a build flag alone is insufficient.

With `default_font` enabled, the runtime depends on the `feathrise_font` package from crates.io. That package reconstructs the original font at compile time and verifies its SHA-256 hash. The original OFL text ships with the font package and the runtime. Install `DefaultFontPlugin` after Bevy's `DefaultPlugins`. It replaces only Bevy's built-in default font and respects project-provided defaults and fonts set explicitly on widgets. The font is embedded in the executable and available independently of the source directory. Projects that supply their own font can set `default-features = false` and then enable features such as `raytracing` as needed.

## Build and Runtime Requirements

Check the default feature set from the SDK root.

```powershell
cargo check --locked -p feathrise_runtime
```

Windows builds use Rust 1.97.1 or later and MSVC. The SDK can be developed from a standalone checkout. Cargo fetches the public patches pinned in the lockfile. To work on the patches alongside the SDK, configure both the local patches and a separate development lockfile. Tests use project-independent fixtures included in the repository. [Local Development](docs/crates-io.md#本地修改) · [CI for Default and Validation Builds](docs/ci.md)

For FSR Frame Generation, set `FEATHRISE_FSR3_PACKAGE` to an existing local ZIP. The build verifies and extracts it, then links the patched DLL and static bridge library. This path works without the AMD or Vulkan SDKs, CMake, or compiling C++ for FSR. If you lack a prebuilt native package, use the scripts in the public package to build it from source with the required SDKs and native build tools. The machine running it needs a suitable Vulkan graphics driver and the Microsoft Visual C++ 2015–2022 x64 Redistributable. FSR remains experimental. Full GPU and visual validation goes beyond compilation checks. Optional DLSS builds require the DLSS SDK, LLVM/Clang, Vulkan, and MSVC, with Streamline also required for frame generation. [FSR Package Setup](crates/feathrise_fsr3_frame_generation/prebuilt/README.md) · [DLSS Build Requirements](crates/feathrise_frame_generation/README.md)

## Package and Workspace Integration Tests

Tests in each published package use only files shipped with that package. The unpublished `tests/workspace` package tests cross-crate production shader contracts through existing interfaces. Run the integration tests from the repository root.

```powershell
cargo test --locked -p feathrise_sdk_workspace_tests --lib
```

This command runs GPU-free shader integration tests by default. Specialized tests that use a real GPU are marked as ignored and can be run explicitly. The SDK authoring viewport tests write screenshots to `target/validation/author-view-window-msaa/` by default. Set `FEATHRISE_AUTHOR_VIEW_GPU_DIR` to override that path. [Workspace Integration Tests](tests/workspace/README.md)

## Repository Layout

```text
feathrise_runtime/
  Cargo.toml, Cargo.lock       Workspace and unified entry point
  src/                        Public API, project startup, and runtime setup
    project/                  Project context, startup, previews, and editor communication
    app/                      Shared scene setup, fonts, and presentation safeguards
  examples/
    minimal_project/           Project started with run
    minimal_project_plugin/    Hosted App with the runtime plugin
    support/                   Shared demo code and package validation assets
    native_plugin/             Editor native plugin example
  crates/                     22 library crates
    feathrise_scene_core/      Core scene modules for constants, view, state, input, and residency
    feathrise_fsr3_frame_generation/
      build.rs                Cargo build entry point
      scripts/                Helpers for explicit source rebuilds
      prebuilt/               Native package lock and usage instructions
  docs/                       Minimal usage examples and CI documentation
  THIRD_PARTY_NOTICES.md       Third-party license information for the source
```

## Upgrade Compatibility

Projects upgrading from removed APIs such as `PlayerInitData`, `controls`, or `player` must migrate their source and dependencies. Projects that used `player_start.player_start.json` must now implement character creation in their own plugins. Pinned native packages retain the C ABI, filenames, and identity protocol documented for each package.
