# pragma.component-renderer roadmap

The principle, as in pragma.core, pragma.component-ecs and pragma.component-rhi: **a vertical
slice before breadth**. From M1 on, a headless example (`render_sim`) runs the whole frame on the
null backend, and every later milestone is verified on it; from M3 it also renders pixels on
lavapipe against expected pictures (DECISIONS #108).

Legend: ✅ done · 🚧 in progress · 📋 planned

| Milestone | Version | Essence | Status |
|---|---|---|---|
| M0 | 0.0.1 | Repository foundation and design | ✅ |
| M1 | 0.1.0 | Render core: renderer, frame loop, render graph, features, fault model | ✅ |
| M2 | 0.2.0 | GPU data, shaders, pipelines, assets, device-loss recovery | 🚧 (in review) |
| S8a | — | Shaders in Slang and SPIR-V, first stage of the native Vulkan provider | 🚧 (in review) |
| M3 | 0.3.0 | 3D base: scene, visibility, clustered forward+, PBR, HDR + tonemapping | 🚧 (R1) |
| M4 | 0.4.0 | 2D: sprites, batching, layers, 2D cameras, composition with 3D, 2D lighting | 🚧 (R2) |
| M5 | 0.5.0 | 3D completeness: transparency, shadows with a budget and static caches, auto-exposure, dynamic sky, IBL, probes, SSAO, skinning and morphs, impostors, TAA / TAAU, presets, bloom | 🚧 (all parts built; [what is open](#the-end-of-m5--2026-12-28)) |
| M6 | 0.6.0 | Effects and occlusion: GPU particles, trails, decals, distortion, screen effects, GPU occlusion culling | 📋 |
| M7 | 0.7.0 | `pragma_renderer_ecs`: the pragma_ecs bridge | 📋 |
| M8 | 0.8.0 | Hardening: golden suite, fuzz, benches and gate, GPU timings, render bundles, semver | 📋 |
| M9 | 1.0.0 | Stable API, publication | 📋 |

`pragma_rhi` additions the milestones need are listed in `docs/architecture.md` §13; each is
done in pragma.component-rhi first, as a minor release, before the milestone that uses it.

**Editor first.** The ecosystem's first goal is a minimal working editor (pragma.engine `docs/roadmap.md`).
The renderer's part is the [editor slice](#editor-slice) R1–R3 and E4, pulled ahead of the milestone
order: the designed public API with simpler internals, and none of the breadth of M3–M6.

## Rules for each milestone

Decided by the owner on 2026-12-29, the last one a day later. They hold for what is left of M5 and for each milestone after it, beside its own criteria.

1. **A budget in milliseconds for each effect.** The design of an effect names what it may cost on the GPU: at which size, quality and scene, and on which card. It is accepted with a measurement on real hardware beside that number;
   a software renderer such as lavapipe does not count. An effect over its budget is made faster first. If that fails, the owner decides on a new budget, and the review record says why.
2. **Changes are tested, not only pictures at rest.** Each milestone goes through hundreds of changes of quality, window size and scene while the program runs, in both directions and with the effects on,
   under the validation layer with synchronization validation. No message, no lost device, and after each change the picture is that of a program which started with those settings, once what builds up over frames has settled.
3. **More than one card.** The GTX 650 is the floor and the only card measured so far. What is fast there can be slow on a newer one, and the other way round. Before M6 starts there is at least one measurement on a newer card.
   Nobody else's computer is asked for it before the changes of rule 2 pass.
4. **A believable picture is a ready choice, not a duty** (2026-12-30). A developer can make a simple or stylized picture just as well. Whatever a milestone adds can be left out or replaced by the developer's own
   light, materials, passes or treatment of the picture, through the public API alone. Where that takes a change inside of the renderer, it is a fault of ours.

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

- [x] `Renderer`: instance/adapter/device setup from the engine's choices, surfaces (several
      windows), frames in flight, `render` → `FrameReport` with `FrameOutcome`; surface errors
      become skipped frames
- [x] Render graph: versioned virtual textures and buffers, raster / compute / transfer passes,
      derived ordering, validation with typed `RenderGraphError`, pass culling, imported and
      history resources, DOT / Mermaid export
- [x] Compilation to `pragma_rhi::CommandGraph`, cached per shape; parallel recording
- [x] Transient pool: physical resources by descriptor, reuse across non-overlapping lifetimes
      and frames, eviction
- [x] `RenderFeature`, the typed blackboard with fallback slots, criticality and quarantine
- [x] `SceneCommands` skeleton (reserved ids, apply at extract) for features to build on
- [x] Determinism contract (DECISIONS #42): `FrameInput` (time, delta, frame index), seeds, no
      clock reads; measured decisions as recorded inputs
- [x] `RenderSettings` structure with typed per-feature settings (DECISIONS #34); scopes with
      stable names emitted to an optional `ProfileSink`, frame counters in `FrameReport`
      (DECISIONS #52; the profiler itself is `pragma.plugins-profiler`)
- [x] Tests: graph compiler against an oracle (proptest), quarantine and skip paths
- [x] Tests: an allocation-free frame of a fixed shape on published pragma_rhi 1.1.0
- [x] Example `render_sim`: a clear and a fullscreen pass to a null surface, capture hash equal
      on 1 and N workers

### M1 acceptance — published RHI 1.1.0 (2026-12-20)

- Renderer `0b10009..9c4879e` on `codex/renderer-m1`. The implementation
  reviews below cover earlier M1 work. This entry closes their release and
  allocation questions. The local patch launcher is retired.
- Decision #62 raises the minimum to crates.io `pragma_rhi` 1.1.0. Cargo
  metadata resolves the registry package and its VCS record identifies
  `fe5510f`. No local override, compatibility traits or renderer signature
  changes. The renderer calls record_into and submit_ref directly.
- `cargo test --locked -p pragma_renderer_core --test alloc -- --nocapture`
  ran fixed_shape_clear once with zero ignored. Each of the 1 and 4 worker
  runs measured 16 complete warm render_into calls. Zero allocations,
  reallocations, deallocations and bytes across the process. The fixture
  presents one offscreen 16x16 null clear with a reused report. Other
  shapes, fresh reports and real drivers have separate allocation costs.
- The existing CI workspace test command includes the dedicated integration
  binary. No flag or second invocation is required. Windows workspace tests
  passed 120 tests including doctests. Only the unrelated local skinning
  timing run was ignored. The graph oracle, repeated shape reuse, error
  ordering, transient eviction, texture history, settings, profiling,
  multi-surface skips, commands, quarantine and recovery passed.
- Windows checks passed fmt, workspace and each-feature Clippy, rustdoc,
  Rust 1.88 all targets and doctests, deny and workspace audit. The MSRV
  run also executed fixed_shape_clear. No unsafe sites or budget changes.
- Null render_sim (8 frames), ui_path (90) and views_pick (180) agreed
  across 1 and 4 workers. WARP ui_path (90), quick WARP views_pick (30)
  and Vulkan GTX 650 diagnostic views_pick (180) also matched, including
  pixels and applicable pick answers. No golden changes.
- Remaining coverage gap outside the M1 null gate: full-size WARP views_pick
  previously stalled after frame 119. The quick run does not resolve that
  issue. Linux, lavapipe and hosted CI were not run in this session.

### M1 review — local RHI 1.1.0 verification (2026-12-19)

- Renderer `2d120ea..dead725` changes the allocation test launcher only.
  No renderer API, tracked lockfile or minimum dependency change.
- `python tools/check_m1_alloc.py ../pragma.component-rhi` now updates the
  copied lock entry, verifies the resolved RHI manifest via Cargo metadata,
  runs the exact test with the temporary lockfile and fails if no test passed.
- Tested the local 1.1.0 candidate and the unpacked Cargo package built from
  `pragma.component-rhi` commit `63fd409`. Each run selected 1.1.0 and
  reported one passed, zero ignored. Each measured 16 warm null clears with
  zero allocations, reallocations or bytes at both 1 and 4 workers.
- Still open: the owner has not published the candidate. Keep the public
  gate pending and repeat the test against the registry after release.

### M1 review — allocation follow-up (2026-12-19)

- Renderer `d6121a7..4d3ebef`, branch `codex/renderer-m1`. RHI
  `1f0ef4e..a812ed3`, branch `codex/rhi-renderer-m1`. This supersedes the
  allocation findings below for local integration only.
- Public API: `Renderer::render_into` clears an existing report and reuses its
  vectors. `render` still returns a new owned report. Recycle declaration
  storage, target lists and attachment scratch. Decisions #60 and #61 record
  stats_alloc (isolated test only) and smallvec. The public RHI pin is unchanged.
- Reproduce with `python tools/check_m1_alloc.py ../pragma.component-rhi`.
  It copies the manifests and crates under target and applies a local Cargo
  patch there. The integration test counts the whole process including workers
  and fails on any allocation or reallocation during 16 complete render_into
  calls after warmup. One 16x16 offscreen null surface, one live raster clear,
  no views, no features, every frame presented and every plan a cache hit.
  This is a fixed shape test. Draw-heavy paths and driver allocations are
  outside its coverage.
- Both 1 and 4 workers: zero allocations, reallocations and bytes with the local
  RHI. The identical gate on crates.io 1.0.0 counts 208 allocations, 25,776
  bytes and zero reallocations per 16 frames for either worker count.
  `cargo test -p pragma_renderer_core --test alloc -- --ignored --nocapture`
  therefore fails on the public pin. The ordinary suite explicitly ignores
  this one gate. Local integration also passed all core tests and workspace
  Clippy. The local RHI render_sim matched across 1 and 4 workers too.
  No local unsafe code, path dependency or unpublished revision is
  required to build the tracked workspace.
- Release question for the owner: publish a compatible RHI minor containing
  #31? Then raise the renderer minimum, refresh Cargo.lock, remove the two
  private 1.0.0 fallback traits and enable the strict gate in normal CI.
  Neither repository was published or tagged.
- Windows on the tracked dependency passed fmt, workspace and each-feature
  Clippy, tests, docs, Rust 1.88 all targets and doctests, deny and audit. Null
  render_sim, ui_path and views_pick (180 frames) agreed across 1 and 4 workers. Quick WARP
  diagnostics matched over 30 frames, full Vulkan GTX 650 diagnostics over
  180 frames (177 picks answered, 135 hits, median render CPU after warmup
  1244 and 1239 microseconds). No Linux or lavapipe run.
- Full WARP again stopped advancing after frame 119. A temporary full-resolution
  probe starting at 115 completed through 123 with equal hashes and picks
  across worker counts. It skipped earlier scene history, so it only isolates
  resize, and does not resolve the full-run issue.

### M1 review — cached recording and frame contracts (2026-12-18)

- Range `114d05c..17660d2` on `codex/renderer-m1`. Retains E4, skinning, FXC
  compatibility and the transient pool. No dependency, baseline or unsafe budget changes.
- `0934ea5` and `3815e78` cache eight recently submitted shapes by structural
  equality. Validation errors during declaration bypass reuse. Compiler results,
  recording schedules and binding storage survive hits. Feature declarations,
  closures, imported handles and physical pool assignments refresh each frame.
  This preserves existing features that capture per-frame values in their callbacks.
  The cache compares accesses, descriptors, imported usages, readback retention,
  ownership, names, views, surface ordinals, pass kinds and roots.
- Independent callbacks may overlap. Declare all dependencies and avoid side effects
  that depend on callback order. The pinned core uses stable registration order
  among ready tasks. Construction checks the actual RHI buffer order against every
  live interval before accepting a plan. The first failing pass in submission order
  wins. `17660d2` covers simultaneous compute failures and subsequent recovery.
- `e7c978a` adds submitted texture history, lazy slot defaults, typed settings
  validated before installation, scope events, per-instance seeds and optional
  engine decision bits. History uses dedicated feature-owned pairs. No submission
  leaves history intact. Omitting a pair from a successful submission resets it.
  `FrameCounters::graph_cache_hit` reports reuse. The engine supplies measured
  choices each frame. Stream persistence belongs to M2.
- Existing null tests cover multiple surfaces, surface loss and recovery,
  quarantine, reserved IDs, extract, graph oracle and exports. New regressions
  cover cache reuse after shape switches and pool eviction, history across surface
  loss, settings rejection, scope balance and capture equality with profiling.
- Windows verification passed fmt, workspace and each-feature Clippy, workspace
  tests and rustdoc, Rust 1.88 all targets and doctests, deny and workspace audit
  (existing loom exception, zero unsafe sites). Null render_sim and ui_path passed
  8 and 90 frames. Release views_pick passed on null (180), WARP quick diagnostics
  (30) and Vulkan GTX 650 diagnostics (180). Capture hashes, pixel hashes and pick
  answers agreed between 1 and 4 workers. Vulkan median render CPU after warmup
  was 1843 / 2029 microseconds in this run. No speedup claim.
- Full WARP again stopped advancing after frame 119 on the pre-storage-reuse
  build. Stopped the process. The cause remains unknown. Linux and lavapipe
  were not run locally.
- **Open allocation gate.** In crates.io pragma_rhi 1.0.0, src/graph.rs
  CommandGraph::record creates a new result Vec and reserves for all recordings.
  src/commands.rs CommandEncoder::new owns a fresh label per task. Renderer
  declarations, boxed callbacks, attachments and owned reports also allocate.
  A nonempty fixed shape still allocates. What reusable recording/submission API
  should the RHI expose under decision #18? How should the renderer recycle
  returned report storage while callers retain old reports? No counting allocator
  or temporary unsafe exception was introduced.

### M1 review — transient pool (2026-12-18)

- Range `8a0d112..a28a671` on `codex/renderer-m1`, based on the local skinning
  commit on top of E4. The separate debug-line changes on `origin/main` are outside this range.
- The compiler counts only live accesses. First use assigns the first free physical
  resource with identical descriptor and usages. A load and its write share storage.
  Picks and HDR captures retain their source until submission. Imports bypass the pool.
- API impact: unchanged signatures. Declare the exact texture and buffer versions
  resolved by a recorder or receive `UnknownResource`. Never retain a physical handle
  beyond the declaring pass. Transient contents require initialization.
- Null regression: three virtual pairs use two physical texture/buffer pairs, with
  overlapping versions kept distinct, stable handles next frame and fresh handles
  after ten idle frames. A compiler test covers culled reads and post-submit lifetimes.
  This measures resource counts only. No timing or memory bandwidth claim.
- Verification exposed FXC X3500 on the wire vertex output. Commit `a28a671`
  replaces a dynamically indexed store with a vector select. Windows CI now
  runs `views_pick --adapter warp --quick-diagnostics` alongside the ordinary run.
- Windows checks passed: fmt, workspace and each-feature Clippy, workspace tests,
  docs, Rust 1.88 all targets and doctests, deny and workspace audit (existing
  loom exception, zero unsafe sites). Null examples passed on one and four workers.
  WARP passed ui_path (90 frames) and quick diagnostics (30 frames, half size,
  three HDR captures, resize and picks). Vulkan GTX 650 passed ordinary and
  diagnostic views_pick (180 frames each). Captures, pixels and pick answers
  matched between worker counts on both completed views_pick configurations.
- Gap: stopped full-size WARP runs after progress stalled at frame 119 before
  resize. Investigate this separately. Linux and lavapipe were not run locally.
- Open: shape caching, parallel recording, history management and allocation-free
  steady state remain unverified. When switching to CommandGraph, how will submission
  preserve the interval order for physically shared resources across independent passes?
  No dependency, unsafe budget or golden baseline changes.

## M2 — GPU data, shaders, pipelines, assets (0.2.0)

- [x] Bind group convention (groups 0–3), per-frame ring with dynamic offsets
- [x] Offset allocator and mesh pool; resident scene buffers updated by dirty ranges
- [x] WGSL preprocessor: imports, defines, conditionals, source maps; built-in module library;
      hot reload with keep-on-error
- [x] Pipeline cache: async compilation, skip / fallback policy, prewarm with progress
- [x] Assets: `MeshId`, `TextureId`, `MaterialId`; validated `MeshData` / `ImageData`; async
      decode + upload; fallback textures; GPU mip generation; retention policy
- [x] Asset commands (DECISIONS #30): reserved ids, any thread, replace in place keeping the id
- [x] Large-world formats (DECISIONS #29): `f64` positions for every positioned object,
      camera-relative `f32` uploads, reversed-Z `Depth32Float` with an infinite far plane
- [x] Binding budget and limits (DECISIONS #17): packing rules, mesh pool pages, limits computed
      from settings and requested from the adapter, degradation when missing
- [x] Permutation policy (DECISIONS #16): defs vs uniform branches, a test bounding variant counts
- [x] `FrameRecorder` and replay (DECISIONS #42): versioned captures of inputs, recorded decisions
      and run-time events, asset data or hashes with a resolver; per-frame capture hashes must match
- [x] Compact vertex formats chosen at upload: octahedral normals and tangents, `f16` UVs,
      bounds-relative 16-bit positions within a tolerance (DECISIONS #44)
- [x] Index and vertex order optimization at upload, own implementation with an oracle
      (DECISIONS #45)
- [x] Device-loss recovery: `Renderer::recover`, every renderer id valid afterwards (test with
      `simulate_device_loss`)
- [x] `pragma_rhi`: optional device features and compressed formats (BC, ASTC)

### M2 implementation review — 2026-12-20

Review `9f3c764..521efc2` on `codex/renderer-m2` plus the documentation commit
containing this review. The previous interim note below describes an older
checkout. The lockfile resolves crates.io `pragma_rhi` 1.2.0 (published by
the coordinator from `ef35181`), core/jobs/async 1.1.0 and math
`e0c633d022cf67d50edce38ee363773b3187c8c0`. No local overrides. See decisions
63–64 for the RHI and half dependencies. No new unsafe code, changes to
unsafe budgets, golden updates, renderer publication or version bump.

| Criterion | Implementation and evidence |
|---|---|
| Groups and ring | Existing groups 0–3 and aligned dynamic view/draw bindings. Frame-slot growth and multi-view rendering exercised. M1 process-wide zero-allocation checks retained for 16 warm clears on one and four workers. |
| Mesh and scene residency | Checked first-fit offsets tested against a byte map. Shared pages reuse freed ranges and respect buffer and storage limits. Growth adds pages. Per-slot CPU mirrors coalesce dirty 64-byte chunks, tested for unchanged and changed spans. High-water pages stay resident. |
| WGSL | Typed definitions, conditional imports, built-in modules and source maps. Import reload tests verify rejection and keeping the active version. A reload publishes the whole registered batch together. |
| Pipeline cache | Structural recipes, executor compilation, prewarm progress, fallback or skip counters. Recorded cold requests yield prewarm lists. Required startup variants compile synchronously. WGSL composition and validation run on the calling thread. Reload covers registered roots, including forward lit, wire, sky and ID view. Standalone UI, output, outline and debug-line pipelines remain outside the registry. |
| Assets | Validated inputs, up to 64 pending producers, selected completions via FrameInput, RHI staging on the device thread once dimensions and layout are known. Tests cover deferred success and failed replacements. White, black, linear flat normal and missing checker. GPU readback of generated mips on odd 5×3 R8, linear and sRGB RGBA8 and RGBA16F. Retain sources or request reload by ID. |
| Commands | Reserved generational IDs, replacement in place, stale-command rejection and last-good retention. |
| Large worlds | Camera-relative subtraction before narrowing, tested at large coordinates. Perspective projection tests cover reversed Z and infinity. Applies to existing positioned types. |
| Binding budget | Device creation via BindingBudget requests extra material slots above 16 and six layers per local cube plus the environment. Tests request excessive limits and disable compression. Warn and clamp optional requests. Explicit device requirements remain hard constraints. Clustered item and array consumers belong to later milestones. |
| Permutations | Structural recipes and uniform toggles. Material pipeline test checks 16 lit variants. Registration caps of 128 per root and 4096 total. |
| Replay | Bounded little-endian v1 stream, read/write/cut, frame inputs, decisions, surface outcomes, events and tagged asset batch hashes. Tests cover truncation, divergence, 1/4 workers, asynchronous asset and pipeline boundaries. The application supplies serialized plugin commands and settings and resolves assets. Replay requires equivalent initial state. No general serialization of arbitrary plugin types. |
| Compact formats | Breaking GpuMesh offsets and vertex layouts. Octahedral directions, compact UV and bounds-relative position when both tolerances pass, otherwise wide. 20/28 bytes plus 12 for skin. Tests cover thresholds and skin streams. |
| Order optimization | Outside-in clusters, greedy local cache reuse and first-use vertex remap across streams. Wound-triangle multiset oracle and offline opt-out. No claim of universal overdraw reduction. |
| Recovery | simulate_device_loss and recover tests cover surfaces, render textures, queued work, retained and reloadable assets, scene objects, cameras and partial UI pages. Reinitialize device resources in features. No physical device removal test. |
| RHI | Separate `codex/rhi-renderer-m2` range `a8954d3..ef35181`, coordinator release note `c9720cd`. Tests exercise all 16 BC1–7 and ASTC 4×4 LDR variants, physical mip blocks and unsupported-device fallback. Compressed mip chains are supplied by callers. No ASTC hardware available locally. |

**Compatibility.** Re-record captures across this change. Asset operations,
IDs, retention and mesh inputs contribute to hashes. Packed layout and vertex
order can also affect image results. Custom GPU consumers must honor page
offsets and decode the chosen format. See README and CHANGELOG for API use.

**Windows verification.** Stable fmt and strict all-target all-feature Clippy,
12 cargo-hack checks, locked workspace tests (148 passed including doctests),
rustdoc, Rust 1.88 all targets and doctests, deny and workspace audit passed.
Audit reports zero unsafe occurrences and the existing Loom-only generator
warning. Repeated after isolating cargo-hack's temporary manifest edits and
a Windows link lock on the running example. The ignored release palette
measurement also passed (0/64/256 joints, medians 179 µs / 4.25 ms / 21.74 ms
under load, indicative only). Null render_sim, ui_path and views_pick matched
across one and four workers for 8/90/180 frames. WARP ui_path matched for 90
frames. Release views_pick matched on NVIDIA GTX 650 Vulkan for 180 frames
(177 picks, 135 hits, median render CPU 1613/1606 µs) and WARP quick for 30
(28 picks, four hits). Linux and lavapipe were not run.

**Full-size WARP investigation.** Before the outline change, views_pick
timed out at 300 seconds after frame 119. A temporary reduced sequence
reproduced the stall inside read_surface after render returned on frame
120 with a selection and hover. Without outlines the same resize completed.
A bounded single loop visits the same pixels in the original order. All 180
Vulkan frame lines (including picks, capture and pixels) matched the previous
version, as did WARP quick and all 120 full-size WARP frames available
before the fix. The full release WARP run with image output now completed
180 frames on each worker count. Capture hashes, pixel hashes and all 177
pick answers matched (135 hits, median render CPU 4840/5607 µs). This closes
the M1 WARP verification gap. No baseline edits.

**Review questions.** Confirm the renderer/application boundary for the
resolver and the current set of hot-reloadable shader roots. API consumers
must choose how to persist their plugin commands. The renderer does not
write a durable driver cache. Physical loss, Linux software drivers and
downstream engine integration remain outside this local verification.

### M2 merge with main — 2026-12-23

`main` (`0c6a5d8`: debug lines written straight into the ring, faster capture hash) is merged
into `codex/renderer-m2` as `ed7c0bf`, without conflicts.

- **Hash and recorded streams.** `main` documented the capture hash as never stored, but the M2
  frame streams store it and replay compares it. The documentation now says that the algorithm
  is part of the stream format, and a test pins the value of a long input. The stream version
  stays 1, because no release or `main` revision has written one. Streams recorded on this
  branch before the merge must be recorded again.
- **Windows checks on the merge.** Formatting, strict Clippy for all targets and features, 152
  workspace tests with doctests (one ignored measurement), rustdoc and the workspace audit
  against `main` passed. `render_sim`, `ui_path` and `views_pick` match on one and four workers
  on Null. After the hash change: formatting, and Clippy and capture tests of the core crate.
- **GTX 650, Vulkan, release.** `ui_path` (90 frames) and `views_pick` (180 frames, 177 picks,
  135 hits) give equal capture and pixel hashes and pick answers on one and four workers.
- **Not run locally:** WARP, lavapipe, Linux, MSRV, each-feature Clippy and `cargo-deny` on the
  merged tree. CI runs them on the pull request.

### M2 interim review — upstream release required (2026-12-20)

Range `9f3c764..c3c361a` on `codex/renderer-m2`. The workspace still resolves
crates.io `pragma_rhi` 1.1.0, `pragma_core` / `pragma_jobs` 1.1.0 and
`pragma_math` at `e0c633d022cf67d50edce38ee363773b3187c8c0`. No new dependencies,
unsafe code, tags or publication. This is a partial milestone.

| Criterion | Evidence and remaining work |
|---|---|
| Groups and ring | Existing gpu.rs groups 0–3, dynamic view and draw bindings, per-slot buffers. Ring overflow warning and multi-view draws exercised. |
| Mesh and scene residency | Individual mesh buffers and per-view instance writes remain. Need offset allocation with oracle, pooled pages and dirty resident ranges. |
| WGSL | Added ShaderDef, ShaderLibrary::compose_with / create_module_with, InitContext::shader_module_with and ShaderError::InvalidDirective. Typed boolean and integer conditions, nested branches, conditional imports and line mapping tested. Built-ins already exist. Dependent pipeline hot reload with rollback remains open. |
| Pipelines | Built-ins still compile synchronously. Need executor cache, skip or fallback reporting and prewarm progress. |
| Assets | Validated MeshData and ImageData, typed IDs and white/missing fallbacks exist. Need producer scheduling, asynchronous uploads, additional defaults, GPU mip generation, compressed image ingestion and retention policy. |
| Asset commands | Existing Send + Sync command streams reserve IDs. Replacement now rejects stale generations before upload and preserves a ready GPU revision after a recoverable failure. Tests cover a delayed cross-thread replacement after removal and slot reuse, first-upload failure and successful replacement. |
| Large worlds | Existing LargeTransform, camera and debug positions use f64. The new byte-level instance test preserves a 0.125 offset at 1e12. Reversed projection tests exercise infinite perspective, with Depth32Float and greater depth tests in the forward path. Scope is current positioned objects. |
| Budget | Adapter requests take explicit limits only. Settings-derived requests, packed layouts, page limits and degradation remain open. |
| Permutations | A fixture bounds composed sources to two across 32 uniform toggle combinations and two sample counts. Real per-material cache counts and enforcement remain open. |
| Replay | M1 capture hashes and worker parity remain. No versioned FrameRecorder stream, asset resolver or recorded event replay yet. |
| Compact formats | Existing static and skinned vertex streams remain. Need octahedral encoding, half UVs and tolerance-based position quantization. |
| Upload optimization | Cache, overdraw and fetch ordering with attribute remapping and an oracle remain open. |
| Recovery | Renderer::recover and ID-preserving simulated loss tests remain open. |
| RHI | Local `pragma.component-rhi` range `a8954d3..ef35181` on `codex/rhi-renderer-m2` includes 1.2.0 candidate `91372e2`. BC1–7 and ASTC 4×4 LDR, optional feature queries and requests, block copies and null storage tested upstream. See its roadmap for the checks and WARP baseline. |

**Release dependency.** Decision #18 and CONTRIBUTING require a minor RHI
release before this renderer can require its new API. The owner controls publication.
Review the ASTC subset and release candidate. An isolated workspace copy with a
local Cargo patch resolved 1.2.0 and passed 22 renderer integration tests.
The checked-in renderer does not yet request compression.

**Allocation investigation.** Under concurrent builds the M1 test intermittently
counted a 46-byte allocation on Windows with both RHI versions (5/20 failures
on 1.1.0, 3/20 on the candidate). Adding 11 characters to the pool prefix changed
it to 68 bytes. pragma_jobs 1.1.0 starts the debug watchdog after the worker
startup barrier. Disabling only that observer in the test pool passed 60/60
processes on each version. The process-wide stats_alloc counter, 1 and 4 workers,
16 measured clears and zero allocation/reallocation assertions remain intact.

**Windows verification.** Formatting, strict all-target Clippy, cargo-hack
each-feature Clippy, all-feature workspace tests (124 passed including doctests,
one local timing test ignored), docs, 1.88 all targets and doctests, audit
(with warnings) and deny passed. A concurrent re-link hit LNK1104 while the
example was running. The suite passed after it exited. Null render_sim,
ui_path and views_pick matched across 1 and 4 workers (8, 90 and 180 frames).
WARP ui_path matched for 90 frames and quick views_pick matched for 30.
Full release WARP views_pick timed out at 240 seconds after frame 119,
with no stderr, at the same resize boundary as M1. Cause unresolved.
No golden changes. Vulkan and Linux were not rerun here. Upstream
`cargo package --locked --offline` verified the local RHI candidate.
Keep M2 open for review and the remaining implementation.

## S8a — Slang and SPIR-V shaders

First stage of the move to the native Vulkan provider: the shaders change, the backend does not,
so a changed picture can only come from the shaders. S8b switches the provider, S8c the data and
draw path.

- [x] `pragma_rhi` pinned to `6398c77` (DECISIONS #65)
- [x] All 36 entry points and the shared modules in Slang; no WGSL left in the crates
- [x] Committed SPIR-V with a manifest; `tools/shaders.py`; a CI job that compiles again and
      compares (DECISIONS #66, #67)
- [x] `ShaderLibrary` on packages; hot reload through the developer's `slangc`
- [x] Extension sample `custom_shader`, public API only
- [x] Object and material data behind the functions of `pragma.draw3d`
- [x] Every pass within one 8-bit step of `main` on lavapipe
- ~~WARP jobs in CI~~ Dropped: WARP draws no Vulkan; the job `windows-pictures` took its place (#107, #110)
- [x] GTX 650 acceptance; the same pictures as before on WARP

### S8a implementation review — 2026-12-23

Range `0e2bc68..` the commit with this record, on `codex/renderer-s8a-slang`.

**API impact.** Breaking in `pragma_renderer_core`: `ShaderLibrary::add_module`, `compose` and
`compose_with`, `ComposedShader`, `SourceMap`, `VIEW_MODULE` and `FULLSCREEN_MODULE` are gone;
`ShaderError` has other variants and is non-exhaustive; `reload_shader_module` needs the feature
`hot-reload` and takes a `SlangCompiler`. New: `ShaderPackage`, `ShaderVariant`, `SHADERS` in
three crates, `ShaderLibrary::{add_package, has_variant, source, dependencies}`,
`Renderer::shaders`, `PipelineCache::startup_with`, `object_record`. No layout, binding group or
stream format changed, except inside `Scene3d`: the outline's head and table are two bindings, and
the wire view's buffers have bindings 3 and 4.

**Pictures.** Reference: `main` at `0e2bc68`, captured before any change; the same lavapipe (llvmpipe,
LLVM 20.1.2) and the same tools for both. Tolerance: one step of 8 bits, and for `rgba16f` the
same size in the value the output pass would write. Object ids and picks: equal exactly.

| Pass | Texels | Differ | Largest, in 8-bit steps |
|---|---:|---:|---:|
| Lit, compact (with and without ids), HDR | 76 800 | 2 | 0.0295 |
| Lit, wide (with and without ids), HDR | 76 800 | 1 | 0.0303 |
| Lit, skinned compact and wide (with and without ids), HDR | 76 800 | 3 | 0.0438 |
| Debug lines, grid, outline over the lit scene, HDR | 76 800 | 2 | 0.0295 |
| Split viewports, HDR | 30 720 | 2 | 0.0535 |
| All of the above after the output pass, `rgba8` | 76 800 | 0 | 0 |
| Sky, normals, overdraw, wire, object-id view: HDR and `rgba8` | 76 800 | 0 | 0 |
| UI path; 8 fragment entries on an sRGB and a plain target | | 0 | 0 |
| Mips, `r8`, `rgba8`, `rgba8` sRGB, `rgba16f`: 100 levels | 53 964 | 0 | 0 |

| Example | Images | Differ | Most pixels in one | Largest step | Captures, picks |
|---|---:|---:|---:|---:|---|
| `ui_path` | 95 | 23 | 4 of 360 000 | 1 | equal to `main` |
| `views_pick` | 189 | 42 | 3 of 705 600 | 1 | equal, 177 picks, 135 hits |
| `views_pick --diagnostics` | 189 | 1 | 1 | 1 | equal |

No difference is above one step. Those there are lie in lit pixels only: the two compilers order
the same arithmetic differently, and a value next to a rounding border falls on the other side.
Therefore pixel hashes on software adapters change for 22 of 90 frames of `ui_path` and 41 of 180
of `views_pick`: an intentional change of baseline. Capture hashes do not change. On one and four
workers every hash and picture is identical. The pictures were also looked at.

**Checks run, Linux container.** `fmt`; Clippy with `-D warnings`, all targets and features; Clippy
per feature with cargo-hack; workspace tests with doctests; the ignored `slangc` tests; rustdoc; tests
and doctests on 1.88; cargo-deny; the audit; `tools/shaders.py build`, `check --spirv-val` and
`verify`; `render_sim`, `ui_path`, `views_pick` and `custom_shader` on Null and, except
`render_sim`, on lavapipe. All pass. New tests: struct offsets and matrix layouts in the SPIR-V
against the bytes Rust writes; `draw(6..9, 5..6)` sees vertex 6 and instance 5; mips against a CPU
filter; reload (a broken source keeps the working version, a fixed one replaces both variants in
one frame, replay and device recovery keep it, a missing, wrong or failing compiler is reported).
An extension in a workspace of its own compiled to the same bytes and builds.

**naga and FXC.** The port needed one rewrite: `mask` in `mips.slang` wrote a vector through a
dynamic index, and now builds the vector whole. The FXC workaround of the wire view stays, because
WARP did not run here. naga cannot index a `column_major` matrix with a dynamic index; no
shader does. For every access to such a matrix it loads all of it, which costs nothing visible on
lavapipe and disappears with naga. naga 30.0.1 translates all 36 entry points to HLSL for shader
model 5.1; whether FXC takes the result is for the WARP jobs.

**Native provider.** A cheap check outside the repository: with the RHI's `native` feature on
lavapipe, `create_shader_module` admits every module here, the sample's and the tests' too. No
pipeline was made of them.

**RHI findings**, no bug among them. The RHI requires `naga =30.0.1`, so a consumer whose lockfile has
30.0.2 must resolve again. A view of a texture that can only be copied is an error now (migration
L-23); the graph gives such a transient `TEXTURE_BINDING` as well, because
`PassContext::texture` promises a view.

**Gaps.** Hot reload does not reach the output pass, the UI path and the mip generator, as before.
Another feature can use the object functions of `pragma.draw3d`, not `load_material`, `scene` or
skinning: only `Scene3d` binds that data. The tool is a file of the repository, not of a crate. No
Slang archive is pinned for macOS or ARM.

**Not run in the container:** WARP and Windows, any real GPU. See the acceptance below.

**Questions, answered at acceptance.** `Scene3d` keeps the scene and material groups private until
materials get a public type in M3. The wire workaround stays until DX12 leaves (V6).

### S8a acceptance on Windows — 2026-12-23

GTX 650, Windows 10. Reference: `c78fe15`, the last commit with WGSL shaders, on the same machine.

**Found and fixed.**
- The mip filter was wrong on every DX12 adapter: textures were darker with distance, and both
  mip tests failed. naga 30.0.1 writes the step of a loop before its body in HLSL and evaluates a
  texel loaded in the body again there, at the coordinate of the next turn. `average` in
  `mips.slang` is unrolled now (at most 3 by 3 texels). Vulkan was not affected. One loop is left
  in the shaders, the outline's; its HLSL carries values in variables and its pictures are equal.
- Clippy failed on Windows: a `mut` in `slangc.rs` that only Unix needs.

| Comparison after the fix | Images | Differ | Most pixels in one | Largest step |
|---|---:|---:|---:|---:|
| `pass_images`, GTX 650, Vulkan | 78 | 10 (HDR) | 3 | 0.0615 |
| `pass_images`, WARP, DX12 | 78 | 0 | 0 | 0 |
| `ui_path`, GTX 650 | 95 | 12 | 2 | 1 |
| `views_pick`, GTX 650 | 189 | 28 | 3 | 1 |

Picks are equal, and so are hashes on one and four workers.

**Checks.** `tools/shaders.py check` gives the same bytes on Windows as on Linux. The ignored
`slangc` tests pass, hot reload included. Format, Clippy, 172 tests, rustdoc and the audit pass;
so do `ui_path` and quick `views_pick` on WARP, and `custom_shader` on the GTX 650.

**Known before this stage, not fixed.** On WARP the scene of `pass_images` shows one material on
every object. It does so with the WGSL shaders and with `pragma_rhi` 1.2.0 from crates.io too, and
not on Vulkan. The cause is not known; DX12 leaves in V6.

## S8b — Native Vulkan

Second stage: the provider changes, the picture does not. S8c changes the data and draw path.

- [x] Native Vulkan by default, wgpu a feature and an option until V6; a build without wgpu
      (DECISIONS #68)
- [x] Limits from the adapter, a stated minimum, a typed refusal below it (DECISIONS #69)
- [x] One device for the renderer and other users, proved by `shared_device` (DECISIONS #70)
- [x] One shader module for each variant (DECISIONS #71)
- [x] Surfaces by the RHI's L-33
- [x] The Utah teapot and Suzanne in `pass_images`
- [x] Whole-frame measurements, the same for both providers
- [x] Every pass, the UI and the views equal to wgpu on lavapipe
- [ ] The new CI jobs green on GitHub
- [x] GTX 650 acceptance

### S8b implementation review — 2026-12-23

Range `baac7cc..` the commit with this record, on `codex/renderer-s8b-native`. The review of the whole
change was the author's own.

**API impact.** Breaking: the crates build no provider without the feature `native` (the facade's
default) or `wgpu`; `InitContext::shader_module` returns a shared module that must not be destroyed.
New: `Renderer::{from_device, recover_with_device, device_mut, device_epoch, release_external_buffer}`,
`PrepareContext::device_epoch`, `DeviceRequirements`, `ReducedLimit`,
`InitContext::release_shader_module`, `RenderError::UnsupportedDevice`,
`RenderWarning::LimitsReduced`, `SkipReason::WindowGone`. `Renderer::new` is unchanged. No layout, bind
group or draw changed.

**Pictures.** The same lavapipe (llvmpipe, LLVM 20.1.2) for all. Tolerance allowed: one step of 8 bits.
Needed: none.

| Compared with native | Images | Differ | Largest step | Picks |
|---|---:|---:|---:|---|
| `pass_images`, wgpu | 86 | 0 | 0 | equal |
| `pass_images`, `main` at `baac7cc` on wgpu (without the new models) | 78 | 0 | 0 | equal |
| `pass_images`, native with the minimum limits and one worker | 86 | 0 | 0 | equal |
| `ui_path`, wgpu and `main` | 95 | 0 | 0 | |
| `views_pick --lockstep`, wgpu | 189 | 0 | 0 | 176, 134 hits, equal |
| `views_pick --lockstep --diagnostics`, wgpu | 192 | 0 | 0 | 176, 134 hits, equal |

Capture and pixel hashes of all 90 and 180 frames are equal too, between the providers and on one
and four workers. Without `--lockstep` the two providers answer a pick after a different number of
frames, so the hover outline and its label change in other frames; that is timing, not drawing.
The pictures of the models were looked at: outward normals, a closed spout and handle, a smooth
lid, mips on the floor.

**Validation.** Khronos layer with synchronization checks, no message: `ui_path`, `views_pick` (also
with diagnostics), `pass_images` (also with minimum limits), `custom_shader`, `shared_device`,
`frame_budget`, the shader, mip, core and churn tests, hot reload included. `tools/validated.py` fails
when a message comes or when the checks were not on; both were tried.

**Limits.** On Null: the defaults, Vulkan's guaranteed minimum (9 limits lower) and the renderer's own
minimum render; three limits below it are refused by name; content above a limit fails alone.

**Creation, on lavapipe.** Medians of 5; `frame_budget` prints them.

| | Before, native | After, native | Before, wgpu | After, wgpu |
|---|---:|---:|---:|---:|
| Create a renderer with all features | 79 ms | 73 ms | 77 ms | 74 ms |
| Prewarm 96 lit pipelines, calling thread | 454 ms | 206 ms | 93 ms | 3 ms |

What is left on native is the driver compiling on the calling thread (finding 1).

**Frames, on lavapipe**: only a proof that the measurement works, not of speed.

| Median | Native | wgpu |
|---|---:|---:|
| `frame_budget`, 2000 batches: CPU `render()` / GPU | 5.7 / 62.9 ms | 4.8 / 66.7 ms |
| `views_pick --budget`: CPU `render()` / GPU | 0.75 / 53.1 ms | 53.4 / 50.2 ms |

wgpu's CPU time in `views_pick` contains a wait for the GPU.

**Long runs**, on native, wgpu and Null: 1200 frames that each replace mesh, material, texture and render
texture; 24 renderers created and dropped; 16 device losses (160 in a separate run); 12 reloads of the lit
shader (40 before the fix). Live objects do not grow and memory levels off. The reloads
found a leak of 13 MiB each, older than this stage and on both providers: finding 2, fixed on our
side.

**Device loss.** Simulated on native 16 times: the same picture and the same live objects afterwards.
`shared_device` loses the device while the solver uses it and shows the same pictures again.

**Surfaces.** On Null: every surface error, a changed size, no size. In a real window under Xvfb,
Xlib and Xcb, native with validation, in a program outside of the repository: resizes the renderer
was told of and not, 40 in a row, a destroyed window (`WindowGone`), a new window for the same id,
a device loss. A resize costs one skipped frame. `Occluded`, `Timeout` and a real minimize were not seen there.

**Checks run, Linux container.** `fmt`; Clippy with `-D warnings`, all targets and features, for
Linux and for `x86_64-pc-windows-gnu`; Clippy per feature with cargo-hack; 187 tests with doctests; the
workspace tests without wgpu; the ignored `slangc` tests; rustdoc; tests and doctests on 1.88;
cargo-deny; the audit; `tools/shaders.py check --spirv-val` and `verify`. All pass.

**RHI findings:** [`rhi-findings-s8b.md`](rhi-findings-s8b.md), six, five of them with a program. Two are bugs: pipelines
compile on the calling thread on native, and a pipeline that arrives after its module is cached for good.

**Gaps.** The new CI jobs have not run: the workflow starts for pull requests and `main` only. Out of
memory is not trimmed and retried, as before (DECISIONS #15). The contents of foreign buffers are
not in a capture (DECISIONS #70). Suzanne is CC0, the teapot's table comes from freeglut (MIT):
[sources](../crates/pragma_renderer/examples/support/models/README.md).

**Not run in the container:** Windows, WARP, any real GPU.

**Questions.**
- Should RHI finding 1 be fixed before S8c? Until then prewarming belongs on a loading screen.
- The job "Native Vulkan on lavapipe (validated)" has to be made required in the repository's settings.

### S8b acceptance on Windows — 2026-12-24

GTX 650, Windows 10, `e614f15` and the test change below. Native against wgpu on Vulkan:

| | Images | Differ | Picks, hashes |
|---|---:|---:|---|
| `pass_images`, teapot and Suzanne included | 86 | 0 | equal |
| `ui_path` | 95 | 0 | equal |
| `views_pick --lockstep` | 189 | 0 | equal |

Synchronization validation reports nothing for `pass_images`, `views_pick`, `ui_path`,
`shared_device` and `custom_shader`. Format, Clippy, the workspace tests on native, the core tests
on wgpu, rustdoc, the shader hashes and the audit pass. `pass_images` runs on WARP.

Medians of two runs, in milliseconds:

| | Native | wgpu |
|---|---:|---:|
| 2000 batches: CPU `render()` | 6.5 | 7.1 to 7.8 |
| 2000 batches: GPU | 1.9 to 2.2 | 2.0 to 3.6 |
| `views_pick`: CPU `render()` | 0.54 | 1.11 |
| `views_pick`: GPU | **9.51** | **8.09** |
| Create a renderer | 102 | 138 to 143 |
| 96 lit pipelines: calling thread / all ready | 13.5 / 14.4 | 5.7 / 28 |

**Finding 6, for the RHI: texel loads cost more on native.** Three passes of `views_pick` take 17% more
GPU time. The native provider guards every texel load with a branch (`ReadZeroSkipWrite`), and the
outline loads up to 361 texels for a pixel. With `Restrict` in a temporary copy of the RHI the
frame took 8.61 ms and every picture was the same. The rest of the difference is not explained.

**Changed here.** `replacing_the_content_in_every_frame_leaks_nothing` failed: 11 live buffers after a
maximum of 10. No leak: 4000 frames stay at 11. The test allows two more now.

**Not done:** a real window (resize, minimize, close by hand), for the engine's first use.

### S8b acceptance on the GTX 650: commands

PowerShell, from the root of the repository. `frame_budget` and `views_pick --budget` take less than
a minute each; close other programs that draw.

```powershell
cargo build --release -p pragma_renderer --all-features --examples
$b = "$PWD\target\release\examples"

# Pictures: native against wgpu.
& $b\pass_images.exe --adapter any --out target/passes/native
& $b\pass_images.exe --adapter any --provider wgpu --out target/passes/wgpu
python tools/compare_passes.py target/passes/wgpu target/passes/native
& $b\ui_path.exe --adapter any --out target/native
& $b\ui_path.exe --adapter any --provider wgpu --out target/wgpu
& $b\views_pick.exe --adapter any --lockstep --out target/native_views
& $b\views_pick.exe --adapter any --provider wgpu --lockstep --out target/wgpu_views

# Equal hashes in the `frame` lines are equal pictures; otherwise compare the PNG files.

# The shared device and an extension.
& $b\shared_device.exe --adapter any --out target/shared
& $b\custom_shader.exe --adapter any

# Frame times.
& $b\frame_budget.exe --adapter any
& $b\frame_budget.exe --adapter any --provider wgpu
& $b\views_pick.exe --adapter any --budget
& $b\views_pick.exe --adapter any --provider wgpu --budget

# With the Vulkan SDK's layer: must end with "no message".
python tools/validated.py -- $b\pass_images.exe --adapter any --out target/passes/validated
python tools/validated.py -- $b\views_pick.exe --adapter any --lockstep
python tools/validated.py -- $b\shared_device.exe --adapter any

# Tests on the GPU.
$env:PRAGMA_RENDERER_PROVIDER = "native"
cargo test --release --workspace --all-features
```

Also by hand in the engine's window, once it takes this revision: resize, minimize and restore, close.

## S8c — Data and draw path

Third stage: what a frame uploads, binds and draws. The picture stays the same.

- [x] `pragma_rhi` at stage S11 (`9deafd4`), its findings marked as fixed (DECISIONS #72)
- [x] Objects stay on the device, in spatial frames and cells; a moving camera rewrites a table (#73, #74)
- [x] One storage buffer of materials, a bind group for each set of textures (#75)
- [x] One bound ring and `first_instance`: no limit of 512 instances, no group change for each draw
- [x] `DrawState` sets only what differs; the meshes of a page share its buffers (#76)
- [x] `frame_budget` measures objects, materials, meshes and views on both providers
- [x] Where 96 prewarmed pipelines spend their time; the renderer's part is fixed (#77)
- [x] Pictures, picks and hashes against the baseline and wgpu, on lavapipe
- [x] Acceptance on the GTX 650 under Windows: pictures, times, validation

### S8c implementation review — 2026-12-24

Range `3df3ef9..` the commit with this record, on `codex/renderer-s8c-data-path`. The review of the whole
change was the author's own.

| Step | Commit | Decision |
|---|---|---|
| New RHI pin | `a895884` | #72 |
| **Baseline**: the pin and the larger `frame_budget` | `6185623` | |
| Design | `7ef988a` | #73, #74, #75 |
| A3: one ring, `first_instance` | `535c3ac` | #74 |
| W1: objects on the device, frames and cells | `be40225` | #73, #74 |
| W2: materials in one buffer | `1cc872d` | #75 |
| A2: equal state is not set again | `e4cf570` | #76 |
| A4: whole pages, `base_vertex` | `8096ab6` | #76 |
| Modules wait for the prewarm | `904741f` | #77 |

A3 came first because W1 needs it: a draw's list of objects is found by its first instance.

**Design.** An object's record on the device holds an `f32` transform inside a cell of 1024 m, and the
index of its cell and material. For each view a table gives every cell's place relative to the camera,
computed in `f64`. The renderer assigns cells; a program that knows nothing of them stays precise.
Programs may add frames, nested up to 16 deep, for what moves as a whole. A draw's instances are a
list of slots in the ring, the layout that GPU culling can write later. Nothing for culling, indirect
draws or texture arrays was built.

**API impact.** Breaking, with what to do:

| Changed | Do |
|---|---|
| `object_record` became `DrawObject` | keep one for each instance, `update` it on a change with the index of its material, `release` it |
| `MeshInstance` and `Camera` have `frame` | `frame: None` in literals without `..` |
| Group 3 has three storage buffers | bind `PassContext::instance_bind_group` and draw the range of `Ring::list_objects`; `draw_bind_group` with a dynamic offset stays for small data and indirect draws |
| Binding 0 of group 2 of a `pragma::lit` pipeline is a read-only storage buffer | change the layout, put `MaterialUniform`s in it |
| Meshes start at a multiple of their stride | bind the page from 0 and draw `index_range()` with `base_vertex`; or bind from `vertex_offset`, but not as storage |
| `pull_position` takes the number of a vertex, not of a corner | give a non-indexed draw the mesh's indices as a vertex attribute |
| The view uniform has 304 bytes | compile shaders again that import `pragma.view` or `pragma.draw3d` |
| A device needs 4 storage buffers per stage | Vulkan guarantees them |
| `object_count` is the highest index so far, no longer the number of objects | |

New: `SceneCommands::{add_spatial_frame, update_spatial_frame, remove_spatial_frame}`,
`ResidentBuffer`, `DrawState`, `RenderError::LimitExceeded`, `RenderWarning::ContentSkipped`,
`FrameCounters::{bind_groups, buffers}`, `object_material` in the shader. The changelog has all of them.

**Pictures**, lavapipe (LLVM 20.1.2), `pass_images`, `ui_path`, `views_pick --lockstep`,
`custom_shader` and `shared_device`:

| Compared | Files | Differ | Largest step |
|---|---:|---:|---:|
| Baseline and A3 | 378 | 0 | 0 |
| A3 and W1 | 378 | 72 | 1 of 255 |
| W1 and each later step | 378 | 0 | 0 |
| Baseline and the end | 378 | 72 | 1 of 255 |
| Native and wgpu, at each step | 378 | 0 | 0 |
| Native and native with minimum limits, one worker (`pass_images`) | 87 | 0 | 0 |

W1 rounds positions in another order: the cell's place and the object's are added in the shader,
not on the CPU. 38 files of `pass_images`, 5 of `ui_path` and 29 of `views_pick` have pixels one step
off, 3 to 5 channels in the 1280 by 720 pictures and at most 861 in one small picture of a skinned
mesh. Object ids are equal, and so are the 176 picks with 134 hits. Capture hashes changed by
design; they are equal on one and four workers, and so are the pixels. Replays are exact.

**Counts for each frame** on both providers, exact:

| Scene | | Baseline | A3 | W1 | W2 | A2 | A4 |
|---|---|---:|---:|---:|---:|---:|---:|
| `batches` | bytes | 320 | 320 | 336 | 336 | 336 | 336 |
| | draws / groups / buffers | 2000 / 4004 / 4000 | 2000 / 2005 / 4000 | 2000 / 2005 / 4000 | 40 / 45 / 80 | 40 / 4 / 80 | 40 / 4 / 3 |
| `still` | bytes | 128 | 128 | 144 | 144 | 144 | 144 |
| `moving` | bytes | 640,128 | 640,128 | **1,360** | 1,360 | 1,360 | 1,360 |
| `crowd` | bytes | 640,128 | 640,128 | 129,360 | 129,360 | 129,360 | 129,360 |
| `churn` | bytes | 903,744 | 903,744 | 41,616 | 51,920 | 51,920 | 51,920 |
| these four | draws / groups / buffers | 70 / 144 / 140 | 70 / 75 / 140 | 70 / 75 / 140 | 10 / 15 / 20 | 10 / 4 / 20 | 10 / 4 / 2 |
| `materials` | bytes | 128,128 | 128,128 | 656 | 656 | 656 | 656 |
| | draws / groups / buffers | 2000 / 4004 / 4000 | 2000 / 2005 / 4000 | 2000 / 2005 / 4000 | 40 / 45 / 80 | 40 / 7 / 80 | 40 / 7 / 2 |
| `textures` | bytes | 128,128 | 128,128 | 656 | 656 | 656 | 656 |
| | draws / groups / buffers | 2000 / 4004 / 4000 | 2000 / 2005 / 4000 | 2000 / 2005 / 4000 | 2000 / 2005 / 4000 | 2000 / 289 / 4000 | 2000 / 289 / **2** |
| `meshes` | bytes | 128,128 | 128,128 | 656 | 656 | 656 | 656 |
| | draws / groups / buffers | 500 / 1004 / 1000 | 500 / 505 / 1000 | 500 / 505 / 1000 | 500 / 505 / 1000 | 500 / 4 / 1000 | 500 / 4 / 2 |
| `views` | bytes | 641,088 | 641,088 | 3,152 | 3,152 | 3,152 | 3,152 |
| | draws / groups / buffers | 280 / 576 / 560 | 280 / 300 / 560 | 280 / 300 / 560 | 40 / 60 / 80 | 40 / 16 / 80 | 40 / 16 / 8 |

(`these four`: `still`, `moving`, `crowd`, `churn`.) `moving` uploads the view, its time and 48 bytes for each of
its 25 cells. A test asserts that a camera over still objects uploads nothing else.

**CPU `render()` on native lavapipe**, medians in ms. **Only a hint**: this machine also rasterizes on the CPU, runs
vary by about 20%, and nothing here says how fast a real GPU is.

| Scene | Baseline | A3 | W1 | W2 | A2 | A4 | Baseline, wgpu | End, wgpu |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `batches` | 6.97 | 5.45 | 4.12 | 0.36 | 0.43 | 0.35 | 6.86 | 0.49 |
| `still` | 5.40 | 6.20 | 0.52 | 0.39 | 0.43 | 0.41 | 5.85 | 0.44 |
| `moving` | 5.88 | 6.18 | 0.49 | 0.41 | 0.43 | 0.41 | 25.2 | 0.51 |
| `crowd` | 5.81 | 6.15 | 1.00 | 1.11 | 1.19 | 1.11 | 25.3 | 1.05 |
| `churn` | 6.54 | 6.85 | 2.05 | 1.93 | 1.76 | 1.87 | 15.9 | 1.69 |
| `materials` | 7.17 | 5.05 | 4.21 | 0.37 | 0.32 | 0.24 | 9.18 | 0.32 |
| `textures` | 7.92 | 4.80 | 3.89 | 4.11 | 3.81 | 1.38 | 9.31 | 1.88 |
| `meshes` | 2.12 | 1.66 | 1.03 | 0.98 | 0.98 | 0.36 | 5.94 | 0.52 |
| `views` | 5.37 | 4.53 | 0.95 | 0.58 | 0.55 | 0.51 | 21.2 | 0.68 |

GPU times of lavapipe did not get worse beyond noise in any scene.

**Kept or dropped.** Everything was kept.
- **A3**: W1 needs it. It also halves the group changes and lifts the limit of 512 instances.
- **A2**: recording, six alternating runs: `meshes` 0.33-0.36 to 0.28-0.29 ms without overlap; `textures` 1.62-1.93 to
  1.43-1.65, which overlap a little.
- **A4**: the same way, `textures` 1.13-1.36 to 0.42-0.53 ms and `meshes` 0.23-0.28 to 0.09-0.11.
- **Left out of A4**: an alignment to both the stride and the storage offset, which needs up to 1,792 bytes for each mesh.

**Prewarm.** 96 lit pipelines on the calling thread, native lavapipe: 6.5 to 3.9 ms, medians of eight alternating
runs. The first prewarm had created the shader module again; it is kept now. Most of the rest is the RHI hashing the
SPIR-V of both stages for every pipeline: finding 1 of [`rhi-findings-s8c.md`](rhi-findings-s8c.md), with
a program. Finding 2 there records why small passes measure more on native.

**Tests.** New in `data_path.rs`: what a moving camera uploads; objects 1.6e7 m and 1.5e11 m away without jitter;
frames that turn, move and nest; objects that change frame or cell; frames that are missing, in a circle or removed;
objects, palettes and transforms over a limit, which fail alone and come back; more than 512 instances with a
growing and wrapping ring; materials that change in flight; meshes that share a page. A first instance and
a base vertex above 0 are also checked in the core and shader tests.

**Validation.** Khronos layer with synchronization checks, no message: `ui_path`, `views_pick` (also with
diagnostics), `pass_images`, `custom_shader`, `shared_device`, `frame_budget`, and the core, shader, churn and
`data_path` tests, on the last code change.

**Checks run, Linux container.** `fmt`; Clippy with `-D warnings`, all targets and features; Clippy per feature with
cargo-hack; 206 tests with doctests, 0 failed; 201 without wgpu, and no wgpu in that dependency graph; the core,
shader and `data_path` tests through wgpu; tests and doctests on 1.88; the ignored `slangc` tests; rustdoc; cargo-deny;
the audit; `tools/shaders.py check --spirv-val`; every example on Null. All pass. Five tests are ignored by default;
the three that need `slangc` were run.

**Gaps.**
- A cell costs 48 bytes for each view in every frame while something is in it, seen or not, until M3 culls cells.
- Positions are off by up to about 30 µm at the far side of a cell. That is a third of a pixel at 0.1 m from the camera.
- Light directions, debug lines and the grid are in world space, not in frames.
- `batches` no longer makes 2,000 draws, as its materials share their textures; `textures` is the scene that does.
- `materials` and `textures` have 286 materials, not one for each object.
- The CI workflow has not run: it starts for pull requests and `main` only. `data_path` joined its validated runs.

**Not run in the container:** Windows, WARP, any real GPU.

**Questions for the owner.** The conservative answer was taken for each.
- Cells have a fixed 1024 m. 256 m would be four times as precise for up to 64 times the cells. Is a third of a pixel at
  0.1 m from the camera good enough for a first-person game?
- Frames have no scale. Should they?
- Light directions and debug lines ignore frames. Should a lamp in a turning ship turn with it by itself?

### S8c acceptance on Windows — 2026-12-24

GTX 650, Windows 10, at `8afb961`. The coordinator reviewed the code and found no error that blocks the stage.

**Pictures**, native: 371 files of `pass_images`, `ui_path` and `views_pick --lockstep`.

| Compared | Differ | Largest step |
|---|---:|---|
| Baseline and W1 | 37 | 1 of 255, and one pixel by more |
| W1 and the end | 0 | 0 |
| End: native and wgpu, `frame` hashes included | 0 | 0 |

The one pixel is in frame 173 of `views_pick`, on the edge of an object: W1's rounding gives it to what is behind.
All 176 picks are equal, and so are the hashes on one and four workers.

**Validation and tests.** Synchronization validation has no message for `pass_images`, `views_pick`, `ui_path`,
`shared_device`, `custom_shader`, `frame_budget`, and the `data_path` and `churn` tests. The workspace tests on native:
205 passed, 0 failed, 5 ignored.

**Times**, 1280 by 720, medians in ms; two runs, which agree unless a range is given:

| Scene | CPU `render()`: baseline | A3 | W1 | W2 | A2 | A4 | End, wgpu | Frame to frame: baseline | End |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `batches` | 6.46 | 5.7 | 4.3 | 0.22 | 0.20 | **0.17** | 0.28 | 6.4 | **1.58** |
| `still` | 4.6 | 4.6 | 0.28 | 0.19 | 0.18 | **0.17** | 0.28 | 4.6 | **1.19** |
| `moving` | 8.3 | 8.3 | 0.28 | 0.19 | 0.18 | **0.17** | 0.28 | 8.3 | **1.16** |
| `crowd` | 8.6 | 8.6 | 0.69 | 0.72 | 0.71 | **0.71** | 0.86 | 8.7 | **1.18** |
| `churn` | 6.8 | 6.8 | 1.00 | 0.97 | 0.96 | **0.95** | 1.56 | 6.7 | **1.16** |
| `materials` | 6.2 | 5.3 | 3.6 | 0.21 | 0.20 | **0.16** | 0.26 | 6.1 | **0.71** |
| `textures` | 6.6 | 5.8 | 4.1 | 3.6 | 2.7 | **1.09** | 1.21 | 6.6 | **1.07** |
| `meshes` | 2.55 | 2.4 | 0.86 | 0.87 | 0.72 | **0.26** | 0.41 | 2.5 | **0.71** |
| `views` | 6.6 | 6.6 | 0.69 | 0.33 | 0.32 | **0.28** | 0.54 | 6.6 | **1.11** |
| `views_pick` | 0.53 | 0.52 | 0.51 | 0.50 | 0.48 | **0.48** | 0.99 | 8.54 | **8.60** |

A2 and A4 are above the noise here as well, so they stay. Most of these scenes now wait for the GPU. 96 prewarmed
pipelines: 9.7 to 5.8 ms on the calling thread, all ready after 7.0 instead of 10.7 ms.

**GPU time went up a little where the CPU no longer hides it.** `still`: 0.97 ms at A3, 1.05 at W1, 1.16 at W2.
`batches`: 1.34, 1.42 and 1.55. `views_pick`: 8.41 to 8.46, all of it at W2. W1 adds the table of cells to each
vertex; W2 reads the material from a storage buffer for each pixel. wgpu is at 1.10 for `still` at the end. The
baseline's own GPU times are not comparable: the card lowers its clock while it waits (0.96 to 2.12 ms for the same
scene). It is far less than what the CPU saves, but it grows with the resolution.

**Left for M3.**
- Try to pass the material's values from the vertex stage, or to narrow them, and measure at 1920 by 1080.
- A spatial frame that comes or goes makes every object in any frame be looked at again (`frames_revision`). That
  costs CPU time only, but it is felt when ships or vehicles spawn often.

**The review's questions, the coordinator's proposals** until the owner decides otherwise: cells stay at 1024 m, and
what is held close to the camera belongs in a frame of its own; frames get no scale; lamps in frames come with the
lights of M3.

**Not done:** a real window (resize, minimize, close by hand), for the engine's first use.

### S8c acceptance on the GTX 650: commands

PowerShell, from the root of a clean clone. The first part builds every step, the second compares the
pictures, the third measures; close other programs that draw. A run of `frame_budget` takes under a minute.

```powershell
git fetch origin codex/renderer-s8c-data-path
$steps = [ordered]@{
  base = "6185623"; a3 = "535c3ac"; w1 = "be40225"; w2 = "1cc872d"
  a2 = "e4cf570"; a4 = "8096ab6"; end = "origin/codex/renderer-s8c-data-path"
}
foreach ($s in $steps.Keys) {
  git switch --detach $steps[$s]
  cargo build --release -p pragma_renderer --all-features --examples
  New-Item -ItemType Directory -Force target\steps\$s | Out-Null
  Copy-Item target\release\examples\*.exe target\steps\$s
}

# Pictures of every step. Against base: at most one step of 8 bits, from w1 on.
foreach ($s in $steps.Keys) {
  & target\steps\$s\pass_images.exe --adapter any --out target/passes/$s
  & target\steps\$s\ui_path.exe --adapter any --out target/ui/$s > target\steps\$s\ui.txt
  & target\steps\$s\views_pick.exe --adapter any --lockstep --out target/views/$s > target\steps\$s\views.txt
  python tools/compare_passes.py target/passes/base target/passes/$s --tolerance 1
}
# Native against wgpu at the end: equal files and equal `frame` lines.
& target\steps\end\pass_images.exe --adapter any --provider wgpu --out target/passes/wgpu
python tools/compare_passes.py target/passes/wgpu target/passes/end
& target\steps\end\ui_path.exe --adapter any --provider wgpu > target\steps\end\ui.wgpu.txt
& target\steps\end\views_pick.exe --adapter any --provider wgpu --lockstep > target\steps\end\views.wgpu.txt
foreach ($n in "ui", "views") {
  Compare-Object (Select-String ^frame target\steps\end\$n.txt).Line (Select-String ^frame target\steps\end\$n.wgpu.txt).Line
}
& target\steps\end\custom_shader.exe --adapter any
& target\steps\end\shared_device.exe --adapter any

# Times, twice, so that no step always runs on a cold or warm card.
foreach ($run in 1, 2) { foreach ($s in $steps.Keys) { foreach ($p in "native", "wgpu") {
  & target\steps\$s\frame_budget.exe --adapter any --provider $p > target\steps\$s\budget.$p.$run.txt
  & target\steps\$s\views_pick.exe --adapter any --provider $p --budget > target\steps\$s\views.$p.$run.txt
} } }
Get-Content target\steps\*\budget.native.1.txt

# With the Vulkan SDK's layer: must end with "no message".
$b = "$PWD\target\steps\end"
python tools/validated.py -- $b\pass_images.exe --adapter any --out target/passes/validated
python tools/validated.py -- $b\views_pick.exe --adapter any --lockstep
python tools/validated.py -- $b\frame_budget.exe --adapter any --batches 200
python tools/validated.py -- $b\shared_device.exe --adapter any

# Tests on the GPU.
$env:PRAGMA_RENDERER_PROVIDER = "native"
cargo test --release --workspace --all-features
```

## M3 — 3D base (0.3.0)

The points below were gone through at the end of M3i: each has the place where it is, and what moved says where to (#142, #143).

- [x] Scene: mesh instances, lights, cameras; SoA tables, bounds, render layers. `pragma_renderer_3d/src/scene.rs`, `tests/scene.rs`; layers #78
- [x] Views: cameras on surfaces and textures; split screen by `Camera::viewport`. `views_pick`, `tone.rs` `render_textures_have_the_curves_too`, `visibility.rs` with four views on a surface
- [x] Visibility: parallel frustum culling, instanced batching. In place of `u64` sort keys and a radix sort: groups by distance and a counting sort by batch (#78, #79). M3a, `tests/culling.rs`, `visibility.rs`
- [x] Depth prepass (#89, #90); cluster build with
      `cluster_far` and light assignment (on the CPU, #87; clustered-items buffer); forward PBR (metallic
      roughness) with clustered point and spot lights and directional lights; MSAA with four samples and its resolves (#133, #134; two samples
      wait for `pragma_rhi`). M3b, M3h, `lights.rs`, `quality.rs`. **Moved to M5:** normals of the prepass, with SSAO, which alone reads them
- [x] PBR quality tiers `Low` and `Medium` (DECISIONS #19): the tier as a shader def, per view with a renderer
      default, switching without a stall. M3h, `quality.rs` `a_switch_leaves_no_hole`. **Moved to M5:** harmonics as ambient light and
      height-correlated visibility for `Medium`, which change its picture
- [x] Sky / clear color; debug lines and shapes; exponential height fog (DECISIONS #38). `sky.rs`, `debug.rs`, `fog.rs` and their tests, M3e
- [x] Mesh LOD with hysteresis and dithered cross-fade; draw distance (DECISIONS #31). M3c, M3a (#80), `lod.rs`
- [x] Small-object culling; windowed light falloff with an influence radius from a cutoff
      (DECISIONS #46). M3a (#80), M3b, `lights.rs` `a_lamp_is_as_bright_as_its_lumens`
- [x] Resolution scaling: internal resolution, edge-adaptive upscaler with sharpening, dynamic
      resolution on CPU frame time and present interval (DECISIONS #32). M3h, `quality.rs`; from real frame times in `examples/window`
- [x] Debug view modes: ids, normals, overdraw, wireframe, lights for each cluster, levels of detail; the linear picture read without a stall (`Renderer::capture`); picking by an
      object-id target (DECISIONS #36). `views_pick`, `tests/picking.rs`, `tone.rs` `a_capture_is_in_nits`. **Moved to M5:** views of albedo, roughness, metallic, mip level and shadows,
      and screenshots of the finished picture without a stall: `read_surface` waits, and only offscreen surfaces have it
- [x] `examples/` workspace with a `winit` window: 3D, resize, minimize,
      simulated device loss (DECISIONS #37, #141). **Moved to M4:** 2D and composition in it
- [x] Post: HDR `SceneColor`, manual exposure (EV100, physical camera), tonemapping (ACES, AgX,
      Reinhard, none) to the surface; lights in physical units (DECISIONS #22). M3e, `tone.rs`
- [x] `render_sim` draws a lit scene; expected pictures on lavapipe in CI, on Linux and Windows (`tests/expected`, of `pass_images`, `ui_path` and
      `views_pick`; #107, #110). **Dropped:** WARP, which draws no Vulkan

### Added to M3 (owner, 2026-12-25)

- [x] Materials at run time: material types added, replaced and removed while the program runs, from
      Slang source (development) or SPIR-V (shipped game); the last working version stays on an error,
      errors name the source line; bounded variants; recovery of a lost device. The base for
      a shader editor with nodes. A sample type with cheap subsurface scattering (soft tinted light
      edge, light through thin parts by a thickness). M3g, `material_types.rs`, `samples/soft_materials`
- [x] Color temperature: the linear color of a lamp from kelvins (on the CPU). M3i, `color.rs`
- [x] Color chart scene beside the teapot and Suzanne: patches with known values under a known light,
      checked in the linear capture, and pictures of each tone curve. M3i, `reference.rs`, `pass_images`
- [x] [Reference of light sources](architecture.md#light-reference-and-color): a table with sources in the documentation, and scenes by a candle, in a room,
      in a street at night and at noon, checked on a gray card. M3i, [light-reference.md](light-reference.md), `reference.rs`

### M3a — Visibility

First part of M3: a view draws only what it can see. Lights and clusters with a depth prepass, LOD, and hooks for lit
shaders follow; the items of M3 above are ticked when they are wholly done and accepted.

- [x] Scenes that culling is for in `frame_budget`, measured before the change
- [x] Render layers, then frames, cells and objects against any view, perspective or orthographic (DECISIONS #78)
- [x] A list and batches for each view, used again when nothing changed; a table of the cells it needs (#79)
- [x] Draw distance for objects and views; small objects with hysteresis and `always_draw` (#80)
- [x] Who was visible, for the engine, features and passes; counts by reason; frozen culling (#81)
- [x] A spatial frame that comes or goes costs what is in it (#82, #84)
- [x] Results, hashes and pixels are equal on one, two and four workers; replay is exact
- [x] Pictures and picks with and without culling, and against the baseline, on lavapipe: native and wgpu
- [x] Acceptance on the GTX 650 under Windows: pictures, times, validation
- [x] Where materials are read: chosen by measurement on the GTX 650; they stay in the fragment stage (#85)

#### M3a implementation review — 2026-12-24

Range `6e87c3a..` the commit with this record, on `codex/renderer-m3a-visibility`. The review of the whole change was
the author's own.

| Step | Commit | Decision |
|---|---|---|
| **Baseline**: scenes that are larger than a view | `f4c66f3` | |
| Design | `029a75d` | #78 to #82 |
| Culling, lists per view, `VisibleObjects`, frames that come and go | `3b8c9a3` | #78 to #82 |
| A steadier order; the ring's mirror copies only changes | `fcb4469` | #83 |
| Views found side by side | `2c4d562` | #83 |
| Tests of pictures, picks, allocations, limits, features | `8f08887`, `d5f42b8` | |
| Pictures of the large scenes | `aa03b9f` | |
| Scattered changes upload alone | `006ce1e` | #84 |

**Design.** The groups are the cells that S8c introduced, one level below their spatial frames. The planes of a view are
turned into a frame in `f64` and moved to each cell, so a test is as precise at 1.5e11 m as at the origin. A group
outside a plane is gone, one inside all of them needs no object tests, and only the objects of the others are tested,
16 at a time from arrays. Objects over 512 m have a group of their own in each cell. The groups that survive are sorted
from front to back in coarse steps, and a counting sort by batch writes the list: 8 bytes an object, its slot and the
row of its cell in this view's table. A view whose camera, content and frames did not change does nothing. The box of a
skinned object comes from the boxes of the vertices that each joint moves, in the palette that is drawn. `ViewVolume`
takes any projection, so shadow views can use it as it is.

**API impact.** Breaking, with what to do:

| Changed | Do |
|---|---|
| `Ring::list_objects(slots)` became `PrepareContext::list_objects(view, &[Listed])` | list `DrawObject::listed()` for each view, and draw the range in that view only |
| `MeshInstance` has `layers`, `draw_distance` and `always_draw`; `Camera` has `layers` and `draw_distance` | end a literal with `..MeshInstance::new(…)` or `..Camera::new(…)` |
| Objects under one pixel are not drawn | `always_draw` for one, `CullSettings::min_screen_size = 0.0` for all |
| Counters of draws, instances and triangles count what a view draws | compare with `FrameCounters::culling` for the rest |
| The layout behind `pragma.draw3d` changed | compile shaders again that import it; their sources stay |

New: `RenderLayers`, `CullSettings`, `CullCounts`, `VisibleObjects`, `Renderer::frame_data`, `PrepareContext::{pool,
profile, view_volume, volume_in, sees, add_cells, cell_place, frames_changed, poses_revision}`, `Ring::write_list`,
`MeshInstance::bounds`, `Assets::joint_bounds`. The changelog has all of them.

**Pictures**, lavapipe (LLVM 20.1.2): `pass_images`, `ui_path`, `views_pick`, `custom_shader` and `shared_device`, and the
last picture of the seven large scenes with 30,000 objects.

| Compared | Files | Differ |
|---|---:|---:|
| Baseline and the end, native | 378 | 0 |
| Baseline and the end, wgpu | 378 | 0 |
| Culling on and off, native, then wgpu | 378 + 378 | 0 |
| Large scenes: culling on and off, native, then wgpu | 7 + 7 | 0 |
| Large scenes: native and wgpu | 7 | 0 |

For on and off, `--every-size` turns the size test off on both sides. `visibility.rs` compares 24 frames of a busy world in the
same way, with four views, layers, an orthographic camera, every debug view, outlines and 96 picks, on one and four workers.

**Counts for each frame** at the end of a run, exact; equal on both providers and Null, and in each step from `3b8c9a3` on, but for the bytes of `traffic`:

| Scene | Draws: baseline | End | Instances: baseline | End | Bytes: baseline | End | Groups / buffers: baseline | End | Groups / objects tested |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `world` | 10 | 10 | 100,000 | 6,287 | 35,344 | 55,120 | 4 / 2 | 4 / 2 | 730 / 11,039 |
| `overview` | 10 | 10 | 100,000 | 100,000 | 35,152 | 35,152 | 4 / 2 | 4 / 2 | 730 / 0 |
| `around` | 40 | 40 | 400,000 | 22,796 | 141,904 | 202,064 | 16 / 8 | 16 / 8 | 2,920 / 40,546 |
| `fleets` | 10 | 10 | 50,000 | 2,965 | 79,440 | 30,608 | 4 / 2 | 4 / 2 | 1,649 / 1,004 |
| `traffic` | 10 | 10 | 48,000 | 3,159 | 3,529,872 | 65,936 | 4 / 2 | 4 / 2 | 849 / 3,768 |
| `dust` | 10 | 0 | 40,000 | 0 | 31,248 | 144 | 4 / 2 | 3 / 0 | 649 / 0 |
| `yard` | 10 | 10 | 20,000 | 1,692 | 400 | 14,224 | 4 / 2 | 4 / 2 | 1 / 20,000 |
| `batches` | 40 | 40 | 4,000 | 4,000 | 336 | 336 | 4 / 3 | 4 / 3 | 1 / 4,000 |
| `still` | 10 | 10 | 10,000 | 8,766 | 144 | 144 | 4 / 2 | 4 / 2 | 0 / 0 |
| `moving` | 10 | 10 | 10,000 | 8,831 | 1,360 | 1,296 | 4 / 2 | 4 / 2 | 26 / 2,626 |
| `crowd` | 10 | 10 | 10,000 | 8,831 | 129,360 | 129,296 | 4 / 2 | 4 / 2 | 26 / 2,626 |
| `churn` | 10 | 10 | 10,000 | 8,830 | 51,920 | 60,368 | 4 / 2 | 4 / 2 | 26 / 2,626 |
| `materials` | 40 | 40 | 2,000 | 1,056 | 656 | 464 | 7 / 2 | 7 / 2 | 11 / 1,040 |
| `textures` | 2,000 | 1,056 | 2,000 | 1,056 | 656 | 464 | 289 / 2 | 171 / 2 | 11 / 1,040 |
| `meshes` | 500 | 335 | 2,000 | 1,058 | 656 | 2,448 | 4 / 2 | 4 / 2 | 11 / 1,040 |
| `views` | 40 | 40 | 10,000 | 5,693 | 3,152 | 13,072 | 16 / 8 | 16 / 8 | 44 / 5,728 |

`dust` is left out by size alone, the rest by the frustum. Bytes grow where a list changes with the camera: 8 for each object that
is drawn from a new place in the list.
`traffic` replaces 260 objects in each frame. Until `006ce1e` it still uploaded 3,368,080 bytes, because the changed
records lie scattered over the resident buffer and what is between them went up as well.

**Times**, medians in ms, 1280 by 720. **Only a hint**: 4 shared cores that also rasterize on lavapipe; runs vary by 10 to 20%.
End is `aa03b9f`; `006ce1e` changes `traffic` alone (native 1.26 to 1.08, wgpu 1.60 to 1.49).
Null costs about 0.85 ms for each frame by itself. Null: three alternating runs; native: two; wgpu: one.

| Scene | Null, CPU `render()`: baseline | `3b8c9a3` | `fcb4469` | End | culling alone | Native, CPU: baseline | End | culling alone | wgpu, CPU: baseline | End | Native, lavapipe's GPU time: baseline | End |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `world` | 1.07 | 1.11 | 1.00 | 1.04 | 0.14 | 0.55 | 0.57 | 0.26 | 0.65 | 0.66 | 74.8 | 23.4 |
| `overview` | 1.04 | 2.42 | 1.41 | 1.49 | 0.14 | 0.54 | 1.10 | 0.28 | 0.64 | 1.20 | 140.4 | 143.7 |
| `around` | 1.16 | 1.89 | 2.05 | 1.59 | 0.38 | 0.75 | 1.03 | 0.43 | 0.93 | 1.17 | 263.3 | 66.7 |
| `fleets` | 1.13 | 1.26 | 1.25 | 1.19 | 0.24 | 0.56 | 0.85 | 0.55 | 0.72 | 0.91 | 40.3 | 16.1 |
| `traffic` | 9.89 | 1.78 | 1.57 | 1.69 | 0.13 | 9.41 | 1.14 | 0.22 | 9.41 | 1.49 | 44.4 | 15.7 |
| `dust` | 0.91 | 0.77 | 0.89 | 0.95 | 0.03 | 0.39 | 0.32 | 0.09 | 0.48 | 0.42 | 64.8 | 8.3 |
| `yard` | 0.94 | 0.95 | 1.02 | 1.05 | 0.09 | 0.31 | 0.49 | 0.22 | 0.41 | 0.64 | 22.4 | 11.7 |
| `batches` | 0.89 | 1.08 | 0.96 | 0.93 | 0.00 | 0.28 | 0.30 | 0.01 | 0.38 | 0.42 | 47.8 | 46.6 |
| `still` | 0.83 | 0.94 | 0.88 | 0.95 | 0.00 | 0.30 | 0.31 | 0.00 | 0.39 | 0.40 | 32.8 | 32.2 |
| `moving` | 0.84 | 0.98 | 0.97 | 0.99 | 0.02 | 0.29 | 0.37 | 0.05 | 0.38 | 0.47 | 32.6 | 31.7 |
| `crowd` | 1.09 | 1.40 | 1.43 | 1.30 | 0.06 | 0.66 | 0.92 | 0.09 | 0.79 | 1.05 | 32.7 | 31.9 |
| `churn` | 2.01 | 1.13 | 1.19 | 1.21 | 0.05 | 1.35 | 0.68 | 0.09 | 1.71 | 1.07 | 34.1 | 33.1 |
| `materials` | 0.97 | 0.93 | 0.91 | 0.85 | 0.01 | 0.28 | 0.31 | 0.02 | 0.37 | 0.40 | 14.9 | 13.7 |
| `textures` | 1.18 | 1.06 | 1.03 | 1.02 | 0.01 | 1.25 | 0.83 | 0.02 | 1.51 | 1.03 | 16.6 | 14.7 |
| `meshes` | 0.80 | 0.84 | 1.02 | 0.89 | 0.01 | 0.37 | 0.36 | 0.02 | 0.49 | 0.46 | 13.5 | 12.6 |
| `views` | 0.95 | 0.98 | 1.16 | 0.88 | 0.03 | 0.43 | 0.52 | 0.07 | 0.49 | 0.59 | 28.1 | 26.9 |

**Culling alone**, on Null, medians in ms (the middle of three runs) on this machine's 4 shared cores. The target of architecture
§14 is 100,000 objects in 1 ms on 8 logical cores; one thread keeps it here. More workers gain little on this machine: at most
0.1 ms, and the runs overlap. The 8 cores of a real machine are not measured.

| Scene | 1 worker | 2 | 4 |
|---|---:|---:|---:|
| `yard --objects 100000`: one cell, every object tested | 0.41 | 0.40 | 0.44 |
| `yard --objects 200000` | 0.80 | 0.74 | 0.68 |
| `world`: 100,000 objects, 11,039 of them tested | 0.14 | 0.14 | 0.14 |
| `overview`: 100,000 objects, all drawn | 0.12 | 0.13 | 0.13 |
| `around`: four views | 0.44 | 0.37 | 0.37 |
| `fleets`: 1,000 spatial frames | 0.23 | 0.24 | 0.23 |

**What got slower, and why.**
- `overview`, everything in view: about 0.5 ms more for 100,000 objects. Half of it is testing the groups and finding that
  nothing changed; the other half is that an entry of the list has 8 bytes instead of 4, and the ring is written,
  hashed for the capture and compared with what is on the device in every frame.
- `crowd`: about 0.2 ms more for 1,000 objects that move. Each needs its box computed and written; about 0.05 ms of it is culling.
- `moving`, `views`, `yard`: 0.05 to 0.2 ms, the culling itself. `still` does not change.

**Kept or dropped.**
- **Kept**: a second group for large objects in each cell. Without it one ground plane keeps every object of its cell in the tests.
- **Dropped**: a finer level below the cell. It takes 20,000 objects in one cell from 54 to 12 µs, but 100,000 objects in 512 cells
  from 363 to 1,290 µs (prototype, DECISIONS #78).
- **Dropped**: one sorted list, filtered for each view, and a sort of `u64` keys (numbers in DECISIONS #79).
- **Changed after measuring**: thresholds for the pool. Inside one view it does not help below 65,536 objects that are tested one
  by one; views side by side help from 65,536 objects times views on.

**Where materials are read**, on `codex/renderer-m3a-material-fetch`, one commit on top: the vertex stage reads the 48 bytes and
passes them on flat, so no pixel reads the storage buffer. The 378 pictures are equal on native and wgpu, the tests pass, and the
layer has no message. It costs a fetch and three outputs for each vertex. lavapipe's GPU time rises from 32.8 to 34.1 ms in `still` and
from 24.5 to 27.2 in `views` (one run), which says nothing of a GTX 650. To choose: `GPU passes` in the commands below.

**Vectors.** The compiled x86-64 code of the object tests was counted in `frame_budget`: 68 packed and 1 scalar floating-point
instructions (`mulps`, `addps`, `minps`, `cmpleps` and their scalar forms) in the loop over blocks. The test of groups is scalar.

**Tests.** New: `culling.rs` compares with a brute-force reference in `f64` over random cameras, projections, viewports, scales
(negative too), frames and cells; objects on every plane, around the camera, huge, at a cell's border and 1.5e11 m away;
random changes; poses; hysteresis; reused ids; replay on one, two and four workers. `alloc.rs`: a frame allocates as often with 40,000
objects as with 600. `visibility.rs`: pictures and picks, content that goes while frames are in flight, outlines of objects out
of view, a camera whose frame is removed, lists over a limit, and a feature that reads what views see.

**Allocations.** 32 frames with two moving cameras, a moving frame and moving objects allocate 1,760 times in all, with 600 objects
as with 40,000; at the baseline it was 1,888 and 1,889.

**Validation.** Khronos layer with synchronization checks on native lavapipe, no message: `ui_path`, `views_pick` (also with
diagnostics), `pass_images`, `custom_shader`, `shared_device`, `around`, `traffic` and `fleets` of `frame_budget`, and the core, shader,
churn, `data_path` and `visibility` tests, on the last code change.

**Checks run, Linux container.** `fmt`; Clippy with `-D warnings`, all targets and features; Clippy per feature with
cargo-hack; 236 tests with doctests, 0 failed; 231 without wgpu; the core, shader, `data_path` and
`visibility` tests through wgpu; tests and doctests on 1.88; the ignored `slangc` tests; rustdoc; cargo-deny; the audit;
`tools/shaders.py check --spirv-val`; `pass_images` with minimum limits and one worker, equal; every example on Null. All pass.
`views_pick --lockstep` has equal `frame` lines on native and wgpu.

**Gaps.**
- `VisibleObjects` tells what was drawn, so an object behind a wall counts as visible until occlusion culling (after M3).
- A program that stops animating a hidden skinned object leaves its box in the old pose; see the note at `VisibleObjects`.
- The limit on joint palettes counts skinned objects that no view sees.
- The size test uses a bounding sphere, so a long thin object stays a little longer than it has to.
- The CI workflow has not run: it starts for pull requests and `main` only.

**Not run in the container:** Windows, WARP, any real GPU, a machine with 8 logical cores.

**Questions for the owner.** The conservative answer was taken for each.
- Objects under one pixel are left out by default, as decision #46 says. A tiny bright object, such as a far lamp, needs
  `always_draw`. Is one pixel right for the first game?
- Should `overview` matter more than the capture hash? Hashing the lists only when a capture or a replay is on would save part of
  its cost, but then two runs could no longer be compared after the fact.

#### M3a acceptance on Windows — 2026-12-24

GTX 650, 8 logical cores, Windows 10, at `13bf593`. The coordinator reviewed the code and found no error that blocks the stage.

**Pictures**, native: 371 files of `pass_images`, `ui_path` and `views_pick --lockstep`; with every size and the seven large scenes, 378.

| Compared | Files | Differ |
|---|---:|---:|
| Baseline and `3b8c9a3`; baseline and the end | 371 | 0 |
| The end with and without culling | 378 | 0 |
| The end, native and wgpu | 378 | 0 |
| The end and `codex/renderer-m3a-material-fetch` | 371 | 0 |

Pixel hashes and all 176 picks equal the baseline's. The capture hashes differ from it, because the lists have another format;
they are equal with and without culling, on native and wgpu, and on one and four workers.

**Validation and tests.** Synchronization validation has no message for `pass_images`, `views_pick`, `ui_path`, `shared_device`,
`custom_shader`, all scenes of `frame_budget`, and the `visibility`, `data_path` and `churn` tests. The workspace tests on
native: 235 passed, 0 failed, 5 ignored.

**Times**, native, 1280 by 720, medians in ms; two runs, which agree within 0.03 except for the CPU and frame times of `traffic` at the
baseline and the frame time of `around` there (within 0.2):

| Scene | CPU `render()`: baseline | End | culling alone | GPU: baseline | End | Frame to frame: baseline | End |
|---|---:|---:|---:|---:|---:|---:|---:|
| `still` | 0.17 | 0.18 | 0.00 | 1.16 | 1.15 | 1.19 | **1.18** |
| `moving` | 0.18 | 0.24 | 0.03 | 1.15 | 1.14 | 1.16 | **1.16** |
| `crowd` | 0.71 | 0.87 | 0.09 | 1.15 | 1.14 | 1.18 | **1.18** |
| `churn` | 0.95 | 0.55 | 0.09 | 1.14 | 1.14 | 1.16 | **1.17** |
| `textures` | 1.10 | 0.70 | 0.01 | 0.80 | 0.70 | 1.08 | **0.73** |
| `views` | 0.29 | 0.37 | 0.06 | 1.09 | 0.97 | 1.11 | **1.01** |
| `world` | 0.52 | 0.41 | 0.22 | 5.62 | 0.88 | 5.67 | **0.91** |
| `overview` | 0.52 | 1.13 | 0.46 | 6.03 | 6.04 | 6.09 | **6.09** |
| `around` | 0.89 | 0.73 | 0.27 | 21.15 | 1.96 | 21.3 | **2.05** |
| `fleets` | 0.52 | 0.72 | 0.53 | 3.14 | 0.67 | 3.18 | **0.74** |
| `traffic` | 11.4 | 0.95 | 0.23 | 3.08 | 0.67 | 11.9 | **1.06** |
| `dust` | 0.32 | 0.19 | 0.06 | 2.58 | 0.49 | 2.61 | **0.51** |
| `yard` | 0.20 | 0.29 | 0.15 | 1.43 | 0.59 | 1.46 | **0.58** |
| `views_pick` | 0.48 | 0.48 | 0.01 | 8.47 | 8.47 | 8.59 | **8.59** |

The worst case is `overview`, where nothing can be left out: 0.6 ms more CPU for 100,000 objects, and the same frame time.

**Culling alone**, on Null, medians in ms:

| Workers | `yard`, 100,000 tested one by one | `world` | `overview` | `around` | `fleets` |
|---:|---:|---:|---:|---:|---:|
| 1 | 0.74 | 0.32 | 0.52 | 0.50 | 0.64 |
| 4 | 0.59 | 0.32 | 0.52 | 0.28 | 0.65 |
| 8 | 0.56 | 0.32 | 0.52 | 0.28 | 0.64 |

100,000 objects stay under 1 ms on one thread. Workers help little inside one view, as decision #83 expects.

**Where materials are read.** `GPU passes`, fragment stage and then vertex stage: `still` 1.15 and 1.24, `batches` 1.52 and 1.76,
`views` 0.97 and 1.01, `overview` 6.04 and 8.23, `around` 1.96 and 2.50; only `materials` (0.67 and 0.64), `meshes` (0.68 and
0.65) and `views_pick` (8.47 and 8.44) gain. The fragment stage stays (#85), and the branch is not merged. Only 1280 by 720 was
measured; more pixels for each vertex favour the vertex stage.

**The review's questions, the coordinator's proposals** until the owner decides otherwise: one pixel stays the default, with
`always_draw` for far lamps; the capture hash is always computed, so that any two runs can be compared.

**Not done:** a real window (resize, minimize, close by hand), for the engine's first use.

#### M3a acceptance on the GTX 650: commands

PowerShell, from the root of a clean clone. The first part builds every step, the second compares the pictures, the third
measures; close other programs that draw.

```powershell
git fetch origin codex/renderer-m3a-visibility codex/renderer-m3a-material-fetch
$steps = [ordered]@{
  base = "f4c66f3"; cull = "3b8c9a3"; order = "fcb4469"
  views = "2c4d562"
  end = "origin/codex/renderer-m3a-visibility"; fetch = "origin/codex/renderer-m3a-material-fetch"
}
foreach ($s in $steps.Keys) {
  git switch --detach $steps[$s]
  cargo build --release -p pragma_renderer --all-features --examples
  New-Item -ItemType Directory -Force target\steps\$s | Out-Null
  Copy-Item target\release\examples\*.exe target\steps\$s
}
git switch --detach origin/codex/renderer-m3a-visibility

# Pictures: every step against the baseline, then the end with and without culling, native and wgpu.
function Pictures($step, $name, $more) {
  $b = "target\steps\$step"
  & $b\pass_images.exe --adapter any --out target/m3a/$name/passes @more
  & $b\ui_path.exe --adapter any --out target/m3a/$name/ui @more | Out-Null
  & $b\views_pick.exe --adapter any --lockstep --out target/m3a/$name/views @more | Out-Null
}
function Same($a, $b) {
  $files = Get-ChildItem -Recurse -File target\m3a\$a
  $bad = $files | Where-Object {
    (Get-FileHash $_.FullName).Hash -ne (Get-FileHash $_.FullName.Replace("\m3a\$a\", "\m3a\$b\")).Hash }
  "$a and ${b}: $($files.Count) files, $(@($bad).Count) differ"; $bad.Name
}
foreach ($s in $steps.Keys) { Pictures $s $s @(); Same "base" $s }
Pictures "end" "on" @("--every-size")
Pictures "end" "off" @("--every-size", "--no-culling")
Pictures "end" "wgpu" @("--every-size", "--provider", "wgpu")
foreach ($scene in "world", "overview", "around", "fleets", "traffic", "dust", "yard") {
  $common = "--adapter", "any", "--scene", $scene, "--every-size"
  & target\steps\end\frame_budget.exe @common --out target/m3a/on/worlds | Out-Null
  & target\steps\end\frame_budget.exe @common --no-culling --out target/m3a/off/worlds | Out-Null
  & target\steps\end\frame_budget.exe @common --provider wgpu --out target/m3a/wgpu/worlds | Out-Null
}
Same "on" "off"; Same "on" "wgpu"

# Times, twice, so that no step always runs on a cold or warm card.
foreach ($run in 1, 2) { foreach ($s in $steps.Keys) { foreach ($p in "native", "wgpu") {
  & target\steps\$s\frame_budget.exe --adapter any --provider $p > target\steps\$s\budget.$p.$run.txt
  & target\steps\$s\views_pick.exe --adapter any --provider $p --budget > target\steps\$s\views.$p.$run.txt
} } }
Get-Content target\steps\*\budget.native.1.txt
# The materials: compare `GPU passes` of `end` and `fetch`.
Select-String "GPU passes" target\steps\end\*.native.*.txt, target\steps\fetch\*.native.*.txt

# Culling alone, without a GPU: every one of 100,000 objects tested, then the large scenes.
foreach ($w in 1, 2, 4, 8) {
  & target\steps\end\frame_budget.exe --adapter null --scene yard --objects 100000 --workers $w | Select-String "culling"
  foreach ($scene in "world", "overview", "around", "fleets") {
    & target\steps\end\frame_budget.exe --adapter null --scene $scene --workers $w | Select-String "of it culling"
  }
}

# With the Vulkan SDK's layer: must end with "no message".
$b = "$PWD\target\steps\end"
python tools/validated.py -- $b\pass_images.exe --adapter any --out target/m3a/validated
python tools/validated.py -- $b\views_pick.exe --adapter any --lockstep
python tools/validated.py -- $b\frame_budget.exe --adapter any --batches 200
python tools/validated.py -- $b\custom_shader.exe --adapter any
python tools/validated.py -- $b\shared_device.exe --adapter any

# Tests on the GPU.
$env:PRAGMA_RENDERER_PROVIDER = "native"
cargo test --release --workspace --all-features
Remove-Item Env:PRAGMA_RENDERER_PROVIDER
```

### M3b — Lights

Second part of M3: many point and spot lights that move, nothing baked, and a depth prepass where it pays. The items of
M3 above are ticked when they are wholly done and accepted.

- [x] Scenes with lamps and with overdraw in `frame_budget`, measured before the change
- [x] Point and spot lights in lumens, in spatial frames, with layers and a windowed falloff (DECISIONS #86)
- [x] A light that does not change uploads nothing, on a moving frame neither (#86)
- [x] Clusters for any projection, with a cap; what a full one leaves out is counted and reported (#87)
- [x] `pragma.lights` for features and materials; views without lights keep a shader without them (#88)
- [x] Debug view "lights per cluster" (#36, #88)
- [x] Depth prepass where point or spot lights shine, or by a setting, with the same picture (#89, #90)
- [x] No light is missing where it shines, against brute force; clusters change no picture against a loop over all lights
- [x] Results, hashes and pixels are equal on one, two and four workers, and again in every run
- [x] Pictures and picks against the baseline, with and without the prepass, native and wgpu, on lavapipe
- [x] Acceptance on the GTX 650 under Windows: pictures, times, validation; the default of the prepass

#### M3b implementation review — 2026-12-24

Range `64495bf..` the commit with this record, on `codex/renderer-m3b-lights`. The review of the whole change was the
author's own.

| Step | Commit | Decision |
|---|---|---|
| **Baseline**: scenes at night | `06947f1` | |
| Fix: ids of removed lights and cameras | `5beb1ed` | |
| Lights, clusters, shading, debug view | `6e033fc` | #86 to #88 |
| Depth prepass; the shader without lights is free of them | `01291a7` | #88, #89 |

**Design.** A light takes a slot of 128 bytes among the resident objects, relative to its cell, so moving the camera or a
ship writes nothing for it. For each view with a light in reach, the CPU tests the lights against the view, cuts the view into
16 × 9 × 24 clusters and writes three lists into the frame's ring: the lights of the view, a word pair for each cluster, and
the numbers of the lights in it. The fragment stage reads them through the bindings it already had: no fifth storage
buffer. A view that no light reaches does none of this and is drawn by a fragment entry without the loop. The prepass draws
the opaque pass's batches with positions only, and the opaque pass then shades what is in front.

**CPU or compute for the clusters.** CPU, and only one path (#87). A compute shader's lists need a fifth storage buffer in the
fragment stage, report a full cluster frames later and cannot be tested on Null. On this machine tens to hundreds of lights in
view cost 0.03 to 0.3 ms on one thread. Compute would win with thousands of lights in view; the shader would read the same lists.

**A bug that was there before.** A removed light or camera gave its id back as that of a mesh instance, so a later object could
vanish or stay. Fixed in its own commit, with a test that fails on the old code.

**API impact.** Nothing in a program's source has to change. Extensions that import `pragma.scene3d` build their shaders again
(the uniform has 160 bytes). Of two opaque surfaces at exactly the same depth the last one drawn is seen now, not the first.
New: `Light::{Point, Spot}`, `PointLight`, `SpotLight`, `LightSettings`, `DepthPrepass`, `DebugView::LightsPerCluster`,
`FrameCounters::lights` (`LightCounts`), shader module `pragma.lights`.

**Pictures**, lavapipe (LLVM 20.1.2), byte for byte, floating-point targets too.

| Compared | Files | Differ |
|---|---:|---:|
| `main` and the end, `pass_images` without the new pictures | 86 | 0 |
| `main` and the end, seven large scenes, with and without the prepass | 7 + 7 | 0 |
| The end with and without the prepass, `pass_images` | 111 | 0 |
| Night scenes: baseline and `6e033fc` with `--no-lights`, `convoy` | 1 | 0 |
| Night scenes: baseline and the end with `--no-lights` | 5 | 1: 5 pixels of `convoy` |
| Night scenes, lit: with and without the prepass, native and wgpu | 5 of each | 0 |
| `pass_images` with the prepass: native and wgpu; native and minimum limits with one worker | 111 + 111 | 0 |

All picks of `main` are equal, and so are the pixel hashes and picks of every frame of `views_pick --lockstep` and `ui_path`, with and
without the prepass. Capture hashes differ from `main`: the scene uniform has another size.

**The 5 pixels of `convoy`** are where parts of a vehicle stand in each other and have exactly the same depth. Since the prepass came, the last one
drawn wins there (#89); with the old comparison the picture is the baseline's to the bit. Any scene with such surfaces may change in this way.

**Counts** at the end of a run, 640 by 360, exact. "In clusters" is the sum over all clusters. No light was left out.

| Scene | Lights in view | In clusters | Most in one | Draws | Instances | Bytes: baseline | End |
|---|---:|---:|---:|---:|---:|---:|---:|
| `lamps` | 18 | 7,271 | 6 | 10 | 788 | 5,840 | 24,144 |
| `city`, 1,000 lamps | 268 | 2,983 | 17 | 10 | 1,565 | 12,432 | 38,096 |
| `convoy`, 80 vehicles with 3 lights each | 72 | 5,312 | 11 | 10 | 956 | 8,400 | 36,944 |
| `panels`, overdraw | 10 | 4,429 | 4 | 50 | 844 | 208 | 10,512 |
| `lampviews`, four views | 74 | 34,026 | 6 | 40 | 3,074 | 24,784 | 197,328 |

The bytes are the lists of the clusters; the lights themselves upload nothing.

**Times. Only a hint**: 4 shared cores that also rasterize on lavapipe, runs vary by 10 to 20%, and lavapipe says nothing about a GTX 650.
Means of the medians of two runs, in ms. Null at 1280 by 720, native lavapipe at 640 by 360. Baseline is `06947f1`, where the lamps
do not shine; "dark" is the end with `--no-lights`.

| Scene | Null, CPU: baseline | End | of it lights | Native, CPU: baseline | Dark | Lit | Lit, prepass | GPU time: baseline | Dark | Lit | Lit, prepass |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `lamps` | 0.89 | 1.10 | 0.07 | 0.47 | 0.52 | 0.65 | 0.71 | 27.7 | 31.0 | 41.0 | 56.3 |
| `city` | 1.32 | 1.38 | 0.11 | 0.84 | 0.84 | 1.06 | 1.12 | 42.7 | 43.7 | 48.1 | 75.5 |
| `convoy` | 0.99 | 1.32 | 0.23 | 0.55 | 0.59 | 0.91 | 0.92 | 28.3 | 29.0 | 34.8 | 52.2 |
| `panels` | 0.93 | 1.05 | 0.03 | 0.52 | 0.53 | 0.64 | 0.70 | 58.9 | 59.3 | 147.0 | 71.5 |
| `lampviews` | 1.40 | 1.72 | 0.22 | 1.19 | 1.17 | 1.70 | 1.81 | 99.3 | 98.3 | 131.6 | 193.1 |

- **Scenes without point and spot lights**, all 16 of before on Null, best of three alternating runs: from 7% less to 9% more CPU time,
  most within 4%, about as much as the runs differ among themselves. GPU time of `lamps` with dark lamps, medians of five alternating runs:
  25.7 ms before and 26.4 at the end.
- **The first version was slower there**, by up to 20% in `lamps` on lavapipe, although no picture showed it. The compiler loaded the
  pixel's position in every fragment entry, because the entries with lights ask for it. Those entries now take it as a parameter of their
  own, and `entry_points.rs` reads the compiled module to keep it so.
- **Prepass**: on lavapipe it halves `panels` and makes the other night scenes 35 to 60% longer. A software rasterizer pays far more for
  vertices than a GPU does, so the default is a question for the GTX 650; until then it is off.
- **Workers** make no difference to the lights of these scenes; views are done side by side from 512 lights times views on.
- **Too many lights**: 60 that each fill the view cost 0.9 ms, 100 cost 5 ms, 300 14 ms and 1,000 33 ms, because every cluster is full.

**Kept or dropped.**
- **Kept**: a test of a spot light's cone against each cluster it may touch, and 24 slices up to where the lights in view reach.
- **Dropped**: searching a full cluster for its weakest light each time, 30 ms for 100 lights that fill the view.
- **Dropped**: one fragment entry with a switch for the lights: its code and inputs stay in views that need neither.
- **Not built**: an automatic prepass (#89), clusters in compute (#87).

**Where the rest will attach.** None of it is built.

| Later | Where |
|---|---|
| Shadows | the free word of a light's slot takes its place in the atlas; `local_light` in `pragma.lights` multiplies by it; `ViewVolume` culls for the light |
| Decals and probes | slots of the same buffer, whose first half is free for a matrix; three more counts of 8 bits in the word of a cluster |
| Image-based light, SSAO | the ambient term of `far_light` in `lit.slang` |
| Normals, motion vectors | targets of the pass "depth prepass", with a fragment stage of its own |
| GPU occlusion culling | draws last frame's objects in that pass first (#50) |
| Alpha test | a pipeline of the prepass that reads the texture |
| Transparency, custom materials (E1 to E4) | `local_lights(surface, pixel)`, or a loop over `lights_at` |
| MSAA, LOD, quality tiers | the batches and pipeline keys that both passes share; a tier may set `LightSettings` |
| 2D lights | not here: they have a path of their own |

**Tests.** New: random cameras, projections (orthographic and off-centre too), sizes and lights against brute force, for points that a light
reaches; lights around the camera, huge and far away; full clusters; broken projections. `lights.rs`: a lamp's brightness
against the formula; pictures with 16 × 9 × 24 clusters and with one that holds all lights, at most one step of 8 bits apart;
a town whose lights come, go and move while frames are in flight, on one, two and four workers and after device loss; a
moving ship with a lamp, without an upload for it; limits; the debug view; the prepass in every debug view, with ids, skinned
objects and picks. `alloc.rs` counts frames with lights.

**Validation.** Khronos layer with synchronization checks on native lavapipe, no message: `pass_images`, `views_pick`, `ui_path` and the five
night scenes, each with and without the prepass; diagnostics; `custom_shader`; `shared_device`; the core, shader, churn,
`data_path`, `visibility` and `lights` tests.

**Checks run, Linux container**, on `01291a7`. `fmt`; Clippy with `-D warnings`, all targets and features, and per feature with cargo-hack; 258
tests with doctests, 0 failed; 253 without wgpu; the facade's and the shader tests through wgpu; 258 on 1.88;
rustdoc; cargo-deny; the audit; `tools/shaders.py check --spirv-val`; every example on Null; no `wgpu` in the default
dependency tree. All pass.

**Gaps.**
- No real GPU, no Windows and no WARP in the container. The CI workflow has not run: it starts for pull requests and `main` only.
- 12 more pipelines of the lit shader (28 instead of 16) and 4 of the prepass are made at startup. What that costs a real driver is not measured.
- The prepass fetches whole vertices and uses their position. A stream of positions alone would cost memory for every mesh.
- The prepass covers what `Scene3d` draws. Objects that a feature draws in a pass of its own are not in it, and need not be.
- Lights light through walls until there are shadows.
- `layers` of a light choose the cameras that see it, not the objects that it lights.

**Questions for the owner.** The conservative answer was taken for each.
- Prepass on by default? Off until measured. Proposal: on, if it makes `GPU passes` of `lamps`, `city` and `world` at most 5% longer on the
  GTX 650 and `panels` shorter; otherwise a game turns it on for closed rooms.
- Of surfaces at exactly the same depth the last one drawn wins now, so that the prepass never changes a picture. Keeping the first one, as before,
  would keep every old picture, but then switching the prepass on would change such pixels. Is that order right?
- Is a cutoff of 0.1 lux right for the first game? It loses nothing one can see at night. 0.5 would make lamps without a range of
  their own reach less than half as far, and cost less.
- Are 64 lights in a cluster enough? The fullest cluster of these scenes has 17.

#### M3b acceptance on Windows — 2026-12-24

GTX 650, 8 logical cores, Windows 10, at `69e7c48`, and the changes below on top. The coordinator reviewed the code and found
no error that blocks the stage.

**Added here.** The Utah teapot and Suzanne had pictures by day only. `pass_images` now has them among seven lamps and two spot
lights (`models_lamps`, `models_clusters`), and `frame_budget` has `statues`, 600 of them with 36 lamps. `DepthPrepass::Auto` is the
default (#90).

**Pictures**, native: `pass_images`, `ui_path`, `views_pick --lockstep`, and the large and night scenes of `frame_budget`.

| Compared | Files | Differ |
|---|---:|---|
| Baseline and `5beb1ed` | 383 | 0 |
| Baseline and `6e033fc` with `--no-lights` | 383 | 0 |
| Baseline and `69e7c48` with `--no-lights` | 383 | 231, by rounding, see below |
| `69e7c48` with and without the prepass; native and wgpu; both with the prepass | 407 | 0 |
| Model scenes: prepass chosen, on and off; native and wgpu | 115 | 0 |

The rounding comes with `01291a7`, which marks the clip position invariant and lets the last of equal depths win; lavapipe does not show it.
All of it is within one step of 8 bits, but for one pixel of `around` (67 steps, the edge of an object), 9 pixels in a column of `lamps`
(6 steps) and one of `models_wire` (2 steps). All picks are equal.

**Validation and tests.** Synchronization validation has no message for `pass_images`, `views_pick`, `ui_path` and all scenes of
`frame_budget`, each with and without the prepass, for `shared_device` and `custom_shader`, and for the `visibility`, `data_path`,
`churn` and `lights` tests. The workspace tests on native: 258 passed, 0 failed, 5 ignored. `alloc.rs` failed at first with
`Auto`, because few lights do not reach a view in every frame, which then has one pass less; it now compares runs with the same
passes, and both allocate 2,464 times. Clippy, rustdoc and `fmt` have no message.

**Times with lights**, native, medians in ms. Two runs agree within 0.1, except for frame times of `panels`, `statues` and `lampviews` (within 0.6):

| Scene | CPU: dark | Lit | of it lights | GPU at 1280 by 720: dark | Lit | Lit, prepass | GPU at 1920 by 1080: dark | Lit | Lit, prepass |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `lamps` | 0.19 | 0.36 | 0.12 | 1.35 | 3.91 | **2.57** | 2.58 | 8.07 | **4.84** |
| `city` | 0.33 | 0.55 | 0.17 | 1.62 | 2.52 | **2.86** | 2.48 | 4.35 | **4.48** |
| `convoy` | 0.24 | 0.68 | 0.39 | 1.24 | 2.89 | **2.41** | 2.21 | 5.62 | **4.33** |
| `panels` | 0.20 | 0.37 | 0.07 | 14.8 | 52.5 | **3.08** | 32.7 | 117 | **6.13** |
| `lampviews` | 0.54 | 1.19 | 0.47 | 2.54 | 5.34 | **4.49** | 3.80 | 9.71 | **6.85** |
| `statues` | 0.18 | 0.52 | | 4.37 | 19.95 | **10.24** | 6.72 | 40.2 | **17.75** |

Bold is what the default does. Frame to frame with the prepass, at 1280 by 720: `lamps` 2.7, `city` 2.9, `convoy` 2.5, `panels` 3.1,
`lampviews` 4.7, `statues` 11.9 ms.

**Scenes without point and spot lights**, all 16 of before: GPU time at 1280 by 720 up to 2% longer than at the baseline (`overview` 6.04 and 6.18,
`still` 1.15 and 1.17), CPU time as before. The prepass would make every one of them longer, by 2% (`dust`) to 44% (`overview`).

**Lights alone**, Null, one thread: `lamps` 0.13, `city` 0.20, `convoy` 0.38, `panels` 0.07, `lampviews` 0.45 ms; the same on 4 and 8 workers.

**Tried and dropped**: skipping lights in the shader that do not reach the pixel or are behind its surface: `lamps` 3.98 instead of 3.91 ms,
`statues` 20.4 instead of 19.95.

**The review's questions, the coordinator's proposals** until the owner decides otherwise: of surfaces at the same depth the last one wins; the
cutoff stays at 0.1 lux and a cluster at 64 lights.

**Left for later.** `statues` shows what lights cost where several reach every pixel: 6 ms of the 10 at 1280 by 720. Shadows will add to it, so
the light loop is worth another look with M5 and the `Low` tier.

**Not done:** a real window (resize, minimize, close by hand), for the engine's first use.

#### M3b acceptance on the GTX 650: commands

PowerShell, from the root of a clean clone. The first part builds every step, the second compares the pictures, the third
measures; close other programs that draw.

```powershell
git fetch origin codex/renderer-m3b-lights
$steps = [ordered]@{
  base = "06947f1"; ids = "5beb1ed"; lights = "6e033fc"; end = "origin/codex/renderer-m3b-lights"
}
foreach ($s in $steps.Keys) {
  git switch --detach $steps[$s]
  cargo build --release -p pragma_renderer --all-features --examples
  New-Item -ItemType Directory -Force target\steps\$s | Out-Null
  Copy-Item target\release\examples\*.exe target\steps\$s
}

# Pictures: every step against the baseline, then the end with and without the prepass, native and wgpu.
$night = "lamps", "city", "convoy", "panels", "lampviews" # `statues` is not in the baseline.
$day = "world", "overview", "around", "fleets", "traffic", "dust", "yard"
function Pictures($step, $name, $more, $lit) {
  $b = "target\steps\$step"; $o = "target/m3b/$name"
  & $b\pass_images.exe --adapter any --out $o/passes @more | Out-Null
  & $b\ui_path.exe --adapter any --out $o/ui @more | Out-Null
  & $b\views_pick.exe --adapter any --lockstep --out $o/views @more | Out-Null
  foreach ($scene in $day) { & $b\frame_budget.exe --adapter any --scene $scene --out $o/day @more | Out-Null }
  foreach ($scene in $night) { & $b\frame_budget.exe --adapter any --scene $scene --out $o/night @more @lit | Out-Null }
}
# Files that only $b has are pictures of lamps, new since the baseline; its picks have lines for them too.
function Same($a, $b) {
  $root = (Resolve-Path target\m3b\$a).Path; $other = (Resolve-Path target\m3b\$b).Path
  $files = @(Get-ChildItem -Recurse -File $root)
  $bad = @($files | Where-Object {
    $twin = $_.FullName.Replace($root, $other)
    if (-not (Test-Path $twin)) { $true }
    elseif ($_.Name -eq "picks.txt") {
      $lines = Get-Content $twin
      @(Get-Content $_.FullName | Where-Object { $lines -cnotcontains $_ }).Count -gt 0
    }
    else { (Get-FileHash $_.FullName).Hash -ne (Get-FileHash $twin).Hash } })
  "$a and ${b}: $($files.Count) files, $($bad.Count) differ"; $bad.Name
}
Pictures "base" "base" @() @()
Pictures "ids" "ids" @() @()
Pictures "lights" "lights" @() @("--no-lights")
Pictures "end" "dark" @() @("--no-lights")
foreach ($s in "ids", "lights", "dark") { Same "base" $s }
# `dark` may differ in the few pixels where surfaces have the same depth (#89), as in `convoy`; `ids` and `lights` may not.
python tools/compare_passes.py target/m3b/base/night target/m3b/dark/night
Pictures "end" "off" @("--no-prepass") @()
Pictures "end" "on" @("--prepass") @()
Pictures "end" "wgpu" @("--provider", "wgpu", "--no-prepass") @()
Same "off" "on"; Same "off" "wgpu"
# If native and wgpu differ, by how much: at most one step of 8 bits is fine.
python tools/compare_passes.py target/m3b/wgpu/passes target/m3b/off/passes

# Times, twice, so that no step always runs on a cold or warm card.
$runs = [ordered]@{
  base = @("base"); dark = @("end", "--no-lights"); lit = @("end", "--no-prepass"); prepass = @("end", "--prepass")
}
foreach ($run in 1, 2) { foreach ($size in "1280x720", "1920x1080") { foreach ($r in $runs.Keys) {
  $exe, $more = $runs[$r]; $more = @($more | Where-Object { $_ })
  & target\steps\$exe\frame_budget.exe --adapter any --size $size @more > target\m3b\budget.$size.$r.$run.txt
} } }
foreach ($size in "1280x720", "1920x1080") { foreach ($what in "CPU render", "of it lights", "GPU passes", "frame to frame") {
  "== $size, $what"
  Select-String $what target\m3b\budget.$size.*.txt | ForEach-Object { "$($_.Filename): $($_.Line)" }
} }

# Lights alone, without a GPU.
foreach ($w in 1, 2, 4, 8) { foreach ($scene in $night) {
  "$w workers: $(& target\steps\end\frame_budget.exe --adapter null --scene $scene --workers $w | Select-String 'of it lights')"
} }

# With the Vulkan SDK's layer: each must end with "no message".
git switch --detach origin/codex/renderer-m3b-lights
$b = "$PWD\target\steps\end"
foreach ($more in @("--no-prepass"), @("--prepass")) {
  python tools/validated.py -- $b\pass_images.exe --adapter any --out target/m3b/validated @more
  python tools/validated.py -- $b\views_pick.exe --adapter any --lockstep @more
  python tools/validated.py -- $b\ui_path.exe --adapter any @more
  python tools/validated.py -- $b\frame_budget.exe --adapter any @more
}
python tools/validated.py -- $b\custom_shader.exe --adapter any
python tools/validated.py -- $b\shared_device.exe --adapter any

# Tests on the GPU.
$env:PRAGMA_RENDERER_PROVIDER = "native"
cargo test --release --workspace --all-features
Remove-Item Env:PRAGMA_RENDERER_PROVIDER
```

### M3c — Levels of detail

Third part of M3: far objects are drawn with fewer triangles. The items of M3 above are ticked when they are wholly done
and accepted.

- [x] Scenes that show levels and thousands of models, committed before the change
- [x] Meshes with levels, checked before anything is allocated, in all vertex layouts, skinned too (DECISIONS #92)
- [x] A level per object and view by size, with hysteresis, perspective and orthographic (#93)
- [x] A draw for each level in use of a batch; a level change uploads the view's list and no object (#94)
- [x] Dithered cross-fade by the frame's time: every pixel belongs to one of the two levels, in all passes (#95)
- [x] Bias, forced level and time of the fade as settings; counters; debug view (#34, #36, #93)
- [x] Selection agrees with a simple reference; frames repeat on one, two, four and eight workers
- [x] Pictures and picks against `main`, in all prepass modes, native and wgpu, on lavapipe
- [x] Acceptance on the GTX 650 under Windows: pictures, times, validation, and how the levels look

#### M3c implementation review — 2026-12-24

Range `2f8e269..` the commit with this record, on `codex/renderer-m3c-lod`. The review of the whole change was the
author's own.

| Step | Commit | Decision |
|---|---|---|
| Fix: picks took all memory allocations | `1aa813b` | #91 |
| **Baseline**: scenes with levels and thousands of models | `3946a98` | |
| Levels in mesh data | `03bdb34` | #92 |
| Selection, lists, cross-fade, settings, counters, debug view | `ad7f114` | #93 to #95 |
| Tests | `0cab99a`, `ad6e1a1` | |
| Scenes without levels cost what they did | `bc7e058` | #94 |

**Design.** A mesh carries its levels in one vertex and one index buffer. After culling, a view measures each drawn object
that has levels and picks one; the counting sort that writes the view's list has a bucket for each level, so each level in
use is one instanced draw. An object between two levels is in the list twice, with the step of its fade in the free bits of
the entry, and those entries are drawn by shader variants that leave out the other level's pixels.

**The bug with the picks**, found in the acceptance of M3b. `pass_images` at 1920 by 1080 failed with "limit
`live_memory_allocations` exceeded". `start_picks` made a readback for each pick, and each readback of `pragma_rhi` is a staging
buffer with a device memory allocation of its own. The picks took all 4,096 that a device has; they themselves would have waited, but the
next buffer the frame needed failed. Picks close to each other now share a readback, and at most 256 are under way. The test
asks for every pixel at once. **For the RHI:** it does what it documents, but one allocation for each small staging buffer will
meet the same limit elsewhere; it would be better to take them from a shared block there.

**No simplifier in the base.** It would be slow at load time and its result needs an artist's eye and a place to be stored. The
examples have their own: the teapot is the same patches with 12, 6 and 3 steps, exact at each density; Suzanne is reduced by
edge collapses in the order of their quadric error onto vertices of the original (`support/models/simplify.rs`), to about 1000,
250 and 64 triangles. The last one is crude from near, and the pictures show it.

**API impact.** Nothing in a program's source has to change. New: `MeshLod`, `MeshData::{with_lods, lods, MAX_LODS}`,
`AssetError::Lod`, `GpuMeshLod`, `GpuMesh::lods`, `LodSettings`, `DebugView::LodLevels`, `LodCounts`,
`FrameCounters::{lods, lod_triangles_saved}`, `VisibleInView::{level, lods}`, and `object_detail`, `faded_out`,
`detail_level` in `pragma.draw3d`. Extensions that import `pragma.draw3d` build their shaders again. A shader that reads the
scene's lists without its functions would read wrong slots during a fade; that was never a stable interface.

**Pictures**, lavapipe (LLVM 20.1.2), byte for byte, floating-point targets too.

| Compared | Files | Differ |
|---|---:|---:|
| `main` and the end, `pass_images` without the new pictures | 114, and the lines of the picks | 0 |
| The baseline and the end: each level as a mesh of its own | 6 | 0 |
| `parade` with 300 objects: the baseline and the end with `--no-lod` | 1 | 0 |
| The end with the prepass automatic, on and off, with the new pictures | 136 of each | 0 |
| The end: native and wgpu; native and minimum limits with one worker | 136 + 136 | 0 |

**Counts** of `parade`, 6,000 teapots and Suzannes from 3 m to 700 m, at the end of a run, exact.

| | Triangles | Draws | Objects by level | Fading | Bytes uploaded |
|---|---:|---:|---|---:|---:|
| `--no-lod` | 39,128,450 | 3 | 5,662 | 0 | 42,576 |
| 1280 by 720 | 2,221,136 | 14 | 21, 63, 3,233, 2,345 | 8 | 39,824 |
| 1920 by 1080 | 2,539,349 | 10 | 48, 129, 3,236, 2,249 | 5 | 45,392 |

**Times on Null**, 4 shared cores, best medians of alternating runs, in ms. GPU times of lavapipe say nothing here and were not taken.

| | Workers | `render()`: baseline | `--no-lod` | With levels | Culling: baseline | `--no-lod` | With levels |
|---|---:|---:|---:|---:|---:|---:|---:|
| `parade` | 1 | 0.89 | 0.98 | 1.04 | 0.12 | 0.16 | 0.19 |
| | 4 | 0.90 | 1.07 | 1.28 | 0.11 | 0.18 | 0.22 |
| | 8 | 1.00 | 1.21 | 1.21 | 0.12 | 0.21 | 0.21 |
| `parade`, 60,000 objects | 1 | 1.69 | 2.99 | 3.18 | 0.54 | 1.51 | 1.71 |
| | 4 | 1.99 | 3.18 | 3.42 | 0.61 | 1.50 | 1.78 |
| | 8 | 1.52 | 2.38 | 2.72 | 0.54 | 1.25 | 1.55 |

- **Levels cost about 20 ns** for each visible object that has some, on one thread, also with `--no-lod`, which still sorts by level.
- **Scenes without levels**, all 22 of before against `main`: best of six alternating runs on 1, 4 and 8 workers. The sums of
  `render()` are 25.2, 25.9 and 24.9 ms at `main` and 25.0, 24.1 and 24.9 at the end; those of culling 3.10, 3.06 and 3.00, and 3.12, 2.89 and
  2.96. Single scenes vary by 10 to 20% both ways. Only `fleets` is slower in culling on every number of workers, by 0.03 to 0.04 ms of 0.23 to 0.26.
- **Startup.** 20 more pipelines of the lit shader (48 instead of 28) and 4 of the prepass (8 instead of 4), for every program with
  `Scene3d`. Creating a renderer takes 0.30 s instead of 0.16 s on lavapipe, and 5.5 instead of 4 ms on Null.

**Kept or dropped.**
- **Kept**: a sphere of its own for the size. That of culling grows and shrinks when an object turns, so a turning object changed its level.
- **Dropped**: one path for scenes with and without levels, see above.
- **Not built**: a level per material or per layer, a fade for objects that come and go by draw distance or size.

**Where the rest will attach.** None of it is built.

| Later | Where |
|---|---|
| Impostors (#48) | the last level: another kind of `MeshLod`, whose run is drawn by a pipeline of its own; the fade stays |
| LOD in instance groups (#33) | `LodTable` and `Levels::next` for each instance; the list entries are the same |
| A cell that switches to merged geometry | the cell's merged mesh is an object; group visibility chooses it or the objects, the fade words serve both |
| GPU occlusion culling (#50) | it takes the runs of a view, which name batch, level and fade; a hidden object keeps its past if the CPU listed it |
| Shadows | each shadow view has a `ViewState`, so levels of its own; the depth variant with the fade is there |
| Quality tiers (#34) | a tier sets `LodSettings::bias` |

**Tests.** New: `pragma_renderer_3d/tests/lod.rs`: random objects, cameras, projections, frames, fades and biases against a
reference of 30 lines, in two views, near and far from the origin; an object that trembles at a limit; what has no past; time that stands
still; settings; 12,000 objects that come, go and move on one to eight workers;
a recorded session that is written, read and replayed. `pragma_renderer/tests/lod.rs`, in pictures:
a level looks like a mesh of its own in all four vertex layouts; each pixel of a fade is that of one level or the other, and never goes back;
equal pictures and picks with the prepass off, on and automatic; picks find what is seen, also inside a fade; the same picture after a
lost device. `alloc.rs`: objects do not make a frame allocate, levels only through more draws.

**Validation.** Khronos layer with synchronization checks on native lavapipe, no message: `pass_images` with the prepass automatic,
on and off, `views_pick` with diagnostics, `ui_path`, `custom_shader`, `shared_device`, all scenes of `frame_budget`, and the core,
shader, churn, `data_path`, `visibility`, `lights` and `lod` tests. CI runs the `lod` tests there too.

**Checks run, Linux container.** `fmt`; Clippy with `-D warnings`, all targets and features, and per feature with cargo-hack; 281 tests
with doctests, 0 failed; 276 without wgpu; the core and picture tests through wgpu; 281 on 1.88; rustdoc; cargo-deny; the audit with the
unsafe baseline; `tools/shaders.py check --spirv-val`; the slangc tests; every example on Null; no `wgpu` in the default dependency tree. All pass.
The new test of the picks failed through wgpu at first: it expected a capture to be read before the last pick. The test was wrong, not the renderer.

**Gaps.**
- No real GPU, no Windows and no WARP in the container. The CI workflow has not run: it starts for pull requests and `main` only.
- Whether 16 square pixels for a triangle look right in motion, and whether the dither shows, needs a screen and an eye.
- The cost of 24 more pipelines at startup on a real driver is not measured.
- Levels are chosen on one thread for each view. From some 50,000 visible objects with levels on that is a millisecond.
- A camera that jumps fades the objects that it saw before and after the jump. There is no signal for a cut yet (#49).

**Questions for the owner.** The conservative answer was taken for each.
- Is the default of 16 square pixels for a triangle right? Proposal: decide on `lod_far` and `parade` on the GTX 650; smaller keeps more detail.
- Is 0.25 s of fade right? Proposal: yes, 0 for the `Low` tier if the double drawing shows in the times.
- Should pipelines for fades be made only when the first mesh with levels arrives? It would spare programs without levels the startup time and
  cost the others a pause at that moment. Proposal: leave it, unless the renderer takes more than 0.1 s longer to start on the GTX 650.
- Should a camera get a signal for a cut? Proposal: with motion vectors (#49), which need the same one.

#### M3c acceptance on Windows — 2026-12-24

GTX 650, 8 logical cores, Windows 10, `3946a98` against `cb6c239`. The coordinator read the selection, the lists, the fade, the picks
and the shaders, skimmed the tests, and found no error.

**Pictures**, native: `pass_images`, `ui_path`, `views_pick --lockstep` and nine scenes of `frame_budget`, byte for byte.

| Compared | Files | Differ |
|---|---:|---|
| Baseline and the end with `--no-lod` | 414 | 0, and no line of the picks is lost |
| Baseline and the end | 414 | `parade` alone, which is meant to |
| The end: prepass automatic, on and off; native and wgpu | 430 of each | 0 |

`pass_images` with the outlined models at 1920 by 1080, which failed in the acceptance of M3b, works.

**`parade`**, 6,000 teapots and Suzannes, native, medians in ms, two runs:

| | Triangles | GPU | Frame to frame | CPU `render()` |
|---|---:|---:|---:|---:|
| 1920 by 1080, `--no-lod` | 34.3 M | 86.9 | 81 | 0.52 |
| **1920 by 1080, levels** | 2.1 M | **7.0** | 6.5 | 0.44 |
| 1280 by 720, `--no-lod` | 34.3 M | 85.7 | 80 | 0.43 to 0.50 |
| **1280 by 720, levels** | 1.9 M | **5.2** | 4.8 | 0.42 |

**The other 22 scenes** have no levels and cost what they did: GPU times are within 0.02 ms of the baseline or up to 2% shorter, CPU times within
0.05 ms. In one run at 1920 by 1080 the CPU times of several scenes were higher, up to 1.24 instead of 0.57 ms in `city`: other
programs were in use then. The run before it and both at 1280 by 720 do not show it.

**Selection alone**, Null: culling of `parade` takes 0.27 instead of 0.12 ms, and 2.6 instead of 0.77 ms with 60,000 objects, on any number of
workers.

**Startup**: a renderer is created in 159 instead of 123 ms, the first of a process in 229 instead of 193. That is under the 0.1 s of the
review's question, so the pipelines of the fades stay as they are.

**How the levels look.** In `lod_far` no level can be told from the next. In `parade` at 1280 by 720 the teapots look the same. Suzannes some 40 pixels
wide have lost their eyes and have edges when the picture is enlarged three times; at its true size it takes a comparison to see it. The dither of a fade shows in a still, enlarged picture, for the quarter of a
second it lasts. It was judged in still pictures only, not in motion on a screen.

**Validation and tests.** Synchronization validation has no message for `pass_images`, `views_pick` and all scenes of `frame_budget`, each with
and without the prepass and with `--no-lod`, for `ui_path`, `shared_device` and `custom_shader`, and for the `lod`, `visibility`, `data_path`,
`churn` and `lights` tests. The workspace tests on native: 280 passed, 0 failed, 5 ignored.

**The review's questions, the coordinator's proposals** until the owner decides otherwise: 16 square pixels for a triangle stay the default for levels
without a size of their own; levels made by `pragma_assets_mesh` bring sizes that follow from their error. The fade stays at 0.25 s.

**CI.** The reference scenes have a job of their own, only pushes to main write build caches, and a new push ends the run before.

**Not done:** a real window, for the engine's first use.

#### M3c acceptance on the GTX 650: commands

PowerShell, from the root of a clean clone. The first part builds every step, the second compares the pictures, the third
measures; close other programs that draw.

```powershell
git fetch origin codex/renderer-m3c-lod
$steps = [ordered]@{ base = "3946a98"; end = "origin/codex/renderer-m3c-lod" }
foreach ($s in $steps.Keys) {
  git switch --detach $steps[$s]
  cargo build --release -p pragma_renderer --all-features --examples
  New-Item -ItemType Directory -Force target\steps\$s | Out-Null
  Copy-Item target\release\examples\*.exe target\steps\$s
}

# Pictures: the end against the baseline, then the prepass modes, native and wgpu.
$scenes = "world", "overview", "fleets", "yard", "lamps", "city", "convoy", "statues", "parade"
function Pictures($step, $name, $more) {
  $b = "target\steps\$step"; $o = "target/m3c/$name"
  & $b\pass_images.exe --adapter any --out $o/passes @more | Out-Null
  & $b\ui_path.exe --adapter any --out $o/ui | Out-Null
  & $b\views_pick.exe --adapter any --lockstep --out $o/views @more | Out-Null
  foreach ($scene in $scenes) { & $b\frame_budget.exe --adapter any --scene $scene --out $o/scenes @more | Out-Null }
}
# Files that only $b has are new pictures; its picks have lines for them too.
function Same($a, $b) {
  $root = (Resolve-Path target\m3c\$a).Path; $other = (Resolve-Path target\m3c\$b).Path
  $files = @(Get-ChildItem -Recurse -File $root)
  $bad = @($files | Where-Object {
    $twin = $_.FullName.Replace($root, $other)
    if (-not (Test-Path $twin)) { $true }
    elseif ($_.Name -eq "picks.txt") {
      $lines = Get-Content $twin
      @(Get-Content $_.FullName | Where-Object { $lines -cnotcontains $_ }).Count -gt 0
    }
    else { (Get-FileHash $_.FullName).Hash -ne (Get-FileHash $twin).Hash } })
  "$a and ${b}: $($files.Count) files, $($bad.Count) differ"; $bad.Name
}
Pictures "base" "base" @()
Pictures "end" "nolod" @("--no-lod")
Pictures "end" "lod" @()
Pictures "end" "off" @("--no-prepass")
Pictures "end" "on" @("--prepass")
Pictures "end" "wgpu" @("--provider", "wgpu")
Same "base" "nolod"
Same "base" "lod"   # Only `parade` may differ: it is the scene with levels.
Same "lod" "off"; Same "lod" "on"; Same "lod" "wgpu"
# How much levels change `parade`, and by how much native and wgpu differ, if they do.
python tools/compare_passes.py target/m3c/base/scenes target/m3c/lod/scenes
python tools/compare_passes.py target/m3c/wgpu/passes target/m3c/lod/passes
# To look at: lod_levels*, lod_fade*, lod_far* in target\m3c\lod\passes, and the picks that failed at this size.
target\steps\end\pass_images.exe --adapter any --size 1920x1080 --only models --out target/m3c/large
target\steps\end\pass_images.exe --adapter any --size 1920x1080 --only lod_ --out target/m3c/large_lod

# Times, twice, so that no step always runs on a cold or warm card.
$runs = [ordered]@{
  base = @("base"); nolod = @("end", "--no-lod"); lod = @("end")
  off = @("end", "--no-prepass"); on = @("end", "--prepass")
}
foreach ($run in 1, 2) { foreach ($size in "1920x1080", "1280x720") { foreach ($r in $runs.Keys) {
  $exe, $more = $runs[$r]; $more = @($more | Where-Object { $_ })
  & target\steps\$exe\frame_budget.exe --adapter any --size $size @more > target\m3c\budget.$size.$r.$run.txt
} } }
foreach ($size in "1920x1080", "1280x720") {
  foreach ($what in "CPU render", "of it culling", "GPU passes", "frame to frame", "triangles", "levels of detail") {
    "== $size, $what"
    Select-String $what target\m3c\budget.$size.*.txt | ForEach-Object { "$($_.Filename): $($_.Line)" }
} }
# The start of a renderer, with 24 more pipelines at the end.
foreach ($run in 1, 2, 3) { foreach ($s in "base", "end") {
  "$s $(& target\steps\$s\frame_budget.exe --adapter any --scene pipelines | Select-String 'create renderer')"
} }
# Culling alone, without a GPU.
foreach ($w in 1, 4, 8) { foreach ($s in "base", "end") { foreach ($n in 6000, 60000) {
  "$s, $w workers, $n $(& target\steps\$s\frame_budget.exe --adapter null --scene parade --objects $n --workers $w | Select-String 'of it culling')"
} } }

# With the Vulkan SDK's layer: each must end with "no message".
git switch --detach origin/codex/renderer-m3c-lod
$b = "$PWD\target\steps\end"
foreach ($more in @("--no-prepass"), @("--prepass"), @("--no-lod")) {
  python tools/validated.py -- $b\pass_images.exe --adapter any --out target/m3c/validated @more
  python tools/validated.py -- $b\views_pick.exe --adapter any --lockstep @more
  python tools/validated.py -- $b\frame_budget.exe --adapter any @more
}
python tools/validated.py -- $b\ui_path.exe --adapter any
python tools/validated.py -- $b\custom_shader.exe --adapter any
python tools/validated.py -- $b\shared_device.exe --adapter any

# Tests on the GPU.
$env:PRAGMA_RENDERER_PROVIDER = "native"
cargo test --release --workspace --all-features
Remove-Item Env:PRAGMA_RENDERER_PROVIDER
```

### M3d — Extension points

Fourth part of M3: a crate can change the light, the geometry and the look of the 3D path, and read its scene, without a
fork. No technique is added to the base. These points have nothing to do with the stages E1 to E4 of the editor.

- [x] The design with the rejected alternatives, committed before the code (DECISIONS #96 to #104)
- [x] Lighting inputs: indirect diffuse, reflections, ambient occlusion, sun shadow, with neutral fallbacks (#97, #98)
- [x] Scene geometry: one call for the depth, color and object-id passes; the built-in meshes go through it (#99, #106)
- [x] Material types with their own shading and parameters, one- and two-sided, with a stand-in until compiled (#100, #101)
- [x] Scene data: views, lists, lights, clusters and objects, in Rust and in shaders, with versioned layouts (#102)
- [x] Three sample crates and a gallery that see only the public API, in a CI job of their own (#104)
- [x] Guide [Writing an extension](extensions.md), [Scene data](scene-data.md), rustdoc with examples
- [x] Without extensions: pictures, picks, draws, uploads, bind groups and pipelines as on `main`, native and wgpu, on lavapipe
- [x] With extensions: prepass, fades, skins, views, workers, replay, recovery, limits, failures, allocations, validation, on lavapipe
- [x] The CI workflow has run
- [x] Acceptance on the GTX 650 under Windows: pictures, times, validation

#### M3d implementation review — 2026-12-24

Range `fc9af58..` the commit with this record, on `codex/renderer-m3d-extensions`. The review of the whole change was the
author's own.

| Step | Commit | Decision |
|---|---|---|
| Design | `cc14802` | #96 to #104 |
| The four points, shader modules, the tool | `b9e63b4` | #105 |
| Samples, gallery, their tests | `3f5203e` | #104 |
| Resident objects, layouts of the scene data | `55a8f0f` | #102 |
| CI | `dcaa7ee` | |
| Guide, test of the stages | `604c708`, `129389d` | #106 |
| Test of each lighting input, this record | the last | |

**Design.** A view is declared in stages, `Depth`, `Lighting`, `Opaque`, each for all features before the next, so that light can be
computed from this frame's depth. A feature asks for depth and the prepass runs. Lighting inputs are four textures that one more
variant of the lit shaders reads. A geometry provider is a feature with one `draw` for each pass, called without dynamic
dispatch. A material type is a Slang struct with one function. `SceneData` tells what each view has.

**API impact.** What users must change:
- Shaders that call `load_material` import `pragma.materials`, those that call `pull_position` import `pragma.vertices` (#105). This
  frees group 2 for shaders with resident objects.
- Every extension that imports modules of the 3D path runs `tools/shaders.py build` again.

- A type of your own that implements `Scene3dCommands` needs the new method `set_material_shading`.

Nothing else in a program's Rust source has to change. All that is new is in `CHANGELOG.md`. A `Command3d` still has 160 bytes, those
of a camera.

**Pictures**, lavapipe (LLVM 20.1.2), byte for byte, floating-point targets and picks too.

| Compared | Files | Differ |
|---|---:|---:|
| `main` and the end, native: `pass_images`, `ui_path`, `views_pick`, five scenes of `frame_budget` | 426 | 0 |
| The same through wgpu | 426 | 0 |
| `pass_images` with the prepass in every view, and in none | 137 of each | 0 |
| The gallery, native and wgpu, 960 by 540 | 6 | 0 |

**Work for programs without extensions.** On Null, all 23 scenes of `frame_budget` have the same draws, triangles, uploads, bind groups and
buffers. `Scene3d` with `DebugLines` registers 63 pipelines, as before. The allocation tests are unchanged and pass.

| Without extensions | `main` | The end |
|---|---:|---:|
| `render()`, sum of 23 scenes on Null, one worker, best of 9, ms | 22.96 and 23.03 | 23.17 |
| the same, median of 9 | 24.74 and 25.85 | 24.86 |
| of it culling, best of 9 | 3.70 and 3.62 | 3.68 |
| Creating a renderer on lavapipe, median of 4, ms | 300 | 314 |

`main` was measured twice in turn with the end, to show the noise. The start-up times spread from 296 to 339 ms.

**What each sample costs**, Null, one view, counts of a frame at rest.

| Scene | Passes | Draws | Bind groups | Buffers |
|---|---:|---:|---:|---:|
| `plain` | 3 | 6 | 6 | 3 |
| `idle`: all three added, nothing used | 3 | 6 | 6 | 3 |
| `toon` | 3 | 9 | 8 | 4 |
| `sdf` | 4 | 6 | 10 | 5 |
| `bounce`, which asks for the prepass | 5 | 6 | 15 | 6 |
| `all` | 7 | 9 | 25 | 12 |

Every scene uploads 208 bytes. The draws of the shapes are not in the counter, which counts what `Scene3d` draws.
GPU times of lavapipe say nothing here and were not taken.

**Pipelines of extensions.** A material type has 32, compiled in the background by `prewarm`; a scene with lighting inputs has
twice the lit pipelines of its types and of its own.

**What small cards have.** A lit fragment shader uses 4 storage buffers, 1 sampled texture and 1 sampler; with lighting inputs 5 and 2. All
four groups that Vulkan guarantees are in use. Kepler has far more of each. The least device the renderer accepts has no room for the inputs:
it draws without them and warns. No descriptor indexing and no indirect draws.

**Can a built-in technique be replaced?** The sky can (#103): a camera with a background color, and a feature that draws in `Opaque`;
`IndirectDiffuse` and `Reflections` with alpha 1 replace its light. **Missing** for others: the shading of the sun and
of the lamps cannot be turned off one by one. Nothing was built for it.

**Kept or dropped.**
- **Dropped**: empty passes of an idle provider. They cost two passes for each view, so `is_empty` leaves them out.
- **Dropped**: material bindings in `pragma.draw3d`. The samples showed that they took group 2 from everybody (#105).
- **Not built**: `SceneNormals`. `pragma.screen` gives flat normals from depth; smooth ones will be asked for as depth is (#40).
- **Not built**: alpha test, blending, moved vertices and more textures for material types. They are M5's.

**Where the rest will attach.** None of it is built.

| Later | Where |
|---|---|
| GPU occlusion culling (#50) | between `Depth` and `Opaque`; it may shorten what is drawn, and `SceneView::objects` stays an upper bound |
| Shadows (M5) | a new `GeometryPassKind` with the shadow map's view; a stage before `Lighting` |
| Motion vectors (#49) | a new `GeometryPassKind`; `SceneMotion` is asked for |
| `SceneNormals` (#40) | written by the prepass when asked for; `GeometryPass` says so |
| Transparent surfaces (M5) | a stage after `Opaque`; they cannot read the lighting inputs, which know one surface for each pixel |
| Water, vegetation, terrain | `SceneGeometry`, or material types once vertices can move |
| Probes, SSAO of the base | the variant with inputs, or the clusters |

**For `pragma.component-rhi`.** Nothing was missing for this milestone. Later: indirect draws (#50) and render passes that can be joined, so that each
provider's pass is free on tile-based GPUs.

**Tests.** New in `samples/gallery/tests`, on Null and native lavapipe: each extension shows and is picked, and all three together; idle ones cost nothing;
prepass off and on, by day and night, during fades and with skins; three views, one of them orthographic; 1, 2 and 4 workers, waiting or not;
after a lost device; each lighting input with its neutral value and with others; debug views; a replay; the smallest device; too many patches; failures in each step of a provider; a new
type before its pipelines; allocations; a compute shader that reads boxes, ids and lights. In the crates: the order of stages and asks; the
documented layouts against the compiled shaders and the version.

**Validation.** Khronos layer with synchronization checks on native lavapipe, no message: the gallery with every picture and its tests,
`pass_images` with the prepass automatic and on, `views_pick` with diagnostics, `ui_path`, `custom_shader`, `shared_device`, all scenes of
`frame_budget`, and the core, shader, churn, `data_path`, `visibility`, `lights` and `lod` tests.

**Checks run, Linux container.** `fmt`; Clippy with `-D warnings`, all targets and features, and per feature with cargo-hack; 291 tests with doctests,
0 failed, and one added since; 286 without wgpu; 291 on 1.88; the samples' tests and Clippy, and their check on 1.88; rustdoc without warnings; cargo-deny for both
workspaces; the audit; `tools/shaders.py check --spirv-val`; the slangc tests; `render_sim`; no `wgpu` in the default dependency tree. All pass.

**Gaps.**
- No real GPU, no Windows and no WARP in the container. The CI workflow has not run: it starts for pull requests and `main` only. The new job
  is expected to take 5 to 8 minutes; that is an estimate from this container.
- What the samples cost on a GPU, and how long the pipelines of a type take on a real driver, is not measured.
- Reflections, occlusion and the sun's shadow are tested with constant textures; no sample computes them.
- A provider that fails while it records costs that one frame, as every optional feature does (#15, architecture §12). Failures in
  `init`, `prepare` and `build_stage` cost none.
- The samples' bounce light is no physical one: it has patches with a radiance that somebody chose.
- A provider's shapes are culled by the provider. `LodSettings` and the counters of draws do not know them.

**Questions for the owner.** The conservative answer was taken for each.
- Should lighting inputs be on by default? Proposal: no. They double the lit pipelines, and the program that adds such a feature knows it.
- Should providers draw inside the scene's own passes, to save a pass on tile-based GPUs? Proposal: not before such a GPU is a target; a failing
  provider would then take the scene's pass along.
- Should a type's pipelines be compiled without a call to `prewarm`, when the first material uses it? Proposal: leave it to the program, which knows when
  it is loading; look again when the engine has materials of its own.
- Are eight rows of parameters enough? Proposal: yes until a type needs more; a slot has no room for more, so it would then take two.
- Should `samples/` be published? Proposal: no. They are to be read and copied.

#### M3d, after the coordinator's review of `8a09af8`

The design was accepted. Four findings, all from reading, were confirmed and are fixed:

| Finding | Fix | Test, which failed before |
|---|---|---|
| A material type without a free slot for its parameters dropped the types of all later materials for good, and was never tried again | Each is handled: first those that need no slot, then the others in the order of their ids. What finds no room keeps its look, is counted in the warning of every frame, and is tried again when a slot is free | `shadings.rs`, 512 slots |
| `screen_normal` took the background for a neighbour, and divided by zero where both were background | Only neighbours with a depth count; without one the normal is the direction to the camera, by a branch | `screen.rs`, against the same in Rust |
| A type for a material that does not exist stayed in memory | It is forgotten after the frame's commands and reported as a stale id; the material may still come later in the same frame | `shadings.rs` |
| `ShaderLibrary::check_variant` had the first line of another function's documentation | Moved back | |

Found on the way and fixed: a type that was taken away freed a slot, but an object that waited for one was not told. The other new loops were checked for
the pattern of the first finding; none has it.

The division by zero gave no wrong picture on lavapipe. The test fails there with the old shader because of steep edges, where the background was nearer
in depth than the surface.

**Found, not changed:** hiding a mesh instance on a full device frees its slot, but an instance that waits for one comes only at the next change of
another kind, such as a removal. `sync_objects` of `main` has it as well, and the lights look the same by reading. Proposal: a fix of its own, with a test,
before water or vegetation fill the slots. (Fixed for both in [Vulkan only](#vulkan-only--rhi-200-without-wgpu).)

**Checked again:** without extensions the 426 files are byte-equal to `main`, native and through wgpu, and the counters of all scenes on Null are the
same. No SPIR-V of the renderer changed, only that of the bounce light: 11 of 2,073,600 pixels of its picture differ, by at most 8 of 255, all in the row
where the floor ends against the sky. 292 tests with doctests, 287 without wgpu, 292 on 1.88; Clippy, also per feature; rustdoc; the audit; cargo-deny; `shaders.py check
--spirv-val`; the slangc tests; all tests of the samples; synchronization validation without a message for the new tests and for `bounce` and `all`.

#### M3d acceptance on the GTX 650 — 2026-12-24

GTX 650, 8 logical cores, Windows 10, `d011e05` against `fc9af58`, both without link-time optimization. The coordinator read the code, the shaders,
the samples and most of the tests; the four findings above are fixed.

**Pictures**, byte for byte: `pass_images`, `ui_path`, `views_pick --lockstep` and five scenes of `frame_budget`, 426 files, are equal to the
baseline, native and through wgpu. The six pictures of the gallery at 1920 by 1080 are equal between the two providers.

**What unused extension points cost**, 23 scenes at 1920 by 1080, two runs of each, medians. The counters are equal. GPU times are within 0.01 ms, but for the
scenes with lamps, which are longer in both runs:

| GPU passes, ms | Baseline | End |
|---|---:|---:|
| `statues` | 17.74 | 17.93 |
| `panels` | 6.12 | 6.17 |
| `lamps` | 4.84 | 4.88 |
| `lampviews` | 6.84 | 6.88 |
| `convoy` | 4.34 | 4.37 |
| `city` | 4.47 | 4.50 |

That is 0.6 to 1.1%, more than the runs vary. The likely cause is the shader of the lamps, whose code now goes through the generic material; it was not looked into. CPU
times are within 0.09 ms. A renderer is created in 169 ms, before and after.

**What the samples cost**, the gallery at 1920 by 1080, medians in ms:

| | GPU passes | CPU `render()` |
|---|---:|---:|
| `plain` | 2.07 | 0.18 |
| `idle`: all three, nothing to do | 2.07 | 0.20 |
| `toon` | 2.09 | 0.19 |
| `sdf` | 2.68 | 0.21 |
| `bounce`, with a depth prepass | 4.23 | 0.24 |
| `all` | 5.34 | 0.31 |
| `all_night`, with lamps | 11.48 | 0.35 |

**Validation and tests.** Synchronization validation has no message for the gallery, `pass_images` and `views_pick`. The samples' tests on native: 20 passed, 0 failed.

**CI**: all jobs passed at `d011e05`; the longest took 5m41s.

**Not done:** the workspace tests of the renderer on this GPU, which ran on lavapipe only; a real window.

#### M3d acceptance on the GTX 650: commands

PowerShell, from the root of a clean clone. It is meant to take about 20 minutes, most of it for the two builds; that is an
estimate. Close other programs that draw.

```powershell
git fetch origin codex/renderer-m3d-extensions
# Both steps alike, and faster to build.
$env:CARGO_PROFILE_RELEASE_LTO = "off"; $env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS = "16"
$steps = [ordered]@{ base = "fc9af58"; end = "origin/codex/renderer-m3d-extensions" }
foreach ($s in $steps.Keys) {
  git switch --detach $steps[$s]
  cargo build --release -p pragma_renderer --all-features --examples
  New-Item -ItemType Directory -Force target\steps\$s | Out-Null
  Copy-Item target\release\examples\*.exe target\steps\$s
}
cargo build --release --manifest-path samples/Cargo.toml --target-dir target/samples -p gallery --features wgpu
$gallery = "target\samples\release\gallery.exe"

# 1. Pictures of programs without extensions: the end against `main`, native and wgpu.
function Pictures($step, $name, $more) {
  $b = "target\steps\$step"; $o = "target/m3d/$name"
  & $b\pass_images.exe --adapter any --out $o/passes @more | Out-Null
  & $b\ui_path.exe --adapter any --out $o/ui @more | Out-Null
  & $b\views_pick.exe --adapter any --lockstep --out $o/views @more | Out-Null
  foreach ($scene in "world", "yard", "lamps", "statues", "parade") {
    & $b\frame_budget.exe --adapter any --batches 60 --scene $scene --out $o/scenes @more | Out-Null
  }
}
function Same($a, $b) {
  $root = (Resolve-Path target\m3d\$a).Path; $other = (Resolve-Path target\m3d\$b).Path
  $files = @(Get-ChildItem -Recurse -File $root)
  $bad = @($files | Where-Object {
    $twin = $_.FullName.Replace($root, $other)
    -not (Test-Path $twin) -or (Get-FileHash $_.FullName).Hash -ne (Get-FileHash $twin).Hash })
  "$a and ${b}: $($files.Count) files, $($bad.Count) differ"; $bad.Name
}
foreach ($s in "base", "end") {
  Pictures $s "$s.native" @()
  Pictures $s "$s.wgpu" @("--provider", "wgpu")
}
Same "base.native" "end.native"; Same "base.wgpu" "end.wgpu"

# 2. The samples at 1920 by 1080. To look at: toon, sdf, bounce, all, all_night in target\m3d\gallery.native.
& $gallery --adapter any --out target/m3d/gallery.native
& $gallery --adapter any --provider wgpu --out target/m3d/gallery.wgpu
Same "gallery.native" "gallery.wgpu"

# 3. What unused extension points cost: all scenes, `main` and the end in turn.
foreach ($run in 1, 2) { foreach ($s in "base", "end") {
  & target\steps\$s\frame_budget.exe --adapter any --size 1920x1080 > target\m3d\budget.$s.$run.txt
} }
foreach ($what in "CPU render", "GPU passes", "frame to frame", "bind groups", "passes, ") {
  "== $what"
  Select-String $what target\m3d\budget.*.txt | Sort-Object { ($_.Line -split "\s+")[0] } | ForEach-Object { "$($_.Filename): $($_.Line)" }
}
foreach ($run in 1, 2, 3) { foreach ($s in "base", "end") {
  "$s $(& target\steps\$s\frame_budget.exe --adapter any --scene pipelines | Select-String 'create renderer')"
} }

# 4. What each sample costs: `plain` has none, `idle` has all three and uses none, the others are named after theirs.
foreach ($run in 1, 2) {
  & $gallery --adapter any --measure > target\m3d\samples.$run.txt
  Select-String "CPU render", "GPU passes", "frame to frame", "passes, " target\m3d\samples.$run.txt | ForEach-Object Line
}

# 5. With the Vulkan SDK's layer: each must end with "no message".
python tools/validated.py -- $gallery --adapter any
python tools/validated.py -- target\steps\end\pass_images.exe --adapter any --out target/m3d/validated
python tools/validated.py -- target\steps\end\views_pick.exe --adapter any --lockstep

# 6. The samples' tests on the GPU.
$env:PRAGMA_RENDERER_PROVIDER = "native"
cargo test --release --manifest-path samples/Cargo.toml --target-dir target/samples
Remove-Item Env:PRAGMA_RENDERER_PROVIDER, Env:CARGO_PROFILE_RELEASE_LTO, Env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS
```

### Vulkan only — RHI 2.0.0 without wgpu

#### Vulkan only: implementation review — 2026-12-25

Range: `a8bd2b7..codex/renderer-vulkan-only`. Decisions #107 to #110. The coordinator accepted `b7efdcc` by reading and asked for two additions, which are in: the same fix for
lights, and a CI job that draws on Windows. The GTX 650 run is below.

- [x] `pragma_rhi` 2.0.0 at `99f00d2` in the manifest and both lock files; no feature `wgpu`, no `--provider`
- [x] No wgpu, Direct3D 12 or `gpu-allocator` in a lock file, checked by the audit
- [x] Expected results in place of the comparison with wgpu
- [x] UI pages survive a device that is lost while they are uploaded
- [x] An instance or a light that waits for room gets the place of one that goes
- [x] CI draws on Windows with lavapipe
- [x] The run on the GTX 650 (results and commands below)

**API impact.** Breaking for whoever names the feature `wgpu`, `Provider::Wgpu` or `Backends::DX12`; the changelog says how to move. No type or function of
the renderer changed. The Slang sources still have comments that name WARP, FXC and naga: they are part of the shader hashes, and history.

**What replaces each removed check.**

| Removed | What checks it now |
|---|---|
| `pass_images`: native against wgpu, 137 files byte for byte | `tests/expected`: the 76 displayed pictures as means of 8 by 8 texels, within 1 step of 255, and the picks exactly. **Not replaced:** a single wrong texel of low contrast; the HDR targets on their own, which count only through the displayed pictures |
| `ui_path` and `views_pick`: the lines of each frame, native against wgpu | `tests/expected`: passes, draws, picks and selection of every frame exactly, and 14 pictures within 4 steps. **Not replaced:** capture and pixel hashes between two runs. In one run they are still compared between 1 and 4 workers |
| `gpu-media` on lavapipe through wgpu | The job `native` runs the same programs under synchronization validation, and makes the videos |
| `gpu-media` on WARP (Direct3D 12, FXC) | Drawing on Windows: the job `windows-pictures`, `pass_images` and `ui_path` on native Vulkan with lavapipe against `tests/expected`. **Not replaced:** Direct3D 12 and FXC, whose API is gone, and `views_pick` on Windows. The job has no validation layer; `native` has it on Linux |
| `media`: the videos of all jobs in one artifact | The artifact `renderer-native-lavapipe` has them |
| `without-wgpu`: a build and the tests without the feature | `[graph]` in `layers.toml`: wgpu cannot be in a lock file. The tests with default features are in the job `features` |
| Tests through wgpu (`PRAGMA_RENDERER_PROVIDER=wgpu`) | **Nothing**, and nothing is lost but the second provider: the same tests run on native lavapipe and on Null. `PRAGMA_RENDERER_GPU=required` fails them without a GPU |

**Tolerance**, measured: the same build on two versions of Mesa (LLVM 20 here, LLVM 22 on the runner) differs in 110 of 137 files, in single texels by up to
12 steps and in the grid at the horizon by 57. The means of the blocks differ by at most 1 in the passes, 3 in `ui_path` and 1 in `views_pick`. A
picture that is moved by one
texel fails. On Windows lavapipe runs without AVX and `ui_path` differs by up to 33 where the UI is stretched, so it has a set of its own there, from which it
differs by at most 1 (decision #110). `passes` differs by at most 1 there too. No tolerance was widened.

**CI time**, in seconds. Runners differ a lot: `windows-latest` took 221 to 364 for the same steps in nine runs before this branch.

| | `a8bd2b7` | Four runs of this branch | The last one, `f405030` |
|---|---:|---:|---:|
| Longest job | 380; 341 to 439 in the runs before, and 1,074 once | 361 to 415 | 415, `windows-latest` |
| All jobs together | 2,438 | 1,682 to 1,998 | 1,900 |
| `native` | 234 | 270 to 385 | 270 |
| `windows-pictures` | | 166 and 174 | 174 |
| `features` | 37 | 88 to 151 | 113 |

`native` has the pictures, the videos and the comparison now. It came to 385 once, so the three variants of `pass_images` run side by side since `f405030`: 35 instead of 63 to 85, with the
same checks. `features` has the tests with default features. The steps of `windows-latest` did not change.

**The bugs.** The reports were right, and lights had the second bug as well.

| Bug | Cause | Test, which failed before |
|---|---|---|
| UI pages were lost for good with the device | `apply_pages` took the commands out of the queue, returned at the first error, and wrote the mirror after the upload | `ui_recovery.rs`: update, create, recreate, free, a page that is too large and a region that does not fit, in the frame that loses the device. The picture and the hash are those of a run without a loss |
| A waiting instance did not get the place of a hidden one | `sync_objects` counted the slots that were given back in its own frame as seen | `data_path.rs`, 512 slots and 515 instances: hidden, hidden while waiting, refused for its position, shown again |
| A waiting light did not get the place of one that went dark | `Lights::sync` counted the freed slots as seen in the same way | `lights.rs`, 512 slots and 515 lights: dark, lit again, refused, removed; light that waits before and after it in the order of ids |

A steady frame does one comparison more and uploads the same 208 bytes. The tests of `alloc.rs` pass.

**Pictures and counts against `a8bd2b7`**, native lavapipe, byte for byte, with both fixes: 462 files of `pass_images`, `ui_path`, `views_pick` with
`--lockstep` and with diagnostics,
`custom_shader` and `shared_device`, the six pictures of the samples at 960 by 540, 34 files of the models and levels at 1920 by 1080 and the scenes
`statues` and `parade`: 0 differ. The lines of all 270 frames are equal, hashes and
picks too. No hash or picture changed, so there is none to explain. After the
fix for lights the scenes with lights were compared again: the 137 files of `pass_images` and `lamps`, `city`, `convoy`, `panels`, `lampviews` and `statues` with 300 objects, 0 differ.

**Times on Null**, 4 shared cores, two alternating runs of 23 scenes, both built alike: the medians of `render()` add up to 18.88 and 18.73 ms at
`a8bd2b7` and to 18.96 and 18.99 at the end,
those of culling to 1.51 and 1.51, and 1.53 and 1.53. That is within what runs vary. All counters are equal. After the fix for lights, five scenes with lights: 4.63 and 4.68 ms at `a8bd2b7`, 4.64 and 4.90 at the end, the lights in
it 0.71 and 0.72, and 0.70 and 0.78; equal counters.

**Checks run.** In CI, at `f405030`; the commit after it changes text and the CI trigger. On Linux and Windows: formatting; Clippy
with `-D warnings`, all targets and features; 295 tests with doctests, 0 failed, on Null; rustdoc; every example on Null. On Windows with lavapipe: `pass_images` and `ui_path`. On Linux: Clippy per feature
with cargo-hack; the tests with default features; the tests on 1.88; cargo-deny and the audit for both lock files; `shaders.py verify` and `check
--spirv-val`; the slangc tests; the samples. On lavapipe with synchronization validation, no message: the core, `shaders`, `churn`, `data_path`,
`ui_recovery`, `visibility`, `lights` and `lod` tests, `pass_images` with the prepass automatic, on and off, `ui_path`, `views_pick`, `custom_shader`,
`shared_device`, all scenes of `frame_budget` and the gallery. `pass_images` with minimum limits gives the same pictures.

**Gaps.**
- The session had no real GPU; the coordinator's run is below. On Windows in CI only lavapipe drew, without AVX, without the validation layer and without a window.
- The expected results are those of lavapipe. They say nothing about a driver of a GPU.
- `tests/expected` does not have the pictures of the samples or of `frame_budget`; they were compared by hand.
- The PowerShell commands below were not run: there is no PowerShell in the container. The programs and flags in them were, on Linux.

**Open question.**
- `pragma_rhi` comes from git until 2.0.0 is on crates.io (#65).

#### Vulkan only: accepted on the GTX 650 — 2026-12-25

Windows 10, driver 475.14, `d6e0bcb` against `a8bd2b7`, both built alike, by the coordinator, who also read the change.

- **Pictures:** 37 files at 1920 by 1080 with the teapot and Suzanne (`models`, `lod`, `statues`, `parade`), 0 differ.
- **Times** of 23 scenes, the faster of two alternating runs: the medians of the GPU passes add up to 84.227 and 84.224 ms, those of `render()` to
  18.563 and 18.530 ms. On the GPU no scene moved by more than 0.2 %. On the CPU `crowd` took 3.2 % longer (1.526 and 1.575 ms), the others at most 0.5 %.
- **Tests** on the GPU: 290 passed, 0 failed.
- **A lost device** under synchronization validation: `shared_device`, and the tests `ui_recovery`, `churn`, `data_path` and `lights`, without a message.

#### Vulkan only on the GTX 650: commands

PowerShell, from the root of a clean clone, with Python and the Vulkan SDK. It is meant to take about 10 minutes after the build; that is an estimate.
Close other programs that draw.

```powershell
git fetch origin codex/renderer-vulkan-only
# Both steps alike, and faster to build. The end is built last: the tests below use it.
$env:CARGO_PROFILE_RELEASE_LTO = "off"; $env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS = "16"
$steps = [ordered]@{ base = "a8bd2b7"; end = "origin/codex/renderer-vulkan-only" }
foreach ($s in $steps.Keys) {
  git switch --detach $steps[$s]
  cargo build --release -p pragma_renderer --examples
  New-Item -ItemType Directory -Force target\steps\$s, target\vk | Out-Null
  Copy-Item target\release\examples\*.exe target\steps\$s
}
$env:PRAGMA_RENDERER_GPU = "required"   # Without a GPU the tests fail.
cargo test --release --workspace --no-run

# 1. The teapot and Suzanne at 1920 by 1080: 0 files may differ. To look at: models*, lod_far*.
foreach ($s in "base", "end") {
  foreach ($only in "models", "lod") { & target\steps\$s\pass_images.exe --adapter any --size 1920x1080 --only $only --out target/vk/$s | Out-Null }
  foreach ($scene in "statues", "parade") { & target\steps\$s\frame_budget.exe --adapter any --size 1920x1080 --scene $scene --out target/vk/$s | Out-Null }
}
$files = @(Get-ChildItem -File target\vk\base)
$bad = @($files | Where-Object { (Get-FileHash $_.FullName).Hash -ne (Get-FileHash "target\vk\end\$($_.Name)").Hash })
"$($files.Count) files, $($bad.Count) differ"; $bad.Name

# 2. Times of all scenes, in turn.
foreach ($run in 1, 2) { foreach ($s in "base", "end") {
  & target\steps\$s\frame_budget.exe --adapter any --size 1920x1080 > target\vk\budget.$s.$run.txt
} }
foreach ($what in "CPU render", "GPU passes", "create renderer") {
  "== $what"
  Select-String $what target\vk\budget.*.txt | Sort-Object { ($_.Line -split "\s+")[0] } | ForEach-Object { "$($_.Filename): $($_.Line)" }
}

# 3. The tests on the GPU.
cargo test --release --workspace

# 4. A lost device, with the layer: each must end with "no message".
python tools/validated.py -- target\steps\end\shared_device.exe --adapter any
python tools/validated.py -- cargo test --release -p pragma_renderer --test ui_recovery --test churn --test data_path --test lights -- --nocapture --test-threads 1
Remove-Item Env:PRAGMA_RENDERER_GPU, Env:CARGO_PROFILE_RELEASE_LTO, Env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS
```

### M3e — From light to the screen

Fifth part of M3: scene color that holds any light, exposure as on a camera, tone curves, and height fog. Automatic exposure,
bloom, shadows, anti-aliasing, resolution scaling, PBR tiers, image-based light and grading are not in it.

- [x] The design with the rejected alternatives, committed before the code (DECISIONS #111 to #114)
- [x] HDR `SceneColor` for every 3D view, on surfaces and render textures, with a pre-exposure that keeps any light in range that the camera is set for, tested from 1e-6 to 4e8 nits (#111)
- [x] Lux, lumens and nits; EV100, a physical camera, compensation (#112)
- [x] Tone curves for each view: none, Reinhard, ACES, AgX, in the fullscreen pass that was there; sRGB encoded once; dithering (#113)
- [x] Exponential height fog, exact far from the origin and in spatial frames, on surfaces, sky, clear colors and extensions (#114)
- [x] Without a curve and fog the pictures and picks of `main`, byte for byte, on lavapipe
- [x] Tests for all of it, which fail when the feature is taken out; validation, limits, workers, replay, lost devices, on lavapipe
- [x] Migration notes, guide for extensions, architecture, scene data version 2
- [x] The CI workflow has run on this change: with every later run, as that of M3h
- [x] Acceptance on the GTX 650 under Windows: pictures, times, validation

#### M3e implementation review — 2026-12-25

Range `6bd7baa..` the commit with this record, on `codex/renderer-m3e-hdr`. The review of the whole change was the author's own.

| Step | Commit | Decision |
|---|---|---|
| Design | the first | #111 to #114 |
| `#[inline]` for `ByteWriter` | `a63d8c0` | |
| Output pass, pre-exposure in the core | `d3b12b7` | #111, #113 |
| Cameras, units in the shaders, fog | `c8f3172` | #111 to #114 |
| New pictures, options of `frame_budget` | `7e82fe2` | |
| Tests | `01b00ec`, `d941753`, `31c0db7`, `c2defe4` | |
| Documents, this record | the last | |

**What `main` had already.** Scene color was `Rgba16Float`, lights were in lux and lumens, emission and sky in nits, `Exposure::Ev100` was there, and an output pass
clamped the result. Missing were the range (nits above 65,504 were cut; `display_referred` overflowed from EV 15.7 on), the curves, the physical camera and
the encoding for surfaces without sRGB, which was a bug. So scenes keep their numbers, and what changes for users is the default curve.

**API impact.** `CHANGELOG.md` has the notes for `pragma.engine`, `pragma.component-editor` and `pragma.component-ui`. In short: `Camera` and `Environment` have
new fields, a `Camera` has `AgX` by default, `Tonemapping::None` is the old picture, and shaders of extensions are built again.
`pragma.engine` at `33eb772` was built against this branch in a scratch copy, together with the editor and UI components it pins: it compiles without a change,
and the tests of its `pragma_engine_renderer` pass.

**Pictures against `main`**, lavapipe (LLVM 20.1.2), byte for byte, with `Tonemapping::None` and no fog:

| Compared | Displayed pictures and hashes | Linear captures |
|---|---|---|
| `pass_images`, 137 files, `picks.txt` | equal | 9 of 60 differ |
| the models at 1920 by 1080 | equal | 2 of 6 differ |
| the gallery, 6 pictures; `ui_path`; `views_pick --lockstep` | equal | |

The captures differ in 1 to 401 texels of a picture, all of them nearly black: lines in the wireframe views and single channels. What was stored as nits is now
stored as light on the display, where the smallest steps of a half float are 2^-24 of white, and these texels are at that end. No displayed pixel can show it.

**Expected pictures.** `tests/expected/passes` has 18 pictures more; the 76 from before are unchanged. The models by day and at night with every curve, with and without
fog, `models_bright` (100,000 lux at f/11 and 1/125 s), `models_dark` (one lamp of 400 lm at f/1.4, 1/15 s, ISO 1600), `models_fog_color`, and `models_views`:
four views with other curves, exposures and fog. All of them are equal on 1 and 4 workers, and with the least limits. To look at them:
`cargo run --release -p pragma_renderer --example pass_images -- --adapter any --size 1920x1080 --only models --out target/m3e`.

**Which curve is the default.** AgX. By day the four differ little. At night `None` cuts lamps and highlights on metal off to flat patches; ACES darkens shadows and makes the red
of the checkered teapot and the blue glaze stronger than the material; Reinhard is gray and never reaches white; AgX keeps the hues, and lights go to white.

**Times.** lavapipe on 4 cores, 1280 by 720, medians of 4 runs in turns, in ms, with the range of the runs. It is a software rasterizer: the
share of a cost says something, the milliseconds do not.

| `GPU passes` | `lamps` | `panels` |
|---|---:|---:|
| `main` | 59.9 (56.4 to 60.4) | 85.3 (84.6 to 86.3) |
| No curve, no fog | 59.4 (58.9 to 60.3) | 86.9 (83.0 to 88.1) |
| Reinhard | 61.1 (58.1 to 61.5) | 87.5 (85.8 to 88.6) |
| ACES | 61.5 (60.2 to 62.4) | 87.4 (86.6 to 90.4) |
| AgX | 63.0 (61.6 to 64.0) | 89.0 (86.0 to 91.6) |
| Fog, no curve | 61.0 (57.8 to 63.0) | 86.9 (85.8 to 87.4) |

Neutral settings cannot be told from `main`. AgX, the dearest, takes 2 to 4 ms, 2 to 5% of these frames; fog up to 1.6 ms.
CPU `render()` on Null, eight scenes in two series of 7 and 5 rounds: the end is between 0.07 ms faster and 0.16 ms slower than `main`. The largest differences are in `still` and `batches`, change
sign between the series, and are gone with fog and AgX in the same program, so they are taken for noise, not measured to be zero. Each view uploads 32 bytes more. A frame allocates the same as before.
`#[inline]` on `ByteWriter`: `render()` of a UI of 20,000 rectangles 5.7 to 4.9 ms, with thin LTO off as in the commands below.

**Tests.** New: `output.rs` of the core draws every entry of the output pass over nine colors and compares with a second implementation of the curves, on targets with and without
sRGB: means within 0.2 of a step, and every pixel one of the values beside it. `tone.rs`: exposures of the books; a gray card from 1e-6 to 4e8 nits; all kinds of light scaled together; colors for the display and UI under every
curve; four views together and alone; render textures; captures in nits; exposures that are no numbers; 1, 2 and 4 workers, a lost device, a replay. `fog.rs`: against a numerical integral of the density
in 80 cases, at 8.6e9 metres from the origin and in a turned spatial frame; the background; lit surfaces; no difference when it is off; what cannot be drawn; extremes. The gallery: extensions in
dense fog, and the same nits at EV 15 and 9. `alloc.rs`: other exposures, curves and fog in every frame allocate nothing more.

**Taken out, one at a time**, each made at least one test fail: the dithering; the encoding in the shader; the way around the curve for display colors; the pre-exposure; the curve; the
integral over the height; the `f64` height; the fog on the background; `fogged` in the marched shapes; the pre-exposure in the bounced light.

**Validation and checks**, all in the container on lavapipe, at `c2defe4`: the only later change is this record and text in docs. Synchronization validation has no message for `pass_images`, `ui_path`, `views_pick`,
`custom_shader`, `shared_device`, the gallery's bounced light, and the GPU tests that CI runs. The workspace tests: 317 passed, 0 failed, 5 ignored. The samples' tests pass, and so do the 208 on Rust 1.88. Format, Clippy, documentation, each feature
alone, the audit, `cargo deny`, SPIR-V compiled again to the same bytes and accepted by `spirv-val`, `render_sim`.

**Gaps.**
- No real GPU and no Windows in the container. The price of the uniform branch and of the curves on Kepler is not known.
- The encoding for surfaces without sRGB is tested in the shader, not on a window: offscreen surfaces always have sRGB.
- A surface that prefers a float or HDR format is encoded as sRGB, as the UI is. HDR displays need a decision of their own.
- Compiling: the first frame of a view with a curve that no view had before makes one small pipeline on the frame thread. The output pass is not reloaded with `hot-reload`.
- Above a height times falloff of about 1e5, the logarithm of the density at the camera has steps of 1/128 and more in `f32`. There is no fog to be seen from there but on rays that go far down.
- A material type on a material that is `unlit` counts as a color for the display.
- Fog has no glow around the Sun, no largest amount and one layer. Fog on a view with a clear color draws one more triangle.

**Questions for the owner.** The conservative answer was taken for each but the first.
- Is AgX right as the default, although it changes the picture of every program that says nothing? Proposal: yes; it is what a new user expects of a modern picture, and one field brings the old one back.
- Should automatic exposure be on by default when it comes (#22)? Proposal: decide with M5's pictures; `Exposure::Auto` will need no change of what is here.
- Should the engine show fog and curves in its own components now? Proposal: yes, with the move of the pin: three fields and one.
- Should there be curves with settings (contrast, saturation), or a table for grading? Proposal: with color grading in M5, not before.

#### M3e acceptance on the GTX 650: commands

PowerShell, from the root of a clean clone. Apart from the builds, about five minutes; that is an estimate. The commands were not run on Windows. Close other programs that draw.

```powershell
git fetch origin main codex/renderer-m3e-hdr
$env:CARGO_PROFILE_RELEASE_LTO = "off"; $env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS = "16"
$steps = [ordered]@{ base = "6bd7baaa5d5441f9809f7da2988941c359704501"; end = "origin/codex/renderer-m3e-hdr" }
foreach ($s in $steps.Keys) {
  git switch --detach $steps[$s]
  cargo build --release -p pragma_renderer --all-features --examples
  New-Item -ItemType Directory -Force target\m3e\bin.$s | Out-Null
  Copy-Item target\release\examples\*.exe target\m3e\bin.$s
}
```

```powershell
# 1. Pictures against `main` at 1920 by 1080: must say "0 differ". New ones to look at are in target\m3e\end\models.
foreach ($s in "base", "end") {
  $b = "target\m3e\bin.$s"; $o = "target/m3e/$s"
  & $b\pass_images.exe --adapter any --size 1920x1080 --out $o/models | Out-Null
  & $b\ui_path.exe --adapter any --out $o/ui | Out-Null
  & $b\views_pick.exe --adapter any --lockstep --out $o/views | Out-Null
}
$root = (Resolve-Path target\m3e\base).Path; $other = (Resolve-Path target\m3e\end).Path
$files = @(Get-ChildItem -Recurse -File $root | Where-Object { $_.Extension -in ".rgba8", ".png" })
$bad = @($files | Where-Object { (Get-FileHash $_.FullName).Hash -ne (Get-FileHash $_.FullName.Replace($root, $other)).Hash })
"$($files.Count) pictures, $($bad.Count) differ"; $bad.Name
$new = Get-Content target\m3e\end\models\picks.txt
"picks that differ: $(@(Get-Content target\m3e\base\models\picks.txt | Where-Object { $_ -notin $new }).Count)"
```

```powershell
# 2. Times in turns: `main`, neutral, each curve, fog.
$looks = [ordered]@{ main = @(); none = @(); reinhard = "--tonemap", "reinhard"; aces = "--tonemap", "aces"; agx = "--tonemap", "agx"; fog = @("--fog") }
foreach ($run in 1, 2, 3) { foreach ($scene in "still", "lamps", "panels", "statues", "lampviews") { foreach ($look in $looks.Keys) {
  $b = if ($look -eq "main") { "base" } else { "end" }; $more = $looks[$look]
  $out = & target\m3e\bin.$b\frame_budget.exe --adapter any --size 1920x1080 --scene $scene @more
  $out | Select-String "CPU render", "GPU passes" | ForEach-Object { "$look $run $($_.Line)" } | Tee-Object -Append target\m3e\times.txt
} } }
```

```powershell
# 3. With the Vulkan SDK's layer: each must end with "no message". Then the tests on the GPU.
python tools/validated.py -- target\m3e\bin.end\pass_images.exe --adapter any --out target/m3e/validated
python tools/validated.py -- target\m3e\bin.end\frame_budget.exe --adapter any --scene lamps --fog --tonemap agx
$env:PRAGMA_RENDERER_GPU = "required"
cargo test --release -p pragma_renderer_core --all-features --test output
cargo test --release -p pragma_renderer --all-features --test tone --test fog
cargo test --release --manifest-path samples/Cargo.toml -p gallery --test extensions
Remove-Item Env:PRAGMA_RENDERER_GPU, Env:CARGO_PROFILE_RELEASE_LTO, Env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS
```

#### M3e acceptance on the GTX 650 — 2026-12-26

GTX 650, Windows, 1920 by 1080; run and reported by the coordinator. **Pictures** against `main`: 360 files, 0 differ, 0 picks lost. **Times:** without a curve and fog those of `main`, at most 0.12 ms apart. AgX takes 0.54 to 0.56 ms more, ACES 0.36,
Reinhard 0.21, fog 0.35 to 0.48. **Synchronization validation:** no message.

### M3f — Several textures for each material

Sixth part of M3: normal, metallic, roughness, occlusion and emission maps for the built-in material and for material types, two
textures of a type's own, and a sampler for each material. Materials made at run time, alpha test, blending, image-based light, PBR tiers,
clearcoat, parallax, texture arrays and descriptor indexing are not in it.

- [x] The design with the rejected alternatives, committed before the code (DECISIONS #115 to #121)
- [x] Normal, metallic-roughness, occlusion and emission maps, packed as in glTF 2.0 (#115)
- [x] The same for material types, and two textures of their own (#121)
- [x] Tangents from vertices or from each pixel, against known values: mirrored and oblique coordinates, seams, skins, non-uniform scale, spatial frames, two sides (#118)
- [x] Normal maps in linear formats with two channels or more, with mips; bumps far away become roughness (#119)
- [x] A sampler for each material (#120)
- [x] Materials without maps: the pictures and picks of M3e, byte for byte, on lavapipe, in the same time (#116, #117)
- [x] Missing, loading, wrong and replaced textures, lost devices, least limits, workers, replay, allocations; validation on lavapipe
- [x] Migration notes, guide for extensions, architecture; what the import, the editor and the engine have to do is in `CHANGELOG.md`
- [x] The CI workflow has run on this change
- [x] Acceptance on the GTX 650 under Windows: pictures, times, validation

#### M3f implementation review — 2026-12-25

Range `14f0ebc..` the commit with this record, on `codex/renderer-m3f-material-maps`. The review of the whole change was the author's own.
`main` was merged in at the end; it brought plans in documents only.

| Step | Commit | Decision |
|---|---|---|
| Design | `de00fba` | #115 to #121 |
| Textures, samplers, formats, limits in the core | `f5643e1` | #117, #119, #120 |
| Shaders and pipelines | `b55cda6` | #115 to #121 |
| Tests | `3267b13`, `11fd5e9` | |
| Cloth in the samples, `maps` scenes of `pass_images` | `4f115bb`, called `x` by mistake | #121 |
| `maps` and `relief` of `frame_budget`, cloth in the gallery | `324a0b0` | |
| Documents, expected pictures | `6c272c2` | |
| A shorter hash for sets of textures | `815c18e` | |

**API impact.** `CHANGELOG.md` has the notes. In short: `MaterialDesc` has seven new fields and `MaterialShading` one, so full literals need them; a device needs
7 sampled textures for a stage, 11 with lighting inputs; `pipeline_keys` has more keys; shaders of extensions are built again. `SCENE_DATA_VERSION` stays 2: no
layout on that page has changed. The consumers were not built against this branch.

**Pictures against M3e**, lavapipe (LLVM 20.1.2): all 172 pictures of `pass_images` that M3e draws, and the picks in them, are equal byte for byte. `pragma.lit.spv` has the instructions of
before with other result numbers.

**Expected pictures.** `tests/expected/passes` has 12 more; the 94 from before are unchanged. Teapots and Suzannes in bricks, brushed metal and cloth, made in code, on
bricks to the horizon: by day and among lamps, near and far, with tangents of the vertices and of the pixels, and the views for normals, wireframe, overdraw, object ids, levels of detail
and clusters. They are equal with the least limits, on 1 and 4 workers, and with a prepass. They have no anisotropy: with it, block means of Mesa here and in CI differed by up to 14 steps,
because the newer one filters more sharply. To look at them:
`cargo run --release -p pragma_renderer --example pass_images -- --adapter any --size 1920x1080 --only maps --out target/m3f`.

**Tangents.** A bent normal on a sphere, against the exact one in each pixel, in degrees:

| Sphere | From vertices, mean | at most | From derivatives, mean | at most |
|---|---:|---:|---:|---:|
| 48 rows | 0.05 | 0.15 | 0.23 | 1.01 |
| 8 rows, as a coarse level of detail | 1.01 | 3.91 | 1.76 | 7.46 |

Vertex tangents are better and not dearer, but need an import that splits vertices; derivatives need nothing. So both stay, the vertices first. In `maps_near`
0.35% of the pixels differ by more than 8 steps between the two. Neither takes memory: the four bytes were in every vertex already.

**Highlights far away.** A bumpy metal by a lamp, at one pixel for 64 texels, against 64 samples in each pixel: off by 22% of the light with the roughness from the normals, by 144% without.
The bumps have slopes in the shape of a bell; for a map with evenly spread slopes the error is 40%, because the light model has another shape.

**Times.** lavapipe on 4 cores, 1280 by 720, `GPU passes`, medians in ms, in turns, with the range of the runs. It is a software rasterizer: the share says something, the milliseconds do not.

| Without maps | M3e | M3f |
|---|---:|---:|
| `still`, 3 runs | 20.4 (20.2 to 21.4) | 20.3 (20.2 to 21.2) |
| `lamps`, 3 runs | 48.5 (48.4 to 48.7) | 45.9 (45.7 to 47.8) |
| `panels`, 2 runs | 69.5 (67.8 to 71.1) | 68.6 (67.9 to 69.3) |
| `statues`, 2 runs | 159.9 (155.2 to 164.7) | 161.7 (161.1 to 162.3) |

| `relief`, maps fill the picture, 4 runs | Tangents from derivatives | from vertices |
|---|---:|---:|
| Base color only | 73.0 (70.6 to 73.5) | |
| And a normal map | 84.0 (82.7 to 85.7) | 81.4 (81.0 to 83.4) |
| And metallic, roughness, occlusion | 92.4 (91.5 to 104.5) | 90.9 (88.7 to 100.8) |

A normal map takes about 15% of such a frame, all of them about 27%. **Branches or variants:** a shader compiled for exactly these maps took 81.2 (79.6 to 84.1) with a normal map, where the branches took
81.4 (80.3 to 92.5), and 87.9 (87.3 to 90.6) against 87.7 (85.6 to 91.7) with all, in 3 runs. There is no difference to be seen, so there are no variants for maps.

CPU `render()` on Null, 11 runs: `still`, `batches`, `materials`, `textures` and `statues` between 0.015 ms faster and 0.012 ms slower than M3e, less than their spread.
`crowd`, where 1,000 objects move, was 0.03 ms slower in 40 runs, because each looked its batch up by a longer key. With a shorter hash it is 0.01 to 0.02 ms, 1 to 2%, inside the spread
but in the same direction in both series. `maps`, with a thousand textures more than `textures`, takes 0.82 instead of 0.74 ms.
The first frame that shows a map waits for 8 pipelines: 105 ms on lavapipe, once for each vertex layout, and nothing after `prewarm`. Creating a renderer takes as long as before.

**Tests.** `maps.rs`: normals on a leaning plane with oblique and mirrored coordinates, in four vertex layouts and three places; skins; seams; spheres; each channel against the number it stands for, by the Sun and the sky;
two channels against four; samplers; loading, missing, wrong and replaced textures; which pipelines are made; roughness far away; 1, 2 and 4 workers, a lost device, the least limits and a replay. The samples: both sides of a cloth with a normal map and a
thickness of its own, against known values. `alloc.rs`: a frame with maps and a texture that is replaced allocates the same for 600 and for 40,000 objects, but for the lists of a draw more.
The hot-reload test of `churn.rs` could not run since M3e, because it looked for a line that was gone; it runs again.

**Taken out, one at a time**, each made at least one test fail: the normal map; the roughness from it; the channel of metallic; occlusion; emission; the side of mirrored coordinates; the sign of a vertex tangent;
the skin on tangents; the matrix for normals; the check of formats; the sampler; the pipelines made at once.

**Validation and checks**, in the container on lavapipe: synchronization validation has no message for `maps.rs` and the `maps` scenes, and in CI for everything it runs. The workspace tests: 332 passed, 0 failed, 5 ignored. The samples' tests: 23 passed.
Format, Clippy, documentation, each feature alone, the audit, `cargo deny`, SPIR-V compiled again to the same bytes and accepted by `spirv-val`, `render_sim`. The tests on Rust 1.88 and on Windows ran in CI.

**Gaps.**
- No real GPU in the container. What more interpolants, branches and up to five fetches cost on Kepler is not known, nor how long its driver takes for the pipelines.
- A normal map of two channels has no roughness from its bumps. Whoever makes its mips has to put it into the roughness map.
- Material types with maps are drawn by the built-in shader until `prewarm` has their pipelines, as all types.
- `DebugView::Normals` shows the normals of the mesh for types with two sides.
- One sampler and one set of coordinates for all maps of a material; no transform of coordinates.
- Streaming mips is prepared, not built: a texture with more mips takes the place of the old one, and only bind groups are made again.
- With derivatives, coarse triangles show in shiny maps as facets of the tangent.
- The anisotropic samplers are tested on being the same in each run, not against a picture.

**Questions for the owner.** The conservative answer was taken for each.
- Should the pipelines with maps be made when the renderer starts, not in the first frame that needs them? Proposal: no; the engine prewarms on its loading screen, and scenes without maps start as fast as before. Look at the GTX 650's times first.
- Should anisotropy be on by default? Proposal: not in the renderer; the import can set 4 or 8 for floors and walls, as they gain the most.
- Are two textures of a type enough for the shader editor? Proposal: yes for now. With lighting inputs 11 of 16 are used; the next milestone can add bindings after 10 without a change of those that are there.
- Should the import make tangents where a file has none? Proposal: only for maps that were baked from a model, where they are needed to be exact.

#### M3f acceptance on the GTX 650: commands

PowerShell, from the root of a clean clone. Apart from the builds, about five minutes; that is an estimate. The commands were not run on Windows. Close other programs that draw.

```powershell
git fetch origin codex/renderer-m3e-hdr codex/renderer-m3f-material-maps
$env:CARGO_PROFILE_RELEASE_LTO = "off"; $env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS = "16"
$steps = [ordered]@{ base = "14f0ebcddfa5fef3c86362d03f3ae4552d3997bc"; end = "origin/codex/renderer-m3f-material-maps" }
foreach ($s in $steps.Keys) {
  git switch --detach $steps[$s]
  cargo build --release -p pragma_renderer --all-features --examples
  New-Item -ItemType Directory -Force target\m3f\bin.$s | Out-Null
  Copy-Item target\release\examples\*.exe target\m3f\bin.$s
}
```

```powershell
# 1. Pictures against M3e at 1920 by 1080: must say "0 differ" and 0 picks. The new ones to look at are target\m3f\end\maps*.
foreach ($s in "base", "end") { & target\m3f\bin.$s\pass_images.exe --adapter any --size 1920x1080 --out target/m3f/$s | Out-Null }
$root = (Resolve-Path target\m3f\base).Path; $other = (Resolve-Path target\m3f\end).Path
$files = @(Get-ChildItem -File $root | Where-Object { $_.Extension -in ".rgba8", ".rgba16f" })
$bad = @($files | Where-Object { (Get-FileHash $_.FullName).Hash -ne (Get-FileHash $_.FullName.Replace($root, $other)).Hash })
"$($files.Count) pictures, $($bad.Count) differ"; $bad.Name
$new = Get-Content target\m3f\end\picks.txt
"picks that differ: $(@(Get-Content target\m3f\base\picks.txt | Where-Object { $_ -notin $new }).Count)"
```

```powershell
# 2. Times in turns: scenes without maps on both, then what maps cost.
foreach ($run in 1, 2, 3) {
  foreach ($scene in "still", "crowd", "lamps", "panels", "statues") { foreach ($s in "base", "end") {
    $out = & target\m3f\bin.$s\frame_budget.exe --adapter any --size 1920x1080 --scene $scene
    $out | Select-String "CPU render", "GPU passes" | ForEach-Object { "$s $run $($_.Line)" } | Tee-Object -Append target\m3f\times.txt
  } }
  foreach ($maps in "none", "normal", "all") { foreach ($more in @(), @("--tangents")) {
    $out = & target\m3f\bin.end\frame_budget.exe --adapter any --size 1920x1080 --scene relief --maps $maps @more
    $out | Select-String "GPU passes" | ForEach-Object { "$maps $more $run $($_.Line)" } | Tee-Object -Append target\m3f\times.txt
  } }
}
& target\m3f\bin.end\frame_budget.exe --adapter any --scene maps | Tee-Object -Append target\m3f\times.txt
foreach ($s in "base", "end") { & target\m3f\bin.$s\frame_budget.exe --adapter any --scene pipelines | Tee-Object -Append target\m3f\times.txt }
```

```powershell
# 3. With the Vulkan SDK's layer: each must end with "no message". Then the tests on the GPU.
python tools/validated.py -- target\m3f\bin.end\pass_images.exe --adapter any --only maps --out target/m3f/validated
$env:PRAGMA_RENDERER_GPU = "required"
python tools/validated.py -- cargo test --release -p pragma_renderer --all-features --test maps -- --nocapture --test-threads 1
cargo test --release --manifest-path samples/Cargo.toml -p gallery --test shadings
cargo run --release --manifest-path samples/Cargo.toml -p gallery -- --adapter any --only cloth --out target/m3f/gallery
Remove-Item Env:PRAGMA_RENDERER_GPU, Env:CARGO_PROFILE_RELEASE_LTO, Env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS
```

#### M3f acceptance on the GTX 650 — 2026-12-26

GTX 650, Windows, 1920 by 1080; run and reported by the coordinator. **Pictures** against M3e: 172 files, 0 differ, 0 picks lost. **Times** with maps that fill the picture: 17.3 ms with none, 20.2 with a normal map, 20.5 with all, 18.9 with all and tangents of the vertices.
CPU `render()` of `crowd`: 1.59 to 1.66 ms. A renderer is created in 177 to 189 ms. **Synchronization validation:** no message. **Tests:** 331 passed, 0 failed, 5 ignored; samples 20 passed.

### M3g — Materials at run time

Seventh part of M3: material types are added, replaced and removed while the program runs, from Slang text or from SPIR-V. It is what a later editor of
shaders with nodes builds on. The graph itself, watching files, alpha test, blending, PBR tiers and MSAA are not in it.

- [x] The design with the rejected alternatives, committed before the code (DECISIONS #122 to #126)
- [x] Add, replace and remove by commands, from Slang (`hot-reload`), SPIR-V and packages; broken SPIR-V and wrong interfaces are typed errors (#122)
- [x] The version that works draws until the new one is ready, and stays if it fails; the newest replacement wins (#123)
- [x] Compiling is off the frame's thread, except for the validation of a module, see the gaps (#124)
- [x] Errors with the type, the file and the line, for an editor of nodes too (#125)
- [x] Parameters and textures never compile anything; only the vertex layouts and passes in use are compiled; limits (#123)
- [x] Stale ids; pipelines, modules and layouts are given back: 1,000 replacements in a test, 4,600 on lavapipe
- [x] Lost devices, also while something compiles; replay; 1, 2 and 4 workers; least limits; validation on lavapipe
- [x] A sample with a soft, tinted edge of the light and light through thin parts, and an example that changes it while it runs (#126)
- [x] Scenes that use none of it: the pictures and picks of M3f, byte for byte, on lavapipe, in the same time
- [x] Migration notes, guide for extensions, architecture; `normal_scale` says where its 16 bits end
- [x] The CI workflow has run on this change
- [x] Acceptance on the GTX 650 under Windows: pictures, times, memory, validation

#### M3g implementation review — 2026-12-25

Range `f824c9d..` the commit with this record, on `codex/renderer-m3g-runtime-materials`. The review of the whole change was the author's own.

| Step | Commit | Decision |
|---|---|---|
| Design | `908346b` | #122 to #126 |
| Pipelines from shaders that come at run time, in the core | `5ad11d0` | #124, #125 |
| Types that come, change and go | `f8d6d65`, `babd7c9` | #122, #123, #125 |
| Tests | `ae918c7` | |
| `soft_materials`, the example `soft`, `soft` in the gallery | `d2c066d`, `224693a` | #126 |
| CI | `b97ba77` | |
| Documents | `b84e2fa` | |

**API impact.** `CHANGELOG.md` has the notes. In short: `Scene3dCommands` has three new methods, `MaterialTypeId` is an id that can be stale, `ReplayEvent` has two new values
and `ShaderError::Compile` has `messages`. No shader and no layout of the scene data has changed, so `SCENE_DATA_VERSION` stays 2 and packages of extensions stay valid. The consumers were not built against this branch.

**Against M3f**, lavapipe (LLVM 20.1.2): the 196 pictures of `pass_images` and its picks, the 189 files of `views_pick` and the 7 pictures of the gallery are equal byte for byte. A frame of the
gallery allocates as often as before: 32 times.

CPU `render()` on Null, in turns, 26 runs of each, medians in ms:

| | M3f | M3g |
|---|---:|---:|
| `still` | 0.706 | 0.710 |
| `batches` | 0.717 | 0.718 |
| `materials` | 0.704 | 0.701 |
| `textures` | 0.863 | 0.874 |
| `statues` | 0.879 | 0.879 |
| `maps` | 0.986 | 0.970 |
| `lamps` | 0.865 | 0.863 |
| `panels` | 0.826 | 0.825 |
| `crowd`, 131 runs | 1.278 | 1.291 |

All of it is far inside the spread of the runs (`still`: 0.67 to 0.89). `GPU passes` on lavapipe, in turns: `still` 30.2 and 29.4 ms, `lamps` 68.5 and 67.9 (8 runs, 1280 by 720), `panels` 60.6 and 59.7 (5 runs, 640 by 360),
`statues` 224.1 and 221.1 (one quiet run). The machine was noisy: other runs were off by 13% in both directions. No shader has changed, so no difference is expected.

**What a change takes.** The example `soft`, lavapipe on 4 cores, 1920 by 1080, three runs, a frame takes about 48 ms:

| | Until it is drawn | Frames | Slowest `render()` |
|---|---:|---:|---:|
| Two types added | 381 to 590 ms | 7 to 11 | 59 to 63 ms |
| Replaced, SPIR-V | 225 to 421 ms | 6 to 9 | 47 to 110 ms |
| Slang text with a mistake, until the error is there | 440 to 492 ms | 10 to 11 | 57 to 62 ms |
| Slang text | 789 to 806 ms | 14 to 15 | 84 to 94 ms |

At 320 by 180 one replacement takes 23 ms. On Null, where nothing else is measured, the slowest `render()` with a change is 4 to 5.5 ms where it is 1.5 ms without: that is the validation of one module by `pragma_rhi`.
The frame of a swap takes one GPU frame longer on lavapipe: a debugger shows the thread inside `vkDestroyPipeline` of that driver, waiting for a lock that its rasterizer holds, for a pipeline that the GPU has
long finished. Drivers for real GPUs have no reason to do that, but it was not measured.

**Memory.** 4,630 replacements on lavapipe, each another program: the process stays at 277 MB from the 800th to the last, and modules, pipelines, layouts and the entries of the RHI's pipeline cache are what they were.
That cache keeps a copy of a destroyed pipeline until its module is destroyed; the renderer destroys the module as soon as nothing waits for it. **The driver's own `VkPipelineCache`** is never trimmed by the RHI. lavapipe puts next to nothing into it; what
NVIDIA's driver keeps is not known, and the commands below measure it.

**The sample.** With no soft edge and nothing thin it is the built-in material, within one step of 255. A soft edge adds no light and is tinted; light behind a thing comes through by `exp(-thickness / depth)`, checked against numbers. The scene
of the gallery takes 40.7 to 42.4 ms with it and 36.8 to 38.9 ms as built in, `GPU passes` on lavapipe: about 10% more, where `toon` takes 38.8 to 40.6. To look at it: the example `soft` with `--out`.

**Tests.** `material_types.rs`: add, replace, remove, stale ids, equal pictures with packaged types also in debug views and among lamps, damaged SPIR-V, other interfaces, other versions of the scene data, what is compiled, many replacements at once,
memory, failed programs, limits, a lost device while something compiles, 1, 2 and 4 workers, least limits, replay, and with the real `slangc` text, its errors and a replay. `soft.rs` and `alloc.rs` in the samples: the light, and that a type that came
later allocates no more than one that was there from the start.

**Taken out, one at a time**, each made at least one test fail: materials of a removed type fall back; a version waits until it is ready; the old version, a failed version and the modules are given back; the limit of types; handles after a lost device; the
replay's waiting; packaged pipelines are retired, and shared ones are not; stale ids; only what is used is compiled; the newest wins; outdated compilers are stopped; the version of the scene data; errors are kept; and in the sample the normalization, the tint, the
thickness and the light from behind. One made none fail, because the slot checks the id as well: ids of removed types are taken out of the table.

**Validation and checks.** Synchronization validation on lavapipe has no message for `material_types.rs`, the tests with `slangc` too, and none for the example `soft` with Slang text and 20 more programs; in CI for everything it runs. The workspace
tests: 356 passed, 0 failed, 7 ignored, of which the ones for `slangc` ran in their own job. The samples' tests: 27 passed. Format, Clippy, documentation, each feature alone, Rust 1.88, Windows, the audit, `cargo deny`, SPIR-V compiled again to the same bytes and accepted by
`spirv-val`, `render_sim`: all in CI, [run 51858083691](https://github.com/razedproduction/pragma.component-renderer/actions/runs/51858083691) on `513b082`; after it only this line and the trigger of the workflow changed.

**Gaps.**
- **One crash that is not explained.** In CI, `extensions.rs` of the samples once ended with a segmentation fault, 0.9 s after its start, on a commit that changed an example only. No crate here has unsafe code, so it is in Mesa 26.2.4, in the loader or in
  `pragma_rhi`. It did not come again: 0 of 203 starts in CI and 0 of 419 here, and for M3f 0 of 202 and 0 of 28. That is too few to say that it was there before. These tests add no type at run time. The job now prints a backtrace if it happens again.
- No real GPU in the container: how long NVIDIA's compiler takes for a pipeline, what its cache keeps, and what the sample costs on Kepler.
- **A module is made in the frame**, at most one. (Corrected on 2026-12-26: this said 1.4 to 2.7 ms, which was measured on Null. On lavapipe `create_shader_module` takes 5 to 9 ms for the sample types, on Null 1.5 to 2.5 ms: the native device also rewrites the module, validates it
  twice and writes SPIR-V for each entry point. On the GTX 650 a frame with a change takes up to 15 ms more. #127) It cannot be moved from here. The smallest addition to `pragma_rhi`: `Device::compile_shader_module(desc, &Executor) -> PendingShaderModule` with a
  `poll`, as pipelines have it.
- When something is needed for the first time, as the first skinned object of a type, it is drawn as built in for some frames.
- When object ids or lighting inputs are first switched on for a type with two sides in a view with a prepass, prepass and color pass may show different sides for one frame.
- A program from Slang that had failed is not tried again when a module of the library is reloaded: send it again.
- Replaying a recording with Slang types needs the same `slangc`; a recording holds no shaders.
- The images of the example are checked against each other, not against stored ones.

**Questions for the owner.** The conservative answer was taken for each.
- While somebody drags without a pause, each replacement drops the one before, so the last finished version shows until the hand rests. Should versions on the way show? Proposal: keep it, and let the editor wait for a version before it sends the next; it sees
  that in `MaterialTypeStates`.
- Should `pragma_rhi` get the addition above? Proposal: yes, with its next version; a frame that is up to 15 ms longer, once for each change, is bearable in an editor until then, but not in a game that adds types while it is played.
- Should materials of a removed type look wrong on purpose, as in magenta? Proposal: no, as built in and with a warning; the editor can mark them.
- Is 256 types and 2,048 pipelines at run time the right limit? Proposal: yes; it is there against mistakes, and only a constant.

#### M3g acceptance on the GTX 650: commands

PowerShell, from the root of a clean clone. Apart from the builds, about five minutes; that is an estimate. The commands were not run on Windows. Close other programs that draw.

```powershell
git fetch origin codex/renderer-m3f-material-maps codex/renderer-m3g-runtime-materials
$env:CARGO_PROFILE_RELEASE_LTO = "off"; $env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS = "16"
$steps = [ordered]@{ base = "f824c9d97b009ceaf2a91987a03284ee80d4e776"; end = "origin/codex/renderer-m3g-runtime-materials" }
foreach ($s in $steps.Keys) {
  git switch --detach $steps[$s]
  cargo build --release -p pragma_renderer --all-features --examples
  cargo build --release --manifest-path samples/Cargo.toml -p gallery
  New-Item -ItemType Directory -Force target\m3g\bin.$s | Out-Null
  Copy-Item target\release\examples\*.exe, samples\target\release\gallery.exe target\m3g\bin.$s
}
cargo build --release --manifest-path samples/Cargo.toml -p gallery --features hot-reload --example soft
Copy-Item samples\target\release\examples\soft.exe target\m3g\bin.end
python tools/shaders.py fetch
```

```powershell
# 1. Pictures against M3f at 1920 by 1080, teapots and Suzannes: must say "0 differ" and 0 picks.
foreach ($s in "base", "end") { & target\m3g\bin.$s\pass_images.exe --adapter any --size 1920x1080 --out target/m3g/$s | Out-Null }
$root = (Resolve-Path target\m3g\base).Path; $other = (Resolve-Path target\m3g\end).Path
$files = @(Get-ChildItem -File $root | Where-Object { $_.Extension -in ".rgba8", ".rgba16f" })
$bad = @($files | Where-Object { (Get-FileHash $_.FullName).Hash -ne (Get-FileHash $_.FullName.Replace($root, $other)).Hash })
"$($files.Count) pictures, $($bad.Count) differ"; $bad.Name
$new = Get-Content target\m3g\end\picks.txt
"picks that differ: $(@(Get-Content target\m3g\base\picks.txt | Where-Object { $_ -notin $new }).Count)"
```

```powershell
# 2. Types that change while the program runs, with their times. It must end without an error; look at target\m3g\soft.
$slangc = (Get-ChildItem target\slang -Recurse -Filter slangc.exe | Select-Object -First 1).FullName
foreach ($run in 1, 2, 3) { & target\m3g\bin.end\soft.exe --adapter any --slangc $slangc --out target/m3g/soft | Tee-Object -Append target\m3g\soft.txt }
```

```powershell
# 3. Memory: 2,000 programs. After the first few hundred it should stop growing; if not, the driver's cache does it.
$p = Start-Process target\m3g\bin.end\soft.exe "--adapter any --size 320x180 --rounds 2000" -PassThru -NoNewWindow
while (-not $p.HasExited) { $p.Refresh(); "$(Get-Date -Format T) $([int]($p.PrivateMemorySize64 / 1MB)) MB" | Tee-Object -Append target\m3g\memory.txt; Start-Sleep 5 }
```

```powershell
# 4. Times in turns: scenes that use none of it on both, then what the scattering costs against the built-in look.
foreach ($run in 1, 2, 3) {
  foreach ($scene in "still", "crowd", "lamps", "statues") { foreach ($s in "base", "end") {
    $out = & target\m3g\bin.$s\frame_budget.exe --adapter any --size 1920x1080 --scene $scene
    $out | Select-String "CPU render", "GPU passes" | ForEach-Object { "$s $run $($_.Line)" } | Tee-Object -Append target\m3g\times.txt
  } }
  foreach ($look in "plain", "toon", "soft") {
    $out = & target\m3g\bin.end\gallery.exe --adapter any --size 1920x1080 --measure --only $look
    $out | Select-String "GPU passes" | ForEach-Object { "$run $($_.Line)" } | Tee-Object -Append target\m3g\times.txt
  }
}
```

```powershell
# 5. With the Vulkan SDK's layer: must end with "no message". Then the tests on the GPU.
python tools/validated.py -- target\m3g\bin.end\soft.exe --adapter any --slangc $slangc
$env:PRAGMA_RENDERER_GPU = "required"
python tools/validated.py -- cargo test --release -p pragma_renderer --all-features --test material_types -- --nocapture --test-threads 1
cargo test --release --manifest-path samples/Cargo.toml -p gallery --test soft
Remove-Item Env:PRAGMA_RENDERER_GPU, Env:CARGO_PROFILE_RELEASE_LTO, Env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS
```

#### M3g acceptance on the GTX 650 — 2026-12-26

GTX 650, Windows, 1920 by 1080; run and reported by the coordinator. **Pictures** against M3f: 480 files, 0 differ, 0 picks lost. **Times:** `still`, `crowd`, `lamps` and `statues` within 0.03 ms, three runs. The gallery takes 2.07 ms as built in, 2.10 with `toon`, 2.28 with `soft`.

| Until a type is drawn | First run | Driver's cache warm |
|---|---:|---:|
| Two types added | 230 ms | 53 ms |
| Replaced, SPIR-V | 80 ms | 23 ms |
| Replaced, Slang text | 1,040 ms | 0.7 s |

**The slowest `render()` with a change is 12 to 19 ms**, where 3.7 ms is normal: more than the record above expected, see its correction. **Memory:** 2,000 replacements stay at 87 MB, so the driver's own cache does not grow without end.
**Synchronization validation:** no message. **Tests:** 353 passed, 1 failed: `no_light_is_missing_where_it_shines`, an error of M3b that one random case found; it is fixed after M3g. The 5 tests with `slangc` passed; samples 23 passed.

### M3h — Quality against speed

Eighth part of M3: tiers of the shading, several samples for each pixel, and a scene with fewer pixels than the picture. All of it is off by default. TAA, TSR, FXAA, shadows,
transparent and alpha-tested materials, color temperature, the color chart and the light reference are not in it.

- [x] The design with the rejected alternatives, committed before the code (DECISIONS #128 to #132; #133 to #137 for what building and measuring it showed)
- [x] `PbrTier::Low` beside `Medium`, for each view with a renderer default; `Medium` is the picture of before (#128). The harmonics of the sky as ambient light were built, measured and taken out again: they made `Low` slower than `Medium` (#136)
- [x] A switch stops no frame and leaves nothing out; pipelines only for what is drawn; `prepare` for loading screens (#129)
- [x] Multisampling 4x for the 3D passes; edges against lamps are smooth after the tone curve; depth, ids, lighting inputs, fog and HDR stay right (#130, #133, #134)
- [ ] 2x: `pragma_rhi` has no two samples. `Msaa2` becomes off and says so
- [x] The scene at 0.5 to 1 of the size, fixed or changing with every frame; an upscaler along edges with sharpening; UI, 2D, lines and outlines keep all pixels; picks stay right (#131)
- [x] Dynamic resolution from CPU time and present interval, with hysteresis and limits, fed from outside and recorded (#132). Tested with made-up times; not yet on a GPU that is late
- [x] Material types, maps, levels of detail, run-time types, scene geometry and lighting inputs in every mode
- [x] Switching, resize, lost device, replay, 1, 2 and 4 workers, least limits, allocations; synchronization validation on lavapipe
- [x] With default settings the pictures and picks of M3g, byte for byte, on lavapipe, in the same time
- [x] Migration notes, guide for extensions, architecture
- [x] The CI workflow has run on this change
- [x] Acceptance on the GTX 650 under Windows: pictures, times, how the modes look, validation. The second run has `Low` and the upscaler as they are now

#### M3h implementation review — 2026-12-26

Range `e0b8dcf..` the commit with this record, on `codex/renderer-m3h-quality-tiers`. The review of the whole change was the author's own.

| Step | Commit | Decision |
|---|---|---|
| A light that was missing (M3b), records of M3e to M3g | `6633fa3`, `bc05e9c` | #127 |
| Design | `bd8ca9e`, `3baa414` | #128 to #133 |
| Tiers, samples, internal resolution | `3d5f6ae` | #128 to #133 |
| Upscaler, tests | `46e00aa` | #131, #134 |
| Pictures, extensions, measuring, two errors | `aa32940`, `2009396`, `0443322`, `83295b9` | #135 |
| `Low` and the upscaler after the first run on the GTX 650 | the commits after `7516d9d` | #136, #137 |

**API impact.** `CHANGELOG.md` has the notes. In short: `Camera` has `tier`, `anti_aliasing` and `resolution`, `TextureDesc` has `samples`; shader packages of extensions are built again; `SCENE_DATA_VERSION` is 3, so stored SPIR-V of material types is
compiled again; recordings have version 2 and those of version 1 can be read. The consumers were not built against this branch.

**Against M3g**, lavapipe (LLVM 20.1.2): the 196 pictures of `pass_images` and its picks, the 189 files of `views_pick` and the 7 pictures of the gallery are equal byte for byte. A frame allocates as often as before: 32 times for the gallery's plain scene, 77 for the 3D test scene.

CPU `render()` on Null, in turns, 69 runs of each, medians in ms:

| | M3g | M3h |
|---|---:|---:|
| `still` | 0.700 | 0.700 |
| `batches` | 0.702 | 0.702 |
| `materials` | 0.692 | 0.697 |
| `textures` | 0.854 | 0.855 |
| `statues` | 0.862 | 0.856 |
| `maps` | 0.958 | 0.950 |
| `lamps` | 0.850 | 0.855 |
| `panels` | 0.822 | 0.816 |
| `crowd` | 1.275 | 1.260 |

`GPU passes` on lavapipe, in turns, 1280 by 720, medians in ms: `still` 27.4 and 27.7 (17 runs), then 29.1 and 27.9 (6 runs); `panels` 87.6 and 87.3 (6); `lamps` 65.2 and 64.8 (4); `relief` 124.4 and 123.4 (4). The first 4 runs of `still` gave 28.5 and 31.8; the longer
series did not confirm that. The runs differ by up to 20%, so a cost below a few percent cannot be excluded: each pixel has one more condition on a uniform.

**What the modes cost** before #136 and #137. `GPU passes` on lavapipe, 1920 by 1080, medians of 3 runs, ms:

| | `lamps` | `relief` |
|---|---:|---:|
| Default | 84.8 | 215.5 |
| `Low` | 83.1 | 201.6 |
| 4 samples | 198.6 | 379.4 |
| `Low`, 4 samples | 186.1 | 363.6 |
| Scale 0.75 | 124.8 | 196.8 |
| Scale 0.5 | 114.4 | 143.3 |
| `Low`, scale 0.5 | 113.8 | 138.5 |
| 4 samples, scale 0.5 | 162.6 | 213.0 |

**These say little about a GPU.** lavapipe pays for a full-screen pass over half floats like for a simple lit surface: of the 114 ms of `lamps` at half the resolution the upscaler takes about 20 more than the plain filter (94 against 73 ms), and the sharpening 20 more again. So a smaller scene only wins here
where pixels are expensive, and `Low` wins 2 to 6%. A GPU has units for the samples, and rates of its own for all of it. The GTX 650 showed how little: there this `Low` was slower than `Medium`, and the upscaler took 31 ms (below).

**After #136 and #137**, the same, in turns:

| | `lamps` | `relief` | `statues` |
|---|---:|---:|---:|
| `Medium` | 87.4 | 219.2 | 275.7 |
| `Low` | 82.7 | 195.5 | 254.7 |
| Scale 0.5, filter | 75.5 | 104.6 | |
| Scale 0.5, edges | 79.6 | 126.0 | |
| Scale 0.5, edges and sharpening | 99.9 | 146.5 | |

CPU: with a picture of 32 by 18 pixels a mode adds about 0.02 ms to `render()`. At 1280 by 720 Null takes 1.2 ms more with four samples, because it copies the texels of a resolve on the CPU; no real device does.

**Start-up and pipelines.** What a renderer registers and creates at the start has not changed. All three other modes for every kind of mesh are 112 pipelines, ready after 209 ms on lavapipe and 20 ms on Null, on two threads; the longest frame meanwhile took 6.3 ms on lavapipe. A scene that
does not `prepare` makes only those of the meshes that it shows. A material type has up to 8 shader variants instead of 4, and only if it brings those for `Low`.

**How it looks.** `pass_images --only quality` draws the teapots and Suzannes in 7 modes by day with outlines and picks, among lamps, and with maps: 21 scenes. Looked at in 1920 by 1080: with four samples the lamp and the highlights in front of dark metal have smooth edges, without a white rim; at half
the resolution there are no rings, and thin bright lines break into steps. The upscaler is nearer to the native picture than the filter:
the mean difference at half the resolution is 0.24 instead of 0.35 steps of 255 in the test's scene.

**`Low` against `Medium`** after #136, 1920 by 1080, both with four samples, differences in steps of 255:

| | Mean | Largest | Pixels that differ by more than 8 | Mean before |
|---|---:|---:|---:|---:|
| By day | 0.70 | 42 | 0.8% | 6.20 |
| With maps | 0.79 | 52 | 1.3% | 6.42 |
| Among lamps | 1.56 | 196 | 5.6% | 0.97 |

By day and with maps they look alike; metal is no longer brighter. **Among lamps the difference is seen**: where light and eye are both flat on a surface, `Low` loses most of its glow. The lid of the dark metal teapot under a lamp is black instead of brown, the reflections along its rim are gone or weak,
and its sides fall off to black sooner. Nearly all differences there are darker. Highlights that are seen from the front keep their place and size and are a little brighter, by 1.2 to 1.9 times before the tone curve, more on rough surfaces. By the formulas, with the light mirrored to the eye at 60 and 75 degrees from the normal and a roughness of 0.5, metal
mirrors 47 and 18% of what it does in `Medium`, other surfaces 27 and 3%. Without lights both tiers are equal byte for byte.

**The upscaler** against that of before: at most 7 steps, 0.004 to 0.015 on average, and as near to the native pictures as it was (2.806 instead of 2.805 by day at 0.5).

**Tests.** `quality.rs` in the facade: 19 on lavapipe and on Null, 20 s. In the samples: all extensions in every mode and at half the resolution, and allocations with a run-time type in another mode. In the 3D crate: allocations of the modes with a new scale in every frame do not depend on the size of the scene (262 a frame, for its passes).
The 21 scenes are equal byte for byte with a depth prepass, without one, and with the least limits on one worker.

**Errors that these found, all in this part:** a view with a prepass, four samples and maps failed the frame (found by `frame_budget`; `a_depth_prepass_changes_no_mode` holds it); a type that came at run time had its program copied in every frame, two allocations (found by the samples' test); a lamp against a background
that is shown as given had white edges (#134); two passes with one name in views with lighting inputs and four samples; no scaling when the limit of a dynamic scale is 1. **Of M3b:** in a large orthographic view a small light at its border could be missing from its cluster, because clip space rounds with the size of the view. A random case on the GTX 650 found it; it is a fixed test now, and 2,774 more seeds found none.

**Taken out, one at a time**, each made a test fail: the weight of the samples, the depth with one sample, the viewport of a part, scaled ids, scaled depth, the prepass with maps, the late draw of what cannot have four samples.

**Validation and checks.** The workspace tests: 393 passed, 0 failed, 7 ignored, of which the ones for `slangc` ran in their own job; the samples' tests: 28 passed. Synchronization validation has no message for everything that CI runs with it, `quality.rs` and the 21 new scenes among it, nor here for the samples'
`extensions` and for `relief` in `Low` with four samples at half the resolution. Format, Clippy, documentation, each feature alone, Rust 1.88, Windows, the audit, `cargo deny`, SPIR-V compiled again to the same bytes and accepted by `spirv-val`, `render_sim`: all in CI,
[run 51874604100](https://github.com/razedproduction/pragma.component-renderer/actions/runs/51874604100) on `cc2d5a1`; after it only this record and the trigger of the workflow changed. Its longest job takes 9:39 minutes instead of 7:53, for the new scenes under validation.

After #136 and #137 the same checks passed again: [run 51884405939](https://github.com/razedproduction/pragma.component-renderer/actions/runs/51884405939) on `0bc03dc`, with 394 workspace tests passed, 0 failed, 7 ignored, and 28 of the samples; no message from the validation; the longest job took 11:55 minutes. After it only this
record and the trigger changed. The pictures and picks of the default settings, the files of `views_pick` and the pictures of the gallery were compared with M3g again and are equal byte for byte. Of the 127 expected pictures 18 are new, those of `Low` and of scaled scenes. With the old shader the new tests fail: `ambient_light_is_the_same_in_both_tiers`,
and the one for arrays with the old upscaler, the old debug view and the old example.

**Gaps.**
- No real GPU in the container. The second run on the GTX 650 (below) measured `Low` and the upscaler as they are now.
- `Low` and `Medium` look different among lamps where surfaces are seen flat (above).
- `samples/toon_material` calls nothing that is cheaper in `Low`: its variants for that tier show how it is done and save nothing.
- A scale only pays where the scene's pixels cost more than the upscaler: in `lamps` on the GTX 650 half the resolution with edges took 6.02 ms, against 4.95 at full size; with the filter 3.55.
- `render()` takes 0.02 to 0.03 ms more on the GTX 650 with default settings, for which no cause was found. For the same frames of `still` on Null the renderer runs as many instructions as in M3g (135.9 million without the submission, against 136.1; 0.03% more with it), and on lavapipe `render()` takes the same time (medians of 5 runs: `still` 0.117 against 0.123 ms, `crowd` 0.682 against 0.690).
- `pragma_rhi` 2.0.0 does not let a shader read samples on a device (#133), so depth has a pass of its own over the geometry when lines, outlines or lighting inputs read it, and an id at an edge is that of one sample that Vulkan does not name. **Smallest additions:** `multisampled: true` for sampled 2D textures in the native backend and its shader check;
  `sample_count: 2`; a query for the sample counts of a format.
- Scene geometry that does not say `MULTISAMPLED` has no smooth edges; `samples/sdf_geometry` is one.
- Colors that are shown as given and more than about 100 times brighter than white lose precision at their edges with four samples.
- When something is needed for the first time in a mode, as the first skinned mesh, a view can fall back to a nearer mode for some frames. `prepare` avoids that, but knows no maps until something with maps is drawn.
- Compute passes in `BuildStage::Lighting` have to read the used part of a target from the view themselves.
- The controller of the dynamic resolution was tested with made-up times only, and no example feeds it from a window.
- The segmentation fault that M3g reports for the samples' test in CI did not come again.

**Questions for the owner.** The conservative answer was taken for each.
- #19 wants height-correlated visibility and the roadmap harmonics for `Medium`, but default pictures had to stay as they are. Should `Medium` get both? Proposal: yes, in one step together with environments from images (M5), when its pictures change anyway.
- Should `Medium` know the color of the horizon now? Metal by day would look less black. It is no longer a difference between the tiers, and it costs: harmonics were a part of what made `Low` slow on the GTX 650. Proposal: together with the question before, in M5.
- Should `Msaa2` stay in the enum though it is off today? Proposal: yes, saved settings then need no change once the RHI has it.
- Should the three additions to `pragma_rhi` be made? Proposal: yes; the first is worth the most.
- Which modes should `Low` to `Ultra` of #34 stand for? Proposal, from the times below: `Low` is `PbrTier::Low` without multisampling and with a dynamic resolution of 0.5 to 1, so that only a scene that is late is scaled, and upscaling with sharpness 0, which saves 1.1 ms. `Medium` is the default of today. `High` adds four samples, for 1.7 to 4.6 ms on the GTX 650.
  `Ultra` is the same until M5 has more to give. A fixed scale is in none of them. To be confirmed by the second run.

#### M3h acceptance on the GTX 650

First run, on `7516d9d`, Windows, 1920 by 1080, 2026-12-26, done by the coordinator. **Correct everywhere; two modes were slower than what they replace.**

- Pictures against M3g: 480 files, 0 differ, 0 picks lost.
- Synchronization validation: no message, for `pass_images --only quality` and `quality.rs`. Tests: 391 passed, 0 failed, 7 ignored; samples 24 passed.
- Three more modes, 112 pipelines: ready after 87 to 90 ms, longest frame 11.8 ms. The renderer is created in 193 to 195 ms.

Default settings, 3 runs, medians in ms, M3g and M3h:

| | `GPU passes` | | CPU `render()` | |
|---|---:|---:|---:|---:|
| `still` | 2.00 | 2.02 | 0.233 | 0.253 |
| `crowd` | 1.98 | 2.00 | 1.667 | 1.673 |
| `lamps` | 4.89 | 4.95 | 0.565 | 0.585 |
| `statues` | 18.04 | 18.18 | 0.589 | 0.620 |

Modes, `GPU passes`, ms. The rows in italics are experiments of the coordinator between the two versions:

| | `relief` | `lamps` | `statues` |
|---|---:|---:|---:|
| Default | 20.5 | 4.95 | 18.2 |
| 4 samples | 25.1 | 6.64 | 20.4 |
| `Low` of #128 | 20.91 | 5.12 | 18.76 |
| *`Low` with the ambient light of `Medium` and the light of #128* | 20.49 | 4.89 | 17.96 |
| *`Low` with the ambient light of `Medium` and the highlight of #136* | 18.92 | 4.58 | 16.83 |
| *`Low` with the ambient light of `Medium` and no highlight* | 16.99 | 4.22 | 15.15 |
| Scale 0.5, filter | 8.33 | 3.55 | 9.64 |
| Scale 0.5, edges | 39.8 | | |
| Scale 0.5, edges and sharpening | 41.9 | | |
| *Scale 0.5, edges, loops unrolled* | 10.76 | 6.02 | |
| *Scale 0.5, edges and sharpening, loops unrolled* | 11.86 | 7.11 | |

- [x] Second run: `Low` and the upscaler as they are after #136 and #137. `Low` must be faster than the default in all three scenes, and `0.5 edges` faster than the default in `relief`.

Second run, on `0bc03dc`, the same machine, 2026-12-26, done by the coordinator. **Accepted.**

- Pictures against M3g: 480 files, 0 differ, 0 picks lost.
- Synchronization validation: no message. Tests: 392 passed, 0 failed, 7 ignored; samples 24 passed.
- `still` with default settings: 2.02 ms, against 2.00 in M3g.

`GPU passes`, medians in ms, the same in two runs:

| | `relief` | `lamps` | `statues` |
|---|---:|---:|---:|
| Default | 20.5 | 4.94 | 18.2 |
| `Low` | 18.9 | 4.57 | 16.8 |
| `Low`, 4 samples | 23.2 | 6.22 | 19.0 |
| Scale 0.75, edges and sharpening | 18.3 | 6.51 | 15.5 |
| Scale 0.5, edges and sharpening | 12.4 | 5.32 | 11.2 |
| Scale 0.5, edges | 11.3 | 4.22 | 10.1 |
| Scale 0.5, filter | 8.3 | 3.55 | 9.6 |
| `Low`, scale 0.5, edges and sharpening | 11.9 | 5.16 | 10.9 |

The early way out of the upscaler (#137) helps `lamps`, 4.22 ms against 6.02 with unrolled loops alone, and costs `relief` a little, 11.3 against 10.8. The question about the presets of #34 went to the owner; they are built in M5.

For the second run the first block, with `end` alone if `base` is still there, the third and the fifth are enough; the second is to be sure that default settings did not change.

##### Commands

PowerShell, from the root of a clean clone. Apart from the builds, about five to eight minutes; that is an estimate. The commands were not run on Windows. Close other programs that draw.

```powershell
git fetch origin codex/renderer-m3g-runtime-materials codex/renderer-m3h-quality-tiers
$env:CARGO_PROFILE_RELEASE_LTO = "off"; $env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS = "16"
$steps = [ordered]@{ base = "e0b8dcfada23baaa2776beba415cd0ec6f4964e7"; end = "origin/codex/renderer-m3h-quality-tiers" }
foreach ($s in $steps.Keys) {
  git switch --detach $steps[$s]
  cargo build --release -p pragma_renderer --all-features --examples
  New-Item -ItemType Directory -Force target\m3h\bin.$s | Out-Null
  Copy-Item target\release\examples\*.exe target\m3h\bin.$s
}
```

```powershell
# 1. Pictures against M3g at 1920 by 1080, teapots and Suzannes: must say "0 differ" and 0 picks.
#    The new pictures quality_*.rgba8 in target\m3h\end are the modes, to look at.
foreach ($s in "base", "end") { & target\m3h\bin.$s\pass_images.exe --adapter any --size 1920x1080 --out target/m3h/$s | Out-Null }
$root = (Resolve-Path target\m3h\base).Path; $other = (Resolve-Path target\m3h\end).Path
$files = @(Get-ChildItem -File $root | Where-Object { $_.Extension -in ".rgba8", ".rgba16f" })
$bad = @($files | Where-Object { (Get-FileHash $_.FullName).Hash -ne (Get-FileHash $_.FullName.Replace($root, $other)).Hash })
"$($files.Count) pictures, $($bad.Count) differ"; $bad.Name
$new = Get-Content target\m3h\end\picks.txt
"picks that differ: $(@(Get-Content target\m3h\base\picks.txt | Where-Object { $_ -notin $new }).Count)"
```

```powershell
# 2. Times in turns with default settings: must be equal within the spread.
foreach ($run in 1, 2, 3) { foreach ($scene in "still", "crowd", "lamps", "statues") { foreach ($s in "base", "end") {
  $out = & target\m3h\bin.$s\frame_budget.exe --adapter any --size 1920x1080 --scene $scene
  $out | Select-String "CPU render", "GPU passes" | ForEach-Object { "$s $run $($_.Line)" } | Tee-Object -Append target\m3h\times.txt
} } }
```

```powershell
# 3. What each mode costs.
$modes = [ordered]@{
  "default" = @(); "low" = @("--tier", "low"); "msaa4" = @("--samples", "4"); "low msaa4" = @("--tier", "low", "--samples", "4")
  "0.75" = @("--scale", "0.75"); "0.5" = @("--scale", "0.5"); "0.5 edges" = @("--scale", "0.5", "--upscaler", "edges"); "0.5 filter" = @("--scale", "0.5", "--upscaler", "filter")
  "low 0.5" = @("--tier", "low", "--scale", "0.5"); "msaa4 0.5" = @("--samples", "4", "--scale", "0.5")
}
foreach ($run in 1, 2) { foreach ($scene in "relief", "lamps", "statues") { foreach ($m in $modes.Keys) {
  $a = $modes[$m]
  $out = & target\m3h\bin.end\frame_budget.exe --adapter any --size 1920x1080 --scene $scene @a
  $out | Select-String "CPU render", "GPU passes" | ForEach-Object { "$run $m | $($_.Line)" } | Tee-Object -Append target\m3h\modes.txt
} } }
```

```powershell
# 4. Start-up, how long the other modes take to be ready, and the longest frame meanwhile. The second run has the driver's cache.
foreach ($run in 1, 2) { & target\m3h\bin.end\frame_budget.exe --adapter any --scene pipelines | Tee-Object -Append target\m3h\pipelines.txt }
```

```powershell
# 5. With the Vulkan SDK's layer: both must end with "no message". Then the samples on the GPU.
python tools/validated.py -- target\m3h\bin.end\pass_images.exe --adapter any --only quality --size 1920x1080 --out target/m3h/validated
$env:PRAGMA_RENDERER_GPU = "required"
python tools/validated.py -- cargo test --release -p pragma_renderer --all-features --test quality -- --nocapture --test-threads 1
cargo test --release --manifest-path samples/Cargo.toml -p gallery --test extensions
Remove-Item Env:PRAGMA_RENDERER_GPU, Env:CARGO_PROFILE_RELEASE_LTO, Env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS
```

### M3i — Color, light reference and a window

Last part of M3. Designed in #138 to #143. The default pictures and picks of all scenes before stay as they are, byte for byte.

- [x] The color of a light from kelvins, black body and daylight, against published chromaticities; the same luminance at every temperature (#138)
- [x] A chart with 24 patches of our own under a known light, each checked in nits; a picture for each tone curve (#139)
- [x] A table of real lights and places with ranges, EV100 and sources, and marks at what was not confirmed (#140)
- [x] Four scenes from the table with teapots and Suzannes: by a candle, in a room, in a street at night, at noon; a gray card in each against the value worked out by hand
- [x] A window: resize, minimize, a lost device, tone curve, exposure, tier, samples and scale by key; dynamic resolution from real frame times; a run without a hand (#141)
- [x] It compiles and runs in CI on Linux, under the validation layer, and on Windows
- [x] The list of M3 is gone through: ticked with the place that shows it, or moved with a reason (#142, #143)
- [x] Pictures and picks of before are the same, on lavapipe
- [x] Acceptance on the GTX 650 under Windows: pictures, the four places, the window

#### M3i implementation review — 2026-12-26

Range `ea1cc91..` the commit with this record, on `codex/renderer-m3i-color-reference`. The review was the author's own.

**API impact.** Only additions: `LinearRgba::{black_body, daylight, luminance}`, and the profile scopes `wait` and `present`. A sink that adds up the scopes inside `frame` finds two more. No shader changed.

**Checks**, on lavapipe (LLVM 20.1.2) if nothing else is said:

| Check | Result |
|---|---|
| `pass_images` at 960 by 540 against M3h | 239 files, 0 differ, with the picks |
| `views_pick` against M3h | 189 files, 0 differ |
| Tests, release, all features, GPU required | 401 passed, 0 failed, 7 ignored |
| The 24 patches and four gray cards against the material model on the CPU | within 1% |
| Expected pictures | 8 more, 135 in all; the old ones unchanged |
| `window --frames` under synchronization validation, Xvfb | all steps, no message |
| `window --frames` on Windows in CI, without the layer | all steps; minimized the window has a size of 0 by 0 |
| CPU `render()` on Null, median of 5 runs in turns, M3h and M3i | `still` 0.725 and 0.730 ms, `lamps` 0.885 and 0.880 ms: equal within the spread |
| Format, Clippy, docs, MSRV 1.88, `cargo deny` over three lock files, audit, shader hashes | pass |
| CI | [run 51889890431](https://github.com/razedproduction/pragma.component-renderer/actions/runs/51889890431) on `d507b27`, the last commit with code: 13 jobs green, the longest 11:08 min, 11:55 at the end of M3h |

CI has one job more for each system, the window, of about two minutes, beside the others. The new pictures are drawn once on Linux without the layer, as their passes are not new, and once on Windows.

**Found on the way.** `churn.rs` measured the memory of the process while its other tests ran beside it, and failed once in a full run. Alone each grows by 0 to 8 KiB. They take turns now; the limits are the same.

**What the tests catch.** Each of these made the test named fail, and was taken back:

| Taken out | Fails |
|---|---|
| Colors scaled to their largest component in place of their luminance | `gray_cards_have_the_light_of_the_table` |
| Lamps 2.6% brighter (3.9 π in place of 4 π) | both tests in `reference.rs`: 0.433 nits, not 0.420 |
| No new device after a loss | `window --frames`: `LoseDevice did not come to an end`, exit code 1 |

Without the window's resize events `window --frames` still passes: the renderer takes the size from the window itself when the driver says that the swapchain is out of date. The test shows that pictures have the size of the
window, not which of the two ways brought it.

**What the scenes say in numbers**, gray card in the linear capture, in nits:

| | By hand | Highlight on top | Measured against the whole material model |
|---|---:|---:|---|
| Candle | 0.138 | 14% | within 1% |
| Room | 3.66 | 6% | within 1% |
| Street | 0.51 | 8% | within 1% |
| Noon | 5,730 | 7% | within 1% |

**Gaps.**
- The window ran on lavapipe only: on Linux under Xvfb, there also with the window manager openbox, where the keys were pressed, and in CI on Windows without a hand. No real GPU and no real display. Minimizing gives a size of 0 on Windows alone; on Linux the run without a hand sets that size itself.
- The dynamic resolution was fed with real times, but of a software driver on a shared machine. Whether it is calm on a display is for the GTX 650 to show.
- While somebody pulls at the border of a window, Windows holds the program's loop; pictures then come with its redraw events only.
- The table rests on encyclopedias for most of the natural light; such rows are marked *Overview*. Not confirmed: the color of moonlight, night skies over a city, shops and stadiums, neon tubes, traffic lights, torches, classes of HDR monitors.
- The lamps of the four scenes cast no shadows, and light does not bounce: the light from the walls of the room is an even 10 lux, a guess.
- The color temperature is that of the light. A camera has no white balance before M6, so a room at 3,000 K looks orange, more than to an eye that is used to it.

**Questions for the owner.** The conservative answer was taken for each.
- May the debug views of albedo, roughness, metallic and mip level wait for M5? Proposal: yes, together with the environments from images, which are what one looks at them for.
- May screenshots of the finished picture wait for M5 (#143)? Proposal: yes. The editor can use offscreen surfaces and `read_surface` until then.
- Should the window have Wayland too? Proposal: not now. XWayland runs it, and Wayland brings more crates into the lock file.
- Should lights take kelvins as a field beside their color? Proposal: no. A color says the same, and the editor can keep the slider's value in its own component.
- `docs/light-reference.md` has gaps where only standards that cost money have the numbers. Proposal: leave them marked until a scene needs one.

#### M3i acceptance on Windows — 2026-12-26

**Accepted** by the coordinator at `dcd3046` on the GTX 650 under Windows, at 1920 by 1080; [PR 21](https://github.com/razedproduction/pragma.component-renderer/pull/21) is open.

| Check | Result |
|---|---|
| Pictures against M3h | 522 files, 0 differ, 0 picks lost. The chart and the four places were looked at and are right |
| Tests | 399 passed, 0 failed, 7 ignored; samples 24 passed |
| `window --frames 900 --size 1920x1080`, with and without `--no-vsync` | 897 frames, all steps, one device lost, exit code 0. Intervals of 16.7 ms with vsync, 0.8 to 7.0 ms without |
| Synchronization validation | no message, for `window --frames 200` and for `pass_images --only reference` |

Two tests fewer than on Linux: `outdated_compilations_are_stopped` and `a_compiler_that_disappears_or_fails_keeps_the_working_version` put a shell script in the place of the
compiler and are built on Unix only.

Medians of three runs in ms, M3h and then M3i:

| Scene | `GPU passes` | CPU `render()` |
|---|---|---|
| `still` | 2.023 and 2.024 | 0.256 and 0.252 |
| `lamps` | 4.949 and 4.952 | 0.588 and 0.586 |
| `statues` | 18.181 and 18.176 | 0.623 and 0.617 |

**Open.** The dynamic scale never had to move: every scene of the window is cheap enough for 60 Hz on this card. M4a gives the window a target time for that (`--target-ms`). Nobody pulled at the border by hand.

The five questions went to the owner; until there is an answer the proposals hold.

#### M3i acceptance on the GTX 650: commands

PowerShell, from the root of a clean clone. About five minutes apart from the builds; that is an estimate. The commands were not run on Windows.

```powershell
git fetch origin codex/renderer-m3h-quality-tiers codex/renderer-m3i-color-reference
$env:CARGO_PROFILE_RELEASE_LTO = "off"; $env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS = "16"
$steps = [ordered]@{ base = "ea1cc918661f10a301ee023e3fcac40c790f0c32"; end = "origin/codex/renderer-m3i-color-reference" }
foreach ($s in $steps.Keys) {
  git switch --detach $steps[$s]
  cargo build --release -p pragma_renderer --all-features --examples
  New-Item -ItemType Directory -Force target\m3i\bin.$s | Out-Null
  Copy-Item target\release\examples\*.exe target\m3i\bin.$s
}
cargo build --release --locked --manifest-path examples/Cargo.toml
```

```powershell
# 1. Pictures against M3h at 1920 by 1080: must say "0 differ" and 0 picks.
#    The new pictures reference_*.rgba8 in target\m3i\end are the chart and the four places, to look at.
foreach ($s in "base", "end") { & target\m3i\bin.$s\pass_images.exe --adapter any --size 1920x1080 --out target/m3i/$s | Out-Null }
$root = (Resolve-Path target\m3i\base).Path; $other = (Resolve-Path target\m3i\end).Path
$files = @(Get-ChildItem -File $root | Where-Object { $_.Extension -in ".rgba8", ".rgba16f" })
$bad = @($files | Where-Object { (Get-FileHash $_.FullName).Hash -ne (Get-FileHash $_.FullName.Replace($root, $other)).Hash })
"$($files.Count) pictures, $($bad.Count) differ"; $bad.Name
$new = Get-Content target\m3i\end\picks.txt
"picks that differ: $(@(Get-Content target\m3i\base\picks.txt | Where-Object { $_ -notin $new }).Count)"
```

```powershell
# 2. The patches and gray cards in nits: 2 passed.
$env:PRAGMA_RENDERER_GPU = "required"
cargo test --release -p pragma_renderer --all-features --test reference
```

```powershell
# 3. The window without a hand: about 15 seconds, a line for each step, at the end "all steps done, 1 device lost" and 0.
examples\target\release\window.exe --frames 900 --size 1920x1080; $LASTEXITCODE
```

```powershell
# 4. The same under the Vulkan SDK's layer: must end with "no message".
python tools/validated.py -- examples\target\release\window.exe --frames 200
```

```powershell
# 5. By hand, a minute: pull at the border, minimize and restore, L, then S three times for the dynamic scale and M for four samples.
#    The title has the scale and the frame rate; the scale must come to rest.
examples\target\release\window.exe --size 1920x1080
Remove-Item Env:PRAGMA_RENDERER_GPU, Env:CARGO_PROFILE_RELEASE_LTO, Env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS
```

## M4 — 2D (0.4.0)

In three parts (corrected on 2026-12-26). In one, sprites would wait for text, tile maps and light, and a review would have to look at three kinds of work at once. The order follows what needs what: M4b draws
its glyphs, tiles and shapes in the layers, cameras and order of M4a; M4c lights what the two draw and needs their data to be settled. Each part ends with something of use by itself.

- [x] UI path (DECISIONS #35, #55): textured triangle lists with scissor rectangles after post,
      at native resolution (editor slice R2)

### M4a — Sprites, 2D cameras and composition

- [x] Sprites as persistent objects and as an immediate list; atlases with named or numbered rectangles that do not bleed; blend modes. `Scene2dCommands`, `SpriteAtlas`, `SpriteBlend` (DECISIONS #144, #146, #147); `neighbours_in_an_atlas_never_show`, `blend_modes_are_what_they_say`, `textures_come_straight_or_premultiplied`
- [x] Spatial frames for 2D: precision far away from the origin. `far_away_is_like_near`: the same bytes at the origin, 10¹² units away, and in a frame as far away again (#145)
- [x] Order by layer, then z or y; stable, whatever the number of workers; batches never change it. `everything_seen_is_drawn_in_its_order`, against a model written on its own (#148)
- [x] Fast: culled, instanced, next to no work for sprites that stay; 1,000, 10,000 and 100,000 measured. 5 microseconds for the feature while they stay, about 0.1 for each that moves; the numbers are in the record below (#151)
- [x] 2D cameras, several for each target; pixel-perfect mode. `cameras_share_targets_and_textures`, `pixel_perfect_pictures_have_whole_pixels`, `a_turned_sprite_keeps_its_pixels_while_it_moves` (#150)
- [x] Composition: world layers into `SceneColor` in nits, with or without a depth test, overlay layers into `Output`, in a defined order with the UI. `sprites_stand_in_and_over_a_3d_scene`, and the pictures `sprites_models*` (#149)
- [x] A program with 2D alone, without anything of 3D. `two_dimensions_alone_bring_nothing_of_the_third`; start and memory below
- [x] Antialiasing, internal resolution, picks, debug views, capture and a lost device: each defined for sprites. #152; `sprites_stand_in_and_over_a_3d_scene`, `frames_with_sprites_repeat`, `a_capture_has_the_world_sprites`, `debug_lines_are_drawn_in_2d_views`
- [x] Pictures: sorting, blending, pixel-perfect, atlas edges, rotation and scale, over and in 3D, 2D alone. eleven scenes `sprites_*` in `pass_images`, expected on Linux and on Windows, and under the validation layer
- [x] A 2D scene and a composition in `examples/window` (DECISIONS #37, #142); a target time for its dynamic scale. keys `6`, `7` and `P`, and `--target-ms`; both in `--frames` and in CI (#154)
- [x] Pictures and picks of before are the same; the default 3D times do not grow. 255 files, 0 differ; times on lavapipe equal within the spread. The card has to confirm the times
- [x] Acceptance on the GTX 650 under Windows: pictures, times, validation, the window

#### M4a implementation review — 2026-12-26

Range `05758bf..` the commit with this record, on `codex/renderer-m4a-2d`. The review was the author's own.

**API impact.** `d2::Scene2d` with all that belongs to it is new; the changelog has the list. For others: `FrameCounters` has two new fields, views may be overlays, and `DebugLines` draws in views without a depth
texture. No shader of before changed, and the 3D crates have no new pipeline.

**Checks**, on lavapipe (LLVM 20.1.2) if nothing else is said:

| Check | Result |
|---|---|
| `pass_images` against `dcd3046` at 960 by 540, picks included | 255 files, 0 differ |
| Expected pictures | 11 more, 146 in all; the 135 of before unchanged |
| Tests, release, all features, GPU required | 448 passed, 0 failed, 7 ignored; 446 on Windows, without the two that need Unix |
| The order of what is drawn against a simple model written on its own, 6 worlds of 150 frames with 1 to 3 workers | equal in every frame |
| Sprite scenes with the least limits a device may have | the same pictures |
| Sprite scenes, tests and `window --frames`, also with `--target-ms 3`, under synchronization validation | no message |
| `frame_budget` with the sprite scenes under validation, in CI | no message |
| Allocations of a frame | 736, with 500 and with 40,000 moving sprites, on 1 and on 4 workers |
| Format, Clippy, docs, each feature, MSRV 1.88, `cargo deny` over three lock files, audit, shader hashes | pass |
| CI | [run 51901852982](https://github.com/razedproduction/pragma.component-renderer/actions/runs/51901852982) on `bd6c471`, the last commit with code: 13 jobs green, the longest 10:06 min. After it only this record changed, and `ci.yml`: the trigger is out, and the window's two runs on Windows are two steps, because PowerShell does not stop at the first that fails |

**What the tests catch.** Each of these made the tests named fail, and was taken back. The first run of this list found three that nothing noticed but the pictures; there are tests for them now.

| Changed | Fails |
|---|---|
| Taps in an atlas not kept half a texel inside | `neighbours_in_an_atlas_never_show` |
| Straight textures not multiplied by their alpha | `textures_come_straight_or_premultiplied` |
| Ids also where a texture is nearly transparent | the same |
| No whole pixels in pixel-perfect pictures | `a_turned_sprite_keeps_its_pixels_while_it_moves` |
| Pixels on the border of two texels take the one before | `a_pixel_between_two_texels_has_the_next_one` |
| A sprite that moves never makes the list anew | `everything_seen_is_drawn_in_its_order`, `still_sprites_cost_nothing` |
| Order of spawning turned around | `everything_seen_is_drawn_in_its_order` |

**Found on the way.** Lavapipe on Windows and on Linux drew other columns in sprites with the nearest filter whose texels are 7.5 pixels large, say: every other border then goes through the middle of a pixel,
and rounding decided. Such pixels now always go to the next texel. The pictures of the two systems, which CI compares, found it; no test had.

**Speed of sprites.** Four cores without a GPU, medians in ms. "All" is `render()`; on Null about 0.6 ms of it is the copy of the picture. GPU time is that of a software driver at 1280 by 720, and says
nothing about a card.

| Scene | Null: all / sprites | Lavapipe: `render()` / GPU | Uploaded |
|---|---|---|---:|
| 1,000 still | 0.63 / 0.005 | 0.13 / 12.4 | 64 B |
| 10,000 still | 0.62 / 0.005 | 0.17 / 23.9 | 64 B |
| 100,000 still | 0.62 / 0.005 | 0.20 / 68.8 | 64 B |
| 1,000 moving | 0.77 / 0.09 | 0.24 / 12.4 | 64 KB |
| 10,000 moving | 1.76 / 0.96 | 1.40 / 24.7 | 0.64 MB |
| 100,000 moving | 12.5 / 9.2 | 17.0 / 65.8 | 6.4 MB |
| 10,000 given anew in every frame, unchanged | 0.74 / 0.004 | 0.57 / 23.8 | 64 B |

The compared layouts are in decision #151. Of the 9.2 ms for 100,000 moving sprites 7.3 are the change of the records in order, on one thread and bound by memory; the lists are made on the pool.

**2D alone.** One sprite, a surface of 1280 by 720. Without `Scene3d` in the list there is no pipeline of any 3D shader (a test counts them) and none of its passes; a frame has three: clear, sprites, output.

| | Renderer made | First picture | Memory of the process |
|---|---:|---:|---:|
| Null, 2D alone | 1.6 ms | 3.2 ms | |
| Null, with 3D | 6.8 ms | 8.5 ms | |
| Lavapipe, 2D alone | 42 ms | 85 ms | 53 MiB |
| Lavapipe, with 3D | 308 ms | 368 ms | 95 MiB |

Memory on the device is 13.8 MiB in both: nearly all is the pictures and the ring, and the 3D scene takes its buffers when it has objects.

**3D as before.** Lavapipe, three runs in turns, M3i and then M4a:

| Scene | GPU passes | CPU `render()` |
|---|---|---|
| `still` | 29.2 and 29.4 | 0.343 and 0.357 |
| `lamps` | 62.7 and 60.9 | 0.573 and 0.549 |
| `statues` | 201.8 and 205.6 | 0.574 and 0.562 |

Equal within the spread, which reaches 20% on this shared machine. The card has to say it exactly.

**Left from M3i.** `window --target-ms 3` on lavapipe goes from 1 to 0.5 and rests there; with 25 ms it stays at 1. The two tests that Windows does not build are named in the acceptance of M3i above. Tests
new in M4a are built on both systems.

**What does not apply to sprites, or not yet.**
- Samples, tiers, fog and lights: sprites have none of them (#152). The debug views of `Scene3d` show meshes; world sprites are drawn over them as they are.
- A capture in nits has no overlay sprites, as it is taken before them. The UI gives no ids.
- In 3D views sprites are sorted by layer and z like everywhere, not by distance; those that overlap each other at an angle need layers. They have no anisotropic filter, so at a flat angle they are soft.

**Gaps.**
- No real GPU saw any of this.
- The first sprite of a blend mode or of a surface format compiles its pipeline in that frame, with a wait. There is no prewarming for sprites yet.
- `hot-reload` was not tried with the sprite shaders.
- 100,000 moving sprites change their records on one thread. The pool could do it in ranges; more code, and nobody needs it yet.
- A texture that is still on its way is white, one that failed is magenta. A render texture that is sampled in the view that draws it is magenta too.
- Multiply in an overlay picture that is pixel-perfect works among the sprites of that camera, not on what lies below the picture.
- `pragma_rhi`: a depth attachment cannot be for reading alone, so sprites with a depth test load and store it; and its screening of shaders refuses `UnpackHalf2x16` and 16-bit integers, so the shader unpacks half floats by
  hand. Neither costs a picture. Both would be small additions there.
- `window` was looked at under Xvfb: the pixel world, the composition, the bars. Nobody pressed the new keys by hand.

**Questions for the owner.** The conservative answer was taken for each.
- The bars of a letterbox have the color of the camera's background. Black instead, or a color of their own? Proposal: leave it.
- A sprite without an `object` hides what is below it from a pick, as a wall does. Proposal: leave it; a flag can come when an editor needs it.
- Overlay sprites are always below the UI. Proposal: leave it (#149).
- A draw without instances was faster on the software driver (60 in place of 75 ms for 100,000 sprites), but needs a fifth storage buffer in the vertex stage. If `sprites100k` is slow on the GTX 650: try it there? Proposal: only then.
- Should pipelines of sprites be made ahead, as for the quality modes? Proposal: with M4b, when text and shapes add theirs.
- Custom sprite materials are designed and not built (#153). Proposal: after M4c, which settles what a lit sprite needs.

#### M4a acceptance on Windows — 2026-12-26

**Accepted** by the coordinator at `8c52cd5` on the GTX 650 under Windows, at 1920 by 1080, but for the defect below; [PR 22](https://github.com/razedproduction/pragma.component-renderer/pull/22) is open.

| Check | Result |
|---|---|
| Pictures against M3i | 538 files, 0 differ, 0 picks lost. The new sprite pictures were looked at and are right |
| Tests | 446 passed, 0 failed, 7 ignored; samples 24 passed |
| Synchronization validation | no message, for the window, `--only sprites` and the test `sprites` |
| `window --frames 900 --size 1920x1080` | 884 frames, all steps, one device lost, exit code 0 |
| `--target-ms 3` and `--target-ms 1` | met at full size (1.33 ms at 1061 by 577); at rest at 0.5 |
| Start, 2D alone and with 3D | 69 to 73 and 195 to 200 ms for the renderer, 93 and 217 ms to the first picture |

3D, medians of three runs in ms, M3i and then M4a; the CPU is equal within the spread:

| Scene | `GPU passes` |
|---|---|
| `still` | 2.024 and 2.024 |
| `lamps` | 4.948 and 4.944 |
| `statues` | 18.184 and 18.182 |

Sprites, medians in ms:

| Scene | `GPU passes` | CPU `render()` | of it sprites |
|---|---|---|---|
| `sprites1k` | 1.42 | 0.15 | 0.008 |
| `sprites10k` | 1.83 | 0.15 | 0.008 |
| `sprites100k` | 4.45 | 0.16 | 0.009 |
| `moving1k` | 1.42 | 0.50 | 0.29 |
| `moving10k` | 1.84 | 3.8 | 2.96 |
| `moving100k` | 4.4 to 17.4 between runs | 36 | 28 |
| `instant10k` | 2.02 | 1.04 | 0.012 |

- Drawing without instances is not needed: `sprites100k` is fast on the card.
- A moving sprite costs 0.28 microseconds there, three times what it does on the machine of the review above. M4b begins with that.
- At a scale of 0.5 the room took 1.85 ms, at full size 1.55: the upscaler costs about as much as the scene saves. It matters only in scenes as cheap as this one, and the docs of the dynamic scale say so.
- The memory of the process is unknown on Windows, and `start` says that.

**Fixed after it.** A pixel-perfect picture larger than a texture may be made every `render()` fail with `LimitExceeded`: one wrong value stopped all views. Such a camera is left out with a
warning now, as others that see nothing. Read in the code by the coordinator, and tried then:

- A luminance that is negative or not finite was taken as it was: such a layer is left out with a warning now. So is a camera with a background that is not finite.
- A color above 65504 did not become infinite in the record, because the shader unpacks half floats by hand and makes 65536 of it. It could in scene color, as could a color times the luminance:
  that is limited to 65504 now, and the background too. lavapipe rounds toward zero there and hides a missing limit; the sum of blended sprites is not limited, as nowhere in 3D.
- The parallel sort of more than 8,192 new sprites had no test. It has one now, with 1, 2 and 4 workers against a plain sort, and it was right.
- `window --target-ms` says "scale:" once.

#### M4a acceptance on the GTX 650: commands

PowerShell, from the root of a clean clone. The commands were not run on Windows.

```powershell
git fetch origin codex/renderer-m3i-color-reference codex/renderer-m4a-2d
$env:CARGO_PROFILE_RELEASE_LTO = "off"; $env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS = "16"
$steps = [ordered]@{ base = "dcd3046"; end = "origin/codex/renderer-m4a-2d" }
foreach ($s in $steps.Keys) {
  git switch --detach $steps[$s]
  cargo build --release -p pragma_renderer --all-features --examples
  New-Item -ItemType Directory -Force target\m4a\bin.$s | Out-Null
  Copy-Item target\release\examples\*.exe target\m4a\bin.$s
}
cargo build --release --locked --manifest-path examples/Cargo.toml
```

```powershell
# 1. Pictures against M3i at 1920 by 1080: must say "0 differ" and 0 picks.
#    The new pictures sprites_*.rgba8 in target\m4a\end are to look at.
foreach ($s in "base", "end") { & target\m4a\bin.$s\pass_images.exe --adapter any --size 1920x1080 --out target/m4a/$s | Out-Null }
$root = (Resolve-Path target\m4a\base).Path; $other = (Resolve-Path target\m4a\end).Path
$files = @(Get-ChildItem -File $root | Where-Object { $_.Extension -in ".rgba8", ".rgba16f" })
$bad = @($files | Where-Object { (Get-FileHash $_.FullName).Hash -ne (Get-FileHash $_.FullName.Replace($root, $other)).Hash })
"$($files.Count) pictures, $($bad.Count) differ"; $bad.Name
$new = Get-Content target\m4a\end\picks.txt
"picks that differ: $(@(Get-Content target\m4a\base\picks.txt | Where-Object { $_ -notin $new }).Count)"
```

```powershell
# 2. 3D times in turns: must be equal within the spread.
foreach ($run in 1, 2, 3) { foreach ($scene in "still", "lamps", "statues") { foreach ($s in "base", "end") {
  $out = & target\m4a\bin.$s\frame_budget.exe --adapter any --size 1920x1080 --scene $scene
  $out | Select-String "CPU render", "GPU passes" | ForEach-Object { "$s $run $($_.Line)" } | Tee-Object -Append target\m4a\times.txt
} } }
```

```powershell
# 3. Sprites: still, moving, 1,000 to 100,000. Then start and memory of 2D alone and with 3D.
foreach ($run in 1, 2, 3) {
  $out = & target\m4a\bin.end\frame_budget.exe --adapter any --size 1920x1080 --scene flats
  $out | Select-String "CPU render", "GPU passes" | ForEach-Object { "$run $($_.Line)" } | Tee-Object -Append target\m4a\sprites.txt
}
foreach ($run in 1, 2) { & target\m4a\bin.end\frame_budget.exe --adapter any --size 1920x1080 --scene start | Tee-Object -Append target\m4a\start.txt }
```

```powershell
# 4. The window without a hand. With a target of 3 ms the line "scale:" says where the scale came to rest.
#    If the card makes 3 ms at full size, it says so: then try 1.
examples\target\release\window.exe --frames 900 --size 1920x1080; $LASTEXITCODE
examples\target\release\window.exe --frames 900 --size 1920x1080 --target-ms 3; $LASTEXITCODE
```

```powershell
# 5. With the Vulkan SDK's layer: each must end with "no message".
python tools/validated.py -- examples\target\release\window.exe --frames 200
python tools/validated.py -- target\m4a\bin.end\pass_images.exe --adapter any --only sprites --size 1920x1080 --out target/m4a/validated
$env:PRAGMA_RENDERER_GPU = "required"
python tools/validated.py -- cargo test --release -p pragma_renderer --all-features --test sprites -- --nocapture --test-threads 1
```

```powershell
# 6. By hand, a minute: 6 for the pixel world, P twice, pull at the border; 7 for sprites in 3D, S three times; L in both.
examples\target\release\window.exe --size 1920x1080
Remove-Item Env:PRAGMA_RENDERER_GPU, Env:CARGO_PROFILE_RELEASE_LTO, Env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS
```

### M4b — Tile maps, text and shapes

- [x] Moving sprites on the pool, in ranges of slots (DECISIONS #155)
- [x] Tile maps that stay on the GPU, culled by part: flips, quarter turns, animated tiles, changes of single tiles, several maps, spatial frames. `a_map_is_like_a_sprite_for_each_tile`, `maps_have_no_seams`, `a_map_uploads_what_changed`, `tiles_are_animated` (#157)
- [x] 9-slice sprites, edges stretched or repeated, in the world and in overlays. `a_slice_is_like_its_parts` (#158)
- [x] Text as glyph quads from an atlas of the engine, coverage and MSDF, with outline and shadow; an atlas shared with the UI. `coverage_is_like_sprites`, `distances_are_sharp`, `the_ui_path_shares_an_atlas` (#159)
- [x] Vector shapes from distance functions: circle, ring, rectangle, line, arc, pie, triangle. `shapes_cover_what_they_should`, against coverage counted from 144 points in each pixel, turned, scaled and stretched (#160)
- [x] One order with sprites, the same layers, blend modes, cameras, picks, captures and lost device. `kinds_have_one_order`, `changes_repeat_and_leave_nothing`, `nonsense_is_left_out` (#156)
- [x] Pipelines ahead of time. `everything_can_be_made_ahead_of_time`: nothing is compiled at first use (#161)
- [x] Pictures: six scenes `kinds_*` in `pass_images`, over and in 3D with the teapot and Suzanne, 2D alone, pixel-perfect; the key `8` of `examples/window`, also in `--frames`
- [x] Pictures and picks of before are the same. 278 files, 0 differ
- [x] Acceptance on the GTX 650 under Windows: pictures, times, validation, the window

#### M4b implementation review — 2026-12-26

Range `1ddc311..` the commit with this record, on `codex/renderer-m4b-2d-content`. The review was the author's own.

**API impact.** New: `Drawable`, `TileMap` and what belongs to it, `NineSlice`, `Text`, `Shape`, `Scene2dCommands::set_tiles`, `UiTexture::AssetCoverage`; the changelog has the list. `spawn_sprite`, `update_sprite` and
`draw_sprite` take `impl Into<Drawable>` in place of `Sprite`: calls with a sprite compile as they are, implementations of the trait and calls that leave the type to be inferred (`..Default::default()` alone) do not.
For extensions: `ResidentBuffer::parts`, `PrepareContext::places`, `PrepareContext::register_pipeline`, `BindLayouts::draw_data`, `PassContext::draw_data_bind_group`. No shader of the 3D scene changed.

**Checks**, on lavapipe (LLVM 20.1.2) if nothing else is said:

| Check | Result |
|---|---|
| `pass_images` against `1ddc311` at 960 by 540, picks included | 278 files, 0 differ |
| Expected pictures | 6 more, 152 in all; the 146 of before unchanged |
| Tests, release, all features, GPU required | 489 passed, 0 failed, 7 ignored |
| All pictures under synchronization validation; the test `kinds`; `window --frames 120` with two lost devices | no message |
| The new scenes with the least limits a device may have, on 1 worker | the same pictures |
| Allocations of a frame with a map, texts and shapes that change, and 500 or 40,000 moving sprites | 928 each, on 1 and on 4 workers |
| Format, Clippy, docs, each feature, samples, audit, shader hashes | pass |
| MSRV 1.88, `cargo deny` over three lock files, Windows | in CI only |
| CI | [run 51918039845](https://github.com/razedproduction/pragma.component-renderer/actions/runs/51918039845) on `eed37da`, the last commit with code: 13 jobs green, the longest 10:36 min. The tests of 2D are in the job of the scenes: in the longest one they brought it to 14:41 on a slow machine. After it only this record changed, and `ci.yml`: the trigger is out |

**What the tests catch.** Each of these was made, looked at with the test `kinds`, and taken back:

| Changed | Fails |
|---|---|
| Tile: taps may leave their tile | `a_map_is_like_a_sprite_for_each_tile`, `maps_have_no_seams` |
| Tile: quarter turns ignored; a pixel on the border of two texels takes the one before | `a_map_is_like_a_sprite_for_each_tile` |
| Map: a changed tile goes to another row | the same, `tiles_are_animated` |
| Map: a part that got its first tile is not noticed | `a_map_uploads_what_changed` |
| 9-slice: the last repeat is cut | `a_slice_is_like_its_parts` * |
| Text: one channel in place of the median of three; edges twice as wide; a shadow counts for picks | `distances_are_sharp` (* the first and the last) |
| Shape: the border outside of the edge; two radii exchanged; the direction of the distance lost | `shapes_cover_what_they_should` (* the last) |

Those with a star went unnoticed at first; the tests have fractional repeats, channels that differ, opaque shadows and stretched shapes for them now.

**Found on the way.**
- With the least limits a device may have, all of the new kinds were missing from the pictures, with a warning: their stages had five storage buffers. The picture run with those limits found it, no test did. Hence
  the group 3 without objects (#156).
- A 9-slice at a mip level of exactly 1 read its edges in two ways, for each four pixels anew: rounding decided. Lavapipe on Windows and on Linux disagreed, and CI saw it. Levels that are nearly whole are whole now
  in the new kinds. Sprites have the same line and keep it, as their pictures were to stay; see the questions.
- Tiles in a texture were slow to change (#157). A shadow from three channels had specks (#159).
- All shaders of 2D were loaded at the start, 12 ms more for a program with sprites alone. They come with their first pipeline now (#161).
- A pick on the edge of a small text differed between two versions of lavapipe: half of that pixel was covered, exactly. The scene has moved by a third of a pixel.
- The script of `window` waited for one lost device only.

**Speed.** Four cores without a GPU, 1 worker on Null. "All" is `render()`; on Null about 0.5 ms of it is the copy of the picture. GPU time is that of a software driver at 640 by 360, and says nothing about a card.

| Scene | Null: all / sprites, ms | Lavapipe: `render()` / GPU, ms | Uploaded |
|---|---|---|---:|
| `tilemap`: two maps of 4,096 by 4,096, still | 0.70 / 0.011 | 0.15 / 4.9 | 64 B |
| `scrolling`: they move | 0.63 / 0.051 | 0.15 / 4.9 | 128 B |
| `digging`: they move, and 100 tiles change in each frame | 0.59 / 0.064 | 0.28 / 5.4 | 8 KB |
| `text8k`: 7,296 glyphs | 0.66 / 0.009 | 0.18 / 10.6 | 64 B |
| `outlined8k`: the same with outlines | 0.60 / 0.009 | 0.21 / 16.9 | 64 B |
| `shapes1k` | 0.65 / 0.009 | 0.14 / 4.0 | 64 B |
| `shapes10k` | 0.78 / 0.011 | 0.17 / 12.4 | 64 B |

The two maps are 32 instances. A map of that size takes 32 MB on the device, and as much for the copy that says what changed, beside the tiles of the program.

**As before.** M4a and then M4b, in turns:

| Scene | Times, ms |
|---|---|
| Still sprites, 10,000 and 100,000, Null, eight runs, median `render()` | 0.607 and 0.612; 0.622 and 0.630 |
| `moving1k`, sprites alone, 1 and 4 workers | 0.126 and 0.099; 0.114 and 0.096 |
| `moving100k`, the same | 11.6 and 7.6; 12.1 and 6.0 |
| `sprites10k`, lavapipe, GPU, two runs | 11.3, 13.5 and 11.6, 12.2 |
| Start of 2D alone, lavapipe, renderer made and first picture, medians of three runs | 27.1 and 60.4; 26.1 and 61.7 |
| Start with 3D, the same | 283.8 and 316.6; 302.1 and 337.5 |
| `statues`, lavapipe, GPU, medians of four runs | 185.9 and 188.5 |

The last line is 1.4% more; the runs of the two overlap (183.5 to 189.3 and 187.6 to 189.7), and neither shaders nor passes of that scene changed. The start with 3D is 6% more in these runs (278 to 286 and 288 to 304), while on Null it is
shorter (8.1 and 6.9 ms); two runs before gave 270 and 307 against 289 and 298. Whether either is more than chance the card has to say: both are among the commands.

**Gaps.**
- No real GPU saw any of this. Two things are open for the GTX 650: a tile is read from a storage buffer for every pixel, and shapes have a branch for each form.
- A pick gives the map, not the tile: `Camera2d::position_at` and `TileMap::tile_at` do, for 2D cameras.
- Tiles of a map are at most 8,191 different ones, in one texture. Parts without tiles take memory.
- Glyphs are not culled one by one: a text is in view or not. Long documents should be a text for each paragraph.
- A new glyph in an atlas that is a texture asset replaces the whole page (`replace_texture`); there are no partial updates of assets. The UI path has them for pages of its own.
- The UI path itself draws no MSDF.
- Polygons are triangles only.
- `hot-reload` was not tried with the new shaders.
- `pragma_rhi`: a draw allocates about once where the pipeline changes, so many changes of kind within a layer make a frame allocate; and an upload of a texture region allocates several times. Neither was changed there.

**Questions for the owner.** The conservative answer was taken for each.
- `SliceFill::Repeat` repeats a whole number of times, a little stretched. Another one that cuts the last? Proposal: when somebody needs it.
- Shapes and distance text have hard edges in pixel-perfect pictures, as sprites have. Proposal: leave it.
- The border of a shape lies inside of its edge. Proposal: leave it; so the size of a shape is what one gives.
- Should sprites take whole mip levels too where they nearly are? At exactly half size the texels at the edge of a rectangle may differ between drivers. It can change single pixels of old pictures. Proposal: yes, with M4c.
- Row 0 of a map is the uppermost, as in map editors and textures, while y grows upward. Proposal: leave it.
- Translucent text shows its outline through the face. Proposal: leave it, and say so; whole texts fade better as a layer.
- A shadow does not count for picks, an outline does. Proposal: leave it.

#### M4b acceptance on Windows — 2026-12-26

**Accepted** by the coordinator at `9e9c41b` on the GTX 650 under Windows, at 1920 by 1080, three runs in turns with `1ddc311`, but for the defect below.

| Check | Result |
|---|---|
| Pictures against M4a | 560 files, 0 differ, 0 picks lost. The six pictures `kinds_*` were looked at and are right |
| Tests | 487 passed, 0 failed, 7 ignored; samples 24 passed |
| Synchronization validation | no message, for `window --frames 200`, `pass_images --only kinds` and the tests `sprites` and `kinds` |
| `window --frames 900`, twice | all steps, two devices lost, exit code 0 |
| Not checked | the window by hand, `hot-reload` |

Medians in ms, M4a and then M4b:

| Scene | `GPU passes` | CPU `render()` |
|---|---|---|
| `still`, `lamps`, `statues` | 2.02 and 2.02, 4.95 and 4.94, 18.17 and 18.18 | |
| `sprites10k`, `sprites100k` | 1.856 and 1.862, 4.502 and 4.570 | |
| `moving1k`, `moving10k`, `moving100k` | as before | 0.50 and 0.47, 3.89 and 2.52, 36.3 and 21.3 |
| First picture, 2D alone and with 3D | | 90.7 and 92.3, 213.6 and 217.8 |

| New scene | `GPU passes` | CPU `render()` |
|---|---|---|
| `tilemap`, `scrolling`, `digging` | 3.77, 3.78, 3.78 | 0.17, 0.19, 0.27 |
| `text8k`, `outlined8k` | 1.99, 3.41 | 0.16, 0.16 |
| `shapes1k`, `shapes10k` | 1.59, 2.53 | 0.15, 0.16 |

- What `statues` took more on lavapipe was chance. A buffer read for each pixel of a map is fine on the card.
- 100,000 still sprites take 1.5% more GPU time, in every run. The code of `pragma.sprite` does the same as before, but the compiler puts it in another order since the shared part is a module of its
  own; which part of that costs the time is not known. Accepted.
- The start takes 2 to 4 ms more until the first picture.

**Fixed after it.** The shader of tile maps took its derivatives behind the way out for an empty tile. Where only some of four neighbouring pixels have a tile, their value is undefined, and with it the mip
level. Read in the code by the coordinator. lavapipe shows nothing of it: all pictures are the same after the correction. The GTX 650 does, `9e9c41b` against `d4159fc` at 1920 by 1080: of 572 pictures only
`kinds_models` is another, in `rgba8` and `rgba16f`, by 11 pixels at the edges of tiles and up to 22 of 255 in a channel; no pick is lost. Tile maps got faster there, `tilemap` from 3.77 to 3.62 ms and
`scrolling` from 3.78 to 3.63 (GPU, medians of three runs in turns). So the test guards against something real: it looks for this in the SPIR-V of all packages
(`no_shader_takes_derivatives_where_only_some_pixels_come_by`). It found this one place, in all three fragment shaders, and no other. It lets two things pass, and `docs/shaders.md` says so: derivatives after
a `discard`, as in the grid and the levels of detail of 3D, and four in `pragma/maps.slang` behind a branch that is the same for a whole triangle.

#### M4b acceptance on the GTX 650: commands

PowerShell, from the root of a clean clone. The commands were not run on Windows.

```powershell
git fetch origin codex/renderer-m4a-2d codex/renderer-m4b-2d-content
$env:CARGO_PROFILE_RELEASE_LTO = "off"; $env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS = "16"
$steps = [ordered]@{ base = "1ddc311"; end = "origin/codex/renderer-m4b-2d-content" }
foreach ($s in $steps.Keys) {
  git switch --detach $steps[$s]
  cargo build --release -p pragma_renderer --all-features --examples
  New-Item -ItemType Directory -Force target\m4b\bin.$s | Out-Null
  Copy-Item target\release\examples\*.exe target\m4b\bin.$s
}
cargo build --release --locked --manifest-path examples/Cargo.toml
```

```powershell
# 1. Pictures against M4a at 1920 by 1080: must say "0 differ" and 0 picks.
#    The new pictures kinds_*.rgba8 in target\m4b\end are to look at.
foreach ($s in "base", "end") { & target\m4b\bin.$s\pass_images.exe --adapter any --size 1920x1080 --out target/m4b/$s | Out-Null }
$root = (Resolve-Path target\m4b\base).Path; $other = (Resolve-Path target\m4b\end).Path
$files = @(Get-ChildItem -File $root | Where-Object { $_.Extension -in ".rgba8", ".rgba16f" })
$bad = @($files | Where-Object { (Get-FileHash $_.FullName).Hash -ne (Get-FileHash $_.FullName.Replace($root, $other)).Hash })
"$($files.Count) pictures, $($bad.Count) differ"; $bad.Name
foreach ($picks in "picks.txt", "sprite_picks.txt") {
  $new = Get-Content target\m4b\end\$picks
  "$picks that differ: $(@(Get-Content target\m4b\base\$picks | Where-Object { $_ -notin $new }).Count)"
}
```

```powershell
# 2. In turns with M4a: 3D and still sprites must be equal within the spread, moving ones faster.
foreach ($run in 1, 2, 3) { foreach ($scene in "still", "lamps", "statues", "sprites10k", "sprites100k", "moving1k", "moving10k", "moving100k") { foreach ($s in "base", "end") {
  $out = & target\m4b\bin.$s\frame_budget.exe --adapter any --size 1920x1080 --scene $scene
  $out | Select-String "CPU render", "of it sprites", "GPU passes" | ForEach-Object { "$s $run $scene $($_.Line)" } | Tee-Object -Append target\m4b\times.txt
} } }
```

```powershell
# 2b. Start of 2D alone and with 3D, in turns: equal within the spread.
foreach ($run in 1, 2, 3) { foreach ($s in "base", "end") {
  & target\m4b\bin.$s\frame_budget.exe --adapter any --size 1920x1080 --scene start | ForEach-Object { "$s $run $_" } | Tee-Object -Append target\m4b\start.txt
} }
```

```powershell
# 3. The new kinds. Of interest: GPU passes of tilemap (a buffer read for each pixel) and of shapes10k.
foreach ($run in 1, 2, 3) { foreach ($scene in "tilemap", "scrolling", "digging", "text8k", "outlined8k", "shapes1k", "shapes10k") {
  $out = & target\m4b\bin.end\frame_budget.exe --adapter any --size 1920x1080 --scene $scene
  $out | Select-String "uploaded", "CPU render", "of it sprites", "GPU passes" | ForEach-Object { "$run $scene $($_.Line)" } | Tee-Object -Append target\m4b\kinds.txt
} }
```

```powershell
# 4. The window without a hand: must say "all steps done, 2 device lost" and 0.
examples\target\release\window.exe --frames 900 --size 1920x1080; $LASTEXITCODE
```

```powershell
# 5. With the Vulkan SDK's layer: each must end with "no message".
python tools/validated.py -- examples\target\release\window.exe --frames 200
python tools/validated.py -- target\m4b\bin.end\pass_images.exe --adapter any --only kinds --size 1920x1080 --out target/m4b/validated
$env:PRAGMA_RENDERER_GPU = "required"
python tools/validated.py -- cargo test --release -p pragma_renderer --all-features --test sprites --test kinds -- --nocapture --test-threads 1
```

```powershell
# 6. By hand, a minute: 8 for the map with a panel, text and a shape; P twice, pull at the border, L.
examples\target\release\window.exe --size 1920x1080
Remove-Item Env:PRAGMA_RENDERER_GPU, Env:CARGO_PROFILE_RELEASE_LTO, Env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS
```

### M4c — Light in 2D

- [x] 2D lighting (DECISIONS #24, #162 to #165, #167): global, point, spot and directional lights; tiled light
      assignment, on the CPU with the clusters of 3D instead of in compute; normal-mapped and emissive sprites; light layers and
      unlit sprites; quantized lighting in pixel-perfect mode
- [x] World sprites in 3D views lit by the 3D clusters (DECISIONS #24, #166), per pixel instead of per vertex
- [x] Pictures: lit and normal-mapped sprites, tiles, panels, text and shapes; 2D alone, pixel-perfect, and in 3D with the
      teapot and Suzanne by day and by night

#### M4c implementation review — 2026-12-26

**What was built.** Decisions #162 to #168. The clusters of lights moved from the 3D crate to the core; 2D uses them with one slice. The five shaders have two more variants each, for lights of 2D and for the light of a 3D
scene. The SPIR-V without light is the same byte for byte as before.

**Evidence.**
- Every pixel of random scenes with all kinds of lights against the formulas of #163 written down once more in the test, at most 1 of 255 away: turned cameras, any zoom, 4e7 units from the origin, three grids, and pixel-perfect.
  `tests/lights_2d.rs` also has: relief under flips, turns, negative scale and turned tiles; maps larger than the picture; each kind lit, shining, unlit, added, multiplied and translucent; which layers a light reaches; lights on moving
  frames; two views; limits and nonsense; sprites in the light of a 3D scene from both sides, and at half its resolution; pipelines ahead of time.
- As before without light: 291 files of `pass_images`, pictures and picks, are the same byte for byte as at `c76f010` on lavapipe. Five new pictures `lit_2d_*`; only these were added to the expected ones.
- A frame allocates as often with 400 lamps, of which a third moves, as with 8.
- Synchronization validation says nothing about the new tests and the whole run of `window`.
- 510 tests passed, 0 failed, 7 ignored. [CI](https://github.com/razedproduction/pragma.component-renderer/actions/runs/51947350573) on `e5c3a6f`, all 13 jobs, the longest 10 min 40 s; after it only this line and the temporary trigger changed.

**Times** on lavapipe with four cores at 1280 by 720, medians in ms. A 2D scene without lights is within the spread of `c76f010`, in turns: `sprites10k` 24.3 and 24.8 there, 25.4 and 24.5 here; `tilemap` 18.4 and 18.7, 18.4 and 18.1.

| Scene | Lamps in a tile, at most | `GPU passes` | CPU `render()` | of it 2D |
|---|---|---|---|---|
| `sprites10k` | none | 24.5 | 0.19 | 0.02 |
| `lamps4` | 4 | 48.0 | 0.24 | 0.04 |
| `lamps400` | 12 | 68.6 | 0.45 | 0.24 |
| `tilemap` | none | 18.1 | 0.17 | 0.02 |
| `tilelamps4` | 4 | 41.2 | 0.25 | 0.05 |
| `tilelamps400` | 12 | 63.7 | 0.46 | 0.24 |

**Found on the way.**
- *From M4b, and in `main`:* when the last tile map, 9-slice, text and shape was gone and the device was lost after that, the 2D feature bound a buffer of the old device and was shut off. The new step of `window` found it. Corrected, with a test that failed before.
- The lamps of a 3D scene were first looked up with the size of the scene instead of the view, wrong with `RenderResolution` below 1. The first test for it said nothing, because it never left full size; the one that stands fails with the old code.

**Gaps.**
- No shadows (#25, M5). A light has room for one.
- World sprites in 3D light have no highlights, and do not read the lighting inputs of #98.
- A lamp lights all sprites as if they lay in one plane, whatever their z.
- Text and shapes have no relief. Emission does not light neighbours, and glows only once there is bloom.
- Lights are gathered on one thread, up to 4,096 for a view. Many thousands that move would cost.
- A full tile leaves lamps out, with a warning; at the border of such a tile an edge can be seen.
- The first light of a program waits for its pipelines, unless `with_prewarmed_lights` was asked for.
- `pragma_rhi`: nothing new was needed.

**Questions for the owner.** The conservative answer was taken for each.
- Lights are assigned on the CPU, not in compute as #24 says: 3D does it so (#87), and 400 lamps take about 0.2 ms. Proposal: leave it.
- A layer is black where no light reaches, as soon as there is a light for it anywhere. Proposal: leave it; a global light makes it brighter.
- `Additive` and `Multiply` are never lit: they are light and shade themselves. Proposal: leave it.
- A light falls with the square of the distance from its height, faded at its range. Artists may want a curve of their own. Proposal: when somebody asks.
- In pixel-perfect pictures light has whole pixels, but no steps of brightness. Proposal: leave it; steps could be an option later.
- Should pipelines for light be made ahead without being asked? It doubles the work at the start of programs without light. Proposal: no.
- `scene_lights` is off by default, so world sprites in 3D stay as bright as their layer says. Proposal: leave it.
- Open from M4b: whole mip levels for plain sprites. Nothing was changed there. The maps for the light do take whole levels.

#### M4c acceptance on the GTX 650 — 2026-12-26

Accepted at `e5c3a6f` on Windows with a GTX 650 at 1920 by 1080, against M4b at `d4159fc`. The numbers are those of
[pull request 24](https://github.com/razedproduction/pragma.component-renderer/pull/24).

- **As before without lights in 2D:** 572 files of `pass_images` are equal, and no pick is lost. The five new pictures were looked at and are right.
- 508 tests and 24 of the samples passed, 0 failed, 7 ignored.
- GPU times without 2D lights are equal within the spread: `still` 2.02 ms, `lamps` 4.95, `statues` 18.18, `sprites10k` 1.86, `tilemap` 3.62; the start too. 10,000 moving sprites
  take 2.7 instead of 2.6 ms of CPU `render()`.
- The window ran all its steps with `--frames 900`, twice, with three lost devices each, and ended with 0. Synchronization validation has no message for the window, the new pictures and
  the tests of 2D.
- **Not checked:** the window by hand.

| Scene | Lamps in a tile, at most | `GPU passes`, ms | CPU `render()`, ms |
|---|---|---|---|
| `sprites10k` | none | 1.86 | 0.15 |
| `lamps4` | 4 | 6.72 | 0.19 |
| `lamps400` | 12 | 13.44 | 0.55 |
| `tilemap` | none | 3.62 | 0.16 |
| `tilelamps4` | 4 | 10.56 | 0.20 |
| `tilelamps400` | 12 | 20.92 | 0.56 |

#### M4c acceptance on the GTX 650: commands

PowerShell, from the root of a clean clone. The commands were not run on Windows. The base is the fixed head of M4b.

```powershell
git fetch origin main codex/renderer-m4c-2d-light
$env:CARGO_PROFILE_RELEASE_LTO = "off"; $env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS = "16"
$steps = [ordered]@{ base = "c76f010"; end = "origin/codex/renderer-m4c-2d-light" }
foreach ($s in $steps.Keys) {
  git switch --detach $steps[$s]
  cargo build --release -p pragma_renderer --all-features --examples
  New-Item -ItemType Directory -Force target\m4c\bin.$s | Out-Null
  Copy-Item target\release\examples\*.exe target\m4c\bin.$s
}
cargo build --release --locked --manifest-path examples/Cargo.toml
```

```powershell
# 1. Pictures against M4b at 1920 by 1080: must say "0 differ" and 0 picks.
#    The new pictures lit_2d_*.rgba8 in target\m4c\end are to look at.
foreach ($s in "base", "end") { & target\m4c\bin.$s\pass_images.exe --adapter any --size 1920x1080 --out target/m4c/$s | Out-Null }
$root = (Resolve-Path target\m4c\base).Path; $other = (Resolve-Path target\m4c\end).Path
$files = @(Get-ChildItem -File $root | Where-Object { $_.Extension -in ".rgba8", ".rgba16f" })
$bad = @($files | Where-Object { (Get-FileHash $_.FullName).Hash -ne (Get-FileHash $_.FullName.Replace($root, $other)).Hash })
"$($files.Count) pictures, $($bad.Count) differ"; $bad.Name
foreach ($picks in "picks.txt", "sprite_picks.txt", "kind_picks.txt") {
  $new = Get-Content target\m4c\end\$picks
  "$picks that differ: $(@(Get-Content target\m4c\base\$picks | Where-Object { $_ -notin $new }).Count)"
}
```

```powershell
# 2. In turns with M4b, without lights in 2D: equal within the spread.
foreach ($run in 1, 2, 3) { foreach ($scene in "still", "lamps", "statues", "sprites10k", "sprites100k", "moving10k", "tilemap", "scrolling", "text8k", "shapes10k", "start") { foreach ($s in "base", "end") {
  $out = & target\m4c\bin.$s\frame_budget.exe --adapter any --size 1920x1080 --scene $scene
  $out | Select-String "CPU render", "of it sprites", "GPU passes", "first picture" | ForEach-Object { "$s $run $scene $($_.Line)" } | Tee-Object -Append target\m4c\times.txt
} } }
```

```powershell
# 3. With few and many lights. To compare: sprites10k and tilemap above.
foreach ($run in 1, 2, 3) { foreach ($scene in "lamps4", "lamps400", "tilelamps4", "tilelamps400") {
  $out = & target\m4c\bin.end\frame_budget.exe --adapter any --size 1920x1080 --scene $scene
  $out | Select-String "in clusters", "CPU render", "of it sprites", "GPU passes" | ForEach-Object { "$run $($_.Line)" } | Tee-Object -Append target\m4c\lights.txt
} }
```

```powershell
# 4. The window without a hand: must say "all steps done, 3 device lost" and 0.
examples\target\release\window.exe --frames 900 --size 1920x1080; $LASTEXITCODE
```

```powershell
# 5. With the Vulkan SDK's layer: each must end with "no message".
python tools/validated.py -- examples\target\release\window.exe --frames 200
python tools/validated.py -- target\m4c\bin.end\pass_images.exe --adapter any --only lit_2d --size 1920x1080 --out target/m4c/validated
$env:PRAGMA_RENDERER_GPU = "required"
python tools/validated.py -- cargo test --release -p pragma_renderer --all-features --test sprites --test kinds --test lights_2d -- --nocapture --test-threads 1
```

```powershell
# 6. By hand, a minute: 9 for the night, P twice, 0 for sprites in the street, L.
examples\target\release\window.exe --size 1920x1080
Remove-Item Env:PRAGMA_RENDERER_GPU, Env:CARGO_PROFILE_RELEASE_LTO, Env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS
```

## M5 — 3D completeness (0.5.0)

In ten parts (2026-12-26, M5d2 since 2026-12-27, M5h and M5i since 2026-12-28), each with something of use by itself. The order follows what needs what, and among equals what does most for a picture that is believed: first
where light does **not** arrive (shadows, then the shade between things), then what the surroundings add, then the sky and the eye, then steady edges. What comes after that makes single materials,
places and crowds better. A later part may move something to the next one, but nothing leaves the list.

| Part | Essence | Needs |
|---|---|---|
| M5a | Shadows of all lights with a budget; cut-out and transparent materials | M3 |
| M5b | Light of the surroundings: environments from images, ambient occlusion | the prepass with cut-outs (M5a) |
| M5c | Sky, exposure by itself, bloom | the environment of M5b, fed from the sky |
| M5d | Steady pictures: motion vectors, temporal anti-aliasing, screenshots | transparency (M5a) for the reactive mask, exposure (M5c) |
| M5d2 | Night sky: stars, Milky Way, Moon, places of the Sun and the Moon by date | the sky and exposure of M5c, temporal anti-aliasing (M5d) |
| M5e | Finer materials and places: tier `High`, reflection probes, light patterns | prefiltering (M5b), the shadow projections (M5a) |
| M5f | Many and moving things: instance groups, impostors, morph targets | shadow casters (M5a), motion vectors (M5d) |
| M5g | 2D shadows, quality presets | all settings of M5a to M5f |
| M5h | What `pragma_rhi` can do now, in place of what went around it | [its pull request 18](https://github.com/razedproduction/pragma.component-rhi/pull/18) |
| M5i | Speed without another picture | all of M5 |

### M5a — Shadows and transparency

- [x] Transparent pass (sorted) and alpha-tested materials, also for custom types. Custom material types and two-sided
      ones moved to M3d (DECISIONS #96, #100)
- [x] Shadows: directional cascades; spot and **point** lights in one atlas (cube faces as six
      tiles, DECISIONS #20); PCF; caster culling per shadow view
- [x] Shadow budget: priorities with hysteresis, atlas allocation, fade instead of pop,
      caching of unchanged tiles, a per-frame update budget, report counters (DECISIONS #21)
- [x] Static shadow caches: static casters cached, moving casters drawn over them (DECISIONS #47)
- [x] Debug view of shadows, from M3 (DECISIONS #36, #142)
- [ ] World sprites in the light of the 3D scene (DECISIONS #166) receive its shadows, if that is cheap

#### M5a implementation review — 2026-12-26

**Accepted** by the coordinator at `3a90812` on the GTX 650 under Windows, at 1920 by 1080, without a defect; [PR 29](https://github.com/razedproduction/pragma.component-renderer/pull/29) is open. 582 earlier files are equal to those of
M4c (`e5c3a6f`), and no pick is lost. 540 tests and 24 of the samples passed, 0 failed, 7 ignored. Without shadows the times of GPU and CPU and the start are equal within the spread. The window: all steps with `--frames 900`, twice, four lost devices each.
Synchronization validation is silent. What shadows cost there, medians of the whole frame:

| Scene, lights with a shadow | GPU none, ms | GPU all, ms | GPU still, ms | CPU none / all, ms |
|---|---|---|---|---|
| `lamps`, 14 | 4.95 | 9.77 | 9.77 | 0.59 / 0.95 |
| `parade`, the sun | 7.01 | 13.73 | 13.73 | 0.78 / 0.83 |
| `statues`, 11 | 18.18 | 38.40 | 38.39 | 0.63 / 0.89 |
| `court`, 11, things move | 18.18 | 50.37 | 41.16 | 0.69 / 2.58 |
| `relief`, 8 | 20.49 | 55.00 | 55.00 | 0.33 / 0.47 |

Nearly all of it is reading the maps, not drawing them: where nothing moves no tile is drawn. In `Low`, with one comparison instead of four, `relief` still goes from 18.9 to 49.5 ms, so the filter is not what costs. M5c looks at it first.
Not checked: the window by hand. `pass_images` draws the new scenes at 960 by 540 whatever `--size` says.

**What was built.** Decisions #169 to #171. `MaterialDesc::alpha` with holes and transparency for the built-in material, maps and all types; one atlas with the shadows of the sun, of spot and of point lights, a budget for it, and a
cache of what stands still; two debug views. The shaders without them are the same byte for byte as before.

**Evidence.**
- `tests/shadows.rs`: for the sun, a spot, a wide spot and a point light, each also with the scene 3,000 km from the origin, the test follows a ray from every third pixel to the light, and the picture has light where the ray arrives and
  none where it does not, but for the texels along an edge. Also: a flat view; who casts and who receives; every kind of material, with holes, maps, two sides, types and levels of detail; the same picture with the cache and without
  it, while things move, stop, and break the promise not to; the same frames for one and three workers and after a lost device; a frame that failed is made up for; never more tiles than the budget, and none waits
  forever; without memory for the cache the same draws as without a cache; a skinned mesh whose pose alone changes, still or not; holes that change by values or by texture, and other materials that change without a tile drawn; lights that change places fade; a moving spatial frame; nothing without a light that asks; settings that make no sense.
- `tests/alpha.rs`: glass that shines and glass that is lit, by the formula of blending; the order from both sides; holes in color, depth and object ids; a material whose mode changes; a type without the variant; workers and a lost device.
- As before without the new features: 301 files of `pass_images`, and every line of `picks.txt`, which has new lines, are the same byte for byte as at `e5c3a6f` on lavapipe. 13 new pictures `alpha*` and `shadows*`; the same with a depth
  prepass, without one, and with the least limits that shadows need.
- With 40 lights with shadows, holes and glass a frame allocates as often for 8,000 objects as for 600.
- `window` has steps with shadows of the street lamps and of the sun, with a lost device between them. Synchronization validation says nothing about the window, the new pictures and the scenes of `frame_budget`.
- 542 tests passed, 0 failed, 7 ignored, and 28 of the samples. [CI](https://github.com/razedproduction/pragma.component-renderer/actions/runs/51971863081) on `f50bb12`, all 13 jobs; after it only this text and the temporary trigger changed. The times below are of `db8038f`, before the fixes of the review; the pictures are the same after them.

**Times** on lavapipe with four cores at 1920 by 1080, medians in ms. A software renderer: they compare, they do not predict a GPU.

Without shadows, against `e5c3a6f` in turns:

| Scene | `GPU passes` before | now | CPU `render()` before | now |
|---|---|---|---|---|
| `still` | 69.6 | 70.4 | 0.30 | 0.30 |
| `world` | 46.1 | 47.0 | 0.59 | 0.57 |
| `lamps` | 146.4 | 146.9 | 0.52 | 0.50 |
| `relief` | 429.3 | 434.3 | 0.37 | 0.37 |
| `statues`, twice | 501.2, 496.4 | 498.9, 493.7 | 0.59, 0.58 | 0.60, 0.60 |

With `--shadows`: `all` draws whatever changed, `still` has the cache as well. The median and, for the GPU, the 95th percentile.

| Scene | Lights with shadows, tiles | None: GPU | `all`: GPU | `still`: GPU | CPU none | CPU `all` |
|---|---|---|---|---|---|---|
| `statues`, one tile drawn in the last frame | 20, 124 | 497 | 865 (p95 1556) | 821 (p95 1501) | 0.58 | 0.80 |
| `court`, everything in motion | 20, 124 | 493 | 2156 (p95 2723) | 1198 (p95 2179) | 0.63 | 1.70 |
| `lamps` | 18, 94 | 147 | 189 (p95 287) | 184 (p95 293) | 0.50 | 0.72 |
| `relief`, nothing moves | 8, 52 | 434 | 863 (p95 902) | 861 (p95 890) | 0.37 | 0.40 |
| `parade`, the sun alone | sun, 4 | 463 | 499 (p95 583) | 500 (p95 586) | 0.50 | 0.55 |

- `relief` draws no tile, so its difference is what looking shadows up costs where up to 8 lamps reach a pixel.
- `court` is made to be the worst case: 99 of 124 tiles change in every frame, 16 are drawn and 83 wait. With the cache a frame has 30 draws with 180 instances instead of 92 with 1303.
- The 95th percentile lies far above the median with moving things: frames in which many tiles are drawn. `max_views_per_frame` bounds it.

**Found on the way.**
- What was behind the far end of a cascade but near its middle was in shadow. The rays found it: 25,000 wrong pixels in one picture.
- After a lost device tiles get other places than before, because one that has a place keeps it. Pictures then differ in single pixels along edges, by up to 87 of 255. The test of the samples now starts all its runs from a lost device.
- In the review by the coordinator: without memory for the cache, still things lost their shadow from the next frame on. Now the refusal is remembered. The test, on the null device with little memory, showed one more: a refusal while a replaced atlas still had its memory was for good.
- A material with holes whose base texture was replaced, or came later, kept its old shadow until something else moved. And a change of any material drew all tiles with holes again; now only the tiles with that material.
- The view of the atlas read exactly between two texels in one row, and lavapipe on Windows rounded the other way.

**Gaps.**
- World sprites in 3D light (#166) receive no shadows. It is not cheap: their shader would need the atlas, its sampler and the tables, so another variant and another layout for each of five shaders, and the lamps' numbers in `SceneLights`. Proposal: with 2D shadows in M5g.
- `SceneGeometry` receives shadows and casts none: its shapes would need a pass kind for shadow maps, and a promise to shade without a camera.
- The place and the size of a tile depend on what came before. When the atlas is nearly full, a tile may stay smaller than there would be room for if all were given out again.
- After a lost device or a cut the maps come back within the budget, 16 tiles in a frame. Until then the light has no shadow.
- The first shadow, hole or glass of a program waits for its pipelines, as the first lamp of 2D does.
- Things that ride on a moving spatial frame are drawn again in each frame, still or not, and so is a lamp on one.
- Spot lights wider than 114 degrees across cost as much as point lights.
- The cache doubles the memory of the atlas, 64 MB each at 4096. Without room for the cache all tiles are drawn whole; without room for the atlas shadows are off; both with a warning in each frame. A device that refuses is asked again after another atlas size, a lost device or turning shadows off, and once when a replaced atlas has given its memory back. Devices with less than 12 textures or 9 bindings for a shader have none either, like lighting inputs.
- CI takes longer: `Native Vulkan (validated)` 16 min instead of 11. A part of it is the machine: `views_pick`, which did not change, took 43 s instead of 31. The rest is tests and the 13 new pictures, which are drawn four times. Proposal: leave out those by night in two of the four, if it is in the way.
- Glass casts no shadow; the pattern of points is decided for M5d. Two-sided glass shows its back. It does not read the lighting inputs, which know one surface for each pixel. Alpha to coverage would smooth the edges of leaves with four samples.
- `pragma_rhi`, nice to have and not worked around: depth clamp, so that casters far in front of a cascade cost no depth range; a copy of a part of a depth texture, for the cache; alpha to coverage; a depth attachment for reading alone.

**Questions for the owner.** The conservative answer was taken for each.
- Shadows are off until a light asks. Should `DirectionalLight` have them by default in 1.0? Proposal: decide with the presets of M5g.
- A budget of 16 tiles and an atlas of 4096 are for the middle class of GPUs. Proposal for the GTX 650, to be confirmed by the times below: 2048, two cascades, 40 m, 6 tiles.
- Should all shadows be drawn at once in the first frame after a cut or a lost device, whatever it takes? Proposal: no. A program can raise the budget for a frame behind a loading screen.
- `is_static` is said by the program and not found by the renderer. Proposal: leave it.
- Glass dims its own highlights by its opacity, as glTF viewers without extensions do. Proposal: leave it until `High` (M5e).
- Do blended objects belong in front of world sprites? Now sprites are drawn after them. Proposal: leave it until particles come (M6), which need one order for all.

#### M5a acceptance on the GTX 650: commands

PowerShell, from the root of a clean clone. The commands were not run on Windows. The base is the code of M4c.

```powershell
git fetch origin main codex/renderer-m5a-shadows
$env:CARGO_PROFILE_RELEASE_LTO = "off"; $env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS = "16"
$steps = [ordered]@{ base = "e5c3a6f"; end = "origin/codex/renderer-m5a-shadows" }
foreach ($s in $steps.Keys) {
  git switch --detach $steps[$s]
  cargo build --release -p pragma_renderer --all-features --examples
  New-Item -ItemType Directory -Force target\m5a\bin.$s | Out-Null
  Copy-Item target\release\examples\*.exe target\m5a\bin.$s
}
cargo build --release --locked --manifest-path examples/Cargo.toml
```

```powershell
# 1. Pictures against M4c at 1920 by 1080: must say "0 differ" and 0 picks.
#    The new pictures alpha*.rgba8 and shadows*.rgba8 in target\m5a\end are to look at.
foreach ($s in "base", "end") { & target\m5a\bin.$s\pass_images.exe --adapter any --size 1920x1080 --out target/m5a/$s | Out-Null }
$root = (Resolve-Path target\m5a\base).Path; $other = (Resolve-Path target\m5a\end).Path
$files = @(Get-ChildItem -File $root | Where-Object { $_.Extension -in ".rgba8", ".rgba16f" })
$bad = @($files | Where-Object { (Get-FileHash $_.FullName).Hash -ne (Get-FileHash $_.FullName.Replace($root, $other)).Hash })
"$($files.Count) pictures, $($bad.Count) differ"; $bad.Name
foreach ($picks in "picks.txt", "sprite_picks.txt", "kind_picks.txt", "lit_picks.txt") {
  $new = Get-Content target\m5a\end\$picks
  "$picks that differ: $(@(Get-Content target\m5a\base\$picks | Where-Object { $_ -notin $new }).Count)"
}
```

```powershell
# 2. In turns with M4c, without shadows: equal within the spread.
foreach ($run in 1, 2, 3) { foreach ($scene in "still", "world", "lamps", "statues", "relief", "parade", "sprites10k", "start") { foreach ($s in "base", "end") {
  $out = & target\m5a\bin.$s\frame_budget.exe --adapter any --size 1920x1080 --scene $scene
  $out | Select-String "CPU render", "GPU passes", "first picture" | ForEach-Object { "$s $run $scene $($_.Line)" } | Tee-Object -Append target\m5a\times.txt
} } }
```

```powershell
# 3. What shadows cost: none, all lights, and all lights with the cache of still things.
foreach ($run in 1, 2, 3) { foreach ($scene in "statues", "court", "lamps", "relief", "parade") { foreach ($shadows in "none", "all", "still") {
  $out = & target\m5a\bin.end\frame_budget.exe --adapter any --size 1920x1080 --scene $scene --shadows $shadows
  $out | Select-String "CPU render", "GPU passes", "shadow" | ForEach-Object { "$run $shadows $($_.Line)" } | Tee-Object -Append target\m5a\shadows.txt
} } }
# The same with the cheaper light.
foreach ($scene in "statues", "court", "relief") { foreach ($shadows in "none", "still") {
  $out = & target\m5a\bin.end\frame_budget.exe --adapter any --size 1920x1080 --scene $scene --shadows $shadows --tier low
  $out | Select-String "GPU passes" | ForEach-Object { "low $shadows $($_.Line)" } | Tee-Object -Append target\m5a\shadows.txt
} }
```

```powershell
# 4. The window without a hand: must say "all steps done, 4 device lost" and 0.
examples\target\release\window.exe --frames 900 --size 1920x1080; $LASTEXITCODE
```

```powershell
# 5. With the Vulkan SDK's layer: each must end with "no message".
python tools/validated.py -- examples\target\release\window.exe --frames 200
foreach ($only in "alpha", "shadows") { python tools/validated.py -- target\m5a\bin.end\pass_images.exe --adapter any --only $only --size 1920x1080 --out target/m5a/validated }
$env:PRAGMA_RENDERER_GPU = "required"
python tools/validated.py -- cargo test --release -p pragma_renderer --all-features --test alpha --test shadows -- --nocapture --test-threads 1
```

```powershell
# 6. By hand, a minute: 4 for the street, H for shadows, 5 for noon, Q and M, L.
#    To look for: shadows that crawl while the camera swings, stripes on lit walls, gaps where things touch the ground.
examples\target\release\window.exe --size 1920x1080
Remove-Item Env:PRAGMA_RENDERER_GPU, Env:CARGO_PROFILE_RELEASE_LTO, Env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS
```

### M5b — Light of the surroundings

- [x] Image-based lighting: prefiltered environment and irradiance on the GPU; split-sum IBL in
      the `Medium` PBR tier; `High` comes with M5e and builds on it (DECISIONS #172)
- [x] Ambient light from harmonics and height-correlated visibility for `Medium`, from M3, in one step with environments from images (DECISIONS #19, #142)
- [x] Ground bounce: the lower half of the ambient light follows sun and sky times a color of the ground
- [x] SSAO (GTAO, half resolution) with normals from the depth prepass and their resolve, from M3 (DECISIONS #40, #142)
- [x] Occlusion of reflections, so that gaps do not shine with the sky; by a formula, not by bent normals (DECISIONS #172)
- [x] Debug views of albedo, roughness, metallic and mip level, from M3 (DECISIONS #36, #142)

#### M5b implementation review — 2026-12-26

**Accepted** by the coordinator at `eeb0a1c` on the GTX 650 under Windows, at 1920 by 1080, without a defect; [PR 30](https://github.com/razedproduction/pragma.component-renderer/pull/30) is open. 608 earlier files are equal to those of
M5a (`3a90812`), and no pick is lost. 553 tests and 24 of the samples passed, 0 failed, 7 ignored. With nothing new on, the times of GPU and CPU are equal within the spread, with and without shadows. The window: all steps with `--frames 1000`, twice,
five lost devices each. Synchronization validation is silent. GPU for the whole frame, medians in ms:

| Scene | none | image around | occlusion low / medium / high | both | both, tier `Low` | both and shadows |
|---|---|---|---|---|---|---|
| `still` | 2.02 | 3.64 | 5.30 / 5.30 / 5.30 | 6.57 | 6.23 | 8.29 |
| `lamps` | 4.95 | 7.00 | 10.14 / 11.08 / 13.24 | 13.02 | 11.28 | 16.30 |
| `parade` | 7.01 | 10.75 | 16.00 / 17.06 / 19.47 | 19.43 | 17.49 | 22.78 |
| `statues` | 18.19 | 24.66 | 27.18 / 29.08 / 33.13 | 35.67 | 30.98 | 50.90 |
| `relief` | 20.48 | 31.51 | 29.80 / 31.55 / 35.51 | 41.97 | 36.57 | 67.49 |

Not checked: the window by hand.

**What was built.** Decisions #172 to #175. Reflections and diffuse light of the sky or of an image, made on the GPU when they change; a color of the ground that sends light up; ambient occlusion as a feature of its own, with
normals from the prepass; four debug views. All of it is off until a program asks. The shaders without it are the same byte for byte as before.

**Evidence.**
- `tests/surroundings.rs`, with values worked out apart from the shaders: under an even light every material and roughness reflects what an integral over the highlight (GGX, height-correlated visibility) says; the harmonics of a made-up
  image are the integral of its light around a normal; a turned image is a turned picture; the light of the ground is Lambert's law for sun and sky, with and without surroundings, in both tiers; a floor next to a wall gets the part of the light that
  the angle to the wall leaves. Also: maps are made once and again only after a change, a failed frame or a lost device; without memory there is the light of the sky, a warning, and later the maps; so on devices with too few
  bindings; every kind of material, with holes, transparent, and own types with and without the variant.
- As before without the new features: 328 files of `pass_images`, with `picks.txt` and its like, are the same byte for byte as at `3a90812` on lavapipe. 13 new pictures: `around_*`, `ground` and `view_*`; the same with a depth prepass, without
  one, and with the least limits that surroundings need. At 1920 by 1080 they were looked at one by one: metal mirrors sky and hills, undersides have the color of the ground, contact shadows are clean.
- With surroundings made anew in every frame, ambient occlusion, 40 or 400 lights with shadows, maps, holes and glass a frame allocates as often for 8,000 objects as for 600.
- `window` has steps with the sky and with the image around, with a lost device between them: all steps done, 5 devices lost. Synchronization validation says nothing about the window, the pictures and the new tests.
- 555 tests passed, 0 failed, 7 ignored, and 28 of the samples. [CI](https://github.com/razedproduction/pragma.component-renderer/actions/runs/51995022155) on `a76b163`, all 13 jobs; after it only this text, the temporary trigger and one case of a test for allocations (one
  number of workers instead of two) changed.


**Times** on lavapipe with four cores at 1920 by 1080, medians in ms. A software renderer: they compare, they do not predict a GPU.

With nothing new on, against `3a90812` in turns, two runs each:

| Scene | `GPU passes` before | now | CPU `render()` before | now |
|---|---|---|---|---|
| `still` | 87.9, 87.3 | 90.8, 87.5 | 0.42, 0.37 | 0.39, 0.39 |
| `world` | 63.3, 58.9 | 61.2, 60.3 | 0.82, 0.71 | 0.70, 0.69 |
| `lamps` | 179.5, 183.9 | 193.4, 188.8 | 0.64, 0.63 | 0.61, 0.64 |
| `lamps`, the new one first, four runs | 176.3, 184.4, 193.2, 188.9 | 166.6, 181.8, 183.4, 194.9 | | |
| `statues` | 648.5, 594.9 | 630.8, 640.2 | 0.73, 0.67 | 0.69, 0.69 |
| `relief` | 560.1, 579.8 | 565.0, 565.8 | 0.47, 0.48 | 0.50, 0.44 |

`GPU passes` with it, one run each:

| Scene | None | `--around sky` | `--around image` | image, `--tier low` | `--occlusion low` | `medium` | `high` | image and `medium` |
|---|---|---|---|---|---|---|---|---|
| `still` | 88 | 146 | 150 | 131 | 200 | 196 | 196 | 258 |
| `lamps` | 189 | 239 | 236 | 191 | 329 | 337 | 366 | 362 |
| `statues` | 635 | 770 | 823 | 635 | 909 | 884 | 957 | 1019 |
| `relief` | 554 | | 692 | | | 796 | | 945 |

- The three qualities of ambient occlusion are close to each other here: most of it is the prepass with normals, the blur, the way back to full resolution and the shader with lighting inputs, not the number of places.
- `--tier low` is the whole cheaper light, not only the surroundings, so its column is no comparison with the first.
- On the CPU the new features add up to 0.2 ms to `render()`.

**Found on the way.**
- The first reflections were blurred too much: a mip level of the source too high for each sample. The test against the integral found it.
- A device with less than four uniform buffers for a shader lost all of its 3D scene and not only the surroundings. The pictures with minimum limits found it.
- Ambient occlusion with evenly spaced steps missed what is near a corner. The steps are closer together near the pixel now.
- The first view of the mip levels had hard edges between the colors, and lavapipe on Windows rounded the other way in two places. It blends them now, as the texture itself does.
- Compute loops with constant numbers of samples were unrolled by lavapipe for minutes. The numbers are in the uniforms now.

**Gaps.**
- Ambient occlusion knows only what is on the screen: a thing in front takes some light from a thing far behind it at its edge, and what is outside the picture takes none. Near a wall it is up to 0.06 brighter than the integral with 8 places for a
  pixel, 0.045 with 16 and 0.036 with 36; with many more it converges to it.
- Glass does not read ambient occlusion, like all lighting inputs.
- Reflections come from infinitely far away and go through walls: indoors, metal mirrors the sky until probes (M5e). Occlusion darkens it only near other things.
- The light of the ground knows no shadows: under a large roof it is too bright.
- An image is read as 65,504 nits at most for a texel, so the sun in it is too weak. The sun belongs into `DirectionalLight`.
- Material types and scene geometry without the variant `SURROUNDINGS` have the light of the `Sky`. `samples/toon_material` has it; `samples/soft_materials` has not, on purpose.
- The first frames with surroundings wait for their pipelines, as with shadows; until an image has arrived the scene has the light of the sky.
- Everything is made anew in one frame. That is short for a change now and then; the sky of M5c, which changes all the time, needs it in parts.
- `pragma_rhi`, nice to have and not worked around silently: `naga`, which checks the shaders, refuses to ask an array of textures for its size, so the size comes in a uniform; and compute pipelines have no place in the renderer's cache, so these are made
  by the feature itself, and again after a hot reload.

**Questions for the owner.** The conservative answer was taken for each.
- Should `Medium` have `Surroundings::Sky` by default in 1.0? It is the better picture, metal above all, but another one and more work for each pixel. Proposal: decide with the presets of M5g.
- Ambient occlusion is off by default. Proposal: on from the preset `Medium` on, after the times of the GTX 650.
- Bent normals were left out: three channels more in two passes for a small difference at a radius of half a metre. Proposal: only for `High`, if someone misses them.
- With a color of the ground the image keeps its own lower half as a picture, while light and reflections use the color. Proposal: leave it: in the background it is usually covered.

#### M5b acceptance on the GTX 650: commands

PowerShell, from the root of a clean clone. The commands were not run on Windows. The base is the code of M5a.

```powershell
git fetch origin codex/renderer-m5a-shadows codex/renderer-m5b-surroundings
$env:CARGO_PROFILE_RELEASE_LTO = "off"; $env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS = "16"
$steps = [ordered]@{ base = "3a90812"; end = "origin/codex/renderer-m5b-surroundings" }
foreach ($s in $steps.Keys) {
  git switch --detach $steps[$s]
  cargo build --release -p pragma_renderer --all-features --examples
  New-Item -ItemType Directory -Force target\m5b\bin.$s | Out-Null
  Copy-Item target\release\examples\*.exe target\m5b\bin.$s
}
cargo build --release --locked --manifest-path examples/Cargo.toml
```

```powershell
# 1. Pictures against M5a at 1920 by 1080: must say "0 differ" and 0 picks.
#    The new pictures around*, ground* and view_{albedo,roughness,metallic,mips}* in target\m5b\end are to look at.
foreach ($s in "base", "end") { & target\m5b\bin.$s\pass_images.exe --adapter any --size 1920x1080 --out target/m5b/$s | Out-Null }
$root = (Resolve-Path target\m5b\base).Path; $other = (Resolve-Path target\m5b\end).Path
$files = @(Get-ChildItem -File $root | Where-Object { $_.Extension -in ".rgba8", ".rgba16f" })
$bad = @($files | Where-Object { (Get-FileHash $_.FullName).Hash -ne (Get-FileHash $_.FullName.Replace($root, $other)).Hash })
"$($files.Count) pictures, $($bad.Count) differ"; $bad.Name
foreach ($picks in "picks.txt", "sprite_picks.txt", "kind_picks.txt", "lit_picks.txt") {
  $new = Get-Content target\m5b\end\$picks
  "$picks that differ: $(@(Get-Content target\m5b\base\$picks | Where-Object { $_ -notin $new }).Count)"
}
```

```powershell
# 2. In turns with M5a, with nothing new on: equal within the spread.
foreach ($run in 1, 2, 3) { foreach ($scene in "still", "world", "lamps", "statues", "relief", "parade", "sprites10k", "start") { foreach ($s in "base", "end") {
  $out = & target\m5b\bin.$s\frame_budget.exe --adapter any --size 1920x1080 --scene $scene
  $out | Select-String "CPU render", "GPU passes", "first picture" | ForEach-Object { "$s $run $scene $($_.Line)" } | Tee-Object -Append target\m5b\times.txt
} } }
```

```powershell
# 3. What it costs: each alone, both, both in the cheaper light, and with shadows as in a game.
$with = [ordered]@{
  none = @(); sky = "--around", "sky"; image = "--around", "image"
  ao_low = "--occlusion", "low"; ao_medium = "--occlusion", "medium"; ao_high = "--occlusion", "high"
  both = "--around", "image", "--occlusion", "medium"; both_low = "--around", "image", "--occlusion", "low", "--tier", "low"
  all = "--around", "image", "--occlusion", "medium", "--shadows", "still"
}
foreach ($run in 1, 2, 3) { foreach ($scene in "still", "lamps", "statues", "relief", "parade") { foreach ($w in $with.Keys) {
  $more = $with[$w]
  $out = & target\m5b\bin.end\frame_budget.exe --adapter any --size 1920x1080 --scene $scene @more
  $out | Select-String "CPU render", "GPU passes" | ForEach-Object { "$run $w $scene $($_.Line)" } | Tee-Object -Append target\m5b\around.txt
} } }
```

```powershell
# 4. The window without a hand: must say "all steps done, 5 device lost" and 0.
examples\target\release\window.exe --frames 1000 --size 1920x1080; $LASTEXITCODE
```

```powershell
# 5. With the Vulkan SDK's layer: each must end with "no message".
python tools/validated.py -- examples\target\release\window.exe --frames 200
foreach ($only in "around", "ground", "view_") { python tools/validated.py -- target\m5b\bin.end\pass_images.exe --adapter any --only $only --size 1920x1080 --out target/m5b/validated }
$env:PRAGMA_RENDERER_GPU = "required"
python tools/validated.py -- cargo test --release -p pragma_renderer --all-features --test surroundings -- --nocapture --test-threads 1
```

```powershell
# 6. By hand, a minute: 5 for noon, E three times, H, then 4 and 1 with E, Q and M, L.
#    To look for: metal that mirrors the right side, dark halos around the models, a pattern or a flicker in corners while the camera swings.
examples\target\release\window.exe --size 1920x1080
Remove-Item Env:PRAGMA_RENDERER_GPU, Env:CARGO_PROFILE_RELEASE_LTO, Env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS
```

### M5c — Sky and exposure

- [x] Dynamic sky: LUT atmosphere, sun color from transmittance, environment (SH + IBL) rebuilt
      from the sky, amortized over frames and blended (DECISIONS #23, #177, #179)
- [x] Aerial perspective from the sky's atmosphere; by a formula, not by a volume of tables (DECISIONS #38, #178)
- [x] Automatic exposure from a GPU histogram with eye adaptation (DECISIONS #22, #180); units and
      pre-exposure are built in M3e (#111, #112)
- [x] Automatic exposure in two layers: a fast one for short changes, held near a slow one; protection of
      highlights; a restart after a cut; very bright emission held back at night
- [x] Local exposure, a setting: a coarse grid of luminance that follows edges (DECISIONS #181)
- [x] Bloom (DECISIONS #182)

#### M5c implementation review — 2026-12-26

**Accepted** by the coordinator at `d15a8d1` on the GTX 650 under Windows, at 1920 by 1080, nothing that blocks; [PR 31](https://github.com/razedproduction/pragma.component-renderer/pull/31) is open. 608 earlier files are equal to those of
M5b (`eeb0a1c`). Of the 28 files of the alpha and shadow scenes at 960 by 540, 21 are equal, and 7 of `shadows_*` differ in at most 59 of 2 million values by one step of 8 bits. No pick is lost. 574 tests and 24 of the samples passed, 0 failed, 7 ignored.
The window: all steps with `--frames 1000`, twice, six lost devices each. Synchronization validation is silent. With nothing new on, the times of a frame are equal within the spread, but the start is longer: 2D alone 64 to 71 ms, with 3D 193 to 203 ms for
the renderer. Shadows of lamps there, GPU for the whole frame, medians in ms:

| Scene | no shadows | M5b | lamps behind | three rows | uniform buffer | `d15a8d1` |
|---|---|---|---|---|---|---|
| `lamps` | 4.94 | 9.76 | 9.08 | 8.80 | 8.59 | 8.60 |
| `parade` | 7.01 | 13.72 | 13.60 | 13.46 | 12.82 | 12.84 |
| `statues` | 18.18 | 38.40 | 32.76 | 31.58 | 31.37 | 31.35 |
| `court`, still things cached | 18.18 | 41.14 | 35.42 | 34.33 | 34.10 | 34.11 |
| `relief` | 20.49 | 54.74 | 54.18 | 50.93 | 47.60 | 47.87 |
| `relief`, tier `Low` | | 49.51 | 46.92 | 43.18 | 39.58 | 39.29 |

What is new:

| Scene | none | exposure | bloom | local | all three | air | air, sky around | the same, sun moves |
|---|---|---|---|---|---|---|---|---|
| `still` | 2.03 | 3.96 | 3.11 | 2.95 | 5.35 | 3.11 | 4.35 | |
| `lamps` | 4.94 | 6.86 | 6.00 | 5.87 | 8.22 | 4.94 | 6.65 | |
| `relief` | 20.49 | 22.37 | 21.61 | 21.39 | 23.82 | 22.05 | 31.56 | 31.89 |

The sun moves in `relief` only: `render()` takes 0.75 ms of the CPU instead of 0.37, and no frame stands out (GPU p99 is 0.14 ms over the median). Not checked: the window by hand. M5d looks first at the longer start and at the fixed cost of the exposure.

**What was built.** Decisions #176 to #182. First, reading the shadows of lamps was made cheaper, in three commits to measure one by one. Then the sky of an atmosphere, with the sun as it arrives, haze in the distance, and surroundings that follow a moving sun in
parts; and `Develop`, a feature with automatic exposure, local exposure and bloom. All of the new is off until a program asks. Clouds, screen-space reflections and a depth pyramid are not begun.

**The question of M5b, checked:** yes, until now a sun that moved with `Environment::ground` or `Surroundings::Sky` made all maps anew in every frame. Now such a frame has one short pass.

**Evidence.**
- `tests/atmosphere.rs`, with values worked out apart from the shaders: the light of the sun that arrives is that of a closed form within 0.3 % for air of one kind, and of a fine integral within 1 % for the Earth; a thin sky is the formula for light scattered
  once within 4 %; the full sky of the Earth is, by day and in the evening, in two directions, between 0.91 and 1.01 of what light followed path by path (Monte Carlo) gives. Haze before a surface is an integral along the way. Tables are made only when something changed, after a
  lost device too, and invalid numbers are a warning.
- A sun that moves: one pass in each frame; when it stops, the maps are the same bytes as those made at once; the same with a frame that was dropped, a lost device, and 1 or 3 workers. The light is behind by 4.8 % at most and changes by 0.6 % at most
  from one frame to the next.
- `tests/develop.rs`: under an even light the exposure is that of the formula for a light meter; both layers follow their exponentials in time; range, cuts, highlights, nights and the middle of the picture count as documented; bloom keeps the sum of the light, and an even
  picture as it is; local exposure moves places by the stops that it should; two runs give the same bytes; a view that wants none of it has no pass and the shader of before.
- As before without the new features: of 354 files of `pass_images` 349 are the same byte for byte as at `eeb0a1c` on lavapipe, with all picks. The other five are `shadows_atlas`, `shadows_night`, `shadows_night_view` and `shadows_night_low` (two files): some 50 texels
  differ by 0.0002 at most, since the packed tables of `35ebb10` round differently. 12 new pictures, `air_*` and `develop_*`, with the teapot and Suzanne; the same with and without a depth prepass and with the least limits. At 1920 by 1080 they were looked at one by one.
- `pass_images --size` now holds for the alpha and shadow scenes of M5a too. The default is still 960 by 540, so no expected file changed for it.
- A frame allocates as often for 8,000 objects as for 600, also while the sun moves; `Develop` has the lists of its passes and no more.
- `window`: `E` has the sky of an atmosphere with a day of a minute, `B` the eye. All steps done, 6 devices lost, and synchronization validation says nothing.
- 576 tests passed, 0 failed, 7 ignored, and 28 of the samples. [CI](https://github.com/razedproduction/pragma.component-renderer/actions/runs/52022129862) on `950a169`, all 13 jobs; after it only this text and the temporary trigger changed.

**Times** on lavapipe with four cores, medians in ms. A software renderer: they compare, they do not predict a GPU.

Shadows of lamps, `--shadows still`, 960 by 540, `GPU passes`:

| Scene | `eeb0a1c` | `b611984`: lamps behind | `35ebb10`: three rows | `acd2dce`: uniform buffer |
|---|---|---|---|---|
| `lamps` | 132.7, 129.7 | 116.9 | 121.5 | 110.9 |
| `relief` | 366.3 | 371.6 | 320.1 | 301.7 |

With nothing new on, in turns with `eeb0a1c`, 1920 by 1080, two runs each:

| Scene | `GPU passes` before | now | CPU `render()` before | now |
|---|---|---|---|---|
| `relief` | 432.8, 468.7 | 427.2, 448.6 | 0.38, 0.39 | 0.39, 0.39 |
| `lamps` | 188.8, 162.6 | 163.6, 155.2 | 0.60, 0.52 | 0.54, 0.54 |
| `relief`, `--around sky` | 646.0, 556.2 | 639.9, 583.6 | 0.40, 0.39 | 0.41, 0.41 |

`--develop`, 1920 by 1080, two runs each, GPU and CPU:

| Scene | none | `exposure` | `bloom` | `local` | all |
|---|---|---|---|---|---|
| `still`, GPU | 91.9, 92.7 | 108.0, 106.4 | 148.5, 115.3 | 109.7, 103.6 | 161.5, 139.7 |
| `lamps`, GPU | 165.0, 168.4 | 187.0, 169.4 | 198.8, 185.3 | 175.1, 182.0 | 219.4, 241.8 |
| `still`, CPU | 0.39, 0.40 | 0.53, 0.48 | 0.93, 0.72 | 0.48, 0.48 | 0.76, 0.75 |

- `--air`, `relief`, one round without maps: GPU 343 standing still and 351 moving, with the sky around 435 and 447, against 421 for the sky of two colors around. These runs spread by a fifth, so they only say that air costs little here.
- A sun that moves takes 0.2 ms of the CPU in each frame. It was 0.6 ms first; fewer steps give the same colors within 5 %.

**Found on the way.**
- Three tests of this repository know how many bytes a frame uploads. The scene uniform has 48 more.
- A compute group ten wide broke the least limits; the pictures with minimum limits found it.
- The brightest part of the histogram went from bin to bin, half a stop at a time, so exposure moved in steps. It is found within the bin now.
- The horizon of the sky came from the driver's `acos` and was a part of a pixel off, in every version of Mesa in its own way. CI found it; the angle is a formula of the shader now.
- Shadow tables in a uniform buffer have to be made before the atlas: with little memory the atlas took the last of it, and the whole scene was lost.

**Gaps.**
- Whether the cheaper tables help the GTX 650 is for you to measure. The data of the lights themselves is still in a storage buffer; if the three commits help, that is the next candidate.
- Light scattered more than once is one factor for each height, as in the paper: skies are up to a tenth too dark. Air between the camera and a surface takes the light at the camera, so a mountain in the sun seen from a valley at dusk has too dark air before it.
- The horizon of the planet itself has no smoothing: seen over a bare edge of the world it has steps of one pixel.
- All views share the sky of the first active camera. The planet has no shadow in the air between the camera and what it sees.
- Without `Surroundings::Sky` the ambient light is two colors fitted to the sky; at dusk they miss the bright side.
- What is drawn after `Develop` is neither measured nor glows. The weights with which samples of an edge are resolved, and `Upscale`, take the middle of the range of an automatic exposure and not its value.
- A recording that begins in the middle of a game begins its exposure anew, as after a cut. From then on it is the same in each replay.
- With an exposure far from the middle of a wide range, dark places have fewer digits: at the ends, nine stops away, some banding may show in the deepest shadows.
- 2D cameras cannot ask for it yet; `ViewDesc` can.
- `pragma_rhi`, nice to have and not worked around silently: no `Rg16Float` for the meter and the light around, so they take twice the memory; and still no place for compute pipelines in the renderer's cache.

**Questions for the owner.** The conservative answer was taken for each.
- #22 wanted automatic exposure on by default. It is off: pictures of programs that say nothing would change, and it needs `Develop`. Proposal: on with the presets of M5g, for new projects of the engine.
- Nights are shown up to 2 stops darker than a meter says. A matter of taste. Proposal: leave it, and look at a night in the first game.
- Bloom at 5 % is subtle. Proposal: leave it; it is one number.
- With an atmosphere the directional light is the sun above the air. A program that sets 100,000 lux gets some 85,000 with the sun high. Proposal: leave it, `Atmosphere::SUN` is beside it in the documentation.

#### M5c acceptance on the GTX 650: commands

PowerShell, from the root of a clean clone. The commands were not run on Windows. The base is the code of M5b.

```powershell
git fetch origin codex/renderer-m5b-surroundings codex/renderer-m5c-sky
$env:CARGO_PROFILE_RELEASE_LTO = "off"; $env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS = "16"
$steps = [ordered]@{ base = "eeb0a1c"; behind = "b611984"; rows = "35ebb10"; uniform = "acd2dce"; end = "origin/codex/renderer-m5c-sky" }
foreach ($s in $steps.Keys) {
  git switch --detach $steps[$s]
  cargo build --release -p pragma_renderer --all-features --examples
  New-Item -ItemType Directory -Force target\m5c\bin.$s | Out-Null
  Copy-Item target\release\examples\*.exe target\m5c\bin.$s
}
cargo build --release --locked --manifest-path examples/Cargo.toml
```

```powershell
# 1. Shadows of lamps, step by step. "none" must stay equal; "still" and "all" are the question.
foreach ($run in 1, 2, 3) { foreach ($scene in "lamps", "statues", "court", "relief", "parade") { foreach ($shadows in "none", "all", "still") { foreach ($s in $steps.Keys) {
  $out = & target\m5c\bin.$s\frame_budget.exe --adapter any --size 1920x1080 --scene $scene --shadows $shadows
  $out | Select-String "CPU render", "GPU passes" | ForEach-Object { "$s $run $shadows $scene $($_.Line)" } | Tee-Object -Append target\m5c\shadows.txt
} } } }
foreach ($run in 1, 2, 3) { foreach ($s in $steps.Keys) {
  $out = & target\m5c\bin.$s\frame_budget.exe --adapter any --size 1920x1080 --scene relief --shadows still --tier low
  $out | Select-String "GPU passes" | ForEach-Object { "$s $run low $($_.Line)" } | Tee-Object -Append target\m5c\shadows.txt
} }
```

```powershell
# 2. Pictures against M5b at 1920 by 1080. Only shadows_* may differ, in single texels; 0 picks.
#    The scenes alpha* and shadows* follow --size only now, so they are compared at 960 by 540.
#    The new pictures air_* and develop_* in target\m5c\end are to look at.
foreach ($s in "base", "end") {
  & target\m5c\bin.$s\pass_images.exe --adapter any --size 1920x1080 --out target/m5c/$s | Out-Null
  & target\m5c\bin.$s\pass_images.exe --adapter any --out target/m5c/small_$s | Out-Null
}
foreach ($pair in @("base", "end"), @("small_base", "small_end")) {
  $root = (Resolve-Path "target\m5c\$($pair[0])").Path; $other = (Resolve-Path "target\m5c\$($pair[1])").Path
  $files = @(Get-ChildItem -File $root | Where-Object { $_.Extension -in ".rgba8", ".rgba16f" -and (Test-Path $_.FullName.Replace($root, $other)) })
  $bad = @($files | Where-Object { (Get-FileHash $_.FullName).Hash -ne (Get-FileHash $_.FullName.Replace($root, $other)).Hash })
  "$($pair[1]): $($files.Count) pictures, $($bad.Count) differ"; $bad.Name
}
foreach ($picks in "picks.txt", "sprite_picks.txt", "kind_picks.txt", "lit_picks.txt") {
  $new = Get-Content target\m5c\end\$picks
  "$picks that differ: $(@(Get-Content target\m5c\base\$picks | Where-Object { $_ -notin $new }).Count)"
}
```

```powershell
# 3. In turns with M5b, with nothing new on: equal within the spread.
foreach ($run in 1, 2, 3) { foreach ($scene in "still", "world", "lamps", "statues", "relief", "parade", "sprites10k", "start") { foreach ($s in "base", "end") {
  $out = & target\m5c\bin.$s\frame_budget.exe --adapter any --size 1920x1080 --scene $scene
  $out | Select-String "CPU render", "GPU passes", "first picture" | ForEach-Object { "$s $run $scene $($_.Line)" } | Tee-Object -Append target\m5c\times.txt
} } }
```

```powershell
# 4. What it costs. The sun moves in relief only: look at p95 and p99 there too, no frame should stand out.
$with = [ordered]@{
  none = @(); exposure = "--develop", "exposure"; bloom = "--develop", "bloom"; local = "--develop", "local"; develop = "--develop", "exposure,bloom,local"
  sky = "--around", "sky"; air = "--air", "still"; air_sky = "--air", "still", "--around", "sky"
  moving = "--air", "moving"; moving_sky = "--air", "moving", "--around", "sky"
  all = "--air", "moving", "--around", "sky", "--develop", "exposure,bloom,local", "--occlusion", "medium", "--shadows", "still"
}
foreach ($run in 1, 2, 3) { foreach ($scene in "still", "lamps", "relief") { foreach ($w in $with.Keys) {
  $more = $with[$w]
  $out = & target\m5c\bin.end\frame_budget.exe --adapter any --size 1920x1080 --scene $scene @more
  $out | Select-String "CPU render", "GPU passes", "rror" | ForEach-Object { "$run $w $scene $($_.Line)" } | Tee-Object -Append target\m5c\sky.txt
} } }
```

```powershell
# 5. The window without a hand: must say "all steps done, 6 device lost" and 0.
examples\target\release\window.exe --frames 1000 --size 1920x1080; $LASTEXITCODE
```

```powershell
# 6. With the Vulkan SDK's layer: each must end with "no message".
python tools/validated.py -- examples\target\release\window.exe --frames 200
foreach ($only in "air_", "develop_", "shadows") { python tools/validated.py -- target\m5c\bin.end\pass_images.exe --adapter any --only $only --size 1920x1080 --out target/m5c/validated }
$env:PRAGMA_RENDERER_GPU = "required"
foreach ($test in "atmosphere", "develop", "surroundings") { python tools/validated.py -- cargo test --release -p pragma_renderer --all-features --test $test -- --nocapture --test-threads 1 }
```

```powershell
# 7. By hand, two minutes: 5 for noon, E until the title says "sky of air", H, B, and one day of a minute. Then 4 with B, and 5 again: the exposure follows.
#    To look for: steps in the light while the sun moves, a jump of the picture after a change of scene that takes more than two seconds, halos with B, flicker in bright dots.
examples\target\release\window.exe --size 1920x1080
Remove-Item Env:PRAGMA_RENDERER_GPU, Env:CARGO_PROFILE_RELEASE_LTO, Env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS
```

### M5d — Steady pictures

- [x] Motion vectors (`SceneMotion`), made after the scene and not in the prepass; TAA and TAAU with jitter, reactive
      mask and history reset; the anti-aliasing mode setting (DECISIONS #49, #184 to #186)
- [x] Shadows of transparent surfaces by a pattern of points, a setting of a material (decided 2026-12-26, below; DECISIONS #188)
- [x] ~~FXAA (DECISIONS #187)~~ taken out again in M5e (DECISIONS #201)
- [x] Screenshots of the finished picture, with UI, of windows too and without a stall, from M3 (DECISIONS #36, #143, #189)

#### M5d implementation review — 2026-12-27

**What was built.** Decisions #183 to #189. First the two repairs from the review of M5c: no shader before a view needs it, and a cheaper `Develop`. Then `Smooth`, a feature with two ways to smooth edges, over time (`Temporal`, also from a smaller scene) and in one
picture (`Fxaa`); the motion that it needs; object ids that do not shake; shadows of glass as a pattern; screenshots of windows. All of the new is off until a program asks. No new thing of M5e is begun.

**The questions of the coordinator.**
- *The longer start:* yes, `OutputPipelines::new` made the DEVELOPED module for everyone. It, the upscaler of the core and the window's copy are made for the first view that needs one now. On lavapipe 2D alone is 4 to 7 ms sooner, 27 to 32 ms instead of 31 to 35. With 3D the difference is lost in the spread.
- *The fixed price of `Develop`:* likely the histogram, not `surrounding`. On lavapipe it took 6.6 ms and `surrounding` 1.5. A graphics processor cannot spread it: 64 pixels, each with a chain of 5,184 reads one after the other. Now there are two passes with chains of 96 and 54. The output pass read the
  exposure for each pixel and reads it once now. Each is a commit of its own, `f9907c6` and `328d43d`, and `--passes` says what each pass takes, so if I am wrong it shows which one it is.
- *Lights in a uniform buffer:* not done. The gain is likely but not proven, and 16 KiB, which is what every device has for a uniform buffer, hold 341 lights and scenes may have more, so it needs two paths. It stays the next candidate.
- *`Develop::remember`* gives its first texture back when the second is refused.

**What works without `Temporal`.** `Fxaa`, screenshots and the pattern shadows. Those are an even gray at 25, 50 and 75 % and have a weak weave between, at most 0.15 of the light from one texel to the next; in the tier `Low` one sees points. With `Temporal` both are gone.

**Evidence.**
- `tests/temporal.rs`, against values that do not come from the shaders. *Motion:* known points of still, moving, turning, carried and skinned things, projected in `f64` with both cameras: at most 0.0081 pixels off. *A still camera* against a picture with 64 samples in each pixel, as the root of
  the mean square of the light: without smoothing 0.0191, `Fxaa` 0.0156, `Temporal` 0.0092; with half the width and height 0.0247 without and 0.0118 with `Temporal`, which is better than all pixels without it. From one frame to the next it changes by 0.0016 and 0.0020.
- *Ghosts:* behind a Suzanne that goes nearly four pixels in each frame, 16 % of her is left where she was one frame ago, then 7, 5, 2 and 2 %; with half the resolution 28, then 10, 7, 4 and 3 %.
- *Beginning anew:* after a cut, a new size and a lost device the picture is that of a new camera, byte for byte. When the origin of the world moves, nothing begins anew, and nothing needs to: the picture is that without the move, to one step of 8 bits.
- *Exposure and bloom:* a jump of three stops in the last of 12 frames leaves at most 7 steps of 255 in single pixels against a picture that always had that exposure. With automatic exposure and bloom the mean of the picture is that without smoothing within 1 %, within 15 % in the first five frames after a lamp comes on, and within 6 % in the next 25.
- *The pattern:* the mean of what passes is 1 less the alpha within 0.01, for the sun and a lamp. Under `Temporal` what is left of the pattern is 0.018 of the light instead of 0.085, in `Low` 0.043 instead of 0.238. Glass itself is drawn as before, byte for byte.
- Two runs, 1 and 4 workers, and a replay give the same bytes. Picks and ids of a still camera are the same in all frames. A screenshot is the picture that `read_surface` gives of that frame, and the frames after it do not change; it is not in the hash of a capture. A frame allocates as often with 500 moving
  things as with 60 (`tests/temporal_alloc.rs`).
- Before the round after it, without the new features: 374 of the 378 files of `pass_images` of M5c are the same byte for byte on lavapipe, with all picks. The other four are the 8-bit pictures of `develop_all`, `develop_evening`, `develop_local` and `develop_night`, by one step at most, since the histogram is summed in another order.
- New pictures: `steady_*`, each the last of 24 frames after a cut. They are the same with and without a depth prepass and with the least limits. At 1920 by 1080 they were looked at one by one.
- `window`: `M` goes through the ways to smooth, `V` saves a picture. All steps done, 8 devices lost, 7 pictures taken, and synchronization validation says nothing.
- 603 tests passed, 0 failed, 7 ignored, and 28 of the samples. [CI](https://github.com/razedproduction/pragma.component-renderer/actions/runs/52063170631) on `319140b`, all 13 jobs; after it only this text, the README and the temporary trigger changed.

**Times** on lavapipe with four cores, medians in ms at 1920 by 1080, two runs each. A software renderer: they compare, they do not predict a GPU. It is slow at reading textures, which is most of what `Temporal` does.

With nothing new on, and `Develop` with all three, in turns with `d15a8d1`:

| Scene | `GPU passes` before | now | CPU `render()` before | now | `Develop` before | now |
|---|---|---|---|---|---|---|
| `still` | 36.3, 43.5 | 41.8, 42.7 | 0.36, 0.37 | 0.37, 0.38 | 76.3, 80.5 | 71.9, 78.2 |
| `lamps` | 87.7, 85.7 | 85.9, 84.3 | 0.57, 0.57 | 0.57, 0.57 | 120.0, 132.3 | 118.4, 132.8 |
| `relief` | 206.4, 200.0 | 205.0, 207.0 | 0.43, 0.46 | 0.47, 0.55 | 265.3, 262.5 | 249.9, 249.8 |
| `court` | 259.2, 268.0 | 259.5, 271.3 | 0.65, 0.64 | 0.64, 0.66 | | |

The new ways, GPU:

| Scene | off | `fxaa` | `temporal` | 4 samples | two thirds, `Upscale` | two thirds, `temporal` | half, `temporal` |
|---|---|---|---|---|---|---|---|
| `still` | 41.8, 42.7 | 75.0, 92.9 | 114.2, 130.4 | 89.3, 106.4 | 74.3, 88.2 | 100.3, 121.5 | 97.0, 111.9 |
| `relief` | 205.0, 207.0 | 257.0, 253.1 | 303.1, 318.0 | 341.4, 377.4 | 177.6, 188.8 | 223.5, 247.3 | 175.3, 192.8 |
| `court` | 259.5, 271.3 | 275.7, 303.8 | 336.7, 347.0 | 670.4, 693.0 | 243.2, 259.3 | 289.2, 287.1 | 274.8, 287.8 |

- `Temporal` alone in `court`: motion of the camera 7.9, of the 40 that walk 14, gathering 66 to 70. The CPU takes some 0.1 ms more.
- `Fxaa`: 22 to 38, by how many edges there are.

**Found on the way.**
- Reading textures with a bias of zero took a fourth more time in `relief`, for everyone. A branch that is the same for the whole picture took it away (`545dc60`). Whether the GTX 650 had noticed is not known; with one build before and one after it you could see.
- The mode in `QualityStates` said four samples before the pipelines for them were there, for some hours of this part. The full comparison of old pictures found it.
- Gathering writes three pictures at once, more than the two that the renderer asks of a device. On such a device a view gets `Fxaa` now. Every device of Vulkan has four.
- `frame_budget --passes` took the names of the passes from the first frame, in which nothing has a motion yet.

**Gaps.**
- What it costs on the GTX 650 is not known. If gathering is too dear, the first to go is the cubic filter of the history: five reads become one, for a softer picture while the camera moves.
- Lights and shadows that move over what stands still are followed 3 to 4 frames later, and things thinner than a pixel may fade a little. Both are one number, `TemporalSettings::hold`.
- What is transparent has no motion of its own: glass that moves is a little softer or leaves a short trail. The motion is stored in half floats, so a thing that crosses the whole picture in a frame is off by a part of a pixel.
- An object in a spatial frame that moves is drawn again for its motion. A large ship with thousands of parts costs one more pass over all of them, only in such views.
- Geometry of an extension that moves gets only the motion of the camera, unless it writes its own. Lines and the grid test against depth that shakes by less than a pixel, so where they pass through a surface the edge trembles a little.
- No `SceneMotion` in views with several samples. No sharpening after gathering.
- Pattern shadows have no color, and fall on the glass itself. While such a material casts in a view with `Temporal`, the edges of all shadows are softer by about a texel.
- `Temporal` keeps 40 MiB for a camera at 1920 by 1080.
- The first screenshot of a window makes its pipeline and waits for that. That it shows the window byte for byte was looked at but not measured, since a window cannot be read back on every device; for offscreen surfaces a test holds it.
- `pragma_rhi`, nice to have and not worked around silently: `Rg16Float` for the motion, which takes twice the memory now.

#### The round after it — 2026-12-27

**Asked for** by the owner and the coordinator before the review was closed: a picture that gets darker with the light, four qualities in the window, and a line about memory. The coordinator's run of `20b94d5` on the GTX 650 is below. Decisions #190 and #191.

**The exposure.** `AutoExposure::curve` says by how many stops a picture is brighter than a meter says, at four exposure values. The default is +0.75 at 15, -0.25 at 10, -0.5 at 5, -2.75 at -8. `tests/develop.rs` (`a_day_gets_darker`) measures what is shown of a gray card: noon +0.74, sunset
-0.08, dusk -0.88, night -2.76 stops. The mean of the pictures, in linear light, from noon to night: 0.164, 0.145, 0.111, 0.064, 0.011, and with one fixed exposure 0.203, 0.078, 0.009, 0, 0. A room, a street and a candle stay at 0.067, 0.080 and 0.073. The Sun of the window goes from 57 degrees down to 20
below the horizon now; before it hardly set.

**The four qualities**, medians of two runs at 1920 by 1080 on lavapipe, `frame_budget --shadows all --around sky --develop exposure,bloom,local --quality NAME`. `relief` is the Sun with eight lamps and nothing that moves, `court` lamps at night with 40 statues that walk:

| | low | medium | high | ultra |
|---|---|---|---|---|
| `relief`, GPU ms | 269, 264 | 559, 542 | 733, 682 | 656, 716 |
| `relief`, memory in MiB | 105 | 148 | 225 | 441 |
| `court`, GPU ms | 766, 752 | 1329, 1353 | 1470, 1479 | 2508, 2448 |
| `court`, memory in MiB | 84 | 126 | 203 | 419 |

- Low to medium: metal mirrors what is around it, contacts are darker, and the picture has all its pixels. Medium to high: edges without steps, finer shadows. High to ultra is small: 0.2 % of the texels of `quality_sun_*` differ by more than 8 steps, 0.6 % of `quality_lamps_*`. What it brings is in the edges of
  shadows near lamps and in shadows beyond 50 m. It costs nothing more while nothing moves, and two thirds more when much does. More would need the tier `High` of M5e.
- `low` has no smoothing. `Fxaa` was in it until the times of the GTX 650 came: there it takes more than four samples do in three of four scenes. Four samples in turn take memory, which is what `low` is to save.
- Changing the quality while running leaves nothing of the one before (`tests/quality_steps.rs`): nine changes, each against a renderer that never had another. A device with textures of 4096 gets `high` for `ultra`. With too little memory the window steps down with a warning, after 12 frames in which something was left
  out for it; that was tried with a shortage that was made up, not on a card that is really full.

**The line about memory** is drawn by the 2D text over the finished picture. It allocates twice in a second and nothing in between.

**Repaired.**
- *CI, `quality_lamps_low` with a depth prepass.* The prepass had no part in it: three runs without it gave three pictures. There were two causes. In the library: in the first frame after a cut `Fxaa`, `Temporal` and `Upscale` worked with the exposure of the place before, and the new exposure was measured in that picture. Test:
  `a_cut_forgets_the_light`, which found 42,510 different values before. In the example: it began to count its frames as soon as the pipelines were there, while the shadows of lamps still needed a quarter of a second to become dark. Now it waits for them. No threshold was changed.
- Ultra is not drawn with minimum limits, which the comparison in CI took for a difference. It had stopped before that. `compare_passes.py --without` names such pictures.
- `Upscale` drew dark dots along edges between two colors under automatic exposure (`edges_of_a_smaller_scene`). It was so since M5c.
- `Q` could not have reached `low` on a card that has no room for `ultra`.

**Pictures.** Against M5d before this round, all but these are the same byte for byte: `develop_all`, `develop_day`, `develop_evening`, `develop_local` and `develop_night`, by the curve. Of `develop_night` also 1,361 values of its light differ, by less than 0.000001, as the middle of the range is another. `develop_day_brighter` is gone; `hours_*`, `eye_*`
and `quality_{sun,lamps}_{low,medium,high,ultra}` are new. The expected results of exactly these were written anew. With a prepass, without one and with minimum limits everything is equal.

**The GTX 650**, by the coordinator, for `20b94d5` at 1920 by 1080, GPU in ms, medians. Nothing of this round is in it.
- One of 658 pictures differs from M5c: `develop_day`, 223 of 8,294,400 values by 1. No pick differs. 593 tests passed, 7 ignored, 24 of the samples. No message of the validation layer.

| All off | `still` | `world` | `lamps` | `statues` | with shadows | `relief` | with sky | `court` | `parade` |
|---|---|---|---|---|---|---|---|---|---|
| M5c | 2.04 | 1.57 | 4.95 | 18.18 | 31.38 | 20.48 | 30.32 | 18.18 | 7.05 |
| M5d | 2.04 | 1.57 | 4.94 | 17.96 | 31.89 | 20.69 | 30.57 | 17.97 | 7.05 |

| Smoothing | none | `fxaa` | `temporal` | 4 samples | 67 % | 67 %, `temporal` | 50 %, `temporal` |
|---|---|---|---|---|---|---|---|
| `still` | 2.04 | 5.90 | 7.45 | 3.73 | 5.16 | 6.51 | 6.17 |
| `lamps` | 4.94 | 7.34 | 10.34 | 6.62 | 6.02 | 7.95 | 7.03 |
| `relief` | 20.69 | 26.69 | 26.14 | 25.27 | 16.30 | 15.90 | 11.93 |
| `court` | 17.97 | 19.88 | 23.52 | 20.14 | 13.85 | 15.90 | 13.12 |

- Gathering takes 4.88 in `court`, the motion of the camera 0.53, that of things 0.13.
- Automatic exposure in `still`: 3.96 in M5c, 2.50 after the histogram, 2.38 at the end. The histogram went from 1.51 to 0.075, the output pass from 1.11 to 1.04. So it was the histogram.
- The renderer with 3D starts in 194 to 197 ms instead of 205 to 220.
- The branch for the bias of textures gains nothing there: 20.54 in `relief`, 20.48 before it. What it gained was on lavapipe only.

**The GTX 650 at the end of the round**, by the coordinator, for `319140b` at 1920 by 1080.
- 601 tests and 24 of the samples passed, none failed. The window did all its steps, with 8 lost devices and 7 pictures, twice. No message of the validation layer. Against `20b94d5` only `develop_{all,day,evening,local,night}` differ; everything of the UI and of `views_pick` is equal.
- The four qualities with `--shadows all --around sky --develop exposure,bloom,local`. `ultra` fits into the card:

| | low | medium | high | ultra |
|---|---|---|---|---|
| `relief`, GPU ms | 31.70 | 63.00 | 72.06 | 74.06 |
| `relief`, memory in MiB | 116 | 158 | 240 | 456 |
| `court`, GPU ms | 30.20 | 56.90 | 68.36 | 88.27 |
| `court`, memory in MiB | 99 | 141 | 223 | 439 |

- Medium takes twice as long as low. For M5g: a smaller step between them, or one more in between.
- **Open:** at `27b5f1d` one of three whole runs of `pass_images` ended with "the device was lost" in `quality_sun_medium`, right after `quality_sun_low`. It did not come again in five more tries, one of them at `319140b`. At most 726 of 1024 MiB were in use, and the log of the system has nothing. That PC had faults of its hardware before, so this is not called a bug. A look at the code is in the record of M5d2.

**Gaps of this round.**
- A night has no Moon and no stars until M5d2: what is lit by nothing else is nearly black.
- In `quality_lamps_*` the teapot of chrome is black, as there is nothing around it to mirror.
- On Windows the line does not say the memory of the process: that takes unsafe code or one more crate.
- `pragma_rhi`, a wish and not worked around: how much memory the device has and how much of it a program may take (`VK_EXT_memory_budget`). Then the line could say "used of", and `ultra` could be refused before it is tried.

**Questions for the owner.** The conservative answer was taken for each.
- The four numbers of the curve are a question of taste: +0.75 at noon, -0.25 at sunset, -0.5 in a lit room, -2.75 at night. Look at `hours_1_noon` to `hours_5_night`, each beside the one with `_fixed`, and at `eye_room`, `eye_street` and `eye_candle`. A night of -4 was nearly black. Is noon bright enough, and night dark enough?
- #49 wants `Temporal` by default from `Medium` up. It is off. On the GTX 650 it takes 5.4 ms more than no smoothing at 1920 by 1080, and `Fxaa` 1.9 to 6.0. Proposal: decide with the presets of M5g; at two thirds of the resolution `Temporal` is cheaper than all pixels without it where the scene itself is dear.
- Should glass cast pattern shadows by default? Proposal: no, as decided; the import of glTF may turn it on.
- Should a smaller scene with `Temporal` be sharpened? Proposal: no; look at `steady_half` first.

#### M5d acceptance on the GTX 650: commands

PowerShell, from the root of a clean clone. The commands were not run on Windows. The base is the code of M5c.

```powershell
git fetch origin codex/renderer-m5c-sky codex/renderer-m5d-temporal
$env:CARGO_PROFILE_RELEASE_LTO = "off"; $env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS = "16"
$steps = [ordered]@{ base = "d15a8d1"; start = "fa9c308"; histogram = "f9907c6"; output = "328d43d"; bias = "82bc708"; end = "origin/codex/renderer-m5d-temporal" }
foreach ($s in $steps.Keys) {
  git switch --detach $steps[$s]
  cargo build --release -p pragma_renderer --all-features --examples
  New-Item -ItemType Directory -Force target\m5d\bin.$s | Out-Null
  Copy-Item target\release\examples\*.exe target\m5d\bin.$s
}
cargo build --release --locked --manifest-path examples/Cargo.toml
```

```powershell
# 1. The start: base against start and end.
foreach ($run in 1..5) { foreach ($s in "base", "start", "end") {
  $out = & target\m5d\bin.$s\frame_budget.exe --adapter any --scene start
  $out | Select-String "first picture" | ForEach-Object { "$s $run $($_.Line)" } | Tee-Object -Append target\m5d\start.txt
} }
```

```powershell
# 2. Develop, step by step; then which pass takes what is left.
foreach ($run in 1, 2, 3) { foreach ($scene in "still", "relief") { foreach ($develop in "exposure", "local", "bloom", "exposure,bloom,local") { foreach ($s in "base", "start", "histogram", "output", "end") {
  $out = & target\m5d\bin.$s\frame_budget.exe --adapter any --size 1920x1080 --scene $scene --develop $develop
  $out | Select-String "GPU passes" | ForEach-Object { "$s $run $develop $($_.Line)" } | Tee-Object -Append target\m5d\develop.txt
} } } }
& target\m5d\bin.start\frame_budget.exe --adapter any --size 1920x1080 --scene still --develop "exposure,bloom,local" --passes | Tee-Object target\m5d\passes_before.txt
& target\m5d\bin.end\frame_budget.exe --adapter any --size 1920x1080 --scene still --develop "exposure,bloom,local" --passes | Tee-Object target\m5d\passes_after.txt
```

```powershell
# 3. Pictures against M5c at 1920 by 1080. Only develop_all, _day, _evening, _local and _night may differ, and much: the curve of the exposure. 0 picks.
#    New and to look at in target\m5d\end: steady_*, hours_*, eye_* and quality_{sun,lamps}_*.
foreach ($s in "base", "end") { & target\m5d\bin.$s\pass_images.exe --adapter any --size 1920x1080 --out target/m5d/$s | Out-Null }
$root = (Resolve-Path "target\m5d\base").Path; $other = (Resolve-Path "target\m5d\end").Path
$files = @(Get-ChildItem -File $root | Where-Object { $_.Extension -in ".rgba8", ".rgba16f" -and (Test-Path $_.FullName.Replace($root, $other)) })
$bad = @($files | Where-Object { (Get-FileHash $_.FullName).Hash -ne (Get-FileHash $_.FullName.Replace($root, $other)).Hash })
"$($files.Count) pictures, $($bad.Count) differ"; $bad.Name
foreach ($picks in "picks.txt", "sprite_picks.txt", "kind_picks.txt", "lit_picks.txt") {
  $new = Get-Content target\m5d\end\$picks
  "$picks that differ: $(@(Get-Content target\m5d\base\$picks | Where-Object { $_ -notin $new }).Count)"
}
```

```powershell
# 4. In turns with M5c, with nothing new on: equal within the spread. "bias" is the end without its last repair: relief is the question.
foreach ($run in 1, 2, 3) { foreach ($scene in "still", "world", "lamps", "statues", "relief", "court", "parade", "sprites10k") { foreach ($s in "base", "bias", "end") {
  $out = & target\m5d\bin.$s\frame_budget.exe --adapter any --size 1920x1080 --scene $scene
  $out | Select-String "CPU render", "GPU passes" | ForEach-Object { "$s $run $scene $($_.Line)" } | Tee-Object -Append target\m5d\times.txt
} } }
```

```powershell
# 5. What smooth edges cost.
$with = [ordered]@{
  none = @(); fxaa = "--smooth", "fxaa"; temporal = "--smooth", "temporal"; samples = "--samples", "4"
  two_thirds = "--scale", "0.67"; temporal_two_thirds = "--scale", "0.67", "--smooth", "temporal"; temporal_half = "--scale", "0.5", "--smooth", "temporal"
  all = "--smooth", "temporal", "--scale", "0.67", "--develop", "exposure,bloom,local", "--shadows", "still"
}
foreach ($run in 1, 2, 3) { foreach ($scene in "still", "lamps", "relief", "court") { foreach ($w in $with.Keys) {
  $more = $with[$w]
  $out = & target\m5d\bin.end\frame_budget.exe --adapter any --size 1920x1080 --scene $scene @more
  $out | Select-String "CPU render", "GPU passes", "rror" | ForEach-Object { "$run $w $scene $($_.Line)" } | Tee-Object -Append target\m5d\smooth.txt
} } }
& target\m5d\bin.end\frame_budget.exe --adapter any --size 1920x1080 --scene court --smooth temporal --passes | Tee-Object target\m5d\passes_temporal.txt
```

```powershell
# 5b. The four qualities, time and memory, by the Sun and by lamps. If ultra has no room, frame_budget ends with an error: that is an answer too.
foreach ($run in 1, 2) { foreach ($scene in "relief", "court") { foreach ($quality in "low", "medium", "high", "ultra") {
  $out = & target\m5d\bin.end\frame_budget.exe --adapter any --size 1920x1080 --scene $scene --shadows all --around sky --develop "exposure,bloom,local" --quality $quality 2>&1
  $out | Select-String "GPU memory", "GPU passes", "rror" | ForEach-Object { "$run $quality $scene $($_.Line)" } | Tee-Object -Append target\m5d\quality.txt
} } }
```

```powershell
# 6. The window without a hand: must say "all steps done, 8 device lost, 7 pictures" and 0, also with a warning that ultra has too little memory.
examples\target\release\window.exe --frames 1000 --size 1920x1080; $LASTEXITCODE
```

```powershell
# 7. With the Vulkan SDK's layer: each must end with "no message".
python tools/validated.py -- examples\target\release\window.exe --frames 200
foreach ($only in "steady_", "develop_", "hours_", "quality_", "shadows") { python tools/validated.py -- target\m5d\bin.end\pass_images.exe --adapter any --only $only --size 1920x1080 --out target/m5d/validated }
$env:PRAGMA_RENDERER_GPU = "required"
foreach ($test in "temporal", "develop", "shadows", "quality_steps") { python tools/validated.py -- cargo test --release -p pragma_renderer --all-features --test $test -- --nocapture --test-threads 1 }
```

```powershell
# 8. By hand, two minutes: 5 for noon, M until the title says that edges are smoothed over time, fly around, H for shadows, L for lost devices, V for a picture (window-1.bmp here). M once more to compare.
#    Then 5, E until "sky of air", H and B, and a whole day of a minute: noon bright, evening darker, night dark but readable. Then 3 and 5 again: a room must not look like nightfall.
#    Q through the four qualities, with an eye on the line about memory in the corner; U hides it. After ultra, does a warning say that it is too much?
#    To look for: trails behind what moves, a picture that trembles while the camera stands, posts and wires that fade, texts that are soft.
examples\target\release\window.exe --size 1920x1080
Remove-Item Env:PRAGMA_RENDERER_GPU, Env:CARGO_PROFILE_RELEASE_LTO, Env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS
```

### M5d2 — Night sky

Wished for by the owner on 2026-12-27, with BeamNG.drive ([its documentation of the sky](https://documentation.beamng.com/modding/lighting/sky/)) as a good and correct example. Built with generated data; which real data comes with it is the owner's decision, see the review record.

- [x] Stars, and the reader for a catalogue of the about 9,000 that the eye can see, with the brightness of each and a color from its color index. The candidate is the Yale Bright Star Catalogue; until the owner decides, the stars are generated. Drawn as points with the right
      light: calm under temporal anti-aliasing, fainter through air and near the horizon, with a little twinkle, and gone by day and in light places through the exposure alone
- [x] The sky turns by latitude, longitude, date and time. The same calculation gives the places of the Sun and the Moon; a program can also set them by hand. No clock of the system: the time comes in from the
      program, so replays stay the same
- [x] The Milky Way as a map of its own, which can be turned off. The candidate is NASA's Deep Star Maps 2020
- [x] The Moon: a disc with phases from the place of the Sun, its real brightness, and light and shadows at night
- [x] A sky of one's own for other planets and space games: another catalogue or a generated pattern
- [ ] Before use: the terms of the catalogue and of the maps are checked and written into DECISIONS.md, and their size in the crate is named. Nothing is downloaded into the repository before that. If the terms do
      not fit, the generated pattern is the default

**Decided:** the renderer keeps one directional light, and the brighter of Sun and Moon is it (DECISIONS #196).

**Later, not in the base:** meteors and eclipses. The clouds of C5 cover stars and Moon.

**Acceptance:** the places of a few known stars, of the Sun and of the Moon against an almanac; the phase of the Moon for known dates; teapot and Suzanne by moonlight at 1920 by 1080; turned off it costs nothing.

#### M5d2 implementation review — 2026-12-27

**What was built.** Decisions #192 to #196: `Heavens` for the places of Sun, Moon and stars; `StarCatalogue` with a file of its own and `tools/stars.py`; `Environment::night` with stars, a Milky Way and the Moon, its light and shadows. All of it is off until a program asks. **No data of others was downloaded**: stars and Milky Way
are generated. In `window`, `E` has a night of a minute, from the last light to the first by a full moon in the Alps.

**Goal for the time:** at 1920 by 1080 on the GTX 650 a night that stands still costs at most 1 ms more than the same scene without it, and a frame in which the sky moves at most 0.5 ms more than that. Not measured there; the commands are below.

**Evidence.**
- *Places* against the worked examples of Meeus, "Astronomical Algorithms", none of them from this code: the Sun (25.a) and the Moon (47.a) within 0.01 degrees and its distance within 40 km, a planet over Washington (13.b) within 0.01, a star after 28 years of precession (21.b) within 0.00001. Polaris stays at the height
  of the latitude. In the solar eclipse of 2024-04-08 the Moon stands within 0.04 degrees of the Sun over Durango.
- *Phases:* the part that is lit is under 0.02 % at known new moons, the example 48.a comes out within 0.001.
- *On the screen* (`tests/night.rs`): stars within 0.03 pixels of where they belong and with their light within 3 %. The disc of the Moon sends what its phase says within 3 %, at 20 degrees from the Sun 23 % too much.
- *Calm:* while the sky or the camera moves by parts of a pixel, the light of a star changes by at most 0.15 % without smoothing and with four samples; under `Temporal` it stays within 0.92 and 0.93 of what it is while nothing or only the real sky moves, and goes to and fro between 0.82 and 0.96 while the camera moves by 0.3 pixels a frame or the sky by 0.5.
- *Found on the way:* `Temporal` did not know that the sky turns. With the night of a minute in the window, half a pixel a frame and more, stars had 0.21 to 0.57 of their light and flickered; now 0.83 to 0.95. No shader changed for it, and without a night nothing did.
- *From Sun to Moon:* over the whole change no pixel in the middle of the spread differs by 1 % between a scene with the Moon and one without. A sky by moonlight is that by day, scaled: under 1 % in the median, 8 % at most.
- *Off:* all 420 files of `pass_images` of M5d are the same byte for byte, also with a depth prepass, without one and with the least limits; no pass more, and by day with a night set only what the sky itself needs, no pass "stars". The new pictures are the same in all those ways too.
- Two runs, 1 and 4 workers, and a replay give the same bytes, also on a machine that is busy. A first version of that test was wrong, not the renderer: it drew frames until the picture came back, so on a busy machine the stars twinkled later.
- `window` without a hand: all steps done, 9 devices lost, 8 pictures.
- Teapot and Suzanne at 1920 by 1080 by a full moon, by stars alone, with a young moon at dusk and under the moon of another planet: `night_*` of `pass_images`, looked at one by one.
- 635 tests passed, 0 failed, 7 ignored. [CI](https://github.com/razedproduction/pragma.component-renderer/actions/runs/52077025801) on `aaab16a`, all 13 jobs; after it only this text changed and the temporary trigger went. Synchronization validation says nothing about the tests of the night, `pass_images` and `window`.

**Exposure at night.** The curve of #190 still fits and was not changed. How bright the picture is with automatic exposure, as the mean of what the display shows, from 0 to 1:

| | whole picture | the floor |
|---|---|---|
| dusk (`hours_4_dusk`) | 0.062 | 0.040 |
| full moon (`night_full_moon`) | 0.025 | 0.025 |
| stars and Milky Way (`night_stars`) | 0.014 | 0.004 |
| the night of M5d (`hours_5_night`) | 0.011 | 0.004 |

Each is darker than the one before. By moonlight one sees shapes and colors well; without a moon the ground is as dark as in M5d, and now there is a sky over it.

**Times** on lavapipe with four cores, medians in ms at 1920 by 1080, `frame_budget --scene moonlight --passes`, three runs. A software renderer: they compare, they do not predict a GPU.

| | without a night | a night that stands still | the sky moves in each frame |
|---|---|---|---|
| all GPU passes | 38.7, 44.6, 41.9 | 53.1, 59.8, 57.7 | 62.9, 73.9, 69.7 |
| the sky and what stands before it, `opaque` | 29.8, 33.7, 31.8 | 35.5, 41.2, 38.5 | 35.7, 41.1, 37.1 |
| `stars` | | 8.1, 8.5, 8.4 | 8.2, 8.4, 8.3 |
| tables and surroundings | | | 8.9, 12.6, 15.0 |
| CPU `render()` | 0.29, 0.31, 0.29 | 0.32, 0.35, 0.36 | 0.49, 0.51, 0.49 |
| memory on the device, MiB | 35.5 | 46.2 | 46.2 |

With `Temporal`, two runs: 121.6 and 111.4 without a night, 137.0 and 124.9 with one, 144.0 and 141.7 with a sky that moves.

**The data: a decision of the owner.** Nothing of it was loaded; names, sizes and terms are what the pages say.

| | Star catalogue | Map of the Milky Way |
|---|---|---|
| Source | Bright Star Catalogue, 5th Revised Edition, Hoffleit and Warren 1991, [CDS V/50](https://cdsarc.cds.unistra.fr/viz-bin/cat/V/50) ([its ReadMe, read at Debian](https://sources.debian.org/src/yale/1.0-14/orig-data/ReadMe)) | [Deep Star Maps 2020](https://science.nasa.gov/svs/deep-star-maps-2020), NASA Scientific Visualization Studio, Ernie Wright |
| File | `catalog`, 9,110 lines of 197 characters | `milkyway_2020_4k.exr`, 4096 by 2048; also to 64k |
| Size | about 1.8 MB, reckoned from its lines; the page of CDS could not be read | 34.75 MB |
| Size here | 109 KiB | 4 MiB at 1024 by 512, 16 MiB at 2048 by 1024 |
| Terms | **Not clear.** The ReadMe has none. [HEASARC](https://heasarc.gsfc.nasa.gov/W3Browse/catalog/bsc5p.html): "solely for the purposes of scientific research", and Yale and the authors "still retain the copyright". [data.gov](https://catalog.data.gov/dataset/bright-star-catalog) lists it as a work of the government. [Debian](https://sources.debian.org/src/yale/5.0.95-3/debian/copyright) keeps it among what is not free: "you may NOT redistribute modified versions" | [NASA](https://www.nasa.gov/nasa-brand-center/images-and-media/): "generally are not subject to copyright in the United States", and NASA "should be acknowledged as the source". **But** it is made from Gaia, among others, whose data are under [CC BY-NC 3.0 IGO](https://www.cosmos.esa.int/web/gaia-users/license), with a [request to ESA](https://www.cosmos.esa.int/web/esdc/terms-and-conditions) before commercial use. The page of the maps has no terms of its own |

**The device that was lost on the GTX 650** (`quality_sun_medium` after `quality_sun_low`). A short look: each renderer has a device of its own. When it goes, its swapchains are retired, the compiling in the background ends, and the device is waited for before anything is destroyed (`pragma_rhi_vk`, `transfer.rs`); in
`quality_scene` the renderer goes before its executor. Nothing destroyed while in use and no missing wait was found. That does not prove there is none.

**Gaps.**
- Under `Temporal` stars that are very bright in the picture lose light: the one of the test, of magnitude 0 in a picture 128 pixels wide, has 0.92 at an exposure of 8, 0.78 at 32 and 0.45 at 256. While the camera moves, their light goes to and fro by up to 16 %. What stands still behind the scene, as the edge of the horizon, is taken to turn with the stars; that is seen, if at all, only when time runs fast.
- The Moon has no map: a disc without its seas. A very thin crescent of a few pixels has steps at its edge and is up to a quarter too bright.
- Stars and a moon are not in what surfaces mirror as points, only their light; and in a scene without air the surroundings know nothing of the night.
- No refraction: Sun and Moon set some minutes early. No eclipses: the Moon does not darken the Sun, nor the Earth the Moon.
- By moonlight the picture is warm, as the light is. Eyes see such light bluish; that is not made.
- No night behind `Surroundings::Image`, a color, or a camera with parallel rays.

**Questions for the owner, each with a proposal.**
1. *Which stars?* Proposal: do not put the Bright Star Catalogue into the repository. Keep the generated stars as the default, and let a program that wants the real sky bring the file, made by `tools/stars.py`. If real stars are to be in the box, I look for a catalogue with clear terms first.
2. *Which Milky Way?* Proposal: the same: generated by default, the map of NASA beside the program. Before it goes into anything that is sold, ask NASA or ESA whether the terms of Gaia hold for the map.
3. *Is moonlight to be bluish, as in films and for the eye?* Proposal: not now; as a setting of `Develop` later. Until then `Moon::color` does it for who wants it.
4. *A map for the face of the Moon?* Proposal: later, as a texture that a program gives, like the Milky Way.
5. *Is the time of the night in the window right, nine hours in a minute?* Proposal: yes.

#### Results on the GTX 650 — 2026-12-27

At `555db9b`, reported by the coordinator, who accepted this part ([PR 33](https://github.com/razedproduction/pragma.component-renderer/pull/33)).

- 633 tests and 24 of the samples passed, 0 failed, 7 ignored. The window twice: all steps, 9 devices lost on purpose, 8 pictures. Synchronization validation says nothing for the window, `night_*` and the tests `night` and `temporal`. No device was lost that was not to be.
- Against M5d 700 files of pictures, 95 of the UI and 189 of views are equal, with all picks; `still`, `lamps`, `relief`, `court` and `sprites10k` cost the same.
- `moonlight`, medians in ms at 1920 by 1080:

| | without a night | a night that stands still | the sky moves in each frame |
|---|---|---|---|
| all GPU passes | 3.38 | 3.95: 0.58 more, **goal of 1 met** | 4.59: 0.64 more, **goal of 0.5 missed** |
| with `Temporal` | 8.77 | 9.38 | 9.99 |
| CPU `render()` | 0.20 | 0.22 | 0.71 |
| memory on the device, MiB | 41.7 | 52.3 | 52.3 |

`3d surroundings` alone took 0.648. M5e begins with that (DECISIONS #197).

#### M5d2 acceptance on the GTX 650: commands

PowerShell, from the root of a clean clone. The commands were not run on Windows. The base is the code of M5d.

```powershell
git fetch origin codex/renderer-m5d-temporal codex/renderer-m5d2-night
$env:CARGO_PROFILE_RELEASE_LTO = "off"; $env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS = "16"
$steps = [ordered]@{ base = "3739887"; end = "origin/codex/renderer-m5d2-night" }
foreach ($s in $steps.Keys) {
  git switch --detach $steps[$s]
  cargo build --release -p pragma_renderer --all-features --examples
  New-Item -ItemType Directory -Force target\m5d2\bin.$s | Out-Null
  Copy-Item target\release\examples\*.exe target\m5d2\bin.$s
}
cargo build --release --locked --manifest-path examples/Cargo.toml
```

```powershell
# 1. What the night costs: "moonlight_still" less "moonlight_off" is to be under 1 ms, "moonlight_moving" less "moonlight_still" under 0.5.
foreach ($run in 1, 2, 3) {
  & target\m5d2\bin.end\frame_budget.exe --adapter any --size 1920x1080 --scene moonlight --passes | Select-String "moonlight" | ForEach-Object { "$run $($_.Line)" } | Tee-Object -Append target\m5d2\night.txt
}
```

```powershell
# 2. Pictures against M5d at 1920 by 1080: 0 may differ. New and to look at in target\m5d2\end: night_*.
foreach ($s in "base", "end") { & target\m5d2\bin.$s\pass_images.exe --adapter any --size 1920x1080 --out target/m5d2/$s | Out-Null }
$root = (Resolve-Path "target\m5d2\base").Path; $other = (Resolve-Path "target\m5d2\end").Path
$files = @(Get-ChildItem -File $root | Where-Object { $_.Extension -in ".rgba8", ".rgba16f", ".txt" })
$bad = @($files | Where-Object { (Get-FileHash $_.FullName).Hash -ne (Get-FileHash $_.FullName.Replace($root, $other)).Hash })
"$($files.Count) files, $($bad.Count) differ"; $bad.Name
```

```powershell
# 3. In turns with M5d, without a night: equal within the spread.
foreach ($run in 1, 2, 3) { foreach ($scene in "still", "lamps", "relief", "court", "sprites10k") { foreach ($s in "base", "end") {
  $out = & target\m5d2\bin.$s\frame_budget.exe --adapter any --size 1920x1080 --scene $scene
  $out | Select-String "CPU render", "GPU passes" | ForEach-Object { "$s $run $scene $($_.Line)" } | Tee-Object -Append target\m5d2\times.txt
} } }
```

```powershell
# 4. The window without a hand: must say "all steps done, 9 device lost, 8 pictures" and 0.
examples\target\release\window.exe --frames 1000 --size 1920x1080; $LASTEXITCODE
```

```powershell
# 5. With the Vulkan SDK's layer: each must end with "no message".
python tools/validated.py -- examples\target\release\window.exe --frames 200
python tools/validated.py -- target\m5d2\bin.end\pass_images.exe --adapter any --only night_ --size 1920x1080 --out target/m5d2/validated
$env:PRAGMA_RENDERER_GPU = "required"
python tools/validated.py -- cargo test --release -p pragma_renderer --all-features --test night -- --nocapture --test-threads 1
```

```powershell
# 6. By hand, two minutes: 5, then E until the title says that it is night, H for shadows, B for the eye. A night takes a minute: the last light, the Moon rises on the left and passes, the first light.
#    To look for: a jump of light or shadows when the Moon takes over, stars that flicker or jump, a Moon with an edge that is not clean. M for smooth edges over time, and look at the stars again.
examples\target\release\window.exe --size 1920x1080
Remove-Item Env:PRAGMA_RENDERER_GPU, Env:CARGO_PROFILE_RELEASE_LTO, Env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS
```

### M5e — Finer materials and places

- [x] PBR tier `High`: multiple-scattering energy compensation, specular occlusion, clearcoat,
      anisotropy and sheen extensions (DECISIONS #19, #198)
- [x] Local reflection probes captured at run time, clustered, with local SH ambient (DECISIONS #39, #199)
- [x] Light patterns: a small texture projected along the cone of a spot light (DECISIONS #200)
- [ ] Later: measured (IES) profiles

#### M5e implementation review — 2026-12-28

**What was built.** Decisions #197 to #201: a cheaper sky that moves; the tier `High` with clear coat, anisotropy and sheen; reflection probes made while the program runs, in one array of cube maps; pictures in front of spot lights. FXAA went. All that is new is off until a program asks. In `window`, `R` has two rooms with it.

**Goals for the time** at 1920 by 1080 on the GTX 650, in `frame_budget --scene rooms`: a pattern 0.5 ms over the scene without; probes in both rooms 4 ms over it, since every pixel looks into a cube map and at most into two; a probe that is caught without a pause 3 ms over that; `High` 1.5 ms over `Medium`, and layers on all
materials 1 ms more. For the sky that moves (`moonlight`) 0.5 ms, as in M5d2. Not measured there; the commands are below.

**Evidence.**
- *Off:* all 430 files of `pass_images` of M5d2 are the same byte for byte, also with a depth prepass and without one, and with the least limits. The 26 new files are the same in those ways too.
- *No light is lost or made* (`tests/surroundings.rs`): under a white sky, white metal sends back all of it within 1 % at a roughness of 0.1 to 1, gold its color within 3 %. No mix of layers sends more than comes.
- *A mirror shows the room* (`tests/probes.rs`): in a box with six colors at least 99 % of the places on a mirror ball have the color of the wall that stands there, also with a turned probe.
- *No seams:* across all edges and corners of a cube neighboring pixels differ by 0.06 to 1.22 nits where the light is some 60 to 100, at low and at high roughness, no more than elsewhere on the ball.
- *A rough ball* gets the light of its room within 3 nits.
- *Nothing jumps:* when a probe is ready, is caught again, is moved or goes, and when the camera goes from one to another, no frame has over 10 % of the change.
- *Bounded:* at most one view and one compute pass more in a frame. A round with sides of 128 and 32 samples takes 16 frames.
- *A device without arrays of cube maps:* typed error in each frame, no probe, and the picture is that without probes. No shader without `PROBES` has such an array: a test reads the SPIR-V of all of them.
- *Patterns* are where they belong on the floor, with their light within 2 %. When there are more than there is room for, the others shine without.
- 1 and 4 workers, a lost device and a replay give the same bytes for each of these. Synchronization validation says nothing about the tests `probes` and `shaders` and about `pass_images`.
- `window` without a hand: all steps done, 11 devices lost, 10 pictures; synchronization validation says nothing about it.
- *Without FXAA* (DECISIONS #201, decision of the owner, handed on by the coordinator): 455 of the 456 files are the same byte for byte; the one that is gone is `steady_fxaa`. A view without an identity, and a device with two color attachments, end at `Off` and say so: a test for each.
- 664 tests passed, 0 failed, 7 ignored. [CI](https://github.com/razedproduction/pragma.component-renderer/actions/runs/52232682972) on `633a017`, all 13 jobs; after it only this text changed and the temporary trigger went.
- Teapot, Suzanne and a mirror ball at 1920 by 1080: `fine_*` and `rooms*` of `pass_images`, looked at one by one.

**Times** on lavapipe with four cores, medians in ms at 1920 by 1080, two runs. A software renderer: they compare, they do not predict a GPU.

| `rooms` | nothing | pattern | probes | a probe caught without a pause | `High` | `High`, all with layers |
|---|---|---|---|---|---|---|
| all GPU passes | 77.6, 76.2 | 80.5, 82.4 | 116.5, 115.3 | 129.4, 132.9 | 118.3, 124.4 | 124.7, 133.7 |
| CPU `render()` | 0.35, 0.36 | 0.36, 0.38 | 0.42, 0.41 | 0.50, 0.48 | 0.40, 0.42 | 0.43, 0.45 |
| memory on the device, MiB | 99.5 | 108.3 | 119.6 | 111.8 | 119.6 | 119.6 |

| Three runs in turns | M5d2 | M5e |
|---|---|---|
| `moonlight_moving` less `moonlight_still` | 11.1, 11.3, 10.5 | 4.4, 1.7, 5.7 |
| start with 3D, first picture | 341, 350, 331 | 336, 343, 349 |

`still`, `lamps` and `relief` cost the same within the spread of two runs.

**What a probe costs in memory:** 64 bytes for each texel of a side with its levels, so 1.05 MB with sides of 128, 4.2 MB with 256, 16.8 MB with 512, and one cube more than there are probes. The default, eight with 128, takes 10.5 MB with what it is caught into. 128 stays the default: on the floor of 1 GB it is
enough for walls in a mirror to be recognized; what is to be a clean mirror takes 256.

**Shaders.** The package of the 3D path went from 76 modules with 7.0 MB (2.2 MB compressed) to 107 with 13.8 MB (4.4 MB compressed); `frame_budget` from 15.4 to 22.4 MB. The start is not slower, as modules are loaded when they are used; the process takes 13 MB more memory. Of the 31 new ones 18 are for `High`, half of them with probes; 6 for probes alone; 6 for patterns
alone; the rest passes and filters. Each is there so that another does not pay for it, or works on a device without arrays of cube maps: `PROBES` for the device, `LAYERS` and `TIER_HIGH` for the time, `PATTERNS` so that the shaders of all scenes from before stay the same bytes.

**Ways around the RHI and the core.** Asked for by the coordinator; none of them hidden in a library of its own.

| Where | What is missing | What it costs |
|---|---|---|
| Octahedral maps of probes (first version of this part) | arrays of cube maps in shaders | **Closed**: `pragma_rhi` has them ([its PR 16](https://github.com/razedproduction/pragma.component-rhi/pull/16)), the maps are gone (#199) |
| Surroundings (M5c), probes, patterns | `naga` does not tell a shader the size of an array of textures | the size is in a uniform: 4 bytes |
| Compute passes of M5c, M5d, M5d2 and M5e | compute pipelines have no place in the renderer's pipeline cache, which is the core of the renderer and not the RHI | made on the thread of the frame when first needed: one longer frame each, four more in M5e |
| Meter, local exposure, motion (M5c, M5d) | no `Rg16Float` | `Rgba16Float`: twice the memory of those textures |
| Shadow cache (M5a) | no copy of a part of a depth texture | a quad is drawn: a pass with one draw |
| Shadows (M5a) | no depth clamp | the depth of a cascade reaches from the farthest caster towards the sun (`ShadowSettings` limits it), so its steps are coarser |
| Depth that a shader reads while it is tested (M5b) | no attachment that is only read | store after each such pass; matters for tiled GPUs alone |
| Depth with four samples (M4, #133) | shaders do not read single samples | a pass of its own for the depth when something reads it |
| Four samples (M4, #130) | no way to ask whether a format has them | a small texture is made once, to try |
| The line about memory in the window (M5d) | no size of the device's memory | it says what is used, not of how much |

**Gaps.**
- A probe does not see other probes, so a mirror in a mirror is dark, and light from walls does not light other walls: corners of a room are darker in a mirror than they are. Nor does it see the disks of Sun and Moon, stars, or sprites. Things that move are where they were, and a lamp that is switched is seen by a probe `Once` only after `capture_probe`.
- After the last probe is gone its shaders stay in use until probes are switched off, so that nothing pops: about the time of probes without their light.
- In `High` plastic keeps all of its diffuse light, as in `Medium`: a little too bright at grazing angles.
- Layers have no textures. They are seen in `High` only, with surroundings or a probe. Anisotropy on a mesh without tangents shows its triangles.
- A material type without the new variants is drawn as in `Medium` in `High`, and has the light of the surroundings in a probe's box.
- `Low` and 2D have neither probes nor patterns. Point lights have no patterns.
- No profiles of measured lights (IES): the roadmap has them for later.
- `pragma_rhi` is pinned to a commit that is not merged.
- **Not proven:** any time on a GPU; another driver than lavapipe; the look of a scene that is not made for the test.

**Questions for the owner, each with a proposal.**
1. *IES profiles: when?* Proposal: after M5, as a reader that makes a `LightPattern`; then point lights too. No profile of others in the repository.
2. *Is light to go round between probes?* Proposal: not in the base, as decided for global illumination; `outside` and a lamp more do it by hand.
3. *Less diffuse under the highlight in `High`?* Proposal: no, so that a change of tier does not change the color of plastic.
4. *Soft shadows of `High` alone (#170)?* Proposal: decide with the presets in M5g, after times on the GTX 650.
5. *Textures for layers?* Proposal: when a model needs them; they take bindings that are few.
6. *The number of shaders.* Proposal: decide with the presets in M5g; to fold `PATTERNS` into all lit shaders would save 6 modules and 1.1 MB and change the shaders of old scenes.
7. Open from M5d2: stars, Milky Way, bluish moonlight, a map of the Moon.

#### Results on the GTX 650 — 2026-12-28

Reported by the coordinator, who accepted this part. Measured at `dc0834a`, then again after two changes that the first run led to: `8893b46` and `d0a6fc1`.

- *Found:* the test `layers_need_the_high_tier` failed each time without the validation layer. It drew eight frames and took for granted that the pipelines were there; this card draws eight faster than its driver makes one. It waits for the tier now.
- *Found:* probes cost 8.2 ms. Two shaders for a trial, one without the harmonics and one without the cube map, showed that nearly all of it was the seven rows of harmonics, read from a storage buffer. They are in a uniform buffer now (#199), and all 451 pictures are the same bytes.
- 662 tests and 24 of the samples passed, 0 failed, 7 ignored. The window twice: all steps, 11 devices lost on purpose, 10 pictures. Synchronization validation says nothing for the window, `rooms*`, `fine_*` and the tests `probes`, `surroundings` and `temporal`. No device was lost that was not to be.
- Against M5d2 all pictures, those of the UI and of views are equal, with all picks; only `steady_fxaa` is gone. `still`, `lamps`, `relief`, `court` and `sprites10k` cost the same.
- `rooms`, medians in ms at 1920 by 1080, the same in three runs within 0.05:

| GPU | first | now | over | goal |
|---|---|---|---|---|
| nothing | 12.12 | 12.12 | | |
| pattern | 12.88 | 12.88 | 0.76 over nothing | 0.5, **missed** |
| probes | 20.32 | 17.39 | 5.27 over nothing | 4, **missed** |
| a probe caught without a pause | 21.68 | 18.66 | 1.27 over probes | 3, **met** |
| `High` with probes | 22.51 | 18.42 | 1.03 over `Medium` | 1.5, **met** |
| `High`, two things with layers | 24.69 | 20.47 | 2.04 over `High` | 1, **missed** |

- CPU `render()` in `rooms` 0.35 with nothing, 0.49 with probes, 0.57 while one is caught without a pause (0.95 of the frames under 2.3), 0.55 with layers. Memory on the device 105.6, 122.1 and 118.3 MiB.
- `moonlight`: a night that stands still 4.00, one that moves 4.00 in the median and 4.65 in the frames that make its tables (0.95 of the frames under 4.65); M5d2 3.96 and 4.60 in each frame. **Goal of 0.5 met** in the median, not in those frames.
- Start with 3D: first picture 228 to 235 ms, 225 to 228 before.
- Not checked: the window by hand.

#### M5e acceptance on the GTX 650: commands

PowerShell, from the root of a clean clone. The commands were not run on Windows. The base is the code of M5d2.

```powershell
git fetch origin codex/renderer-m5d2-night codex/renderer-m5e-materials
$env:CARGO_PROFILE_RELEASE_LTO = "off"; $env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS = "16"
$steps = [ordered]@{ base = "555db9b"; end = "origin/codex/renderer-m5e-materials" }
foreach ($s in $steps.Keys) {
  git switch --detach $steps[$s]
  cargo build --release -p pragma_renderer --all-features --examples
  New-Item -ItemType Directory -Force target\m5e\bin.$s | Out-Null
  Copy-Item target\release\examples\*.exe target\m5e\bin.$s
}
cargo build --release --locked --manifest-path examples/Cargo.toml
```

```powershell
# 1. What the new things cost. Goals over "rooms_off": pattern 0.5 ms, probes 4. Over "rooms_probes": catching 3, high 1.5. "rooms_layers" 1 over "rooms_high".
foreach ($run in 1, 2, 3) { foreach ($tier in "medium", "high") {
  & target\m5e\bin.end\frame_budget.exe --adapter any --size 1920x1080 --scene rooms --shadows still --tier $tier --passes | Select-String "rooms_" | ForEach-Object { "$run $($_.Line)" } | Tee-Object -Append target\m5e\rooms.txt
} }
# The sky that moves: "moonlight_moving" less "moonlight_still" is to be under 0.5. And the start.
foreach ($run in 1, 2, 3) { foreach ($scene in "moonlight", "start") { foreach ($s in "base", "end") {
  & target\m5e\bin.$s\frame_budget.exe --adapter any --size 1920x1080 --scene $scene | Select-String "CPU render", "GPU passes", "first picture" | ForEach-Object { "$s $run $($_.Line)" } | Tee-Object -Append target\m5e\night.txt
} } }
```

```powershell
# 2. Pictures against M5d2 at 1920 by 1080: 0 may differ. New and to look at in target\m5e\end: fine_*, rooms*.
foreach ($s in "base", "end") { & target\m5e\bin.$s\pass_images.exe --adapter any --size 1920x1080 --out target/m5e/$s | Out-Null }
$root = (Resolve-Path "target\m5e\base").Path; $other = (Resolve-Path "target\m5e\end").Path
$files = @(Get-ChildItem -File $root | Where-Object { $_.Extension -in ".rgba8", ".rgba16f", ".txt" -and $_.Name -notlike "*fxaa*" })
$bad = @($files | Where-Object { (Get-FileHash $_.FullName).Hash -ne (Get-FileHash $_.FullName.Replace($root, $other)).Hash })
"$($files.Count) files, $($bad.Count) differ"; $bad.Name
```

```powershell
# 3. In turns with M5d2, with nothing new in use: equal within the spread.
foreach ($run in 1, 2, 3) { foreach ($scene in "still", "lamps", "relief", "court", "sprites10k") { foreach ($s in "base", "end") {
  $out = & target\m5e\bin.$s\frame_budget.exe --adapter any --size 1920x1080 --scene $scene
  $out | Select-String "CPU render", "GPU passes" | ForEach-Object { "$s $run $scene $($_.Line)" } | Tee-Object -Append target\m5e\times.txt
} } }
```

```powershell
# 4. The window without a hand: must say "all steps done, 11 device lost, 10 pictures" and 0.
examples\target\release\window.exe --frames 1000 --size 1920x1080; $LASTEXITCODE
```

```powershell
# 5. With the Vulkan SDK's layer: each must end with "no message".
python tools/validated.py -- examples\target\release\window.exe --frames 200
python tools/validated.py -- target\m5e\bin.end\pass_images.exe --adapter any --only rooms --size 1920x1080 --out target/m5e/validated
python tools/validated.py -- target\m5e\bin.end\pass_images.exe --adapter any --only fine_ --size 1920x1080 --out target/m5e/validated
$env:PRAGMA_RENDERER_GPU = "required"
python tools/validated.py -- cargo test --release -p pragma_renderer --all-features --test probes --test surroundings --test temporal -- --nocapture --test-threads 1
```

```powershell
# 6. By hand, a minute each: R, and R again up to three times. The camera goes through the door in 25 seconds.
#    To look for: a jump of light at the door or when a probe is ready, seams on the mirror ball, a picture on the floor that swims, a frame that hangs. M for smooth edges over time, L for a lost device.
examples\target\release\window.exe --size 1920x1080
Remove-Item Env:PRAGMA_RENDERER_GPU, Env:CARGO_PROFILE_RELEASE_LTO, Env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS
```

### M5f — Many and moving things

- [x] Current-pose GPU skinning with joint matrices from the engine (#58)
- [x] Instance groups with cell culling (DECISIONS #33, #203)
- [ ] Impostors captured at run time as the last LOD, lit and shadow-casting (DECISIONS #48, #205): built and
      proven, but slower than the meshes in the first measurement on the GTX 650. Checked when the goals of the
      second are met or the owner accepts them
- [x] Morph targets in compute (DECISIONS #41, #204)

#### M5f implementation review — 2026-12-28

**What was built.** Decisions #202 to #205: compute pipelines in the renderer's own cache, which M5e had to go around; instance groups; morph targets; impostors. All that is new is off until a program asks. In `window`, `F` has a field, and faces when it is pressed again. `pass_images` has `groups*`, `faces*` and `impostors*`; `frame_budget` has `groups`, `faces` and `impostors`, each only when it is asked for.

**Goals for the time** at 1920 by 1080 on the GTX 650. They were set without a measurement on it.
- `groups`: a group is not slower than as many single objects, on the CPU and the GPU, at 1,000, 10,000 and 100,000, within the spread; culling of 100,000 takes at most 0.8 of the time.
- `faces`, GPU over `plain`: 18 that move 1 ms, 180 that move 5 ms.
- `impostors`, GPU, since the first measurement: `pictures100k` at most 0.6 of `levels100k`; `pictures10k` at most 1.05 of `levels10k`; with shadows not slower than `levels`; `taking10k`, whose pictures are taken again all the time, 3 ms over `pictures10k` in 0.95 of the frames.

**Evidence.**
- *Off:* all 455 files of `pass_images` of M5e (`6956203`) are the same byte for byte, picks too. The 18 new files are the same with a depth prepass, without one, and with the least limits they run on. `still`, `lamps`, `relief` and the start take the same time within the spread.
- *A group is the same picture as single objects* (`tests/groups.rs`), byte for byte: after ranges are replaced, made longer and cut, with another transform, without shadows, in no layer; far from the origin over several cells; in a spatial frame that turns; smoothed over time while they move; after a lost device. 1 and 4 workers give the same bytes.
- *A shape by weights is the picture of a mesh modeled so* (`tests/morphs.rs`), compact and wide vertices, with joints and without, in under 60 of 65,536 channels by more than 3 steps. A shape that moves leaves the same trail in `Temporal` as an object that moves so. Only instances that changed and are drawn are written.
- *An impostor looks like its mesh* (`tests/impostors.rs`): the mean difference over the pixels that either covers is 0.1 to 6.2 steps of 255, for a ball, Suzanne and materials with maps, holes, metal and light of their own; shadows, picks and motion are tested as well. It comes over 33 frames, none with more than a sixth of the change. It never takes more memory or triangles in a frame than it may.
- *No allocations by number:* a frame allocates as often with 1,024 objects as with 8,192, with 1 and 4 workers (`alloc_groups`, `alloc_impostors`); new weights allocate nothing (`alloc_morphs`).
- *What a device cannot do is a typed error:* with fewer than four color attachments impostors stay meshes and the report says so. The least limits in `pass_images` found that, and a workgroup of morph targets that was larger than the renderer asks for.
- `window` without a hand: all steps done, 13 devices lost, 12 pictures. Synchronization validation says nothing about it, `pass_images` and the three new tests.
- 709 tests passed, 0 failed, 7 ignored (707 before the measurement below). [CI](https://github.com/razedproduction/pragma.component-renderer/actions/runs/52316158624) on `04b9af3`, all 13 jobs; after it only this text changed and the temporary trigger went. Its longest job takes some 18 minutes, 25 on a slow runner, 16 in M5e: the nine new pictures are drawn in four ways there.
- The new pictures at 1920 by 1080, with teapots and Suzannes, looked at one by one.

**Times.** CPU on the null device, 1920 by 1080, four workers, no shadows, medians in ms.

| Group / as many single objects | 1,000 | 10,000 | 100,000 |
|---|---|---|---|
| first frame | 19.1 / 18.6 | 23.6 / 25.0 | 75.8 / 108.7 |
| `render()`, nothing moves | 1.23 / 1.25 | 1.31 / 1.29 | 1.78 / 1.96 |
| of it culling | 0.012 / 0.011 | 0.059 / 0.075 | 0.49 / 0.67 |
| `render()`, a tenth moves | 1.24 / 1.24 | 1.49 / 1.56 | 4.09 / 5.86 |

All passes on lavapipe with four cores, 960 by 540, no shadows, medians in ms. A software renderer: it compares, it does not predict a GPU. Single objects and groups are the same draws, so what is between them there is the spread.

| GPU | 1,000 | 10,000 | 100,000 |
|---|---|---|---|
| group / single | 28.8 / 29.0 | 85.1 / 81.1 | 602 / 598 |
| the same, a tenth moves | 22.9 / 23.5 | 76.1 / 69.8 | 590 / 564 |
| far ones as meshes of 64 triangles / as pictures | | 68.4 / 76.6 | 577 / 162 |
| with shadows | | 94.0 / 90.1 | 621 / 199 |
| pictures taken again every 32 frames | | 89.6 (0.95 under 147) | |

| `faces`, GPU / CPU `render()` | plain | weights that stand still | weights that change |
|---|---|---|---|
| 18, 91,674 vertices | 13.7 / 0.21 | 18.4 / 0.28 | 18.1 / 0.39 |
| 180, 916,740 vertices | 25.0 / 0.32 | | 47.7 / 1.04 |

These numbers of `impostors` are those of the first form of them, below 50 pixels. They led to a wrong conclusion here, that impostors pay from some 10,000 things on: a software renderer pays for triangles, a GPU for fragments. See the measurement below.

**Memory.** An instance takes 128 bytes on the device in a group or alone. Pictures of a mesh with its material take 1.0, 4.2 or 16.8 MB by the size for which they are asked, a third more if the material has light of its own. An instance with weights has vertices of its own, 28 or 40 bytes each, twice that while a view is smoothed over time.

**Shaders.** The package of the 3D path went from 107 modules with 13.8 MB to 128 with 15.7 MB; `frame_budget` from 22.3 to 24.2 MB; the process takes some 6 MB more memory. The first picture comes as fast: 339, 341, 344 ms against 337, 342, 334. Of the 21 new ones 12 draw impostors, in the combinations of tier, shadows, surroundings, probes and patterns that lit materials have; 9 take them, draw their depth and motion, and write morph targets. Groups have none.

**What 2D can use.** Sprites and tile maps have ways of their own, and none of the code is shared. What carries over is the form: a list that lives on the device, of which ranges are replaced, sorted into tiles that a camera leaves out at once. Tile maps already do so for a grid. For sprites that stand freely in great numbers, such as grass or stars, a group of sprites in that form would save the list of each frame. Meshes in 3D over which sprites lie can be groups as they are.

**Ways around the RHI and the core.** Nothing was missing that stopped a part. The table of M5e, brought up to date:

| Where | What is missing | What it costs |
|---|---|---|
| Compute passes of M5c to M5e | compute pipelines in the renderer's pipeline cache | **Closed** in the core: #202. Those passes are in the cache now, but still register at first use, see the gaps |
| Octahedral maps of probes | arrays of cube maps in shaders | **Closed** in `pragma_rhi` (M5e) |
| Compute shaders (M5f) | `naga` does not take `UnpackHalf2x16`, so a shader cannot unpack half floats | morph targets are kept in full floats: 28 or 40 bytes for a vertex that moves. `pragma.flat` decodes the texture coordinates of compact vertices by hand |
| Impostors (M5f) | `SV_DepthLessEqual` (SPIR-V `DepthLess`) is refused: "Capability EARLY_DEPTH_TEST is not supported" | **needed in `pragma_rhi`.** A fragment that says it only moves its depth away from the eye would keep the early test. Not gone around: impostors do without, which costs at most a tenth of a frame full of them (11.0 of 12.2 ms) |
| Surroundings, probes, patterns | `naga` does not tell a shader the size of an array of textures | the size is in a uniform: 4 bytes |
| Meter, local exposure, motion | no `Rg16Float` | `Rgba16Float`: twice the memory of those textures |
| Shadow cache | no copy of a part of a depth texture | a quad is drawn: a pass with one draw |
| Shadows | no depth clamp | the depth of a cascade reaches from the farthest caster towards the sun, so its steps are coarser |
| Depth that a shader reads while it is tested | no attachment that is only read | store after each such pass; matters for tiled GPUs alone |
| Depth with four samples | shaders do not read single samples | a pass of its own for the depth when something reads it |
| Four samples | no way to ask whether a format has them | a small texture is made once, to try |
| The line about memory in the window | no size of the device's memory | it says what is used, not of how much |

**Gaps.**
- *Groups:* no skinned meshes; morphed ones are drawn without weights. The color has no alpha. To move a whole group its spatial frame has to move; another transform of the group writes all instances again. The acceleration structures of the samples do not see groups.
- *Morph targets:* a mesh with targets has wide vertices always. At most 256 targets.
- *Impostors:* not for skinned or morphed meshes, transparent materials and material types of a program: those keep their last mesh. Coat and sheen of `High` are not in them, nor the `variation` of an instance. 128 texels are the most, so above some 110 pixels they get soft. Debug views of the mesh show the mesh.
- The pipelines that take pictures and write shapes are registered when they are first needed and made on the thread of that frame: one longer frame each. `Renderer::prewarm` can only make what is registered, so it does not help here before the first use; the same holds for the passes that compute from M5c to M5e.
- Pictures lie on the depth of the mesh with a margin of a hundred-thousandth between the prepass and the shading. It holds on lavapipe to the pixel.
- **Not proven:** another GPU than the GTX 650 (measured below), above all that margin; the look of trees and other things full of holes, since there are none in the repository; more than two kinds of mesh with impostors in one large scene.

**Questions for the owner, each with a proposal.**
1. *Which size for impostors by default?* Now a program says it for each mesh. Proposal: keep that, and recommend 24 pixels, by the measurement below; the presets of M5g choose the memory: 16, 64, 64, 128 MiB.
2. *Write only the level of a morphed mesh that is drawn?* Answered by the measurement: done.
3. *Skinned things in groups, for crowds?* Proposal: a part of its own after M6, with poses in a texture; not in the base now.
4. *A group of sprites for 2D?* Proposal: when a program draws more than some 10,000 that stand still beside its tile map.
5. *The number of shaders:* 12 more. Proposal: decide with those of M5e and the presets in M5g; impostors without the light of probes and patterns would save 3 modules and 0.4 MB, and change their light where they meet the mesh.
6. *Pipelines that compute without a longer frame?* Proposal: in M5g, where presets have to change without a stall: features register theirs at the start, so that a loading screen can prewarm them.
7. Open from before: stars, Milky Way, bluish moonlight, a map of the Moon; IES, light between probes, diffuse light under `High`, soft shadows of `High`, textures for layers.

#### Results on the GTX 650 — 2026-12-28

Windows, 1920 by 1080; run and reported by the coordinator, on `eb10d01`. **Pictures** against M5e: 735 files, 0 differ. Old scenes cost the same. The window ran twice, 13 devices lost. Synchronization validation says nothing about the window, `groups`, `faces`, `impostors` and their three tests. **Times** of the GPU, medians in ms, no shadows where nothing else is said:

| | Measured | Goal |
|---|---|---|
| culling, `group100k` / `single100k` (CPU) | 1.75 / 2.66: 0.66 | 0.8, met |
| `faces18` over `plain` | 0.77 | 1, met |
| `faces180` over `plain` | 7.4; the pass that writes them 7.23, drawing 3.45 | 5, **missed** |
| `levels10k` / `pictures10k` | 5.59 / 12.16 | **missed**: 2.2 times slower |
| `levels100k` / `pictures100k` | 19.3 / 28.7 | **missed**: 1.5 times slower |
| the same with shadows, 10,000 | 13.1 / 21.4 | |
| the same with shadows, 100,000 | 27.2 / 45.6 | |
| `taking10k` over `pictures10k`, 0.95 of the frames | 1.7 to 2.2 | 3, met |

The same frames without any impostor drawn take 4.26 (10,000) and 4.12 (100,000). Experiments of the coordinator there, `pictures10k` / `pictures100k`:

| Change | 10,000 | 100,000 |
|---|---|---|
| as delivered, below 50 pixels | 12.16 | 28.7 |
| no read of a storage buffer in the fragment | 12.10 | 28.5 |
| no depth of their own: the most that an early test can win | 11.0 | 25.8 |
| one picture instead of three | 7.55 | 15.0 |
| one picture, one step by the height, no map of light | 6.93 | 13.1 |
| three pictures, below 24 pixels | 6.97 | 21.9 |
| three pictures, below 12 | 5.76 | 19.1 |
| one picture, below 24 | 6.04 | 13.0 |
| one picture, one step, no map of light, below 24 | 5.93 | 11.95 |
| the same below 12 | 5.64 | 13.9 |

So it is the number of texels that a fragment reads that decides, and then the size at which pictures begin.

**What followed from it.**
- *Impostors read 4 texels where they read 18,* and 2 for depth and shadows where they read 9: below 40 pixels a pixel is of one picture, the nearest or the second by a fixed pattern while the two change over; from 56 on all three are blended, in between the pattern leads over. Below 32 pixels one step by the height is enough. Roughness and metal are beside the height, so what finds the surface brings them; a material without light has no texture for it, which also takes a quarter of the memory. Where the first texel is empty nothing more is read. The quad is as large as the box of the mesh looks from there and not as the sphere around it.
- *It does not flicker* (`pictures_do_not_flicker`): 60 frames of a camera that goes around 36 Suzannes and teapots, without anything that smooths. From frame to frame the pictures change by 4.8 steps of 255 on average where the meshes change by 5.4 (20 pixels across), and by 4.8 against 4.9 (40 pixels across); no single frame by more than 1.06 times what the meshes do. With one picture at 40 pixels too it would be 1.24 times: so three stay there. The mean difference to the mesh is 7.3 at 20 pixels, where three pictures had 7.1, and 7.5 at 40 as before.
- *24 pixels are recommended,* not 50, and `frame_budget` and `pass_images` use them. **When an impostor is worth it:** many things that small on the screen at once, whose coarsest level still has some 64 triangles or more, and the more so with shadows. **When it is not:** some hundred things; meshes whose last level has a dozen triangles, for which that level is cheaper; things full of holes such as leaves, whose quad is mostly empty and whose heights jump; sizes above some 40 pixels, where three pictures are read. At 10,000 things it is no gain: the goal there is only not to lose.
- *Morph targets are written only for the levels that a view or a shadow draws.* Of the 916,740 vertices in `faces180` 211,559 are left, of the 91,674 in `faces18` 66,780. A level that is new in a frame is also written as it was in the frame before, so motion stays right (`a_new_level_knows_where_it_was`). Targets with the weight 0 are not read.
- `frame_budget` fails when a pipeline or an asset failed in any frame, also before the measurement: until now a scene whose pipeline was missing looked seven times faster. `--passes` finds the names for each frame and says how many frames had a pass.

On lavapipe `pictures100k` now takes 39 ms where `levels100k` takes 559, and `pictures10k` 19 where `levels10k` takes 60 (640 by 360). That says nothing about a GPU, as we have seen: they were measured again, see the second results.

#### Second results on the GTX 650 — 2026-12-28

Windows, 1920 by 1080; run by the coordinator on `ddb1feb`, whose shaders and library are those of the end of the range. Medians of the GPU in ms, the same in two runs.

| | Meshes | Pictures | Goal |
|---|---|---|---|
| 100,000 | 19.3 | 12.1: 0.63 (28.7 before) | 0.6, **missed by little** |
| 10,000 | 5.59 | 5.96: 1.07 (12.2 before) | 1.05, **missed by little** |
| 100,000 with shadows | 27.2 | 24.4: 0.90 (45.6 before) | not slower, met |
| 10,000 with shadows | 13.1 | 13.8: 1.06 (21.4 before) | not slower, **missed by little** |
| `taking10k`, 0.95 of the frames over `pictures10k` | | 0.3 | 3, met |

`faces18` takes 0.60 over `plain` (goal 1, met), `faces180` 2.9 (7.4 before; goal 5, met).

- 735 pictures of M5e, those of the UI and of views among them, are the same byte for byte; no pick is lost; old scenes cost the same. `impostors` and `impostors_high` were looked at: nothing to see where a mesh becomes a picture.
- 707 tests and 24 of the samples passed on `f71c67d`, 0 failed, 7 ignored; the tests of impostors once more on `3622f4d`.
- `window` twice: all steps, 13 devices lost, 12 pictures. Synchronization validation has no message for it, `groups`, `faces`, `impostors` and their three tests.
- **So** impostors now win where there are very many things, and cost some hundredths at 10,000. The box stays open: the owner accepts these times or not.
- Not checked: the window by hand; another GPU; things full of holes.

#### M5f acceptance on the GTX 650: commands

PowerShell, from the root of a clean clone. The commands were not run on Windows. The base is the code of M5e.

```powershell
git fetch origin codex/renderer-m5e-materials codex/renderer-m5f-many
$env:CARGO_PROFILE_RELEASE_LTO = "off"; $env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS = "16"
$steps = [ordered]@{ base = "6956203"; end = "origin/codex/renderer-m5f-many" }
foreach ($s in $steps.Keys) {
  git switch --detach $steps[$s]
  cargo build --release -p pragma_renderer --all-features --examples
  New-Item -ItemType Directory -Force target\m5f\bin.$s | Out-Null
  Copy-Item target\release\examples\*.exe target\m5f\bin.$s
}
cargo build --release --locked --manifest-path examples/Cargo.toml
```

```powershell
# 1. What the new things cost, against the goals above. After the second form of impostors and morph targets only "faces" and "impostors" are new. "group" beside "single", "faces" beside "plain", "pictures" beside "levels".
foreach ($run in 1, 2, 3) { foreach ($scene in "groups", "faces", "impostors") {
  & target\m5f\bin.end\frame_budget.exe --adapter any --size 1920x1080 --scene $scene --shadows none | Select-String "CPU render", "culling  ", "GPU passes", "first frame", "were taken" | ForEach-Object { "$run $($_.Line)" } | Tee-Object -Append target\m5f\many.txt
} }
# With shadows, once.
& target\m5f\bin.end\frame_budget.exe --adapter any --size 1920x1080 --scene impostors --shadows all --passes | Select-String "GPU passes", "opaque", "3d shadows" | Tee-Object target\m5f\many_shadows.txt
```

```powershell
# 2. Pictures against M5e at 1920 by 1080: 0 may differ. picks.txt has three lines more and is compared by its old ones. New and to look at in target\m5f\end: groups*, faces*, impostors*.
foreach ($s in "base", "end") { & target\m5f\bin.$s\pass_images.exe --adapter any --size 1920x1080 --out target/m5f/$s | Out-Null }
$root = (Resolve-Path "target\m5f\base").Path; $other = (Resolve-Path "target\m5f\end").Path
$files = @(Get-ChildItem -File $root | Where-Object { $_.Extension -in ".rgba8", ".rgba16f", ".txt" -and $_.Name -ne "picks.txt" })
$bad = @($files | Where-Object { (Get-FileHash $_.FullName).Hash -ne (Get-FileHash $_.FullName.Replace($root, $other)).Hash })
"$($files.Count) files, $($bad.Count) differ"; $bad.Name
$new = [System.Collections.Generic.HashSet[string]]::new([string[]](Get-Content "$other\picks.txt"))
"$(@(Get-Content "$root\picks.txt" | Where-Object { -not $new.Contains($_) }).Count) lines of picks lost"
```

```powershell
# 3. In turns with M5e, with nothing new in use: equal within the spread.
foreach ($run in 1, 2, 3) { foreach ($scene in "still", "lamps", "relief", "court", "sprites10k", "start") { foreach ($s in "base", "end") {
  $out = & target\m5f\bin.$s\frame_budget.exe --adapter any --size 1920x1080 --scene $scene
  $out | Select-String "CPU render", "GPU passes", "first picture" | ForEach-Object { "$s $run $scene $($_.Line)" } | Tee-Object -Append target\m5f\times.txt
} } }
```

```powershell
# 4. The window without a hand: must say "all steps done, 13 device lost, 12 pictures" and 0.
examples\target\release\window.exe --frames 1200 --size 1920x1080; $LASTEXITCODE
```

```powershell
# 5. All tests, then the new ones with the Vulkan SDK's layer: each must end with "no message".
$env:PRAGMA_RENDERER_GPU = "required"
cargo test --release --workspace --all-features
python tools/validated.py -- cargo test --release -p pragma_renderer --all-features --test groups --test morphs --test impostors -- --nocapture --test-threads 1
python tools/validated.py -- examples\target\release\window.exe --frames 200
foreach ($only in "groups", "faces", "impostors") { python tools/validated.py -- target\m5f\bin.end\pass_images.exe --adapter any --only $only --size 1920x1080 --out target/m5f/validated }
```

```powershell
# 6. By hand, a minute each: F, and F again.
#    To look for: things far away that jump, flicker or have dark dots when they become pictures or the camera moves; shadows of them that swim; faces that leave a trail. M for smooth edges over time, H for shadows, L for a lost device.
examples\target\release\window.exe --size 1920x1080
Remove-Item Env:PRAGMA_RENDERER_GPU, Env:CARGO_PROFILE_RELEASE_LTO, Env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS
```

### M5g — Shadows in 2D and presets

- [x] 2D shadows (DECISIONS #25, #206, #209): occluders from polygons or sprite alpha, rays from each lamp and a mask
      that are rebuilt on change, soft shadows, a budget of shadowed 2D lights. Measured on the GTX 650: 0.9 to 4.5 ms for 8 lamps
- [x] Quality presets `Low` … `Ultra` and `apply_settings` without a stall (DECISIONS #34, #207). The window, `frame_budget` and `pass_images` use the presets of the library, and `examples/support/quality.rs` is gone
- [x] On the GTX 650 `medium` took twice as long as `low` (M5d): the step should become smaller. Measured there: 1.17 times in
      `relief` and 1.39 in `court`, with two thirds of each side and `Temporal` (DECISIONS #210)
- [x] What features draw and compute with is registered at the start, so that a loading screen makes it (DECISIONS #208)
- [x] `pragma_rhi`: stencil reference and blend constant. Version 2.0.0 has both, in Null and native; the first
      feature that uses them (outlines by stencil, M6) tests them here

#### M5g implementation review — 2026-12-28

Range from `59715ab` on `codex/renderer-m5g-presets`. Decisions #206 to #208. No unsafe code, no new dependency. Not measured on a GPU: all times of the GTX 650 here are goals or are taken from the records of the parts before, and say so.

**What was built.**
- *Shadows of 2D lights,* off until a light has `shadows`. Sprites, tile maps, texts, shapes and panels with `casts_shadow`, and polygons that are not seen, stop its light. A view has one picture of the distance to the next of them, and a pixel goes through it towards the lamp.
- *Four levels in the library.* `Renderer::quality_settings(level)` gives a value to change and apply. The table is in [the examples](../examples/README.md). What a level turns on is a proposal; a program that asks for none has the defaults as before.
- *Settings that wait.* With `Renderer::set_executor` the old picture stays until every pipeline is there that the new settings need for what is in the scene; then all of them come in one frame.
- *Registered at the start:* everything that computes since M5c, backgrounds, shadow maps, what takes pictures of meshes and writes shapes, and the built-in materials with holes, glass, shadows and surroundings.

**Evidence.**
- `tests/shadows_2d.rs` (9 tests): shadows of lamps, cones and suns are where a ray from each pixel says; soft ones are near the part of the lamp that is seen from there, counted with rays; coverage at one half, turned, flipped and animated sprites, tiles, holes, polygons; length, spatial frames far from the origin, pixel-perfect and turned cameras; the budget with its order and fade; 32 steps are enough for the scenes of the test; layers; a lost device; one and four workers. `only_what_changed_is_made_again` counts passes: none in a scene that stands still, whose lamp or camera moves within the margin, or in which something moves that stops no light.
- Without a light that asks no pass, no texture and no byte is there (`nothing_changes_where_nobody_asks`). `tests/alloc.rs`: no allocation in steady frames whose occluders move.
- `tests/settings.rs` (5 tests), on lavapipe and Null: ten changes one after the other in a scene with rooms, probes, a pattern, holes, glass and layers, four alone in a new one, all four levels up and down, a 2D scene. **In no frame is anything made on its thread** (`pipeline_stalls` is 0 in each), each picture until then is the one of the old settings, and the one after it that of a renderer that had the new ones from the start. The wait was 1 to 16 frames, 11 to 423 ms on lavapipe. The last of several calls counts.
- `prewarmed_scenes_start_without_a_pause`: a loading screen makes the 482 pipelines (about 1 s on lavapipe with four cores, alone), then rooms with probes, a day outside with shapes, joints, shadows and impostors, and a night begin with 0 stalls in 40 frames each. With only what was registered before for the built-in materials there were 9 in the first frame.
- `tests/quality_steps.rs`: each level against the one below, now with the levels of the library.
- Against `59715ab` on lavapipe at 960 by 540, 471 of 474 files of `pass_images` are the same byte for byte, with all lines of picks. The three others are meant: `quality_sun_medium` and `quality_lamps_medium` have fewer pixels, `quality_sun_ultra` has the tier `High`. New: `lit_2d_{figures,mixed,pixels}_shadows`. The same with a depth prepass, without one, and with the least limits and one worker, 0 differ.
- 734 tests passed, 0 failed, 7 ignored, and those of the samples. Of the validated programs in CI none had a message, with `shadows_2d` and `settings` among them. [CI](https://github.com/razedproduction/pragma.component-renderer/actions/runs/52356678192) on `52319b4`, all 15 jobs; after it only this text and the temporary trigger changed. The longest job, `Native Vulkan on lavapipe (validated)`, took 19 minutes in one run and 36 in this one with the same tests and pictures: that is the machine; it was 18 to 23 at the end of M5f.
- `window --frames 1200`: all steps, 13 devices lost, 12 pictures, through all four levels with the settings that wait. With `--frames 200` synchronization validation has no message.

**How often a pixel reads the picture of distances** (1920 by 1080, counted in the shader; at most 32 for a lamp):

| Scene | Lamps with shadows on a pixel | Reads for each of them | Reads of a pixel, mean | 0.95 of the pixels under |
|---|---|---|---|---|
| `walls8shade`, 8 lamps, 200 sprites and walls | 1.05 | 12.1 | 12.7 | 38 |
| `walls32shade`, 32 lamps, 8 with shadows | 1.1 | 11.5 | 12.9 | 58 |
| `lit_2d_figures_shadows` | 1.4 | 4.8 | 6.6 | 17 |

A picture of 1024 by 576 is 1.2 MB (`R16Float`); making it takes 13 passes, of which 10 read 9 texels for each of its texels.

**Goals for the GTX 650** at 1920 by 1080, GPU medians, set without a measurement. The first three are over the same scene without shadows.

| | Goal |
|---|---|
| `walls8shade` over `walls8`, nothing that stops light moves | 3 ms |
| `walls8shadewalk` over `walls8walk`, the picture is made in each frame | 5 ms |
| `walls32shade` over `walls32` | 3.5 ms |
| `relief`, low / medium / high / ultra | 32 / 48 / 72 / 78 |
| `court`, low / medium / high / ultra | 31 / 43 / 69 / 92 |
| `medium` over `low`, both scenes | 1.6 times |
| old scenes | the same as before |

On lavapipe, which is no guide for a GPU, medians in ms: `walls8` 80 and with shadows 180, or 84 and 273 when the picture is made in each frame; `walls32` 130 and 259 (1920 by 1080). The levels at 960 by 540, before and after:

| | low | medium | high | ultra | `medium` with all pixels | with two thirds and `Temporal` |
|---|---|---|---|---|---|---|
| `relief` | 107 / 108 | 194 / 177 | 237 / 230 | 241 / 243 | 197 | 151 |
| `court` | 776 / 750 | 1100 / 1171 | 1264 / 1205 | 2261 / 2213 | 1075 | 1037 |

`court` does not gain there: most of its time goes into shadow maps of what moves, which do not follow the pixels. On the GTX 650 that part was 7 of 41 ms (M5c). `still`, `lamps`, `relief`, `court` and `sprites10k` with nothing new, and the start of a program, are equal to `59715ab` within the spread of three runs in turns: first picture 361 to 371 ms with 3D and 361 to 419 before.

**The step from low to medium** (question of M5d). Measured there: `relief` 31.70 and 63.00 ms, `court` 30.20 and 56.90. Where it came from, by the records of M5a to M5d for `relief`:
- *Pixels.* `Low` draws 56 of 100, `Medium` drew all of them. Nearly all of the time is in shading: `relief` without anything takes 20.69 at full size and 16.30 with 45 of 100.
- *Occlusion.* 9.3 ms in `Low` quality and 11.1 in `Medium`, most of it the prepass and the way back to full size, not the places looked at.
- *The tier* itself is little: 18.9 and 20.5.

So `Medium` now draws 0.85 of each side, 72 of 100 pixels, and occlusion has 8 places. If the time follows the pixels, which that of shadow maps does not, `relief` takes 46 to 48 ms and `court` about 42: steps of 1.5, 1.5 and 1.0 in place of 2.0, 1.1 and 1.0. **That is worked out and not measured.** What it costs: edges are a little softer than at full size, for `Upscale` finds them again. The alternatives are one option away, and in the commands below:

| `Medium` with | `relief`, estimated | For | Against |
|---|---|---|---|
| 0.85, no smoothing (**built**) | 46 to 48 | cheaper in every scene | softer than all pixels |
| all pixels, as before | 63.00, measured | sharpest | twice `Low` |
| two thirds and `Temporal` | about 35 | calm edges, cheapest in heavy scenes | 4.5 ms dearer than all pixels in light ones (`still`), so it can be slower than `High` was without |

**The number of shaders.** This part adds 7 modules with 0.37 MB to the 2D crate (24 with 1.13 MB) and none to the 3D crate (128 with 15.72 MB). None was folded together, as that would change pictures. What it would save, for a decision: patterns of lamps in all lit shaders 6 modules and 1.1 MB, with other shaders for old scenes; impostors without probes and patterns 3 modules and 0.4 MB, with other light where they meet the mesh. Modules are only read and checked when something needs them.

**Found on the way.**
- The crash that M3g could not explain came again once, on `a662a16` in the job of the samples, and this time with a backtrace. Two tests, each with a Vulkan instance of its own, ran side by side: one was in `vkEnumeratePhysicalDevices`, where the loader (1.4.341) was closing a driver without devices, the other in `vkGetDeviceProcAddr`, and died inside the loader. So it is most likely a race in the loader between two instances of a process, and not in this repository. A program with one instance cannot meet it.
- With the least limits, 3D asked for pipelines with shadows that the device has no bindings for, once they were registered at the start. What does not fit is left out now.
- Soft shadows had rings where the last step of a way ended before the lamp. It goes to the end now.
- A change of an animated tile that no cell uses made the picture of distances again.

**`pragma_rhi`, missing and not worked around.**

| Missing | What it would look like | What it is for |
|---|---|---|
| A shader module made on another thread | `Device::compile_shader_module(desc, &Executor) -> PendingShaderModule` with `poll_shader_module`, as for pipelines | the 5 to 9 ms on the thread of a frame, at most one module in each, while settings wait (#127). It is the only work left there |
| One instance at a time in the loader | a lock of the process in `pragma_rhi_vk` around making and dropping instances, looking for adapters and loading the functions of a device | the crash above, in tests and in programs with two renderers that start together |
| The memory of the device | `Adapter::memory()` and the budget of `VK_EXT_memory_budget` | to refuse `Ultra` before it is tried |

**Gaps.**
- *2D shadows:* a thing does not darken itself, and nothing that overlaps it in the picture of distances: two sprites that touch are one. What stops light stops every lamp, whatever its light layers. With too few steps a way along a long wall lets light through. Above and below in a stack of layers is not known.
- *World sprites in 3D light (#166)* still receive no shadows. It is not cheap: the atlas, its sampler and its tables in five shaders of the 2D crate, a variant and a layout more for each. The box of M5a stays open.
- *Made later than the start:* other modes than the default one, `High`, surfaces with probes and patterns, and materials of a program. `apply_settings` prepares them for what is in the scene; a thing that comes later is drawn without for a moment or waits, as before.
- *A loading screen that makes all keys has more to do:* 303 pipelines of 3D where there were 96, with lighting inputs 398 where there were 160. In the container that is 2 to 4 s more for a renderer with extensions and some 0.5 s without; NVIDIA's compiler is not measured. A program that does not call `prewarm` starts as fast as before. The tests of the samples prewarm everything for each renderer, and their job went from 11 to 17 minutes and twice over its 20. It is three now, side by side; no test was left out.
- A scene that is changed at the very moment its settings wait makes them wait for the new things too.
- The memory of old and new shadow maps is there together for some frames when a level changes. `Ultra` can fail for that where it would fit alone; the window then goes back a level.
- **Not proven:** any time on a GPU; another driver than lavapipe.

#### M5g, second round — 2026-12-28

The coordinator measured `ada622a` on the GTX 650 at 1920 by 1080 and accepted all but the shadows of 2D lights and some smaller things. Decisions #209 to #212.

**Measured on the GTX 650** (medians of the GPU in ms). 753 files of pictures against M5f, only the three `quality_*` that are meant differ, 0 lines of picks lost. `still`, `lamps`, `relief`, `court` and `sprites10k` are equal to 0.02 ms. 732 and 24 tests, 0 failed; the window twice with 13 devices lost and 12 pictures; validation without a message. 492 pipelines take 90 to 96 ms cold and 15 warm. First picture with 3D 235 to 239 ms, 228 to 229 before.

| | without | with shadows, the march of #206 | goal over it |
|---|---|---|---|
| `walls8` | 10.33 | 38.95 | 3 |
| `walls8walk`, the picture made in each frame | 10.33 | 55.94 | 5 |
| `walls32` | 18.43 | 49.76 | 3.5 |

| | low | medium at 0.85 (before M5g) | high | ultra (before M5g) |
|---|---|---|---|---|
| `relief` | 31.79 | 51.77 (62.84) | 71.78 | 82.50 (74.45) |
| `court` | 30.12 | 48.70 (56.46) | 67.91 | 93.01 (89.27) |

| `Medium` with | 0.85, no smoothing | all pixels | two thirds and `Temporal` (**built now**) |
|---|---|---|---|
| `relief` | 51.75 | 61.04 | 37.14 |
| `court` | 48.66 | 54.73 | 41.77 |
| `still` | 11.61 | 9.38 | 11.40 |

Where the march spent its time, by changes to the shaders (`walls8shade` / `walls8shadewalk`): never entering the loop 15.19 / 32.26, at most 4 steps 21.14 / 38.20, `Load` for `SampleLevel` 41.5 / 58.5, no branches and nothing read from the ring in the loop 35.95 / 52.95, no light for a pixel that covers nothing 29.96 / 47.0 and `walls8` 8.15 in place of 10.33, the last two and a cheaper flood 28.35 / 41.2.

**What was built.**
1. *Another shape for the shadows* (#209): rays from each lamp, a row for each, then a mask that is kept; the scene reads one texel for a lamp. The march, the flood and the picture of distances are gone. Of the three experiments that helped, two are in for tile maps and for all lamps with shadows, whose pictures stay the same byte for byte: no light for a pixel that covers nothing, and values that are the same for a layer are flat and not read from the ring. The third was a part of the flood. On the GTX 650 both together made `tilelamps4` 10.55 → 8.21 and `tilelamps400` 20.92 → 15.06 ms, but `lamps4` 6.72 → 7.03 and `lamps400` 13.43 → 14.49: 10,000 small sprites with seven more values each. No sprite paid for the mask, which only views with a shadow have in their shaders. Sprites, slices, text and shapes without shadows have the steps of the M5f shader again (`FLAT` in `light2d.slang`); to be measured once more.
2. *`--quality` in the scenes of sprites.* It was the program: it gave the level to the 3D scene alone. Now it goes to `Scene2d`, and the program compares the lamps with shadows that a frame counts with what the level lets. `levels_of_quality_change_the_shadows` does the same for the library, with a picture for each.
3. *`Medium`* draws two thirds of each side and smooths over time (#210).
4. *The window* asks for a refused quality again when `Q` comes to it, and says in its corner and its title why the quality is another one (#211).
   *Memory.* The way to `Ultra` could end the program on the GTX 650: each refusal took the next level with it. Now the renderer gives back what was there, waits for the GPU and tries once more before it reports anything, so one refusal costs one level (#213).
5. *The warning about automatic exposure* was new in M5g and right: in the two steps that turn the eye on, 1 to 4 frames were shown with the middle of the range. Repaired (#212).

**Evidence.**
- `tests/shadows_2d.rs` (10 tests). Hard shadows are where a line from each pixel to the lamp says, with a mask of all pixels but for 0.4 pixels at the edges, with one of half of them but for 1.6. Soft ones are 0.015 off on average from 64 lines to every part of the lamp, 0.38 at worst where two things hide it from both sides. `only_what_changed_is_made_again` counts masks too: none in a scene that stands still, only masks when the camera moves within the margin or a lamp comes.
- `a_refusal_costs_one_level`, at 1920 by 1080 on the Null device: with the memory of each level and 24 MB more, a program that asks for `Ultra` ends at just that level, one step for each refusal, with all of it drawn and nothing quarantined; between any two levels that both fit nothing is refused; and once something else gives its memory back, `Ultra` comes. Before, a device with room for `Low` was refused `Low` too. `room_for_one_at_a_time`: a device with 32 MB more than `Ultra` takes goes from `Medium` to `Ultra` and back twice without a message, and is without shadows for one frame. `exposure_does_not_wait_for_settings`: no frame without a measured exposure. Two tests of the window, which CI now runs.
- Pictures against M5f on lavapipe at 960 by 540: of 474 files only `quality_sun_medium`, `quality_lamps_medium` and `quality_sun_ultra` differ, as before. `quality_sun_ultra` does so by 28 of 255 at most, and by more than 8 in 0.5 % of its values: `Ultra` lights with the tier `High` since M5g, whose metals give back the light that their bumps catch, and whose reflections are hidden by a cone and not by one number. All lit 2D pictures without shadows are the same byte for byte. With a depth prepass, without one, and with the least limits and one worker, 0 differ. `lit_2d_*_shadows` were looked at: nothing darkens itself, no bright rim but the blur of two texels.
- On lavapipe, which is no guide, `walls8shadewalk` at 960 by 540 spends 13.7 ms in drawing what stops light, 1.9 in making it smaller, 1.3 and 4.4 in the rays and their averages, 3.5 in the masks. `walls8shade` has no pass but those of `walls8`. At 1920 by 1080, medians: `walls8` 54.9 and with shadows 59.9 (180 for 80 with the march), walking 54.3 and 89.1, with a moving camera 54.7 and 70.0; `walls32` 83.4 and 81.1.
- 741 tests passed, 0 failed, 7 ignored, with the repair of the memory. `shadows_2d`, `lights_2d`, `quality_steps` and the window under synchronization validation: no message. On the GTX 650 all tests of `1795394` passed. The pictures of `tests/expected` that are meant to be others are renewed: `lit_2d_{figures,mixed,pixels}_shadows` and `quality_{sun,lamps}_medium`.

**Goals,** over the same scene without shadows, and the GTX 650 with `1795394` (2026-12-29, medians in ms of 2 runs): all are met.

| | Goal | With | Without | Over it |
|---|---|---|---|---|
| `walls8shade` over `walls8`, nothing changes | 3 ms | 9.05 | 8.19 | **0.86** |
| `walls8shadewalk` over `walls8walk`, all is made in each frame | 6 ms | 12.70 | 8.19 | **4.51** |
| `walls32shade` over `walls32` | 4 ms | 14.90 | 13.49 | **1.41** |
| `walls8shadepan` over `walls8pan`, only the masks are made in each frame | about 3 ms | 10.41 | 8.20 | **2.21** |

**The last state on the GTX 650,** measured by the coordinator on 2026-12-29 at 1920 by 1080, GPU medians in ms:

| | M5f | `1795394` | `c1e16b4` |
|---|---|---|---|
| `lamps4` | 6.72 | 7.03 | 6.67 |
| `lamps400` | 13.43 | 14.49 | 13.55 |
| `tilelamps4` | 10.56 | 8.21 | 8.46 |
| `tilelamps400` | 20.92 | 15.06 | 14.76 |
| `sprites10k` | 1.86 | 1.86 | 1.86 |
| `walls8` | not there | 8.19 | 8.62 |

What `1795394` had cost sprites under lamps without shadows is gone (#214). 759 files of pictures of `c1e16b4` equal those of `1795394`, and no pick is lost. 739 and 24 tests passed there, 0 failed, 7 ignored. **The repair of the memory (#213) is not yet checked on the GPU.**

`--shade-field`, `--shade-rays` and `--shade-mask` of `frame_budget` change what the shadows are made of, so one run decides between them. If the walk is too dear, a picture of 512 texels takes a quarter of the pass that was the dearest on lavapipe, the drawing of what stops light at twice the size.

**Gaps.** Edges of hard shadows are as wide as two texels of the mask, so 4 pixels at `mask_pixels` 2; `Ultra` has 1. Of two things behind each other that hide different parts of a large lamp the farther one counts for less. The mask follows the view: a camera that moves costs the masks of all lamps in each frame.

#### M5g, second round: commands

PowerShell, from the root of a clean clone. The commands were not run on Windows.

```powershell
git fetch origin codex/renderer-m5f-many codex/renderer-m5g-presets
$env:CARGO_PROFILE_RELEASE_LTO = "off"; $env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS = "16"
$steps = [ordered]@{ base = "59715ab"; end = "origin/codex/renderer-m5g-presets" }
foreach ($s in $steps.Keys) {
  git switch --detach $steps[$s]
  cargo build --release -p pragma_renderer --all-features --examples
  New-Item -ItemType Directory -Force target\m5g\bin.$s | Out-Null
  Copy-Item target\release\examples\*.exe target\m5g\bin.$s
}
cargo build --release --locked --manifest-path examples/Cargo.toml
$fb = "target\m5g\bin.end\frame_budget.exe"
```

```powershell
# 1. Shadows in 2D: each "shade" beside the same without. "pan" moves the camera.
foreach ($run in 1, 2, 3) { foreach ($scene in "walls8", "walls8shade", "walls8walk", "walls8shadewalk", "walls8pan", "walls8shadepan", "walls32", "walls32shade") {
  & $fb --adapter any --size 1920x1080 --scene $scene | Select-String "GPU passes", "GPU memory" | ForEach-Object { "$run $scene $($_.Line)" } | Tee-Object -Append target\m5g\walls2.txt
} }
# 1b. What each pass takes, and the variants. The first line is the default: 1024, 1024, 2.
foreach ($way in "1024 1024 2", "512 1024 2", "1024 512 2", "1024 2048 2", "1024 1024 1", "1024 1024 3", "1024 1024 4", "512 512 4") {
  $field, $rays, $mask = $way.Split(" ")
  foreach ($scene in "walls8shade", "walls8shadewalk", "walls8shadepan") {
    & $fb --adapter any --size 1920x1080 --scene $scene --passes --shade-field $field --shade-rays $rays --shade-mask $mask | Select-String "GPU passes", "view0/" | ForEach-Object { "$way $scene $($_.Line)" } | Tee-Object -Append target\m5g\variants.txt
  }
}
# 1c. The levels: the lamps with shadows must be 4, 8, 16, 32.
foreach ($q in "low", "medium", "high", "ultra") { & $fb --adapter any --size 1920x1080 --scene walls32shade --quality $q | Select-String "shadows:", "GPU passes", "GPU memory" | ForEach-Object { "$q $($_.Line)" } | Tee-Object -Append target\m5g\levels2d.txt }
```

```powershell
# 2. Low and the new medium: at most 1.6 times.
foreach ($scene in "relief", "court", "still") { foreach ($q in "low", "medium") {
  & $fb --adapter any --size 1920x1080 --scene $scene --shadows all --around sky --develop exposure,bloom,local --quality $q | Select-String "GPU passes" | ForEach-Object { "$scene $q $($_.Line)" } | Tee-Object -Append target\m5g\medium2.txt
} }
```

```powershell
# 3. Pictures against M5f: only quality_sun_medium, quality_lamps_medium and quality_sun_ultra may differ, 0 lines of picks lost. To look at: lit_2d_*_shadows and quality_*_medium in target\m5g\end.
foreach ($s in "base", "end") { & target\m5g\bin.$s\pass_images.exe --adapter any --size 1920x1080 --out target/m5g/$s | Out-Null }
$root = (Resolve-Path "target\m5g\base").Path; $other = (Resolve-Path "target\m5g\end").Path
$files = @(Get-ChildItem -File $root | Where-Object { $_.Extension -in ".rgba8", ".rgba16f", ".txt" -and $_.Name -ne "picks.txt" })
$bad = @($files | Where-Object { (Get-FileHash $_.FullName).Hash -ne (Get-FileHash $_.FullName.Replace($root, $other)).Hash })
"$($files.Count) files, $($bad.Count) differ"; $bad.Name
$new = [System.Collections.Generic.HashSet[string]]::new([string[]](Get-Content "$other\picks.txt"))
"$(@(Get-Content "$root\picks.txt" | Where-Object { -not $new.Contains($_) }).Count) lines of picks lost"
```

```powershell
# 4. In turns with M5f: the 3D scenes and sprites10k equal; lamps4, lamps400, tilelamps4 and tilelamps400 equal or cheaper.
foreach ($run in 1, 2, 3) { foreach ($scene in "still", "relief", "sprites10k", "lamps4", "lamps400", "tilelamps4", "tilelamps400") { foreach ($s in "base", "end") {
  & target\m5g\bin.$s\frame_budget.exe --adapter any --size 1920x1080 --scene $scene | Select-String "GPU passes" | ForEach-Object { "$s $run $scene $($_.Line)" } | Tee-Object -Append target\m5g\times2.txt
} } }
```

```powershell
# 5. The window without a hand: "all steps done, 13 device lost, 12 pictures", 0, and no warning at all.
examples\target\release\window.exe --frames 1200 --size 1920x1080; $LASTEXITCODE
# By hand: 5 for noon, then Q twice round. On a card without room for ultra: the corner and the title say why, and the second round asks again.
examples\target\release\window.exe --size 1920x1080
```

```powershell
# 6. All tests, then the changed ones with the Vulkan SDK's layer: each must end with "no message".
$env:PRAGMA_RENDERER_GPU = "required"
cargo test --release --workspace --all-features
cargo test --release --locked --manifest-path examples/Cargo.toml
python tools/validated.py -- cargo test --release -p pragma_renderer --all-features --test shadows_2d --test lights_2d --test settings --test quality_steps -- --nocapture --test-threads 1
python tools/validated.py -- examples\target\release\window.exe --frames 200
python tools/validated.py -- target\m5g\bin.end\pass_images.exe --adapter any --only lit_2d --size 1920x1080 --out target/m5g/validated
Remove-Item Env:PRAGMA_RENDERER_GPU, Env:CARGO_PROFILE_RELEASE_LTO, Env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS
```

#### M5g acceptance on the GTX 650: commands of the first round

Measured on 2026-12-28; what came out stands above. For the code of now take the commands of the second round.

PowerShell, from the root of a clean clone. The commands were not run on Windows. The base is the code of M5f.

```powershell
git fetch origin codex/renderer-m5f-many codex/renderer-m5g-presets
$env:CARGO_PROFILE_RELEASE_LTO = "off"; $env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS = "16"
$steps = [ordered]@{ base = "59715ab"; end = "origin/codex/renderer-m5g-presets" }
foreach ($s in $steps.Keys) {
  git switch --detach $steps[$s]
  cargo build --release -p pragma_renderer --all-features --examples
  New-Item -ItemType Directory -Force target\m5g\bin.$s | Out-Null
  Copy-Item target\release\examples\*.exe target\m5g\bin.$s
}
cargo build --release --locked --manifest-path examples/Cargo.toml
```

```powershell
# 1. The four levels, against the goals above, with all lights, a sky, exposure and glow. "base" has the four of before.
foreach ($scene in "relief", "court") { foreach ($q in "low", "medium", "high", "ultra") { foreach ($s in "base", "end") {
  & target\m5g\bin.$s\frame_budget.exe --adapter any --size 1920x1080 --scene $scene --shadows all --around sky --develop exposure,bloom,local --quality $q | Select-String "GPU passes", "GPU memory" | ForEach-Object { "$s $scene $q $($_.Line)" } | Tee-Object -Append target\m5g\levels.txt
} } }
# 1b. The other ways to make medium: all pixels, and two thirds smoothed over time. "still" shows what they cost where little is drawn.
foreach ($scene in "relief", "court", "still") { foreach ($way in @("--scale", "0.85"), @("--scale", "1"), @("--scale", "0.67", "--smooth", "temporal")) {
  & target\m5g\bin.end\frame_budget.exe --adapter any --size 1920x1080 --scene $scene --shadows all --around sky --develop exposure,bloom,local --quality medium @way | Select-String "GPU passes" | ForEach-Object { "$scene $way $($_.Line)" } | Tee-Object -Append target\m5g\medium.txt
} }
```

```powershell
# 2. Shadows in 2D: each "shade" beside the same without.
foreach ($run in 1, 2, 3) { foreach ($scene in "walls8", "walls8shade", "walls8walk", "walls8shadewalk", "walls32", "walls32shade") {
  & target\m5g\bin.end\frame_budget.exe --adapter any --size 1920x1080 --scene $scene | Select-String "CPU render", "GPU passes", "GPU memory" | ForEach-Object { "$run $scene $($_.Line)" } | Tee-Object -Append target\m5g\walls.txt
} }
```

```powershell
# 3. Pictures against M5f at 1920 by 1080: only quality_sun_medium, quality_lamps_medium and quality_sun_ultra may differ. 0 lines of picks lost. New and to look at in target\m5g\end: lit_2d_*_shadows, and quality_*_medium beside the one of the base.
foreach ($s in "base", "end") { & target\m5g\bin.$s\pass_images.exe --adapter any --size 1920x1080 --out target/m5g/$s | Out-Null }
$root = (Resolve-Path "target\m5g\base").Path; $other = (Resolve-Path "target\m5g\end").Path
$files = @(Get-ChildItem -File $root | Where-Object { $_.Extension -in ".rgba8", ".rgba16f", ".txt" -and $_.Name -ne "picks.txt" })
$bad = @($files | Where-Object { (Get-FileHash $_.FullName).Hash -ne (Get-FileHash $_.FullName.Replace($root, $other)).Hash })
"$($files.Count) files, $($bad.Count) differ"; $bad.Name
$new = [System.Collections.Generic.HashSet[string]]::new([string[]](Get-Content "$other\picks.txt"))
"$(@(Get-Content "$root\picks.txt" | Where-Object { -not $new.Contains($_) }).Count) lines of picks lost"
```

```powershell
# 4. In turns with M5f, with nothing new in use: equal within the spread. "start" is the question: more is registered there.
foreach ($run in 1, 2, 3) { foreach ($scene in "still", "lamps", "relief", "court", "sprites10k", "start") { foreach ($s in "base", "end") {
  $out = & target\m5g\bin.$s\frame_budget.exe --adapter any --size 1920x1080 --scene $scene
  $out | Select-String "CPU render", "GPU passes", "first picture" | ForEach-Object { "$s $run $scene $($_.Line)" } | Tee-Object -Append target\m5g\times.txt
} } }
```

```powershell
# 4b. How long the driver takes for everything that a loading screen can make: three times 482 pipelines, the first without the driver's cache. Then nothing may stall.
$env:PRAGMA_RENDERER_GPU = "required"
cargo test --release -p pragma_renderer --all-features --test settings prewarmed -- --nocapture | Select-String "pipelines", "test result" | Tee-Object target\m5g\pipelines.txt
```

```powershell
# 5. The window without a hand: must say "all steps done, 13 device lost, 12 pictures" and 0.
examples\target\release\window.exe --frames 1200 --size 1920x1080; $LASTEXITCODE
```

```powershell
# 6. All tests, then the new ones with the Vulkan SDK's layer: each must end with "no message".
$env:PRAGMA_RENDERER_GPU = "required"
cargo test --release --workspace --all-features
python tools/validated.py -- cargo test --release -p pragma_renderer --all-features --test shadows_2d --test settings --test quality_steps -- --nocapture --test-threads 1
python tools/validated.py -- examples\target\release\window.exe --frames 200
python tools/validated.py -- target\m5g\bin.end\pass_images.exe --adapter any --only lit_2d --size 1920x1080 --out target/m5g/validated
```

```powershell
# 7. By hand, two minutes: 5 for noon, then Q through the four levels while the camera swings.
#    To look for: a frame that hangs, a black or half finished picture when a level comes, an edge that is too soft in medium.
examples\target\release\window.exe --size 1920x1080
Remove-Item Env:PRAGMA_RENDERER_GPU, Env:CARGO_PROFILE_RELEASE_LTO, Env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS
```

### M5h — What `pragma_rhi` can do now

- [x] A level that the memory has no room for is not tried (#230)
- [x] Shader modules are checked on other threads (#229)
- [x] Parts of depth are copied for the cache of shadows (#223, #225, #227)
- [x] Depth that is only read is attached for reading (#231)
- [x] Everything else that was gone around is used, or this record says why not

#### M5h implementation review — 2026-12-29

[Pull request 18 of `pragma_rhi`](https://github.com/razedproduction/pragma.component-rhi/pull/18) has to be merged before this part, and after it the branch `claude/depth-read-and-compare`: the pin is its `e7c6ad5`, on top of `94504ab` (#237); its test of such reads passed on the GTX 650, 18 of 18. Decisions #227 and #229 to #231.

| Was gone around | Now | What it saves |
|---|---|---|
| no size of the memory | `Renderer::fitting_quality`, used by the window; the cache of shadows asks too (#223) | the frame that waits for the GPU, and a level that Windows grants and then stalls |
| modules on the thread of the frame | `compile_shader_module` for settings that wait, `prewarm`, types that come while the program runs, and hot reload | 5 to 15 ms of a frame for each |
| no question about formats | `format_capabilities` for four samples | three textures that were made to try, and 15 lines |
| no depth attachment for reading alone | `read_only`; a pass may sample what it tests | the store on tiled GPUs; no copy, as there was none |
| no copy of parts of depth | in M5i | [numbers](speed.md) |

Looked at and left as it was, as it saves neither time, memory nor code:
- *`Rg16Float` for motion.* The third channel says how much of a pixel is glass (#184). The meter and the light around are a few thousand texels.
- *Our own resolve from single samples.* No level has four samples, and the resolve of the card costs least.
- *Depth clamp.* The map has 32-bit floats: over 500 m a step of depth is 0.03 mm, so a shorter range makes no shadow better, and casters farther than `caster_distance` are left out on purpose.
- *`GetDimensions` for layers.* The four bytes in the uniform stand between others, and the size of a texture is a question to the card for each pixel.
- *`unpackHalf2x16ToFloat` in the 2D shaders.* Tried: light that is too large for a half float becomes infinite and its pixels lose their color (`no_light_is_infinite`). Ours gives 65536.
- *Half floats for morph targets.* It halves their memory, but moves vertices: a question for the owner once a program has many.
- *`SV_DepthLessEqual` for impostors* saves 0.04 ms on the GTX 650: dropped.

**Evidence.** `a_level_without_room_is_not_tried` on Null, `a_gpu_with_little_memory` with a real driver and 240 MiB, `a_depth_that_is_only_read_may_be_sampled`, and the tests of recordings, of types that come at run time and of hot reload, which found two errors in the first version: a replay had pipelines in another order than its recording, and a scene that waits for its smaller resolution was refused memory for good.

**Found on the way.** `no_ghost` measured one place of the jitter. What is left of a moving thing at half the resolution depends on it: two frames ago it is 0.10 to 0.21 of it, not under 0.14 as the test said. That is as old as M5d, and the test begins at a fixed frame now.

**Waits for the GTX 650.** The commands are below: the slowest frame with a new type (12 to 19 ms before), the levels with little memory, and the memory of #213.

### M5i — Speed without another picture

- [x] First search through the whole renderer: four rounds of experiments, the shadows of lamps are closed
- [x] Second search, with what the first one taught: eight experiments measured, wide lamps and fewer faint shadows built, the cutoff by the exposure built and taken out (#235, #238); softer shadows of the sun are a setting, off (#240) ([round 5](speed.md#round-5-the-second-search))

#### M5i implementation review — 2026-12-30

The owner has ended the speed work with this. Decisions #216 to #228 and #232 to #240. What was measured, built and dropped is in [docs/speed.md](speed.md), a line for each. GTX 650, 1920 by 1080, `High` with everything, `00e5ec0`, medians of the GPU in ms, both with their `pragma_rhi`, and last with #238:

| | End of M5g | First search | Second search |
|---|---|---|---|
| `relief` | 72.5 | 49.6 | 44.5 |
| `court` | 68.7 | 43.9 | 43.8 |

 Pictures differ from M5g by one step of 255, but for single pixels at the edges of shadows and impostors, which the decisions name.

**What is verified, and how**

| What | By |
|---|---|
| the times above, what #238 brings | the GTX 650, by the coordinator |
| reads of a depth beside comparisons (#237) | the GTX 650 with validation, 18 of 18 |
| pictures | lavapipe, 253 in `tests/expected`, with 1 and 4 workers; the least limits of a device |
| changes at run time, with `soft_sun` too | `many_changes_leave_nothing_behind`, [below](#many-changes-at-run-time--2026-12-29) |
| `soft_sun`: no stall, nothing left behind, a lost device, not in `Low` or without `Temporal` | `the_sun_gets_soft_and_sharp`, `a_frame_over_time_allocates_what_its_passes_do` |
| `soft_sun` off costs nothing | all 128 shaders of before have the same SPIR-V, and the times of the GTX 650 are the same |
| `soft_sun` on costs 1.92 to 3.10 ms | the GTX 650, two runs ([numbers](speed.md#softer-shadows-of-the-sun-a-setting)) |
| nothing of the past stays in `Temporal` (#241) | `nothing_broken_stays` on lavapipe and on the GTX 650, `553244f` |
| that costs about 0.45 ms | the GTX 650, two runs before and after ([numbers](speed.md#what-temporal-keeps-rounded)) |
| the tests on a GPU, `553244f` | the GTX 650: all that were run pass. **Not run**, as they use `Ultra`: `quality_steps`, most of `settings` and two single tests; these are proven on lavapipe only |
| pictures on a GPU, `98e59bd` against `553244f` | the GTX 650: 404 the same, five smoothed over time differ as meant; synchronization validation has no message |
| a setting that does nothing for a camera is said (#242) | `a_setting_that_does_nothing_is_said_once` |

**What stays open**

| | What | Who decides, or does it |
|---|---|---|
| 1 | `Ultra` on the GTX 650. The cause of the [broken change to it](#the-change-from-high-to-ultra-open--2026-12-29) is not proven, and it has not run there since. The rule about it stands | the owner: whether it is tried again there, or on another card first |
| 2 | One GPU only. All times and all tests on hardware are of the GTX 650. The [command](#a-newer-card-on-linux) for a newer card is there | the owner names the card; it is to be run before M6, by the [rules for each milestone](#rules-for-each-milestone) |
| 3 | World sprites receive no shadows of the 3D scene (box of M5a, question 9) | the owner; proposal: when a game has both, as a part of its own |
| 4 | The terms of the [star catalogue and of the map of the Milky Way](#m5d2--night-sky), and of a map of the Moon (box of M5d2, questions 14 and 15). Until then all is generated, and nothing of others is in the repository | the owner, after asking those who hold the rights |
| 5 | Measured lights, IES (box of M5e, question 24) | the owner; proposal: after M5 |
| 6 | Impostors: 0.63 and 1.07 where 0.6 and 1.05 were the goal (box of M5f, question 10) | the owner accepts that or not |
| 7 | To be merged before the renderer, in this order: [pull request 18 of `pragma_rhi`](https://github.com/razedproduction/pragma.component-rhi/pull/18), then its branch `claude/depth-read-and-compare`, which the pin `e7c6ad5` is on | the owner |
| 8 | Wishes for `pragma_rhi`, none of them gone around: a readback into a slice of the caller without an allocation; copies between textures on the null backend without one for each row; the version of the driver in `AdapterInfo` | the owner, for `pragma_rhi` |
| 9 | Of M5h on the GTX 650: `quality_steps`, which waits for 1, and types that come while the program runs, commands 1 and 2 below; no result of the second is recorded | the coordinator |

#### M5h and M5i on the GTX 650: commands

```powershell
$env:PRAGMA_RENDERER_GPU = "required"; $env:CARGO_PROFILE_RELEASE_LTO = "off"; $env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS = "16"
cargo test --release --locked --workspace --all-features
```

```powershell
# 1. Levels and memory, with validation. Two tests need the card.
python tools/validated.py -- cargo test --release -p pragma_renderer --all-features --test quality_steps --test material_types --test temporal -- --nocapture --test-threads 1
```

```powershell
# 2. Types that come while the program runs: the slowest render() was 12 to 19 ms.
cargo build --release --manifest-path samples/Cargo.toml -p gallery --features hot-reload --example soft
python tools/shaders.py fetch
$slangc = (Get-ChildItem target\slang -Recurse -Filter slangc.exe | Select-Object -First 1).FullName
foreach ($run in 1, 2, 3) { & samples\target\release\examples\soft.exe --adapter any --slangc $slangc --out target/m5h/soft }
```

The third command, up to `Ultra` by hand, is withdrawn: see the next section.

```powershell
# 4. Impostors, whose box in M5f is open: goals 0.6 and 1.05 of the same scene with levels.
cargo build --release -p pragma_renderer --all-features --example frame_budget
foreach ($run in 1, 2) { target\release\examples\frame_budget.exe --adapter any --size 1920x1080 --scene impostors }
Remove-Item Env:PRAGMA_RENDERER_GPU, Env:CARGO_PROFILE_RELEASE_LTO, Env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS
```

#### The change from `High` to `Ultra`, open — 2026-12-29

**No run of `Ultra` on the GTX 650 until this is closed.** In `faces` at 1920 by 1025 one run of `3d2f244` showed a band of data that is no picture and stayed dark after the change; another one took the PC down, by all signs. `c1e16b4` was well once. That PC had faulty hardware before, so nothing is proven. The cause is **not found**. What was looked at from `c1e16b4` to `3d2f244`, and in `pragma_rhi` from `4a9f477` to `94504ab`:

| Suspect | Found |
|---|---|
| copies between the atlas and its cache | none in the frame of the change: a new atlas takes nothing over. Later ones stay in their tile by their arithmetic, and `pragma_rhi` checks both sides of each copy against its texture, in copy passes too |
| a second atlas during the change | **yes**, two faults of ours, repaired (#233): old and new maps at once, and room asked for a map of 64 MiB but taken for one of 256. At most 829 MiB, 445 now. At `c1e16b4` the fixed 512 MiB of `pragma_rhi` refused both the first try and the cache, so it held some 430 |
| indices that go to the driver unchecked | only reads of storage buffers without a size; writes and uniforms are still checked in the shader. A read cannot harm the memory of others |
| loops with a bound from a buffer | the counter that is gone ended a loop after 2^64 turns: it never helped against a wrong bound |
| memory given back too soon | everything waits for the last submission that uses it |

Drivers may move textures out of a card that is too full, and the desktop has its part of it. That fits both what was seen and when, but it is **an assumption**. Windows and the owner's programs hold about 480 of the 1024 MiB all the time, so 829 could never fit; that supports it, and is no proof. A level and the cache of shadows leave that part to them now (#236): `High` is what a card of 1 GB gets. A broken value can no longer stay in the picture (#232), whatever makes it.

#### Many changes at run time — 2026-12-29

`many_changes_leave_nothing_behind` changes the level, the size of the window, the scene and the eye in turn while frames are on their way, with 600 MiB, and compares with a program that began with the last settings: at most one step of 255 after 300 changes, without a message of the validation layer. That took three to four hours on lavapipe. On 2026-12-30, with `soft_sun` that comes and goes too, 120 changes: the same picture, no message. `PRAGMA_CHANGES` says how many; 8 without it. For a milestone:

```bash
PRAGMA_CHANGES=300 python3 tools/validated.py --lavapipe -- cargo test --release --locked -p pragma_renderer --all-features --test settings many_changes -- --nocapture
```

On `3d2f244` it fails, as the second shadow map is refused (#233). **The broken picture itself cannot be shown on lavapipe:** with memory to spare that commit draws the right one there after 60 changes, so the test does not prove that the cause is gone.

#### A newer card, on Linux

One command, once the repairs are merged. It takes the NVIDIA card also beside another GPU, or stops and names what there is. The first scene comes again at the end, for the clocks. `pragma_rhi` does not tell the version of the driver; `nvidia-smi` does.

```bash
cargo build --release --locked -p pragma_renderer --all-features --example frame_budget && (
  for scene in court relief lamps statues court; do
    nvidia-smi --query-gpu=name,driver_version,memory.total,memory.used,clocks.gr,temperature.gpu,power.draw --format=csv
    target/release/examples/frame_budget --adapter nvidia --size 1920x1080 --scene $scene --shadows all --around sky --develop exposure,bloom,local --quality high --passes || break
  done
) 2>&1 | tee measured.txt
```

### The end of M5 — 2026-12-28

M5 has no list of exit criteria of its own. What it promised are the boxes of its parts, the goals for the time that were set in M5d2 to M5g, and the acceptance of each part by the coordinator on the GTX 650. **M5a to M5g are accepted there. Open are the four boxes below, and [what M5i names](#m5i-implementation-review--2026-12-30).**

**The boxes.** "Tests" run on lavapipe and Null in CI; all pictures were compared on the GTX 650 as well.

| Part | Box | State | By what, or what is missing |
|---|---|---|---|
| M5a | transparency, holes | proven | `tests/alpha.rs`, 13 pictures |
| M5a | shadows of all lights | proven | `tests/shadows.rs` against rays |
| M5a | budget, cache of still things | proven | the same: tiles, fades, equal pictures with and without the cache |
| M5a | debug view of shadows | proven | pictures `shadows*` |
| M5a | world sprites receive 3D shadows | **open** | not cheap, see the gaps of M5g |
| M5b | light of surroundings, harmonics, ground | proven | against the integral |
| M5b | occlusion, of reflections too | proven | against the integral: up to 0.06 off near a wall |
| M5b | debug views | proven | pictures `view_*` |
| M5c | sky, air | proven | against the integral of the atmosphere, pictures `air_*` |
| M5c | exposure in two layers, local exposure, bloom | proven | their tests, `develop_*`, `eye_*` |
| M5d | motion, `Temporal`, scaling | proven | `tests/temporal.rs`, `steady_*` |
| M5d | shadows of glass, screenshots | proven | their tests, `window` |
| M5d | FXAA | taken out | #201 |
| M5d2 | stars, places in the sky, Moon, Milky Way, skies of one's own | proven | against an almanac; pictures `night_*` |
| M5d2 | terms of catalogue and map | **open** | a decision of the owner; until then all is generated and nothing of others is in the repository |
| M5e | `High`, layers | proven | against the integral |
| M5e | probes, patterns | proven | `tests/probes.rs`, `rooms*` |
| M5e | measured lights (IES) | **open**, "later" by its own words | proposal: after M5 |
| M5f | skinning, groups, morph targets | proven | their tests; goals met |
| M5f | impostors | **open** | built and proven; 0.63 and 1.07 where 0.6 and 1.05 were the goal: the owner accepts that or not |
| M5g | levels, registration | proven | above |
| M5g | 2D shadows | proven | second round of M5g |
| M5g | a smaller step from low to medium | proven | 1.17 and 1.39 times on the GTX 650 |
| M5g | `pragma_rhi`: stencil reference, blend constant | there | used in M6 |
| M5h | what `pragma_rhi` can do now | proven, in part not on the GPU | its tests and pictures on lavapipe; [what the GTX 650 has not run](#m5i-implementation-review--2026-12-30) |
| M5i | first search for time | proven | accepted on the GTX 650 to `00e5ec0` |
| M5i | second search for time | proven | #238 measured on the GTX 650 |
| M5i | soft shadows of the sun, a setting | proven | its tests, measured on the GTX 650 |
| M5i | nothing of the past stays in `Temporal` (#241) | proven | `nothing_broken_stays`, on the GTX 650 too |

**Goals that were missed** and accepted by the coordinator: a pattern 0.76 ms for 0.5; probes 5.27 for 4; two things with layers 2.04 for 1; impostors as above; the frames of a night that make tables 0.65 for 0.5.

**What M5 costs on the GTX 650.** 1920 by 1080, medians of the GPU in ms, from the records of the parts; each is what comes on top of the scene without anything (`still` 2.03, `lamps` 4.94, `relief` 20.5, `court` 18.2, `rooms` 12.12, `moonlight` 3.38). Off, each costs nothing.

| What | Little on the screen | Lamps | All of the screen is near | Measured in |
|---|---|---|---|---|
| Shadows of all lights | | `lamps` 3.7 | `relief` 27.4, `court` 15.9 | M5c |
| Surroundings from an image | `still` 1.6 | `lamps` 2.1 | `relief` 11.0 | M5b |
| Occlusion, 8 / 16 / 36 places | `still` 3.3 | `lamps` 5.2 to 8.3 | `relief` 9.3 / 11.1 / 15.0 | M5b |
| Automatic exposure | `still` 1.9 | `lamps` 1.9 | `relief` 1.9 | M5c |
| Bloom | `still` 1.1 | `lamps` 1.1 | `relief` 1.1 | M5c |
| Local exposure | `still` 0.9 | `lamps` 0.9 | `relief` 0.9 | M5c |
| These three together | `still` 3.3 | `lamps` 3.3 | `relief` 3.3 | M5c |
| Air between things | `still` 1.1 | `lamps` 0.0 | `relief` 1.6; mirrored sky too 11.1 | M5c |
| `Temporal` | `still` 5.4 | `lamps` 5.4 | `relief` 5.5, `court` 5.6 | M5d |
| Four samples | `still` 1.7 | `lamps` 1.7 | `relief` 4.6, `court` 2.2 | M5d |
| Two thirds of the pixels | `still` 3.1 | `lamps` 1.1 | `relief` **−4.4**, `court` **−4.1** | M5d |
| Two thirds and `Temporal` | `still` 4.5 | `lamps` 3.0 | `relief` **−4.8**, `court` **−2.1** | M5d |
| A night | `moonlight` 0.6 | | | M5d2, M5e |
| Probes / a pattern | | | `rooms` 5.3 / 0.8 | M5e |
| `High` over `Medium` / two things with layers more | | | `rooms` 1.0 / 2.0 | M5e |
| 18 / 180 faces that move | `faces` 0.6 / 2.9 | | | M5f |
| Impostors for meshes, 100,000 / 10,000 things | 12.1 for 19.3 / 6.0 for 5.6 | | | M5f |
| Groups for single objects, 100,000, CPU | 1.8 for 2.7 | | | M5f |
| 2D shadows, 8 lamps | | 0.86 at rest, 2.21 with a moving camera, 4.51 when all moves | | M5g |

The four levels of now, with all lights, a sky, exposure, bloom and local exposure: `relief` 31.8 / 37.1 / 71.8 / 82.5 ms, `court` 30.1 / 41.8 / 67.9 / 93.0. Those of before M5g with all lights, a sky, exposure, bloom and local exposure: `relief` 31.7 / 63.0 / 72.1 / 74.1 ms with 116 / 158 / 240 / 456 MiB, `court` 30.2 / 56.9 / 68.4 / 88.3 with 99 / 141 / 223 / 439.

**Questions for the owner, all of M5 in one place.** For each the most careful answer is built. Those marked with a star are asked by M5g, the others are open from before.

| | Question | Built now | Proposal |
|---|---|---|---|
| 1 | \* Are the four levels right? | the table in the examples | yes |
| 2 | \* How does `Medium` get nearer to `Low`? | two thirds of each side with `Temporal`, since 0.85 took 1.63 times `Low` and had jagged edges | keep it: 1.17 to 1.39 times, calm edges |
| 3 | \* Is the tier `High` for `Ultra` alone? | yes | yes: 1 to 3 ms for what few see |
| 4 | Shall lights have shadows, scenes surroundings, by default in 1.0? | no; a level does not turn them on | no: the scene says it; the engine's new projects turn both on |
| 5 | Automatic exposure by default (#22)? | no | in new projects of the engine, not in the renderer |
| 6 | `Temporal` from `Medium` up (#49)? | yes, in the levels (#210); not by default | so |
| 7 | \* Does a thing in 2D darken itself? | no | no; a flag for each thing when a game asks |
| 8 | \* Does what stops light in 2D stop all lamps, whatever their layers? | yes | yes; else a picture for each set of layers |
| 9 | \* Shadows of 3D on world sprites (#166)? | no | when a game has both; then a part of its own |
| 10 | Are 1.07 of the time at 10,000 impostors, 0.63 at 100,000 accepted? | built, box open | yes: they are for very many things |
| 11 | \* Fewer shaders (numbers above)? | none folded | no: 1.5 MB of 16.8 are not worth other pictures |
| 12 | \* The three additions to `pragma_rhi` above? | they are there and used, M5h | done, no question any more |
| 13 | Soft shadows of `High` alone (#170)? | a setting for the sun, off in every level (#240) | decided by the owner |
| 14 | Which stars, which Milky Way? | generated ones | leave it so; a program brings its files; ask about the terms before anything is sold |
| 15 | Bluish moonlight? A map of the Moon? | neither | the first as a setting of `Develop`, the second as a texture of the program, both later |
| 16 | The curve of the exposure (+0.75, −0.25, −0.5, −2.75) and bloom at 5 %? | so | leave both, look again in the first game |
| 17 | The sun is the light above the air (`Atmosphere::SUN`)? | yes | leave it |
| 18 | Shadows of glass by default? | no | no; the import of glTF may turn them on |
| 19 | Sharpen a smaller scene with `Temporal`? | no | no |
| 20 | Bent normals for occlusion? | no | only if someone misses them |
| 21 | Light under the highlight in `High` (less diffuse)? | no | no: a tier would change the color of plastic |
| 22 | Light that goes round between probes? | no | no, as decided for global illumination |
| 23 | Textures for layers? | no | when a model needs them |
| 24 | IES profiles? | no | after M5, as a reader that makes a `LightPattern`, then point lights too |
| 25 | A size for impostors by default? | none, each mesh says it | leave it, 24 pixels are advised |
| 26 | Crowds of skinned things in groups? | no | a part of its own after M6 |
| 27 | Groups of sprites? | no | when a program draws over some 10,000 that stand still beside its tile map |
| 28 | Draw all shadows at once after a cut or a lost device? | no, within the budget | no; behind a loading screen a program can raise the budget |
| 29 | Find by itself what stands still (`is_static`)? | no, the program says it | leave it |
| 30 | Blended things before world sprites? | sprites come after | one order for all with the particles of M6 |
| 31 | \* May a loading screen make 2 to 3 times as many pipelines, so that nothing waits later? | yes, if the program takes all keys | yes: 492 take 96 ms on the GTX 650 without the driver's cache, 15 with it |
| 32 | How much of the memory may the cache of shadows that rest take (#223)? | a second map, 64 MB at `Medium`, 256 at `Ultra`, if a quarter stays free; it goes below an eighth (#233) | so; a card of 1 GB has none at `Ultra` |
| 33 | One read of the shadow map for four in `Medium` and `High`? | no, it is another picture | no: 4.3 ms of `relief` for edges that show texels |
| 34 | Half floats for morph targets? | full floats | when a program has many; it halves their memory |

### Current-pose skinning review (2026-12-18)

- Range from `5ada9c9` on `codex/renderer-e4` through the local skinning change.
  E4 stays in place. See #58 and architecture §6.6. No dependency or unsafe changes.
- New API in core and 3D. Set four influences with `MeshData::with_skin`, then call
  `Scene3dCommands::set_joint_palette` for each instance. External implementations
  of the command trait need the new method. A short palette skips a draw and
  reports a warning. A subsequent valid update restores it.
- Passed fmt, strict Clippy, workspace tests and docs, 1.88 all targets and
  doctests, feature Clippy, audit and deny. Null tests cover invalid input,
  draw splitting at 256 slots, recovery, despawn, static replacement and
  matching capture hashes with one and four workers. Ran `render_sim`,
  `ui_path` and `views_pick`. The real-device `views_pick --adapter any --diagnostics`
  replay matched captures, picks and pixels across 180 frames on one and four workers.
- In the sibling engine, run
  `cargo test --locked --manifest-path tests/choreia/Cargo.toml --test character -- --include-ignored --nocapture --test-threads=1`.
  On Windows with a GTX 650 and Vulkan, the lit pass, normals, wireframe,
  overdraw and object IDs each had zero pixels outside a two-level channel
  tolerance against CPU-deformed geometry. The engine records 18 inspected frames.
- Local measurement with
  `cargo test --release --locked -p pragma_renderer_3d --test scene measure_palette_updates -- --ignored --nocapture`.
  Median CPU time over 100 null frames after ten warm-ups with 128 instances,
  one view and capture was 0.126 ms static, 2.398 ms at 64 joints and 9.835 ms
  at 256. This includes command recording and the frame ring. There is no GPU
  timing claim. Revisit copying palettes per view before crowd work.
- Still open in M5 are history and morphs. Review whether larger skins should
  use a separate storage binding. The current limit rejects them at import.

### Fixes before M6: review record — 2026-12-30

Two reviews in the cloud and one by reading looked at the renderer after M5. This is what was done about their findings, on `claude/fixes-before-m6` from `3a06362`. Decisions #245 to #260. No work on speed.

| # | Finding | State | By |
|---|---|---|---|
| 1, 4 | commands of a quarantined feature; removed ids that come back | fixed | #245, #246, `after_errors.rs` and `late_updates.rs` in `tests` |
| 2 | a frame waits for a busy executor | fixed | #247, `busy_threads.rs` |
| 3, 10, 18 | settings that never come, are forgotten, or lose the rest | fixed; a file for them is a proposal | #248, #249 |
| 5, 6 | `recover` with too little memory; asset commands at a lost device | fixed | #250 |
| 7, 8 | pipelines that fail for good, or never come without a word | fixed; **why the gallery stopped in CI at `1aa0105` was not found** | #251, #252 |
| 9 | features that begin again keep what they had | fixed; for the pipelines of `Scene3d` refuted: it is essential, and only a new device calls its `init` | #253 |
| 11 | ghosts and lost shadows in 2D | fixed | `shadows_2d.rs` |
| 12 | all work of a change in one frame | fixed as far as the renderer can | #254 |
| 13, 15, 16, 17 | memory that stays | fixed | #256, `memory.rs` |
| 14 | 65,536 cells in a world | the limit is gone | #255, `worlds.rs` |
| 19, 20, 21, 22 | choices without effect, broken light, a full recording, a skipped bind group | fixed; the number of lamps with shadows and UI on render textures are proposals | #257, `choices.rs` |
| 23 | scenes in one renderer | proposal | #259 |
| 24 | projections as a matrix, vertices of a mesh | fixed; no slanted near plane | #258, `projection.rs` |
| low | | most fixed | #260 |

**API.** Four breaks: `RenderSettings::set` and `change` ask for `Clone + PartialEq`; `PrewarmProgress` is `#[non_exhaustive]`; two features of one name are refused; `IdTable::insert` refuses removed ids. `RenderFeature::extract` now also runs in quarantine, and `init` no longer at every retry. All else is new, and named in the changelog.

**Tests that changed.** `levels_of_quality_change_the_shadows` waits until the work of a level is done, which is now spread, and one exact count became a least: a lamp that comes later moves the masks of others, so there are as many masks drawn as lamps **or more**. `a_frame_keeps_to_its_budget`, `shadows_fade_when_lights_change_places`, `a_setting_that_does_nothing_is_said_once` and `global_light_has_no_shadow_and_layers_count` have shadows without room, or an occluder that is nowhere, and now expect the warning about it. No expected picture changed. The example `pass_images` gives 2D scenes no settings of 3D any more, which nothing read.

**Checks,** on Linux with four threads, lavapipe and the null backend. Code of `602a6f1`, where no other is named.

| What | Result |
|---|---|
| all tests, release, all features, with doc tests | 829 passed, 0 failed |
| the same with Rust 1.88, debug | 829 passed, 0 failed |
| default features, debug (code of `d33a285`) | 820 passed, 0 failed |
| fmt, clippy, docs with `-D warnings`; audit; `cargo deny` in the three workspaces; SPIR-V compiled again to the same bytes | clean |
| each feature by itself; samples: clippy, tests, validated pictures; window: clippy, tests (code of `d33a285`) | clean |
| CI's validated tests, `ui_path`, `views_pick`, `custom_shader`, `shared_device`, `frame_budget` (code of `d33a285`); `pass_images`; the window with 13 lost devices, twice | no message with synchronization validation |
| 253 expected pictures; with a prepass, without, and with the least limits | equal |
| all pictures of `pass_images` against `3a06362`, Teapot and Suzanne among them | the same bytes, the same picks |
| a steady frame on the CPU, null backend, 65 scenes against `3a06362` | median ratio 1.007, single scenes scatter by 15 %. Seven of the slowest again, by turns: 0.98 to 1.06. Six with the real release profile: 0.976 to 0.997 |
| allocations | all `alloc` tests pass as they were: a steady frame allocates nothing |

**Gaps.**

- The freeze of the GTX 650 with `Ultra` is **not proven to be solved**. The work after a change is bounded in texels, not in time (#254 has the list of what is not bounded).
- Nothing here ran on a real GPU or on Windows.
- By reading only, without a test that fails before: infinite light in the two filters for a smaller scene (lavapipe shows it as white either way), a material type that was coming when the device was lost.
- Not done: old compute pipelines during a hot reload, hashing sources at each variant, mips of 16,384 x 16,384 texels in bands (#260).

**For the owners of the RHI and the core.** Waits for the GPU have no end (`u64::MAX`); no time of the GPU for each submit, and one submit for a frame; no way to see whether a pipeline job has begun, or to take it back; no name for the limit of samplers, it is out of memory with 0 bytes; the null backend cannot make a pipeline fail; the belt for uploads keeps up to 64 MiB until memory runs out.

**What a run on the GTX 650 must check.**

1. The change to `Ultra`, from each level, first in a small window, then at 1920 by 1080, with nothing of value open. Watch `FrameCounters::work.waiting` go to 0, and the longest frame. Begin with `WorkSettings::texels_per_frame` at 8 million (the owner, 2026-12-30), then compare with the default of 32 million.
2. The same after a lost device, and after memory was short: `window` with its script of four lost devices.
3. `frame_budget` against `3a06362`: the GPU times have to be the same; only shaders of the two filters for smaller scenes changed.
4. The tests on the GPU with validation, first without those that use `Ultra`.
5. Teapot, Suzanne and all other pictures against `3a06362`.

## M6 — Effects (0.6.0)

Starts when M5 meets the [rules for each milestone](#rules-for-each-milestone), with a measurement on a card newer than the GTX 650.

Done in four parts (proposal of 2026-12-26; the owner asked to give the optional subjects a milestone):

| Part | What | Needs |
|---|---|---|
| M6a | Particles, decals, distortion, outlines, effect materials | transparency (M5a), indirect draws |
| M6b | What is hidden and what mirrors: occlusion culling, screen-space reflections, one depth pyramid for both | motion vectors (M5d), probes (M5e) |
| M6c | Light through glass and air, mirrors, lamps with a size: volumetric light, area lights, patterns made by themselves, colored shadows, planar reflections, baked probes | shadows (M5a), light patterns and probes (M5e) |
| M6d | Color and camera: grading, white balance, depth of field, photo mode, HDR displays | exposure (M5c) |

- [ ] `pragma_rhi`: `draw_indirect`, `draw_indexed_indirect`, `dispatch_workgroups_indirect`
      (DECISIONS #28), before this milestone
- [ ] **A look back, before the first part** (owner, 2026-12-30): the decisions and the public API are read once against the principle of the engine by
      somebody who did not write them. Subjects: freedom to replace, silent results, failure in the middle, growth with all there is, the price of what is not
      used, scenarios (enormous, tiny, 2D, no GPU, several cameras, hours), changes at run time, the same result everywhere, the burden on
      the developer, what is taken for granted of neighbours, data from outside, what cannot change after release. Each answer names the code and a case that
      breaks it or the test that shows it holds; "not known" is a finding. Three small programs use only the public API: 2D, an enormous world, a main part replaced.
      A crutch is repaired, a compromise with a reason stays. One list, decided by the owner, and no second round
- [ ] **A fault, found by an outside review on 2026-12-30: slanted objects.** An object is taken as a place, a turn and a scale (`LargeTransform`).
      A child that is turned under a parent with an uneven scale is slanted, and that is lost: with a parent of (2, 1, 1) and a child turned by 45°
      about Z the edges of a cube are 127° apart, and are drawn at 90°. An object can be given with its whole linear part, in `f64` for the place
      as now. Normals, culling, picks, shadows and motion follow it. An object that is not slanted costs no more than before. Test: that parent and child,
      all corners compared with the matrix (M6a)
- [ ] Material types that move vertices with their own code (2026-12-30; first in M6a): the same in the picture, depth, shadows, motion and object ids, with bounds that culling can rely on.
      For stylized shapes as well as for wind, flags and waves. `docs/extensions.md` calls it not possible yet
- [ ] A low internal resolution enlarged with sharp pixels, also by whole numbers only, as a choice beside the smooth way (2026-12-30; first in M6a)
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
- [ ] White balance of a camera (temperature and tint) before the tone curve, together with color grading
- [ ] Depth of field, and large pictures drawn in tiles, for a photo mode; here or as an extension
- [ ] Two-phase GPU occlusion culling: indirect opaque batches, HiZ, per-instance visibility
      history, an occlusion debug view (DECISIONS #50)
- [ ] Screen-space reflections by tier, on the depth pyramid of the occlusion culling (M6b)
- [ ] Light patterns made by themselves from glass, by normals and normal maps, once and on a change; the part of
      water comes with its module (M6c)
- [ ] Colored shadows of glass for the sun and chosen lamps: a color beside the depth in the shadow atlas, off by
      default, no texture for it without a light that asks (M6c)
- [ ] Area lights (owner, 2026-12-26), a setting: rectangle and tube, for windows, signs and fluorescent lamps, with
      highlights of their shape. In the clusters like other lamps, in physical units; proposed by linearly transformed
      cosines, whose tables are computed here or taken only after a check of their licence. A program without one pays
      nothing. Shadows are approximate: those of a spot or point light at the same place (M6c)
- [ ] Volumetric light (owner, 2026-12-30): shafts of the sun, cones of lamps and shadows in fog. A feature of its own, off by default, that costs
      nothing where it is not added. Its budget on the GTX 650 is proposed as 2 to 3 ms at 1920 by 1080 in `High` and fixed with the design (M6c)
- [ ] Planar reflections for one or two mirrors in view (M6c)
- [ ] Baked light probes: a grid of spherical harmonics from a tool, with the harmonics of the probes of M5e; no direct
      light of lamps that also shine at run time (M6c)
- [ ] HDR displays: a wide output format, a tone curve for the range of the display, a paper white for the UI. The
      range is a setting until `pragma_platform` can tell it. Needs surface formats in `pragma_rhi` first; checked by
      numbers until there is such a display (M6d)
- [ ] Golden scenes: particles in 3D and 2D, decals, distortion, an occluded interior; a capture
      hash of the simulation on 1 and N workers

## Content modules, between M6 and M7

One crate each, compiled only where it is used. The order is the one approved for the components on 2026-12-25; this
table replaces the milestones that the notes under "Decided, not yet broken down" name for them.

| Stage | Module | With it |
|---|---|---|
| C1 | Terrain from a height map | shadows of terrain far away. The ground for more (2026-12-30): heights and layers of a tile come from a source that the developer can replace, also at run time and in parts, as a brush needs it; where a tile lies comes from its spatial frame, so that nothing assumes a flat world. Planets are not made by the renderer |
| C2 | Distance fields and SDF terrain | fields of meshes, the clipmap around the camera, **soft shadows from it as a setting**, for the far part of the sun and for chosen lamps |
| C2b | Prototype of cheap global illumination, in `samples/` | see "Decided, not yet broken down"; it becomes an official extension or ends with a record of why not |
| C3 | Trees and grass | wind, as an input (below) |
| C4 | Water | its waves, grids and particles are inputs (below); caustics, patterns from its waves on walls and ceilings, planar reflection of calm water |
| C5 | Clouds | the cloud map is an input (below); their shadows on the ground |

**Inputs of C1 to C5 (owner, 2026-12-30).** These modules are built from the start on inputs that anybody can fill: settings, a game, a
solver, Physis later. The renderer knows none of them; the engine joins the sides ([architecture](architecture.md) §3.2).
Physis lists what it will give in its `docs/solvers.md` §3.5.

- [ ] **Water:** long waves as a list (direction, length, height, phase) with the time; grids of height, velocity and depth; particles
      of liquids. The formula of the long waves is documented and tested against a table of heights shared with Physis, so that a
      ship stands on the wave that is seen. Short waves and foam are ours and move no body
- [ ] **Clouds:** a map with coverage, type, density, base and top
- [ ] **Wind:** a grid of velocity and one value for far away; the same for grass, trees, particles and clouds
- [ ] **Smoke and fire:** a sparse volume of density and temperature; needs volumetric light of M6c
- [ ] **Surface state:** wet, ice, snow and soot per object or part, for the look of a material
- [ ] **Changed ground:** tiles of height and layers at run time (C1)
- [ ] Every grid has a place in `f64` and two states with the time between them. Each input is optional and costs nothing when absent
- [ ] Each module has a sample fed by settings and one fed by a small solver of the sample's own, on the public API only
- [ ] The layouts may change until the first live test with Physis or until 1.0, whichever comes first

## M7 — ECS bridge (0.7.0)

- [ ] **Decision:** the bridge's components and how they map to scene commands
- [ ] `pragma_renderer_ecs` (layer 3): components (transform, mesh, material, camera, light,
      sprite, effect), systems on a `pragma_ecs` schedule that turn changes (`Changed`, `Added`,
      removals) into `SceneCommands`
- [ ] Example: an ECS world rendered through the bridge, pipelined with the simulation

## M8 — Hardening (0.8.0)

- [ ] Golden-image suite for every feature on lavapipe (`tests/expected`, DECISIONS #108)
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

Stages E1–E4 of pragma.engine `docs/roadmap.md`. Each item is the named milestone's item, done
earlier; the milestone stays open until its remaining items land.

**R1 (E1, the sandbox)** ✅ (DECISIONS #53, #54)
- [x] From M1: `Renderer`, surfaces, frames in flight, `render` → `FrameReport` with
      `FrameOutcome`; the render graph with its final API and simple internals (validation and
      ordering; within-frame transient reuse landed later in M1);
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
**E4 (editor diagnostics, DECISIONS #36)**
- [x] Per-camera normals, overdraw and barycentric wireframe with picking and outlines
- [x] Asynchronous HDR scene screenshots by view

#### Cloud review for Claude (2026-12-16)

- Review [5497e5e through e5824ec](https://github.com/razedproduction/pragma.component-renderer/compare/5497e5efbab9e6c64d8eea972bd752c35ff39eb9...e5824ec812ba240d4e0041195ae4c5c652b720c3)
  on `codex/renderer-e4`. Core capture and mesh buffer usage in a440c2f, diagnostics,
  example and image checks in e5824ec. No new dependencies, unsafe sites or engine changes.
- Public API adds `DebugView::{Normals, Overdraw, Wireframe}`, `Renderer::capture(ViewIndex)`,
  `Renderer::poll_capture` and `HdrImage`. One outstanding request with explicit backpressure,
  at most 16,777,216 pixels (128 MiB of tightly packed RGBA16Float). The next submitted
  frame resolves the registration index. Polling consumes success or failure. No UI, file
  encoding or blocking read in this API. Null tests cover duplicate requests, missing
  views, recovery, odd row widths, changed extent, single consumption and graph pass count.
- Engine E4 names these three modes. Material channels, mip level, cluster lighting,
  shadow atlas/cascades and LOD remain in the broader #36 plan. Occlusion is M6.
  Existing object IDs remain available. No change to M3 completion or replay scope.
- Windows checks passed: fmt, workspace all-target/all-feature Clippy with warnings denied,
  all-feature workspace tests and docs, cargo-hack each-feature Clippy, Rust 1.88 all-target
  tests and doctests, cargo deny and workspace audit (warnings), render_sim and ui_path.
- Vulkan GTX 650, release `views_pick --adapter any --diagnostics --out target/shots`:
  180 frames matched across 1 and 4 workers including pixels, capture hashes and 177 picks
  (135 hits). `python tools/check_views.py target/shots/any` checked ground normals,
  additive coverage (4912 and 9824 before exposure), and sparse edges after resizing.
  Perspective interpolation fixes a filled ground triangle crossing the near plane.
  WARP and lavapipe were not run locally.
- Ordinary release views_pick passed on null and Vulkan. Two paired GPU runs in
  R3/E4/E4/R3 order matched all 360 frame records across revisions (passes, draws,
  picks, selection, capture and pixel hashes). No baseline change. Median wall time
  around render only, excluding surface reads, frames 20–179, in microseconds for
  1/4 workers: R3 1215/1168, E4 1170/1110, E4 1151/1166, R3 1153/1139. Same timer
  added to an archived R3 checkout. Small run-to-run fluctuations in both directions.
  These are CPU call timings on one machine, with no GPU timestamps or startup
  measurements. No additional ordinary passes or draws.
- Review questions: Is a frame-local view index sufficient for editor integrations that
  reorder cameras? Should later work expose a stable camera selector or a post-UI output?
  Check the 32-byte vertex, u32 index and 128-byte instance contracts when changing
  mesh packing. Wireframe requires whole mesh buffers to fit storage binding limits.
  Overdraw counts front-facing opaque mesh fragments only. Diagnostic passes replay
  geometry and preserve the original ID/depth pass. Debug shapes and outlines can
  overlay their colors. Startup creates three extra pipelines, and mesh buffers have
  storage usage even with diagnostics off.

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

## Decided, not yet broken down

Decisions of the owner from 2026-12-23 to 2026-12-26. *What* is decided; the notes on *how* and *when* are
proposals, and each gets its own design and DECISIONS entry when its work starts. All of it is optional
and costs a program that does not use it nothing.

| Subject | Decided | Proposal |
|---|---|---|
| Water | in the base; Physis simulates, the renderer draws; Physis owns the buffers and the renderer reads them on the GPU without readback | crate `pragma_renderer_water`, height field in M6, particle surfaces later; works without Physis |
| Caustics, imitated | under water, with the water crate (2026-12-26) | a pattern times the direct light of the sun below the surface: projected along its direction, weaker with depth, none in shadow. A moving texture on weak GPUs, above that from the waves themselves, so that a splash changes it. Light from glass, or from water onto walls, is a light pattern of a spot light, painted or made by itself (next row) |
| Light patterns made by themselves | what glass and water do to the light of a lamp, instead of only textures by hand (2026-12-26) | in M6c, after the light patterns of M5: from the lamp a grid of rays is bent by the normals of the surface, those of its normal map too, and gathered where it lands, with the color of the glass; a cheaper kind takes the brightness straight from how the normal map curves; the result is the pattern of that lamp. Made anew only when lamp, glass or what lies behind changed, under a budget. A setting of a lamp, off by default; a texture by hand stays possible, and the editor can save a made one for weak GPUs. Exact for one or two layers of glass, approximate beyond |
| Planar reflections | exact mirrors and calm water, optional (2026-12-26) | after the probes of M5: the scene drawn once more from behind the mirror into a texture, at a chosen resolution and rate, with its own culling and draw distance. For one or two mirrors in view; a budget says when one is left out |
| Screen-space reflections | in M6 instead of after 1.0, a setting (2026-12-26) | wet streets and polished floors show signs and lamps: a ray through the depth buffer, given to the materials through the input `Reflections` (DECISIONS #98); where it finds nothing the probe, then the sky, fades in. Four steps in compute, so that the source of a ray can change: which pixels need one (matt ones take the probe at once), the search, the fallback, the resolve by roughness. `Low`: none. `Medium`: one mirror ray at half resolution through a depth pyramid of the nearest depths, built in one pass with that of occlusion culling, which holds the farthest. `High`: stochastic rays by roughness, gathered from neighbours and earlier frames. After 1.0 ray queries can continue the rays that left the screen. Needs normals and motion vectors of M5 |
| Grass and vegetation | in the base | crate `pragma_renderer_vegetation`: trees in M5, grass in M6; bends in a wind input |
| Terrain | in the base, two kinds to choose from: simple (height map) and SDF (caves, digging) | crate `pragma_renderer_terrain` in M5 after shadows; the SDF kind is a feature |
| Shadows of terrain far away | mountains shade valleys beyond the cascades of the sun (2026-12-26) | with the terrain crate: a ray to the sun through the height map, kept in a small texture around the camera that is renewed in parts when sun or ground changed; a soft change from the cascades to it. Up close terrain casts and receives shadows in the cascades like everything else. The SDF kind uses a coarse height map there |
| Shadows of transparent surfaces | a pattern of points in the shadow map, as dense as the surface is opaque; colored shadows later (2026-12-26) | the pattern in M5 together with temporal anti-aliasing, which hides it: a setting of a material, off by default, without a new texture. Colored shadows for the sun and chosen lamps are optional, in M6c. Smoke comes with M6, clouds with their crate |
| SDF | supported by the renderer in general | one brick format shared with Physis; fields of meshes and simple shapes; 2D shapes. The field around the camera is a clipmap (2026-12-26): nested cubes, each coarser than the one inside, renewed at the edges as the camera moves and where something changed, so its memory does not grow with the world. Shadows from it are a setting (2026-12-26), since they can win where our scenes and our GPU do not show it: much geometry far away, a sun that moves fast, many lamps with soft shadows, newer GPUs. Measured in an empty field, a town, a wood, a quick sunset and among many lamps, with strong and weak sides written down; the numbers choose what is on by default in each tier. Only if they are worse in all of these they become an extension. Mountains use the height map |
| Clouds, driven by weather | in the base | crate `pragma_renderer_clouds` in M6: a flat layer for weak GPUs, volumetric above |
| Cheap global illumination | a prototype after C2; never a part of the base (2026-12-26) | probes in nested grids around the camera; rays through the clipmap of distances, so no ray tracing hardware; light kept on surfaces, which gives later bounces almost for nothing; **only probes near a change are worked out anew**, so a scene at rest costs close to nothing; a fixed number of rays for a frame, so too much work delays light instead of frames. It comes in through the lighting inputs (DECISIONS #98). Judged on a room with a window, a door and a lamp, and on a town, against a path traced reference on the CPU: difference of the picture, milliseconds, delay of light, leaks through thin walls. The parts are known techniques, the combination is what is tried |
| Volumetric light | in M6c instead of after 1.0, optional (2026-12-30) | a coarse grid of cells in the view, as the clusters of the lamps: in each the light that the air scatters, of the sun with its shadow map and of the lamps that ask for it, then summed along the view and laid over opaque and transparent surfaces, particles and the sky. Smoothed over time, so its cost hardly grows with the size of the picture. The developer gives the fog: one for the scene, and places with their own, such as smoke in a room; reach, fineness and the lamps are settings, and an own source can fill the cells, such as the smoke of Physis. It continues the height fog and the air of the sky without a step. To know: shafts at thin things and in fast movement may smear a little |
| Baked light probes | optional, in M6c | a grid of spherical harmonics baked by a tool; the one exception to "no offline baking" (DECISIONS #39) |
| HDR displays | together with the tone curve of Gran Turismo 7, in M6d | needs surface formats in `pragma_rhi`, the range of the display from `pragma_platform`, a paper white for the UI; source and licence of the curve are checked first |
| Settings that a project owns | we make the renderer reliable and adjustable, the developer tunes quality and speed for the project (2026-12-30) | levels with names: `Low` … `Ultra` and any number of the project's own, each only what differs from the level it is based on, in a form that the engine can save in one file and compare in git; it survives settings that are added later. How a picture looks (exposure, bloom, colors, fog) stays apart from what it costs, so that the engine can blend it by places in the scene, for each camera. Every setting can be changed while the program runs, without a stall. The developer chooses the hardware that a project is for, and the renderer never lowers a chosen setting by itself: where a device cannot do it, or has no memory for it, the program gets an error that says what is missing, and goes on with what it had; `fitting_quality` stays advice that a program may ask for. What does not fit because of the project is the project's to solve. What does not fit because of a fault or waste of the renderer is ours: it is a bug, with a scene that shows it and a measurement, and is repaired here. What each setting does and what it costs is written in the book of the engine, which is made when the engine goes gold; until then rustdoc says it. The time of each pass stays in the profiler. The saved form and the names before 1.0; the file, the platforms and the places belong to the engine, the window to the editor. It does not hold up M5 |
| Characters from other programs | a character from a GLB file looks right without work by hand (2026-12-30) | samples, no new base: one character with a moving face, checked beside teapot and Suzanne. Skin with the scattering of `samples/soft_materials`; eyes with a clear cornea over the iris; hair as cards with soft edges, colored by the vertex colors, calm under temporal anti-aliasing and with shadows. The material extensions of glTF (clear coat, sheen, anisotropy, specular, transmission) are matched to our materials in a table that says which are exact, near or absent. Hair and eyes are material types with public means only, so a developer can take, change or replace them. Hair of single strands is not planned. The character of the sample has terms that allow it to be in the repository. Needs the loader of pragma.component-assets (its DECISIONS #21) |
| Weak GPUs | a GTX 650 has to run stably; a strict 60 fps there is not a goal, and no technique is dropped for it alone | every technique of M5 and later can be turned off or down |

## After 1.0

The growth paths of `docs/architecture.md` §13: fully GPU-driven culling with
multi-draw-indirect, visibility buffer / deferred, contact shadows, motion blur, bindless
materials, GI, 2D GI, ray tracing, texture streaming; variable-rate shading and
mesh shaders — each a feature, with the `pragma_rhi` additions it needs.

## Out of scope

Windowing and input, the game loop, asset file formats and decoding (a loader crate is possible
by a later decision), font rasterization, a UI framework, animation evaluation, an editor
(DECISIONS #1). These belong to engines built on top.

## Risks

| Risk | Mitigation |
|---|---|
| The CPU cost of submission-time validation in `pragma_rhi` (~60 ns per draw) at high draw counts | instancing and batching keep draws per frame low; render bundles for stable draw streams (DECISIONS #51); M8 benches; parallel encoding in `pragma_rhi` if needed |
| Graph shapes change every frame (dynamic view counts), recompiling too often | shape cache; per-view work inside a pass where counts vary; compilation benchmarked |
| Shader permutation explosion | defs only for bindings, layouts and structure, toggles as uniform branches (DECISIONS #16); a test bounding variant counts; prewarm lists from replays |
| Scope creep ("the renderer could also load glTF / do UI") | "Out of scope" + DECISIONS #1 |
| Binding limits exceeded as features accumulate | the binding budget and packing rules (DECISIONS #17); a test that the `Medium` preset's pipelines fit WebGPU's default limits |
| Temporal artefacts of TAA (ghosting, smearing) | reactive mask, history reset on teleports and cuts, neighbourhood clamping; MSAA stays available; golden scenes with motion |
| Features coupled through hidden assumptions | only blackboard slots and the bind group convention are shared; golden scenes per feature combination |
