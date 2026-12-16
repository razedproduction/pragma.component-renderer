# pragma.component-renderer roadmap

The principle, as in pragma.core, pragma.component-ecs and pragma.component-rhi: **a vertical
slice before breadth**. From M1 on, a headless example (`render_sim`) runs the whole frame on the
null backend, and every later milestone is verified on it; from M3 it also renders pixels on
software adapters (WARP, lavapipe) against golden hashes.

Legend: ✅ done · 🚧 in progress · 📋 planned

| Milestone | Version | Essence | Status |
|---|---|---|---|
| M0 | 0.0.1 | Repository foundation and design | ✅ |
| M1 | 0.1.0 | Render core: renderer, frame loop, render graph, features, fault model | 🚧 (R1) |
| M2 | 0.2.0 | GPU data, shaders, pipelines, assets, device-loss recovery | 🚧 (R1) |
| M3 | 0.3.0 | 3D base: scene, visibility, clustered forward+, PBR, HDR + tonemapping | 🚧 (R1) |
| M4 | 0.4.0 | 2D: sprites, batching, layers, 2D cameras, composition with 3D, 2D lighting | 🚧 (R2) |
| M5 | 0.5.0 | 3D completeness: transparency, shadows with a budget and static caches, auto-exposure, dynamic sky, IBL, probes, SSAO, skinning and morphs, impostors, TAA / TAAU, presets, FXAA, bloom | 📋 |
| M6 | 0.6.0 | Effects and occlusion: GPU particles, trails, decals, distortion, screen effects, GPU occlusion culling | 📋 |
| M7 | 0.7.0 | `pragma_renderer_ecs`: the pragma_ecs bridge | 📋 |
| M8 | 0.8.0 | Hardening: golden suite, fuzz, benches and gate, GPU timings, render bundles, semver | 📋 |
| M9 | 1.0.0 | Stable API, publication | 📋 |

`pragma_rhi` additions the milestones need are listed in `docs/architecture.md` §13; each is
done in pragma.component-rhi first, as a minor release, before the milestone that uses it.

**Editor first.** The ecosystem's first goal is a minimal working editor (pragma.engine `docs/roadmap.md`).
The renderer's part is the [editor slice](#editor-slice) R1–R3, pulled ahead of the milestone
order: the designed public API with simpler internals, and none of the breadth of M3–M6.

---

## M0 — Foundation and design ✅

- [x] Workspace, edition 2024, pinned toolchain 1.99.0, MSRV 1.88, strict lints (no panics)
- [x] Crates and layers: `pragma_renderer_core` (0); `_3d`, `_2d`, `_post`, `_vfx` (1); the
      `pragma_renderer` facade with features `3d`, `2d`, `post`, `vfx` (2)
