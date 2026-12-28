# feathrise_runtime

[简体中文](README.md) · **English**

**The Bevy runtime SDK shared by the Feathrise editor and Rust projects.** It loads saved scenes, terrain, vegetation, water, and models, and handles rendering, collision, project rules, and cinematics. Project plugins supply character controls, gameplay, UI, and save policies.

[Run an example](#getting-started-and-public-api) · [Integrate the SDK](#integrate-the-sdk-into-your-project) · [Trigger a cinematic](#trigger-a-cinematic-with-a-keypress) · [Scene format](#scene-project-format) · [Cargo features](#cargo-features) · [Build requirements](#build-and-runtime-requirements)

## Getting Started and Public API

From the SDK root, enter either example directory below and run `cargo run --locked`. Both use the [same demo plugin](examples/support/mod.rs) to show a ground plane and a rotating cube. Press Space to pause or resume rotation and `Esc` to exit. [Quick start and screenshots](docs/quickstart.md)

| Example | When to use it | Startup sequence |
| --- | --- | --- |
| [`examples/minimal_project`](examples/minimal_project/src/main.rs) | A new project or an editor-managed preview | Call `feathrise_runtime::run(project, game)`. The SDK creates the Bevy app and handles launch arguments and preview windows. |
| [`examples/minimal_project_plugin`](examples/minimal_project_plugin/src/main.rs) | An existing Bevy `App` with its own window, renderer, or task pools | Call `prepare_project` before installing the asset plugin. Pass its return value to `DefaultPlugins.set(assets)`, then add `ProjectRuntimePlugin` and your game plugin. |

### Integrate the SDK into Your Project

When starting from the project directory, use `ProjectContext::load(&directory, env!("CARGO_PKG_NAME"))` to read `feathrise.toml` and validate the package name and asset roots. Both entry points use the same scene loader. If you create the `App`, call `app.run()` yourself. [Complete startup code](docs/quickstart.md#在自己的工程使用)

- **Characters and camera.** When loading a saved scene, attach controls to its existing `project::PrimarySceneView` camera. `project::ProjectViewOrigin` provides the initial view reference. `project::SceneRuntimeObserver` anchors nearby physics and streaming. `GameView` describes the initial 3D perspective. Your project creates the player and handles movement.
- **Project 3D preview.** When using `run`, put movement and AI systems in the `project::embedded::ProjectGameplay` set in `Update` and `FixedUpdate`, or use the `project_simulation_active` condition. These systems pause during editing and window transitions and resume during play. The editor and project have separate Bevy worlds. Preview and Return reuse the running project's world.
- **Display settings.** Configure rendering through `RenderSettings`, `SceneDisplaySettings`, and `EnvironmentPreviewSettings`. Your project owns configuration and persistence and can use the shared FPS panel and LOD statistics.

To extend the editor, use the standalone `feathrise_plugin_api` package. Its native authoring plugin interface works independently of Bevy and the editor source. [Plugin development](docs/native-plugins.md) · [Counter example](examples/native_plugin/README.md)

### Launch modes and custom scene loading

Each call to `run` selects one launch mode. Standalone runs and saved play read the startup scene from the project directory. The embedded viewport uses snapshots from the editor. Author preview loads the content requested for the current session. The two preview modes are mutually exclusive, and a new project session rejects messages from earlier sessions.

If you create the `App`, call `prepare_project` once before installing `AssetPlugin`. You can install Avian physics and `HanabiPlugin` before adding `ProjectRuntimePlugin`. The SDK reuses an existing physics schedule, particle plugin, `SceneContentPlugin`, `SceneLoadingPlugin`, and `GameScenePlugin`. `ProjectRuntimePlugin` grants permission to load the scene and binds an empty critical asset list if the current request has none.

If your host uses `game_plugins::SceneRuntimePlugin` directly and controls scene transitions, bind the critical asset list to the current request with `CriticalSceneAssets::for_transition` in [`SceneLoadingSet::Prepare`](src/app/scene_loading/mod.rs) during `Update`, even for an empty list. Start each preparation frame with `SceneLoadingPrerequisites::block_application` and call `allow_transition` when ready. Create a new request when switching maps or starting a new game. Call `with_fresh_world()` on the new request to discard the resident world when starting a new game. Keep the existing request when only the display name changes. In `Last`, use `scene_loading_complete` as the run condition for dismissing the loading screen before `SceneLoadingSet::Finish`.

### Add Project Components to Scene Objects

Import `feathrise_runtime::EditorComponentAppExt` and call `app.register_editor_component_as::<TreasureChest>("example.TreasureChest")` in your plugin’s `build` method. Connect Project 3D through `run`, select a placement, and use **Inspector → Custom Components** (自定义组件). Apply the fields and save the scene. Each placement stores its own values. Query the registered component on active placement roots at runtime. [Treasure chest example](examples/support/treasure_chest.rs)

### Play character animations without a map

For a standalone character preview, depend on [`feathrise_character`](crates/feathrise_character/src/lib.rs). After adding Bevy's asset and animation plugins and before loading the first model, call `character_animation::AnimationControllerPlugin::install(app)`. For clothing, also call `wearables::WearablesPlugin::install(app)`. Both plugins share glTF node identity. Each call reuses an existing plugin, including one installed through the SDK or the original `feathrise_scene` exports.

Once the model instance is ready, use `character_animation::resolve_controller_player` to find its player and `ControllerBinding::new` to bind the controller asset. Scene placements handle this automatically.

### Read animation events and set a 1D blend parameter

The editor stores points and intervals in the GLB's `animations[i].extras.feathriseEvents`. Projects using the character animation controller plugin can read notifications from states contributing to the pose after the controller update.

```rust
use bevy::prelude::*;
use feathrise_runtime::{AnimationEventNotification, character_animation::ControllerSet};

fn read_animation(mut events: MessageReader<AnimationEventNotification>) {
    for event in events.read() {
        info!("{:?} {} {:?} x{}", event.actor, event.marker.name, event.phase, event.repetitions);
    }
}

fn install(app: &mut App) {
    app.add_systems(PostUpdate, read_animation.after(ControllerSet));
}
```

`event.marker.params` holds the author's JSON. Handle `Point`, `Begin`, `End` and `Interrupted`. A stop or a lost contribution can interrupt an active interval. During reverse playback, `Begin` still means entering an interval. Use `repetitions` to account for multiple loops in a single update. Direct playback through Bevy's `AnimationPlayer` does not emit these messages.

For a 1D blend rule with a float parameter named `speed`, set the walk and run thresholds to 2 and 6. When both states participate over the same region, calling `inputs.set_float("speed", 3.0)` on the actor's `ControllerInputs` gives 75% walk and 25% run in `ControllerStatus::blend_samples`. Import both components from `feathrise_runtime::character_animation`.

`ControllerStatus::active_mixing_rules` lists the IDs of rules contributing to the pose. IDs may repeat across layers. To distinguish them, use `active_mixing_rule_indices` to look up entries in the active controller definition's `groups` array. Read the indices again whenever the definition changes.

Existing controller JSON without `blend_space` keeps fixed weights. When constructing `StateGroup` directly in Rust, use `blend_space: None` for fixed weights. For a 1D group, use `Some(BlendSpace1D { parameter, thresholds })` with one threshold per member in the same order.

### Trigger a Cinematic with a Keypress

The `minimal_project` example includes a three-second [studio camera shot](examples/minimal_project/assets/cinematics/studio.cinematic.json). To play it with `C`, create `examples/minimal_project/assets/project_rules.json` with the following contents. If the file exists, append the rule to its `rules` array.

```json
{
  "version": 1,
  "rules": [
    {
      "id": "play_studio",
      "when": { "event": "demo.camera", "target": "studio" },
      "actions": [{ "request": "cinematic.play", "target": "minimal.studio" }]
    }
  ]
}
```

Add this system to [`examples/support/mod.rs`](examples/support/mod.rs), which already imports `bevy::prelude::*`. In `MinimalProjectPlugin::build`, register it with `app.add_systems(Update, play_studio.in_set(ProjectGameplay));`.

```rust
use feathrise_runtime::{project::embedded::ProjectGameplay, project_rules::ProjectVariables};

fn play_studio(keys: Res<ButtonInput<KeyCode>>, vars: Res<ProjectVariables>) {
    if keys.just_pressed(KeyCode::KeyC) {
        vars.event("demo.camera", "studio");
    }
}
```

Restart `minimal_project` and press `C`. The project emits an event, the rule matches the event and target, and the SDK plays the shot through the main camera. To play it when entering a location, change the trigger to `location.entered` and the location ID. Scenes can override project variables and rules. Use `cinematic.finished` to start the next sequence. Your project integrates quests, inventory, and Yarn dialogue.

[Project variables and triggers](docs/project-rules.md) · [Camera, character, object, and dialogue tracks](docs/cinematics.md)

## Scene Project Format

| File | How the runtime uses it |
| --- | --- |
| `startup.scene.json` at the project root | Format 2. `startup_scene_id` selects the startup scene. With no selection, the first published scene loads. An empty catalog can start an empty world. |
| `scenes/catalog.scene_catalog.json` under the primary asset root | Look up the scene by `id` in `scenes`. Its `folder` is relative to the primary asset root. |
| `<folder>/scene.scene_manifest.json` | Describes scene content. Each `source_scene_id` in `subscenes` references a scene in the same catalog. |
| `<folder>/scene.glb` | New scenes set `placements_glb: true` in the catalog and store built-in meshes, model references, and scene animations here. If the field is missing or `false`, placements load from `<folder>/placements.scene_placements.json`. |

The catalog, manifests, legacy placements, portals, vegetation, water, and boundaries use JSON format 2. Terrain surface JSON uses format 3. Call `validate_saved_scene` to check a specific scene before launch. For cancellable checks, use `validate_saved_scene_with_check` or `validate_saved_startup_with_check`.

**Terrain and environment.** Height terrain adjusts detail with camera distance. Local voxel terrain supports caves and overhangs. Scenes can combine GPU vegetation, still water, rivers, weather, and a day/night cycle.

**Model instances and hot reload.** Instances can share a GLB while using different transforms, display LOD, and collision LOD. When an unchanged placement qualifies for reuse, switching the source of a directly attached mesh or primitive preserves its entities, attached children, and project material overrides. The new meshes and materials take effect together once ready. Cancellation or an external mesh replacement leaves the current state intact. Replacing a full GLB scene or rebuilding static collision prepares a new batch before switching.

**Scene loading.** `game_plugins::SceneRuntimePlugin` sets up the scene, environment, and renderer. During normal startup and saved-scene playtests, the runtime waits for the main camera's opaque and alpha-masked color pipelines before presenting the scene. Loading and asynchronous compilation continue in the meantime.

## Cargo Features

| Feature | Purpose |
| --- | --- |
| `raytracing` (default) | Compiles in ray tracing support. Activation depends on project settings and device support. |
| `default_font` (default) | Embeds the default Noto Sans CJK font and its OFL license text. |
| `asset_pak` | Loads base PAK archives and incremental asset snapshots exported by the editor. |
| `embedded_assets` | Embeds the current export's assets through `bevy_embedded_assets` and enables `asset_pak`. |
| `dlss`, `dlss_frame_generation`, `rtx_rendering` | Integrate DLSS with Vulkan and ray tracing. [NGX and Streamline build requirements](crates/feathrise_frame_generation/README.md) |
| `fsr`, `fsr3_upscaling`, `fsr3_frame_generation` | Enable FSR upscaling and frame generation. Frame generation requires an explicitly supplied native ZIP or a native package explicitly built from source with the bundled scripts. |
| `function_hotpatch` | Enables DX function body updates for registered pure, zero-argument numeric functions in compatible debug projects while editing. |
| `dynamic_linking` | Enables Bevy dynamic linking for development. |
| `test_panel` | Includes ray tracing dependencies for project diagnostics. Your project supplies the panel. |
| `physics_debug`, `initial_items` | Retain compatibility with older feature names. |
| `validation` | Enables project validation and reporting. |

Enable `feathrise_runtime/validation` in project builds that need validation reports. The root crate's `project` and `app` modules share this flag for project startup and shared runtime setup, respectively.

The editor enables `feathrise_runtime/asset_pak` or `feathrise_runtime/embedded_assets` for the selected export mode. External assets need neither feature. Both modes verify and extract a complete snapshot into the system temporary directory before Bevy starts, then reuse the existing file asset source. First launch requires writable cache space for that snapshot. Projects pinned to an older Git revision must update both the SDK revision and their Cargo lockfile. Adding a build flag alone is insufficient.

With `default_font` enabled, the runtime depends on the `feathrise_font` package from crates.io. That package reconstructs the original font at compile time and verifies its SHA-256 hash. The original OFL text ships with the font package and the runtime. Install `DefaultFontPlugin` after Bevy's `DefaultPlugins`. It replaces only Bevy's built-in default font and respects project-provided defaults and fonts set explicitly on widgets. The font is embedded in the executable and available independently of the source directory. Projects that supply their own font can set `default-features = false` and then enable features such as `raytracing` as needed.

## Build and Runtime Requirements

This source tree uses Bevy 0.20.1, wgpu 30.0.1, and Rust 1.97.1 or later. Windows builds use MSVC. The package version in `Cargo.toml` is `0.2.0`. Check the actual source revision and matching patches selected by your project. [Published releases](docs/crates-io.md) · [Windows CI](docs/ci.md)

### Using Local Sources

Projects created in the editor already include a root `Cargo.toml` and lockfile. To add a sibling SDK checkout to an existing project by hand, use a path dependency.

```toml
[dependencies]
feathrise_runtime = { path = "../feathrise_runtime" }
```

Cargo reads patches from the consuming workspace's root manifest or an explicit configuration. For a path dependency, configure the matching patches for `avian3d`, `bevy_anti_alias`, `bevy_core_pipeline`, `bevy_extract`, `bevy_render`, `dlss_wgpu`, `wgpu-ffx`, and `wgpu-hal` in your workspace.

When working on the SDK and a sibling `feathrise_patches` checkout, run the following in `feathrise_runtime/` to use local patches and a separate lockfile. The repository's root `Cargo.lock` stays unchanged.

```powershell
$localCargo = @('--config', '../feathrise_patches/.cargo/config.toml', '--config', "resolver.lockfile-path='.local/sdk/Cargo.lock'")
cargo @localCargo fetch
cargo @localCargo check --locked -p feathrise_runtime
```

When also developing the editor, configure `.cargo/local-dev.toml` in `feathrise/` to use the sibling `feathrise_runtime/` and `feathrise_patches/` trees. [Local SDK development](docs/crates-io.md#本地修改) · [Editor configuration](https://github.com/feathrise/feathrise#本地源码联调)

### Optional Graphics Components

For FSR Frame Generation, set `FEATHRISE_FSR3_PACKAGE` to an existing local ZIP. The build verifies and extracts it, then links the patched DLL and static bridge library. This path works without the AMD or Vulkan SDKs, CMake, or compiling C++ for FSR. If you lack a prebuilt native package, use the scripts in the public package to build it from source with the required SDKs and native build tools. The machine running it needs a suitable Vulkan graphics driver and the Microsoft Visual C++ 2015–2022 x64 Redistributable. FSR remains experimental. Full GPU and visual validation goes beyond compilation checks. Optional DLSS builds require the DLSS SDK, LLVM/Clang, Vulkan, and MSVC, with Streamline also required for frame generation. [FSR Package Setup](crates/feathrise_fsr3_frame_generation/prebuilt/README.md) · [DLSS Build Requirements](crates/feathrise_frame_generation/README.md)

## Package and Workspace Integration Tests

Each package tests its own files. Cross-crate shader tests live in `tests/workspace`. From the SDK root, run the following in the same PowerShell session as the [local setup](#using-local-sources).

```powershell
cargo @localCargo test --locked -p feathrise_sdk_workspace_tests --lib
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
  crates/
    feathrise_scene_core/      Scene state, views, input, and instance residency
    feathrise_scene_content/   Scene formats, GLB placements, and asset definitions
    feathrise_character/       Animation controllers, retargeting, clothing, and sockets
    feathrise_scene/           Instances, subscenes, collision, LOD, and hot reload
    feathrise_project_rules/   Variables, location events, and triggers
    feathrise_cinematic/       Timelines, playback, and frame capture contracts
    feathrise_editor_protocol/ Communication between project and editor
    feathrise_plugin_api/      Native authoring plugin API
    feathrise_fsr3_frame_generation/
      build.rs                Cargo build entry point
      scripts/                Helpers for explicit source rebuilds
      prebuilt/               Native package lock and usage instructions
  docs/                       Minimal usage examples and CI documentation
  THIRD_PARTY_NOTICES.md       Third-party license information for the source
```

## Upgrade Compatibility

Projects upgrading from removed APIs such as `PlayerInitData`, `controls`, or `player` must migrate their source and dependencies. Projects that used `player_start.player_start.json` must now implement character creation in their own plugins. Pinned native packages retain the C ABI, filenames, and identity protocol documented for each package.

## License

Feathrise source code is available under either [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option. Third-party components retain their original licenses. [Third-party notices](THIRD_PARTY_NOTICES.md)
