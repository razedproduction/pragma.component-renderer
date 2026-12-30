# pragma.component-renderer

[![CI](https://github.com/razedproduction/pragma.component-renderer/actions/workflows/ci.yml/badge.svg)](https://github.com/razedproduction/pragma.component-renderer/actions/workflows/ci.yml)
![MSRV](https://img.shields.io/badge/MSRV-1.88-orange)
![License](https://img.shields.io/badge/license-MIT-blue)

**pragma.component-renderer** is a pure-Rust 3D and 2D renderer for game engines and frameworks
built on [pragma.core](https://github.com/razedproduction/pragma.core) and
[pragma.component-rhi](https://github.com/razedproduction/pragma.component-rhi).

It is meant as a **base**: fast and fault-tolerant on its own, and built so that realistic,
heavy rendering is added on top of it rather than by rewriting it. Every technique, the built-in
ones included, is a *render feature* on one render graph: features declare passes over versioned
virtual resources, the graph is validated and compiled once per shape into a `pragma_rhi`
`CommandGraph`, and passes record in parallel on the engine's `pragma_core` pool.

## The pragma ecosystem

pragma.component-renderer is a component of the **pragma** ecosystem. Every pragma component is
built on top of pragma.core and owns no threads of its own: components run their work as tasks
of the core's pool and frame graph, so one engine has one scheduler.

| Component | Crate | What it is |
|---|---|---|
| [pragma.core](https://github.com/razedproduction/pragma.core) | [`pragma_core`](https://crates.io/crates/pragma_core) | Threads, jobs, the frame graph, async tasks |
| [pragma.component-ecs](https://github.com/razedproduction/pragma.component-ecs) | [`pragma_ecs`](https://crates.io/crates/pragma_ecs) | Entity Component System: systems run as frame-graph tasks |
| [pragma.component-rhi](https://github.com/razedproduction/pragma.component-rhi) | [`pragma_rhi`](https://crates.io/crates/pragma_rhi) | Render Hardware Interface (native Vulkan and a null backend): command buffers recorded as frame-graph tasks |
| **pragma.component-renderer** (this repository) | `pragma_renderer` | 3D and 2D renderer: render graph, features, clustered forward+ PBR, sprites, post-processing |

## Status

**0.0.1 (unpublished) — M2 in review, including editor slices R1–R3 and E4.** The render core (renderer, render graph, features,
commands, assets, shaders, offscreen surfaces, views on render textures, the object-id target and
asynchronous picking, screenshots of windows and of HDR scenes), the 3D slice (scene, cameras, culling for each view, a directional light, point and spot lights in clusters, a depth prepass where lamps shine, a simple lit material with the maps of glTF 2.0 (normal, metallic and roughness, occlusion, emission), materials with holes and transparent ones, shadows of the sun and of lamps in one atlas with a budget, also of glass, reflections and light of the sky or of an image, light of the ground, reflection probes for rooms, pictures in front of spot lights, clear coat, brushed metal and cloth in the highest tier, ambient occlusion,
the sky, also that of an atmosphere with the color of its sun and haze in the distance, a night with stars, a Milky Way and the Moon with its phases, places of Sun, Moon and stars by date and time, exposure by EV100, a physical camera or the light of the picture, local exposure, bloom, smooth edges over time also from a smaller scene, or with four samples, tone curves for each view, exponential height fog, extension points for light, geometry, materials and scene data, debug lines and shapes, the infinite grid, primitive meshes, selection outlines, the
object-id, normals, albedo, roughness, metallic, mip level, overdraw and wireframe debug views), sprites, tile maps, 9-slice panels, text from distance fields, shapes and 2D cameras (order by layer and by z or y, four blend modes, atlases that do not bleed, pixel-perfect pictures, layers in the 3D world or over it, 2D lights with normal maps, world sprites in the light of the 3D scene, 2D alone without anything of 3D) and the UI path (textured triangle lists with scissor rectangles after post,
texture pages with partial updates) with their final API and simple internals, pulled ahead of
M1–M4 for the editor (pragma.engine E1–E4). The headless `render_sim` example runs the whole frame
on the null backend; `ui_path` (a UI layer over the scene) and `views_pick` (viewport panels on
render textures, picking, outlines) render in CI on native Vulkan under the validation layer,
with images and videos, and are compared with the expected results in `tests/expected`. See the [roadmap](docs/roadmap.md) and the
[architecture](docs/architecture.md).

### Choosing the adapter

The renderer draws on the adapter it is given. The feature `native`, on by default, builds the Vulkan
provider of `pragma_rhi`; without it only the null backend is there. The machine needs a Vulkan 1.2
driver with timeline semaphores. `try_adapters` says why there is none:

```rust,ignore
let instance = Instance::try_new(&InstanceDescriptor::default(), Provider::Native)?;
let adapter = instance.try_adapters()?.into_iter().next().ok_or("no Vulkan device")?;
let mut renderer = Renderer::new(&adapter, &RendererDescriptor::default(), features)?;
```

A device below WebGPU's default limits works too; the first report lists what is lower. One
that cannot run the base is refused with the name of the limit.

### Sharing the device

A GPU solver can write buffers that a feature draws, without a readback. The application makes
one device with what both need, gives it to `Renderer::from_device`, and lets the solver submit
through `Renderer::device_mut` before `render`. [shared_device](crates/pragma_renderer/examples/shared_device/main.rs)
is a complete example with a device loss; DECISIONS #70 has the rules.

### GPU assets and replay

Use `Renderer::new_with_budget` to request extra material slots and local probes.
Read `binding_budget()` before choosing texture data. BC1–7 and ASTC 4×4 LDR
are optional. Normal, roughness and occlusion maps are linear (`Rgba8Unorm`, `Rg8Unorm`, BC5, BC7 without sRGB); green points up. Supply compressed mip chains yourself. Single-level uncompressed
images generate their mip chain on the GPU.

Use `SceneCommands::add_mesh_async` or `add_texture_async` with the engine's
executor for expensive producers. After submitting commands, sample
`renderer.ready_assets()` once at the engine boundary and pass the mask through
`FrameInput::with_ready_assets`. Without a selection completed jobs stay pending.
Keep CPU copies for automatic device recovery or select `Retention::Reload`
and replace the IDs listed in `FrameReport::reload` after `Renderer::recover`.

Call `start_recording()` before applying inputs. Use `record_input` for serialized
application commands and settings, then `finish_recording()`. Save the returned
`FrameRecorder` with `write()`. To replay, initialize the same features and
surfaces in the same order, read the stream, and supply a resolver that applies
the original commands and settings at each boundary. The renderer compares
asset and draw hashes and reports the first divergence. The integration tests
in [renderer.rs](crates/pragma_renderer_core/tests/renderer.rs) exercise this
with one and four workers and with asynchronous jobs.

### Reusing frame storage

The renderer uses `pragma_rhi` from a pinned git revision until its 2.0 is published
(DECISIONS #65). Call `Renderer::render_into`
with an existing report to reuse its storage. The normal test suite checks a
warmed null frame with one offscreen clear on 1 and 4 workers. Run
`cargo test --locked -p pragma_renderer_core --test alloc -- --nocapture`
to see the process-wide counts. Draw-heavy frames and GPU drivers are outside
this allocation guarantee.

### GPU skinning

Attach four joint slots and weights per vertex with `MeshData::with_skin`. Send
`Scene3dCommands::set_joint_palette` for each instance when its pose changes.
The [draw layout](docs/architecture.md#current-pose-skinning) covers spaces,
limits and recovery. The sibling engine exercises this path in `tests/choreia`.

### Shapes by weights

`MeshData::with_morphs` gives a mesh shapes that it can take in part: faces, muscles, dents.
`Scene3dCommands::set_morph_weights` sets the weights of an instance, together with a joint palette or without.

### Many of one kind

For grass, stones and props use an `InstanceGroup` in place of as many mesh instances:
`Scene3dCommands::spawn_group`, then `set_group_instances` with all `GroupInstance`s or a range of them, each with a color
if it wants one. Give the mesh levels with `MeshData::with_lods`, and for what is far away pictures that the renderer takes
itself, with `with_impostor(pixels)`; `ImpostorSettings` says how much memory and work they may take.
An impostor pays for tens of thousands of things below some 24 pixels whose last level still has 64 triangles or more; for a
few hundred, for a last level of a dozen triangles, or for leaves and other things full of holes, keep the mesh.

### Writing shaders

Shaders are [Slang](https://shader-slang.org) modules, and the crates ship the compiled SPIR-V:
building or running a game needs no shader compiler. `pragma.view`, `pragma.draw3d` and the other
modules are there for your own shaders to import, and the renderer's tool builds those as well.
[docs/shaders.md](docs/shaders.md) has the steps, the stable interface and hot reload;
[custom_shader](crates/pragma_renderer/examples/custom_shader/main.rs) is a complete feature.

### Writing an extension

Global illumination, voxels or a cartoon look are not part of the renderer: a crate of your own adds them,
without a fork. [docs/extensions.md](docs/extensions.md) explains the four ways in: light for each pixel, geometry that is no mesh,
material types, and reading the scene. [samples](samples) has a small crate for each of the first three and a
program that shows them together.

## Design at a glance

- **Fault-tolerant.** Typed errors, no panics. Surface errors skip a frame; a pipeline that is
  still compiling is skipped or drawn with a fallback, never waited for; missing assets render
  fallbacks; a failing optional feature is quarantined and the frame renders without it; after a
  device loss the renderer recovers itself and every id the game holds stays valid.
- **Fast.** Zero heap allocations per steady-state frame; culling, sorting and command recording
  in parallel on the engine's pool; a persistent scene updated by changes only; instanced
  batching by `u64` sort keys; graph compilation once per shape; shader compilation and asset
  decoding off the frame thread. Savings that cost no visible quality: compact vertex formats,
  occlusion and small-object culling, impostors, static shadow caches, temporal upscaling.
- **Extensible.** `RenderFeature`s meet on a typed blackboard (`SceneColor`, `SceneDepth`, …)
  and a fixed bind group convention, so a feature can be added or replaced — forward by deferred,
  CPU culling by GPU-driven — without touching the others. History resources, multiple views and
  compute passes are part of the base for temporal and GPU-driven techniques.
- **3D and 2D.** Clustered forward+ with metallic-roughness PBR, shadows and IBL; sprites with
  batching, layers and pixel-perfect 2D cameras; 2D alone, 3D alone or both composed;
  HDR with tonemapping; GPU particles, decals and screen effects.
- **Deterministic and replayable.** A frame is a function of its inputs; sessions are recorded
  and replayed with per-frame hashes, which makes bugs reproducible and profiles comparable
  between builds. Profiling is a plugin,
  Kairos ([pragma.plugins-profiler](https://github.com/razedproduction/pragma.plugins-profiler)): the
  renderer exposes stable-named scopes, counters and GPU timings for it (DECISIONS #52).
- **Runs on weak hardware.** The base fits WebGPU's default limits; levels of detail per view
  (`MeshData::with_lods`), resolution scaling, four levels of quality that change without a stall, and budgets for shadows, particles and
  probes keep frame time bounded.
- **ECS-neutral.** The scene is fed by plain `SceneCommands`; an optional bridge crate connects
  [pragma_ecs](https://github.com/razedproduction/pragma.component-ecs).

## Crates

| Layer | Crate | What it is | Facade feature |
|---|---|---|---|
| 0 | `pragma_renderer_core` | Render graph, features, frame loop, GPU data, shaders, pipelines, assets | always |
| 1 | `pragma_renderer_3d` | Scene, culling, clustered forward+, PBR, shadows | `3d` |
| 1 | `pragma_renderer_2d` | Sprites, tile maps, text, shapes, atlases, layers, 2D cameras, the UI path | `2d` |
| 1 | `pragma_renderer_post` | anti-aliasing, bloom, screen effects | `post` |
| 1 | `pragma_renderer_vfx` | GPU particles, trails, distortion | `vfx` |
| 2 | `pragma_renderer` | Facade: re-exports and features | — |
| 3 | `pragma_renderer_ecs` | Optional `pragma_ecs` bridge (M7) | — |

## Building

```bash
cargo test --workspace --all-features
cargo run -p pragma_renderer --example render_sim
cargo run -p pragma_renderer --example views_pick -- --adapter lavapipe --out target/views_pick
```

`pragma_math` is an unpublished sibling pinned by git revision (DECISIONS #53); its repository is
public, so cargo fetches it with no access setup.

The toolchain is pinned in `rust-toolchain.toml` (1.99.0); the minimum supported Rust version is
1.88, the same as the rest of the ecosystem. See [CONTRIBUTING.md](CONTRIBUTING.md) for the full
check list.

## Reliability

The same rules as pragma.core and pragma_rhi, checked in CI on every PR:

- **Pure Rust.** No C/C++ compiled into the dependency tree (`cargo deny`, `tools/audit_workspace.py`).
- **No panics in the library.** `unwrap`/`expect`/`panic!`/unchecked indexing are denied by lints;
  failures are typed `#[non_exhaustive]` errors or reported degradations.
- **No `unsafe`.** `#![forbid(unsafe_code)]` in every crate ([DECISIONS #6](DECISIONS.md)).
- **Layered.** Crates depend only on lower layers (`layers.toml`).

## Platforms

Windows and Linux, x86_64, with Vulkan; the null backend everywhere, so CI needs no
GPU.

## Documentation

- [Architecture](docs/architecture.md)
- [Writing an extension](docs/extensions.md), [Shaders](docs/shaders.md), [Scene data](docs/scene-data.md)
- [Light reference](docs/light-reference.md): lux, lumens, nits and kelvins of real things, with sources
- [Examples with a window](examples/README.md)
- [Roadmap](docs/roadmap.md)
- [Decision log](DECISIONS.md)
- [Changelog](CHANGELOG.md)
- [Contributing](CONTRIBUTING.md)

## License

[MIT](LICENSE) © 2026 razed

### Editor diagnostics (E4)

Set a camera's `debug_view` to `DebugView::Normals`, `Albedo`, `Roughness`, `Metallic`, `MipLevel`, `Overdraw` or `Wireframe`.
The original depth and optional object IDs remain available for picking and outlines.
Queue `renderer.capture(ViewIndex(0))?` before rendering the first view and call
`renderer.poll_capture()` on later frames. The index follows view registration order,
so keep that order stable until submission. One request may be outstanding, including
an unread result. The limit is 16,777,216 pixels. The result holds the submitted frame
number, dimensions and tightly packed linear RGBA16Float bytes in nits, before exposure, tone curve and UI.
Check for an error when the requested view has no rendered scene.

Run `cargo run --release --example views_pick -- --adapter any --diagnostics --out target/e4`
and `python tools/check_views.py target/e4/any` to check the three HDR images on a GPU.
The example also compares picks, capture hashes and displayed pixels across worker counts.