- [x] `deny.toml`, `layers.toml`, `tools/audit_workspace.py` (from pragma.component-rhi)
- [x] CI: Windows + Linux, fmt, clippy, test, doc, each feature, MSRV, deny, audit
- [x] `RenderError`, depending on `pragma_rhi` 1.x (and through it `pragma_core` 1.x)
- [x] Docs: README, architecture (the design), roadmap, DECISIONS, CONTRIBUTING, CHANGELOG
- [x] **Decisions:** scope 3D + 2D (#8), ECS-neutral core with a bridge (#9), clustered forward+
      (#10), and the design decisions #11–#18

## M1 — Render core (0.1.0)

- [ ] `Renderer`: instance/adapter/device setup from the engine's choices, surfaces (several
      windows), frames in flight, `render` → `FrameReport` with `FrameOutcome`; surface errors
      become skipped frames
- [ ] Render graph: versioned virtual textures and buffers, raster / compute / transfer passes,
      derived ordering, validation with typed `RenderGraphError`, pass culling, imported and
      history resources, DOT / Mermaid export
- [ ] Compilation to `pragma_rhi::CommandGraph`, cached per shape; parallel recording
- [ ] Transient pool: physical resources by descriptor, reuse across non-overlapping lifetimes
      and frames, eviction
- [ ] `RenderFeature`, the typed blackboard with fallback slots, criticality and quarantine
- [ ] `SceneCommands` skeleton (reserved ids, apply at extract) for features to build on
- [ ] Determinism contract (DECISIONS #42): `FrameInput` (time, delta, frame index), seeds, no
      clock reads; measured decisions as recorded inputs
- [ ] `RenderSettings` structure with typed per-feature settings (DECISIONS #34); scopes with
      stable names emitted to an optional `ProfileSink`, frame counters in `FrameReport`
      (DECISIONS #52; the profiler itself is `pragma.plugins-profiler`)
- [ ] Tests: graph compiler against an oracle (proptest), quarantine and skip paths, an
      allocation-free frame of a fixed shape
- [ ] Example `render_sim`: a clear and a fullscreen pass to a null surface, capture hash equal
      on 1 and N workers

## M2 — GPU data, shaders, pipelines, assets (0.2.0)

- [ ] Bind group convention (groups 0–3), per-frame ring with dynamic offsets
- [ ] Offset allocator and mesh pool; resident scene buffers updated by dirty ranges
- [ ] WGSL preprocessor: imports, defines, conditionals, source maps; built-in module library;
      hot reload with keep-on-error
- [ ] Pipeline cache: async compilation, skip / fallback policy, prewarm with progress
- [ ] Assets: `MeshId`, `TextureId`, `MaterialId`; validated `MeshData` / `ImageData`; async
      decode + upload; fallback textures; GPU mip generation; retention policy
- [ ] Asset commands (DECISIONS #30): reserved ids, any thread, replace in place keeping the id
- [ ] Large-world formats (DECISIONS #29): `f64` positions for every positioned object,
      camera-relative `f32` uploads, reversed-Z `Depth32Float` with an infinite far plane
- [ ] Binding budget and limits (DECISIONS #17): packing rules, mesh pool pages, limits computed
      from settings and requested from the adapter, degradation when missing
- [ ] Permutation policy (DECISIONS #16): defs vs uniform branches, a test bounding variant counts
- [ ] `FrameRecorder` and replay (DECISIONS #42): versioned captures of inputs, recorded decisions
      and run-time events, asset data or hashes with a resolver; per-frame capture hashes must match
- [ ] Compact vertex formats chosen at upload: octahedral normals and tangents, `f16` UVs,
      bounds-relative 16-bit positions within a tolerance (DECISIONS #44)
- [ ] Index and vertex order optimization at upload, own implementation with an oracle
      (DECISIONS #45)
- [ ] Device-loss recovery: `Renderer::recover`, every renderer id valid afterwards (test with
      `simulate_device_loss`)
- [ ] `pragma_rhi`: optional device features and compressed formats (BC, ASTC)

## M3 — 3D base (0.3.0)

- [ ] Scene: mesh instances, lights, cameras; SoA tables, bounds, render layers
- [ ] Views: cameras on surfaces and textures; split screen
- [ ] Visibility: parallel frustum culling, `u64` sort keys, radix sort, instanced batching
- [ ] Depth prepass (normals, object ids; MSAA resolves of DECISIONS #40, #36); cluster build with
      `cluster_far` and light assignment in compute (clustered-items buffer); forward PBR (metallic
      roughness) with clustered point and spot lights and directional lights; MSAA
- [ ] PBR quality tiers (DECISIONS #19): the tier as a shader def, per view with a renderer
      default, switching without a stall; `Low` and `Medium` with spherical-harmonics ambient
- [ ] Sky / clear color; debug lines and shapes; exponential height fog (DECISIONS #38)
- [ ] Mesh LOD with hysteresis and dithered cross-fade; draw distance (DECISIONS #31)
- [ ] Small-object culling; windowed light falloff with an influence radius from a cutoff
      (DECISIONS #46)
- [ ] Resolution scaling: internal resolution, edge-adaptive upscaler with sharpening, dynamic
      resolution on CPU frame time and present interval (DECISIONS #32)
- [ ] Debug view modes, asynchronous screenshots, picking by an object-id target (DECISIONS #36)
- [ ] `examples/` workspace with a `winit` window: 3D, 2D, composition, resize, minimize,
      simulated device loss (DECISIONS #37)
- [ ] Post: HDR `SceneColor`, manual exposure (EV100, physical camera), tonemapping (ACES, AgX,
      Reinhard, none) to the surface; lights in physical units (DECISIONS #22)
- [ ] `render_sim` draws a lit scene; golden images on WARP and lavapipe in CI

## M4 — 2D (0.4.0)

- [ ] Sprites (persistent and immediate), atlases, blend modes
- [ ] Batching by texture and pipeline; layers, z / y-sort; 2D cameras; pixel-perfect mode
- [ ] Composition: world sprites into `SceneColor` (unlit in nits or lit by 3D clusters in 3D
      views, DECISIONS #24), overlay sprites into `Output`; a 2D-only configuration without any
      3D feature
- [ ] Text as glyph quads from an engine-provided atlas; MSDF text
- [x] UI path (DECISIONS #35, #55): textured triangle lists with scissor rectangles after post,
      at native resolution (editor slice R2)
- [ ] 9-slice sprites
- [ ] 2D lighting (DECISIONS #24): global, point, spot and directional lights; tiled light
      assignment in compute; normal-mapped and emissive sprites; light layers and unlit sprites;
      quantized lighting in pixel-perfect mode
- [ ] Golden scenes: sorting, blending, pixel-perfect, 2D over 3D, lit and normal-mapped sprites

## M5 — 3D completeness (0.5.0)

- [ ] Transparent pass (sorted), alpha-tested and double-sided materials, custom material types
- [ ] Shadows: directional cascades; spot and **point** lights in one atlas (cube faces as six
      tiles, DECISIONS #20); PCF; caster culling per shadow view
- [ ] Shadow budget: priorities with hysteresis, quadtree atlas allocation, fade instead of pop,
      caching of unchanged tiles, a per-frame update budget, report counters (DECISIONS #21)
- [ ] Static shadow caches: static casters cached, moving casters drawn over them (DECISIONS #47)
- [ ] Physical light units; automatic exposure from a GPU histogram with eye adaptation;
      pre-exposure (DECISIONS #22)
- [ ] 2D shadows (DECISIONS #25): occluders from polygons or sprite alpha, a jump-flood distance
      field rebuilt on change, soft shadows by ray marching, a budget of shadowed 2D lights
- [ ] Dynamic sky: LUT atmosphere, sun color from transmittance, environment (SH + IBL) rebuilt
      from the sky, amortized over frames and blended (DECISIONS #23)
- [ ] Image-based lighting: prefiltered environment and irradiance on the GPU; split-sum IBL in
      the `Medium` and `High` PBR tiers
- [ ] PBR tier `High`: multiple-scattering energy compensation, specular occlusion, clearcoat,
      anisotropy and sheen extensions (DECISIONS #19)
- [ ] Skinned meshes (joint matrices from the engine); morph targets in compute (DECISIONS #41)
- [ ] Local reflection probes captured at run time, clustered, with local SH ambient (DECISIONS #39)
- [ ] SSAO (GTAO, half resolution) with normals from the depth prepass (DECISIONS #40)
- [ ] Aerial perspective from the sky's tables (DECISIONS #38)
- [ ] Instance groups with cell culling (DECISIONS #33)
- [ ] Impostors captured at run time as the last LOD, lit and shadow-casting (DECISIONS #48)
- [ ] Motion vectors from the depth prepass (`SceneMotion`); TAA and TAAU with jitter, reactive
      mask and history reset; the anti-aliasing mode setting (DECISIONS #49)
- [ ] Quality presets `Low` … `Ultra` and `apply_settings` without a stall (DECISIONS #34)
- [ ] FXAA, bloom
- [ ] `pragma_rhi`: stencil reference and blend constant

## M6 — Effects (0.6.0)

- [ ] `pragma_rhi`: `draw_indirect`, `draw_indexed_indirect`, `dispatch_workgroups_indirect`
      (DECISIONS #28), before this milestone
- [ ] `pragma_renderer_vfx` (layer 1, facade feature `vfx`): effect assets as data (emitters and
      modules), `spawn_effect` / parameters / stop through scene commands, hot reload (DECISIONS
      #26)
- [ ] GPU simulation in compute, emitter-local (DECISIONS #29): emission, forces, curves over life,
      order-stable compaction of live particles by prefix sums (DECISIONS #42), indirect draws; the
      engine-simulated path through the same renderer
- [ ] Billboards (camera-facing, velocity-aligned, fixed axis), mesh particles, ribbons and
      trails, flipbooks with frame blending, soft particles
- [ ] Collisions: depth buffer in 3D, the 2D occluder distance field in 2D; lit particles from
      clusters (3D) and tiles (2D)
- [ ] Emitters in the transparent (3D) and layer (2D) sort; optional sorting within an emitter;
      half-resolution transparency
- [ ] Budgets: particles and emitters, LOD by distance, culled emitters paused or slowed
- [ ] Clustered decals in the 3D forward pass; distortion pass; color grading (LUT), vignette,
      chromatic aberration, film grain; outlines by stencil; effect materials (DECISIONS #27)
- [ ] Two-phase GPU occlusion culling: indirect opaque batches, HiZ, per-instance visibility
      history, an occlusion debug view (DECISIONS #50)
- [ ] Golden scenes: particles in 3D and 2D, decals, distortion, an occluded interior; a capture
      hash of the simulation on 1 and N workers

## M7 — ECS bridge (0.7.0)

- [ ] **Decision:** the bridge's components and how they map to scene commands
- [ ] `pragma_renderer_ecs` (layer 3): components (transform, mesh, material, camera, light,
      sprite, effect), systems on a `pragma_ecs` schedule that turn changes (`Changed`, `Added`,
      removals) into `SceneCommands`
- [ ] Example: an ECS world rendered through the bridge, pipelined with the simulation

## M8 — Hardening (0.8.0)

- [ ] Golden-image suite for every feature on WARP and lavapipe (per-adapter hashes from CI)
- [ ] Fuzzing (cargo-fuzz, separate `fuzz/` workspace): graph compiler, preprocessor, offset
      allocator, scene commands — oracles shared with proptest
- [ ] Benchmarks (criterion, null backend): extract, culling, sorting and batching, graph
      compilation, a full frame; the bench gate in PRs
- [ ] Recovery suite: device loss in every state, surface loss, quarantine
- [ ] GPU timings per pass in the report (`pragma_rhi` timestamp queries); dynamic resolution on
      GPU time (DECISIONS #32, #52)
- [ ] Prewarm lists generated from recorded sessions (DECISIONS #16)
- [ ] `pragma_rhi` render bundles; bundles for stable draw streams, measured by the benches
      (DECISIONS #51)
- [ ] Capture stream API (write, read, cut a frame range) stable for the profiler plugin's replay
      benchmarks and hitch capture (DECISIONS #52)
- [ ] `cargo semver-checks` in CI

## M9 — 1.0 (1.0.0)

- [ ] API review: `#[non_exhaustive]` where the API will grow, plain descriptors
- [ ] Rustdoc examples on every public type; "Integrating into an engine" in the crate docs
- [ ] crates.io metadata, README and LICENSE per published crate; release by the owner

---

## Editor slice

Stages E1–E3 of pragma.engine `docs/roadmap.md`. Each item is the named milestone's item, done
earlier; the milestone stays open until its remaining items land.

**R1 (E1, the sandbox)** ✅ (DECISIONS #53, #54)
- [x] From M1: `Renderer`, surfaces, frames in flight, `render` → `FrameReport` with
      `FrameOutcome`; the render graph with its final API and simple internals (validation and
      ordering; no compilation cache, no transient pool reuse, no parallel recording yet);
      `SceneCommands` skeleton; `FrameInput`
- [x] From M2: the bind group convention and the per-frame ring; `MeshId`, `TextureId`,
      validated `MeshData` / `ImageData`, uploads; asset commands with reserved ids; WGSL
      modules with imports only (defines, conditionals and hot reload later); `f64` positions with
      camera-relative uploads and reversed-Z depth from the start (DECISIONS #29), so the scene
      format does not change later
- [x] From M3: mesh instances, cameras, one directional light and a simple lit material (PBR
      tiers, clusters and point lights later); depth; sky / clear color; **debug lines and
      shapes** (the engine's `DebugDraw` draws through them); an infinite grid as a debug shape
- [x] `render_sim` on the null backend; a window example lives in pragma.engine (`sandbox`)

**R2 (E2, the first UI)** ✅ (DECISIONS #55, #56)
- [x] From M4: the UI path (DECISIONS #35): textured triangle lists with scissor rectangles after
      post, at native resolution — `UiRenderer`, retained `UiFrame` layers, texture pages with
      partial updates, layout size and scale for resize and scale factors, culled empty scissors
- [x] The overlay stage of features (`build_overlay`), offscreen surfaces with readback
- [x] For the engine's sandbox: `SceneCommands: Sync`; primitive meshes (cube, sphere, plane)
- [x] `ui_path` on WARP and lavapipe in CI with images and a video; `render_sim` with a UI layer

**R3 (E3, the editor)** ✅ (DECISIONS #57)
- [x] From M3: views on textures (the editor's viewport panel), several views per frame —
      render textures as texture assets (`RenderTarget::Texture`), drawn by the UI path,
      resized without leaks
- [x] From M3: the object-id target and asynchronous `pick(target, x, y)` (DECISIONS #36), with
      stable `u64` object ids and answers in the frame report
- [x] Selection outlines from the object-id target; the object-id debug view
- [x] `views_pick` on WARP and lavapipe in CI with images and a video; `render_sim` with a render
      texture, outlines and picks
- [ ] Later (E4): the other debug view modes, asynchronous screenshots

#### Debug lines performance (E4, pragma.engine's sandbox; review record, 2026-12-16)

- Branch `codex/debug-lines-perf` from `main` (`5497e5e`, the revision pragma.engine pins):
  `perf(core)` hashes long capture inputs a word at a time, `perf(3d)` writes debug lines straight
  into the ring under a frame budget. Not pushed; pragma.engine keeps its pin until this merges.
- Cause: the engine sandbox's debug layers took 3.2 ms a frame, almost all in the render stage.
  Of it, about 1.7 ms was the capture hash reading the 1 MB ring byte by byte (a dependent
  multiply per byte), 1.15 ms `DebugLines::prepare` (two `sin_cos` per circle segment, an
  intermediate segment list, per-float writes) and 0.17 ms `write_buffer`. The contacts layer
  makes most of it: about 150 contact points, each a 96-segment sphere and an arrow, 14,700
  of the 16,000 lines. Measured with temporary timers, removed before the commit.
- Changes: exact segment counts per shape, one ring allocation per view and depth mode, the
  vertices of a segment written in one copy; a unit-circle table computed once; shape centers
  camera-relative in `f64`, extents in `f32`; the per-frame view list kept. `prepare` takes about
  0.2 ms for the same lines. The hash takes four 64-bit lanes over 32-byte blocks (about
  0.06 ms per MB); short inputs keep plain FNV-1a.
- API: `DebugLines::MAX_LINES` (2¹⁸ segments a frame over all views, 14.7 MB of ring). Shapes
  past it are skipped whole with a `RenderWarning::Feature`. Before, the ring grew without
  limit and a full engine `DebugDraw` of capsules (65,536 × 196 segments) failed the feature
  with `OutOfMemory`. Capture hash values of inputs of 32 bytes or more change; they are only
  compared within a run (1 and N workers), and none is stored.
- Sandbox, Windows, release, `--frames 1500 --no-vsync`, this machine's default adapter;
  interleaved before / after binaries (pin vs this branch through a local `[patch]`), two runs
  each, mean real frame time after 149 warm-up frames: all layers 5.20 → 2.49 ms (192 → 402
  fps); no layers 2.04 → 1.81 ms; contacts only 4.76 → 2.34 ms; colliders only 2.34 → 1.93
  ms. Render stage with all layers 4.08 → 1.44 ms. The layers' cost: 3.16 → 0.68 ms. Line
  counts are equal (16,069 before, 15,968 after on the last frame: physics differs per run).
  Both revisions report two `RingGrew` warnings a run. The GPU ring grows once past 1 MiB in
  each frame slot. This is not steady-state growth.
- Debug builds (unoptimized, the CI smoke run) gain little: render stage 47.8 → 41.2 ms with
  all layers (7.7 ms without). The rest is unoptimized tessellation and wgpu. Optimizing
  dependencies in the engine's dev profile is a question for pragma.engine.
- Checks on Windows: fmt, workspace all-target / all-feature Clippy with warnings denied,
  workspace tests (new: `debug_lines_stay_within_the_frame_budget`, capture hash unit tests),
  docs, cargo-hack each-feature Clippy, Rust 1.88 tests and doctests, cargo deny, the
  workspace audit (warnings), `render_sim` (hashes equal on 1 and 4 workers). Not run: WARP /
  lavapipe media examples, Linux.
- Review questions: is 2¹⁸ the right budget, or should it be a setting? Skipped shapes are
  counted per view and depth mode, not as distinct shapes. A per-view size-based segment
  count for tiny spheres would cut the contacts' lines about 4×. That changes the output, so
  it is left for a decision.

## After 1.0

The growth paths of `docs/architecture.md` §13: fully GPU-driven culling with
multi-draw-indirect, visibility buffer / deferred, SSR and contact shadows, motion blur, bindless
materials, GI and volumetrics, 2D GI, ray tracing, texture streaming; variable-rate shading and
mesh shaders when wgpu exposes them — each a feature, with the `pragma_rhi` additions it needs.

## Out of scope

Windowing and input, the game loop, asset file formats and decoding (a loader crate is possible
by a later decision), font rasterization, a UI framework, animation evaluation, an editor
(DECISIONS #1). These belong to engines built on top.

## Risks

| Risk | Mitigation |
|---|---|
| The CPU cost of submission-time validation in `pragma_rhi` (~60 ns per draw) at high draw counts | instancing and batching keep draws per frame low; render bundles for stable draw streams (DECISIONS #51); M8 benches; parallel wgpu encoding upstream if needed |
| Graph shapes change every frame (dynamic view counts), recompiling too often | shape cache; per-view work inside a pass where counts vary; compilation benchmarked |
| Shader permutation explosion | defs only for bindings, layouts and structure, toggles as uniform branches (DECISIONS #16); a test bounding variant counts; prewarm lists from replays |
| Scope creep ("the renderer could also load glTF / do UI") | "Out of scope" + DECISIONS #1 |
| Binding limits exceeded as features accumulate | the binding budget and packing rules (DECISIONS #17); a test that the `Medium` preset's pipelines fit WebGPU's default limits |
| Temporal artefacts of TAA (ghosting, smearing) | reactive mask, history reset on teleports and cuts, neighbourhood clamping; FXAA and MSAA stay available; golden scenes with motion |
| Features coupled through hidden assumptions | only blackboard slots and the bind group convention are shared; golden scenes per feature combination |
