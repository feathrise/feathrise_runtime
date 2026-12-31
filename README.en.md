# feathrise_runtime

[简体中文](README.md) · **English**

**Run scenes from the [Feathrise editor](https://github.com/feathrise/feathrise) in your own Bevy project.** The editor and your Rust project share this runtime SDK. It loads terrain, vegetation, water and models, and handles rendering, collisions, triggers and cinematics. You write Bevy plugins for controls, gameplay, UI and saves.

[Run an example](#getting-started-and-public-api) · [Integrate the SDK](#integrate-the-sdk-into-your-project) · [Customize a chest](#add-project-components-to-scene-objects) · [Trigger a cinematic](#trigger-a-cinematic-with-a-keypress) · [Scene format](#scene-project-format) · [Cargo features](#cargo-features) · [Build requirements](#build-and-runtime-requirements)

The [SDK guides](https://feathrise.github.io/en/api/0.4.0/) and [Rust API reference](https://feathrise.github.io/en/api/0.4.0/reference.html) cover tag `0.4.0`. APIs in this checkout may differ.

## Getting Started and Public API

| Example | When to use it | Startup sequence |
| --- | --- | --- |
| [`examples/minimal_project`](examples/minimal_project/src/main.rs) | New project or editor-managed preview | `feathrise_runtime::run(project, game)` creates the Bevy app and handles launch arguments and preview windows. |
| [`examples/minimal_project_plugin`](examples/minimal_project_plugin/src/main.rs) | Existing Bevy `App` with custom window, renderer or task pools | Call `prepare_project` once before installing `AssetPlugin`. Pass the result to `DefaultPlugins.set(assets)`, then add `ProjectRuntimePlugin` and your game plugin. |

- **SDK tag `0.4.0`** — Run `cargo run --locked` from either example directory.
- **Local development** — Complete the [local setup](#using-local-sources) at the SDK root, then run `cargo @localCargo run --locked` from either example directory.

Both examples show a cube spinning above the ground. Press Space to pause or resume and `Esc` to exit. [Demo plugin](examples/support/mod.rs) · [Quick start and screenshots](docs/quickstart.md)

### Integrate the SDK into Your Project

Both entry points share a scene loader. From the project directory, call `ProjectContext::load(&directory, env!("CARGO_PKG_NAME"))` to read `feathrise.toml` and validate the package name and asset roots. If you create the `App`, call `app.run()`. [Startup code](docs/quickstart.md#在自己的工程使用)

- **Characters and camera.** Attach controls to the saved scene's `project::PrimarySceneView` camera. `project::ProjectViewOrigin` gives the initial viewpoint. `project::SceneRuntimeObserver` anchors local physics and streaming. `GameView` sets the initial 3D view. Your project creates and moves the player.
- **Project 3D preview.** With `run`, put movement and AI systems in `project::embedded::ProjectGameplay` in `Update` and `FixedUpdate`, or use `project_simulation_active`. They pause during editing and window transitions and resume during play. Preview and Return reuse the project's `World`, separate from the editor's.
- **Display settings.** Your project reads and saves `RenderSettings`, `SceneDisplaySettings` and `EnvironmentPreviewSettings`. It can use the shared FPS panel and LOD statistics.

Build native editor tools with `feathrise_plugin_api` independently of Bevy and the editor source. [Plugin development](docs/native-plugins.md) · [Counter example](examples/native_plugin/README.md)

### Add Project Components to Scene Objects

Register [`TreasureChest`](examples/support/treasure_chest.rs) once in Rust. A scene designer can then place the same model twice and give one chest 5 coins and the other 20.

Import `feathrise_runtime::EditorComponentAppExt` and call `app.register_editor_component_as::<TreasureChest>("example.TreasureChest")` in your plugin's `build` method. Connect **Project 3D** via `run`, select a chest, add the component under **Inspector → Custom Components**, edit its fields and save. At runtime, use a Bevy query to read each chest's values on its active root. [Registration and field types](docs/editor-components.md)

### Trigger a Cinematic with a Keypress

To play the three-second [studio shot](examples/minimal_project/assets/cinematics/studio.cinematic.json) with `C`, save this configuration in `examples/minimal_project/assets/project_rules.json`. If the file exists, append the new rule to `rules`.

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

Restart `minimal_project` and press `C`. The rule matches the event and target, then the SDK plays the shot through the main camera. For a location trigger, use `location.entered` and a location ID. Scenes can override project variables and rules. Chain sequences with `cinematic.finished`. Your project handles quests, inventory and Yarn dialogue.

[Project variables and triggers](docs/project-rules.md) · [Camera, character, object, and dialogue tracks](docs/cinematics.md)

### Launch modes and custom scene loading

`run` reads the startup scene from the project directory for standalone runs and saved playtests. The embedded viewport uses editor snapshots. Author preview loads the requested content. These preview modes are mutually exclusive. Switching projects invalidates earlier session messages.

A custom `App` may install Avian and `HanabiPlugin` before `ProjectRuntimePlugin`. The SDK reuses the existing physics schedule, particle plugin, `SceneContentPlugin`, `SceneLoadingPlugin` and `GameScenePlugin`. `ProjectRuntimePlugin` authorizes loading and supplies an empty critical asset list if needed.

When managing transitions directly with `game_plugins::SceneRuntimePlugin`, follow these steps.

1. Create a request for each map change or new game. Use `with_fresh_world()` to discard the resident world on restart. Keep the request for display name changes.
2. In `Update`, use [`SceneLoadingSet::Prepare`](src/app/scene_loading/mod.rs) to bind the asset list with `CriticalSceneAssets::for_transition`, even if empty. Call `SceneLoadingPrerequisites::block_application` each frame, then `allow_transition` when ready.
3. In `Last`, dismiss the loading screen before `SceneLoadingSet::Finish` using `scene_loading_complete` as the run condition.

### Play character animations without a map

For standalone previews, use [`feathrise_character`](crates/feathrise_character/src/lib.rs). After installing Bevy's asset and animation plugins, call `character_animation::AnimationControllerPlugin::install(app)` before loading the first model. For clothing, also call `wearables::WearablesPlugin::install(app)`. Both share glTF node identity and reuse installed plugins.

Once the model is ready, find its player with `character_animation::resolve_controller_player` and bind the controller asset with `ControllerBinding::new`. Full scenes install the controller and bind placements automatically. The SDK root and `feathrise_scene` export the same types.

### Read animation events and set a 1D blend parameter

The editor stores point and interval events in `animations[i].extras.feathriseEvents` in the GLB. Read notifications after the controller update. Only states contributing to the pose emit events.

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

`event.marker.params` holds the author's JSON. Handle `Point`, `Begin`, `End` and `Interrupted`. Stopping or losing pose contribution interrupts an interval. `Begin` means entry even in reverse. `repetitions` counts loops crossed in one update. Direct Bevy `AnimationPlayer` playback emits none of these events.

For a 1D float parameter `speed`, set walk and run thresholds to 2 and 6. With both states active in the same region, `inputs.set_float("speed", 3.0)` on `ControllerInputs` yields 75% walk and 25% run in `ControllerStatus::blend_samples`. Import both components from `feathrise_runtime::character_animation`.

`ControllerStatus::active_mixing_rules` lists active IDs. IDs may repeat across layers. Use `active_mixing_rule_indices` to locate rules in the active definition's `groups` array. Refresh indices when the definition changes.

Older JSON without `blend_space` keeps fixed weights. In Rust, construct `StateGroup` with `blend_space: None` for fixed weights or `Some(BlendSpace1D { parameter, thresholds, ..Default::default() })` for 1D blending. Supply one threshold per member in order.

### Attach clothing and held items

Install `feathrise_runtime::wearables::WearablesPlugin` before loading the body. Author preview already installs it. Check with `app.is_plugin_added`. Add `Wearables(vec!["clothes/jacket.glb".into()])` to the body's `WorldAssetRoot` using paths relative to the project's asset directory. Edit the list to change outfits. Clearing it or removing the component detaches all parts. `WearablesStatus` reports `target`, `ready` and `error`. `active` and `parts` identify the current outfit.

Only skinned nodes marked with `nodes[i].extras.feathriseGarment` in the garment's `Scene0` attach to the body. An empty object preserves color. `{"hide":["Torso"],"tint":[1,0.5,0.25,1]}` hides the body's `Torso` node and multiplies the garment's sRGB channels. Joint rest poses must match. For differing bone names, set `extras.feathriseJoint` on both models. The runtime reuses body joints and preserves bone names and animation paths.

Parent the weapon root to the node returned by `sockets::resolve`. Add `sockets::AlignGrip(Transform::IDENTITY)` to align `Socket_Grip` on load. A missing grip uses the supplied local transform. Read the tip and secondary grip from `sockets::WeaponSockets` on the root. Your game handles socket changes, trails and two-handed grips.

Omitting `garments` in older preview messages gives an empty outfit. In Rust, set `garments: Vec::new()` on `AuthorPrefab` or list part paths in dressing order.

### Seek a project preview from the timeline

Set `Timeline.preview_revision` to `Some(runtime.revision)` from the same workbench snapshot to send playback state and time in seconds to the displayed project. In `Update`, read `Option<Res<AuthorRuntimePreviewClock>>`, check `revision` and `kind`, and seek to `cursor`. Hold the pose while paused.

Sample sockets or trajectories in `PostUpdate` before `AuthorRuntimePreviewCapture`. Return each frame with the sampled `timeline_sequence`. Resubmitting or clearing the preview removes the clock. Use `preview_revision: None` for independent playback. Older JSON may omit it.

## Scene Project Format

| File | How the runtime uses it |
| --- | --- |
| `startup.scene.json` at the project root | Format 2. `startup_scene_id` selects the startup scene. With no selection, the first published scene loads. An empty catalog can start an empty world. |
| `scenes/catalog.scene_catalog.json` under the primary asset root | Look up the scene by `id` in `scenes`. Its `folder` is relative to the primary asset root. |
| `<folder>/scene.scene_manifest.json` | Describes scene content. Each `source_scene_id` in `subscenes` references a scene in the same catalog. |
| `<folder>/scene.glb` | New scenes set `placements_glb: true` in the catalog and store built-in meshes, model references, and scene animations here. If the field is missing or `false`, placements load from `<folder>/placements.scene_placements.json`. |

The catalog, manifests, legacy placements, portals, vegetation, water, and boundaries use JSON format 2. Terrain surface JSON uses format 3. Call `validate_saved_scene` to check a specific scene before launch. For cancellable checks, use `validate_saved_scene_with_check` or `validate_saved_startup_with_check`.

**GLB reference checks.** Pass the GLB bytes to `feathrise_runtime::glb_references::inspect_glb_references` to find detached nodes and animation channels without a scene path. Use `validate_glb_references` before delivery. If the only issue is a missing path, `repair_glb_references` returns a candidate that retains the original hierarchy in a non-default scene and preserves the other nodes, animation and binary data. Missing targets, ambiguous ownership or broken references return an error. All three functions work in memory. Check external files and the source revision before saving. See the [command-line example](crates/feathrise_scene_glb/examples/glb_references.rs).

**Terrain and environment.** Height terrain adjusts detail with camera distance. Local voxel terrain supports caves and overhangs. Scenes can combine GPU vegetation, still water, rivers, weather, and a day/night cycle.

**Model instances and hot reload.** Instances can share a GLB with independent transforms, display LOD and collision LOD. On source updates, reusable meshes and primitives keep their entities, children and custom materials. New meshes and materials take effect together. Cancellation or an external mesh replacement preserves the current state. Full scene replacements and static collision rebuilds also prepare the next batch before switching.

**Scene loading.** `game_plugins::SceneRuntimePlugin` sets up the scene, environment, and renderer. During normal startup and saved-scene playtests, the runtime waits for the main camera's opaque and alpha-masked color pipelines before presenting the scene. Loading and asynchronous compilation continue in the meantime.

## Cargo Features

| Feature | Purpose |
| --- | --- |
| `raytracing` (default) | Compiles in ray tracing support. Activation depends on project settings and device support. |
| `default_font` (default) | Embeds the default Noto Sans CJK font and its OFL license text. |
| `asset_pak` | Loads base PAK archives and incremental asset snapshots exported by the editor. |
| `embedded_assets` | Embeds the current export's assets through `bevy_embedded_assets` and enables `asset_pak`. |
| `dlss`, `dlss_frame_generation`, `rtx_rendering` | Integrate DLSS with Vulkan and ray tracing. [NGX and Streamline build requirements](crates/feathrise_frame_generation/README.md) |
| `fsr`, `fsr3_upscaling`, `fsr3_frame_generation` | FSR upscaling and frame generation. For frame generation, [supply a native ZIP or build from source](#optional-graphics-components). |
| `function_hotpatch` | Enables DX function body updates for registered pure, zero-argument numeric functions in compatible debug projects while editing. |
| `dynamic_linking` | Enables Bevy dynamic linking for development. |
| `test_panel` | Includes ray tracing dependencies for project diagnostics. Your project supplies the panel. |
| `physics_debug`, `initial_items` | Retain compatibility with older feature names. |
| `validation` | Enables validation and reporting for both `project` and `app`. |

The editor selects `feathrise_runtime/asset_pak` or `feathrise_runtime/embedded_assets` on export. Both verify and extract the snapshot to the system temporary directory before Bevy starts, then use the existing file asset source. Reserve writable cache space for the full snapshot. External assets need neither feature. Projects pinned to older revisions must update both the SDK revision and lockfile.

Install `DefaultFontPlugin` after `DefaultPlugins`. It replaces only Bevy’s built-in font. Project defaults and explicit widget fonts take precedence. If you supply your own fonts, set `default-features = false` and enable features such as `raytracing` as needed. `feathrise_font` assembles the font, verifies its SHA-256 and embeds it at build time. Both packages include the OFL text.

## Build and Runtime Requirements

This checkout uses Bevy 0.20.1, wgpu 30.0.1 and Rust 1.97.1 or later. Windows uses MSVC. `Cargo.toml` lists package version `0.2.0`. Check the SDK revision and matching patches. [crates.io setup for older projects](docs/crates-io.md#外部工程) · [Windows CI](docs/ci.md)

### Using Local Sources

Editor-created projects use their own `Cargo.toml` and lockfile. For a sibling SDK checkout, add a path dependency.

```toml
[dependencies]
feathrise_runtime = { path = "../feathrise_runtime" }
```

Use your workspace root manifest or explicit Cargo configuration to patch `avian3d`, `bevy_anti_alias`, `bevy_core_pipeline`, `bevy_extract`, `bevy_render`, `dlss_wgpu`, `wgpu-ffx` and `wgpu-hal`.

With `feathrise_patches` next to the SDK, run these commands in `feathrise_runtime/`. The separate lockfile keeps the root `Cargo.lock` intact.

```powershell
$patch = (Resolve-Path -LiteralPath '../feathrise_patches/.cargo/config.toml').Path
$lock = Join-Path $PWD '.local/sdk/Cargo.lock'
if (-not (Test-Path -LiteralPath $lock)) {
    New-Item -ItemType Directory -Path '.local/sdk' -Force | Out-Null
    Copy-Item -LiteralPath 'Cargo.lock' -Destination $lock
}
$localCargo = @('--config', $patch, '--config', "resolver.lockfile-path='$lock'")
cargo @localCargo fetch
cargo @localCargo check --locked -p feathrise_runtime
```

For [editor development](https://github.com/feathrise/feathrise/blob/main/README.en.md#local-development-across-repositories), point `feathrise/.cargo/local-dev.toml` at both sibling checkouts.

### Optional Graphics Components

- **[FSR Frame Generation](crates/feathrise_fsr3_frame_generation/prebuilt/README.md)** (experimental). Set `FEATHRISE_FSR3_PACKAGE` to the absolute path of the native ZIP. The build verifies and links the prebuilt libraries without the AMD or Vulkan SDKs, CMake or a separate C++ build. You can also build from source with the bundled scripts, vendor SDKs and native tools. Runtime requires a compatible Vulkan driver and the Microsoft Visual C++ 2015–2022 x64 Redistributable.
- **[DLSS](crates/feathrise_frame_generation/README.md)** requires the DLSS SDK, LLVM/Clang, Vulkan and MSVC. Frame generation also requires Streamline.

## Package and Workspace Integration Tests

From the SDK root, run the [cross-crate shader tests](tests/workspace/README.md) in the same PowerShell session as the [local setup](#using-local-sources). The default tests run without a GPU. Run GPU tests separately.

```powershell
cargo @localCargo test --locked -p feathrise_sdk_workspace_tests --lib
```

[Authoring viewport GPU tests](crates/feathrise_scene_world/src/author_view/gpu_tests.rs) save screenshots to `target/validation/author-view-window-msaa/` unless you set `FEATHRISE_AUTHOR_VIEW_GPU_DIR`.

## Repository Layout

| Area | Source and documentation |
| --- | --- |
| Project | [Workspace](Cargo.toml) · [Lockfile](Cargo.lock) · [Public API](src/lib.rs) · [Startup, previews and editor communication](src/project/) · [Scene setup, fonts and presentation safeguards](src/app/) |
| Examples | [`run`](examples/minimal_project/) · [Custom `App`](examples/minimal_project_plugin/) · [Shared code and test assets](examples/support/) · [Native plugin](examples/native_plugin/) |
| Scenes | [State, views, input and residency](crates/feathrise_scene_core/) · [Scene, character and mesh setup](crates/feathrise_scene/) · [Subscenes, instances, collisions, LOD and hot reload](crates/feathrise_scene_world/) |
| Scene files | [Asset loading and hot reload](crates/feathrise_scene_content/) · [Formats and asset definitions](crates/feathrise_scene_data/) · [GLB placements and mesh I/O](crates/feathrise_scene_glb/) · [Save transactions and sparse heights](crates/feathrise_scene_save/) |
| Characters and cinematics | [Animation controllers, retargeting, clothing and sockets](crates/feathrise_character/) · [Variables, locations and triggers](crates/feathrise_project_rules/) · [Timelines, playback and frame capture](crates/feathrise_cinematic/) |
| Editor integration | [Project preview and IPC](crates/feathrise_editor_protocol/) · [Native plugin API](crates/feathrise_plugin_api/) · [Native runtime manifest](crates/feathrise_runtime_manifest/) |
| FSR frame generation | [Build script](crates/feathrise_fsr3_frame_generation/build.rs) · [Source build tools](crates/feathrise_fsr3_frame_generation/scripts/) · [Native package lock and usage](crates/feathrise_fsr3_frame_generation/prebuilt/) |
| Development | [Quick start](docs/quickstart.md) · [Guides](docs/) · [Windows CI](docs/ci.md) · [Publishing](docs/crates-io.md) |

## Upgrade Compatibility

Migrate source and dependencies that use the removed `PlayerInitData`, `controls` or `player` APIs. Project plugins now create characters previously defined in `player_start.player_start.json`. Pinned native packages retain their documented C ABI, filenames and identity protocol.

## License

Feathrise source code is available under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE). [Third-party notices and assets](THIRD_PARTY_NOTICES.md)
