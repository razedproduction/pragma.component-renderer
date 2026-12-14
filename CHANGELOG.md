# Changelog

The format is [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), versioning is [SemVer](https://semver.org/).

## [Unreleased]

### Added

- Editor slice R1 (stage E1 of pragma.engine, the sandbox), DECISIONS #53, #54:
  - Core: `Renderer` (device, several surfaces, frames in flight; `render` → `FrameReport` with
    `FrameOutcome`, counters, warnings and a capture hash; surface errors skip frames),
    `RendererDescriptor`, `SurfaceDesc`, `FrameInput`.
  - The render graph with its final API (`RenderGraphBuilder`, raster / compute / transfer
    passes, versioned `GraphTexture` / `GraphBuffer`, imported resources, bind groups over graph
    resources, blackboard slots `SceneColor`, `SceneDepth`, `Output`, typed
    `RenderGraphError`, pass culling, DOT and Mermaid export) and simple internals.
  - `RenderFeature` with `Criticality`, quarantine of failing optional features (errors and
    panics), `retry_feature`; `InitContext`, `ExtractContext`, `PrepareContext`, `PassContext`,
    `FrameTable`.
  - `SceneCommands` with ids reserved when recorded (`IdSpace`, `define_id!`, `IdTable`) and
    asset commands: add / replace in place / remove meshes, textures, materials.
  - Assets: `MeshId`, `TextureId`, `MaterialId`, validated `MeshData` and `ImageData`,
    `MaterialDesc`, uploads, fallback textures (`Assets`).
  - GPU data: the bind group convention (`BindLayouts`, `gpu::group`) and the per-frame `Ring`
    with dynamic offsets; `ByteWriter`.
  - Shaders: `ShaderLibrary` with `#import` modules and a source map for compile errors;
    built-in `pragma::view` and `pragma::fullscreen`.
  - Large worlds: `pragma_math::LargeTransform`, camera-relative `f32` uploads, reversed-Z
    `Depth32Float` with an infinite far plane (DECISIONS #29).
  - 3D: `Scene3d` (mesh instances, cameras, one directional light, a simple lit material, a
    gradient sky or a clear color, manual exposure) fed by `Scene3dCommands`; `DebugLines` with
    lines, arrows, boxes, spheres, circles, capsules and the infinite `Grid` from
    `DebugCommands`.
  - The `render_sim` example: the whole frame on the null backend, capture hashes equal on 1 and
    N workers (run in CI).
- Dependency on `pragma_math` (private) as a git dependency pinned by `rev`; CI reads it with the
  `PRAGMA_READ_TOKEN` secret, cargo-deny runs on the runner (DECISIONS #53).

### Changed

- The profiler leaves the renderer and becomes the plugin `pragma.plugins-profiler` (DECISIONS #52,
  superseding #43): profiles, `tracing`/`puffin`, Chrome-trace export, replay benchmarks and hitch
  capture move there; the renderer keeps stable-named scopes for an optional `ProfileSink`,
  `FrameReport` counters, GPU timings per pass and the capture stream API (architecture §12a).

### Added

- Design: PBR quality tiers `Low` / `Medium` / `High` (DECISIONS #19, architecture §6.4a).
- Design: point-light shadows in the shared atlas (#20); shadow budget, priorities and caching
  (#21); physical light units and automatic exposure (#22); dynamic sky and environment (#23)
  (architecture §6.1, §6.5, §6.7, §8).
- Design: 2D lighting with tiled forward shading, normal-mapped sprites and light layers (#24);
  2D shadows from a jump-flood distance field of occluders (#25) (architecture §7.1, §7.2).
- Design: particles and the `pragma_renderer_vfx` crate (#26); clustered decals, distortion,
  screen effects and outlines (#27); indirect draws in `pragma_rhi` before effects, which become
  M6, moving the ECS bridge to M7, hardening to M8 and 1.0 to M9 (#28) (architecture §8a).
- Workspace: the `pragma_renderer_vfx` crate (layer 1) and the facade feature `vfx`.
- Design, from a review of what the base lacked: large-world precision (#29), asset commands
  (#30), mesh LOD and draw distance (#31), resolution scaling (#32), instance groups (#33),
  render settings and presets (#34), the UI path (#35), debug views, screenshots and picking
  (#36), an example with a window (#37), fog (#38), local reflection probes (#39), SSAO in the
  base (#40), morph targets (#41); determinism, recording and replay (#42) and profiling on
  deterministic replays (#43) (architecture §3.1, §6–§8, §12a).
- Design review: settings across layers, precision for every positioned object and a finite
  cluster range, determinism completeness, sprites in 3D views, auxiliary targets with MSAA, the
  hardware baseline and binding budget, the shader permutation policy — folded into the
  decisions they change (#34, #29, #42, #24, #40 and #36, #17, #16).
- Design: near-lossless speed-ups — compact vertex formats (#44), index and vertex order
  optimization (#45), small-object culling and light influence radii (#46), static shadow caches
  (#47), impostors (#48), motion vectors and TAA / TAAU (#49), two-phase GPU occlusion culling
  (#50), render bundles in `pragma_rhi` (#51) (architecture §6.2–§6.11, §8, §9, §11, §13).

### Changed

- The decision log was consolidated before implementation: amendments folded into the
  decisions they changed, obsolete parts removed (the GPU-particle fallback without indirect
  draws; the milestone renumbering, now stated in #9 and #28). From M1 on it is append-only.

## [0.0.1] - 2026-12-08

The repository foundation and the design (M0).

### Added

- Workspace: `pragma_renderer_core` (layer 0); `pragma_renderer_3d`, `pragma_renderer_2d`,
  `pragma_renderer_post` (layer 1); the `pragma_renderer` facade with features `3d`, `2d`,
  `post` (layer 2). Edition 2024, toolchain 1.99.0, MSRV 1.88, the ecosystem's lints.
- `RenderError`, converting from `pragma_rhi::RhiError`; `pragma_rhi` 1.x re-exported.
- `deny.toml`, `layers.toml`, `tools/audit_workspace.py`; CI on Windows and Linux (fmt, clippy,
  tests, docs, each facade feature, MSRV, cargo-deny, audit).
- Documentation: README, architecture (the design), roadmap, decision log #1–#18, contributing.
