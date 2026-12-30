# Architecture

Status: **design**, with the editor slices R1–R3 implemented (DECISIONS #54–#57): the public
API of §3–§5, §9–§11, the 3D base of §6.1, the UI path of §7.3, and views on render textures,
the object-id target, picking and outlines (diagnostics, DECISIONS #57) with simple internals
(the graph built every frame and recorded in order, one directional light, a simple lit material,
UI layers re-uploaded every frame, object ids written by the opaque pass). Each section names the milestone that
implements the rest (`docs/roadmap.md`). The
reasons are in `DECISIONS.md`. API sketches are illustrative: names and signatures are settled
in the milestone that implements them and recorded there.

The goals, in order of priority when they conflict:

1. **Fault tolerance.** A broken shader, a missing asset, a failing feature, an outdated
   swapchain or a lost device degrades a frame; it never panics, aborts or hangs the engine.
2. **Speed.** Steady-state frames allocate nothing on the heap, CPU work runs in parallel on the
   engine's pool, nothing on the frame thread waits for the driver to compile or the disk to load.
3. **Extensibility.** Every technique — the base 3D and 2D paths included — is a *render feature*
   on one render graph, so advanced rendering is new features, not a fork of the base.
4. **The ecosystem's rules.** Pure Rust, no `unsafe`, no panics, typed errors, own no threads,
   layered crates, determinism, every property checked in CI (as pragma.core, pragma_rhi and
   pragma_ecs).

## 1. Place in the stack

```
engine / game             window, input, game loop, asset files, simulation
pragma_renderer_ecs       optional bridge: ECS components → scene commands     (M7)
pragma_renderer           facade: features `3d`, `2d`, `post`, `vfx`           <- this repository
  ├─ pragma_renderer_3d   scenes, views, culling, clustered forward+, PBR, shadows
  ├─ pragma_renderer_2d   sprites, batching, layers, 2D cameras
  ├─ pragma_renderer_post anti-aliasing, bloom
  ├─ pragma_renderer_vfx  particles, trails, distortion
  └─ pragma_renderer_core render graph, features, frame loop, GPU data, shaders, pipelines, assets
pragma_rhi (1.x)          devices, resources, pipelines, command recording on the frame graph
pragma_core (1.x)         thread pool, frame graph, async tasks
```

The renderer owns no threads (DECISIONS #2). The engine creates the `pragma_core` `ThreadPool`
and `Executor` and passes them in; culling and sorting run as `parallel_for` on that pool,
command recording as tasks of a `pragma_rhi` `CommandGraph` on it, shader compilation, asset
decoding and uploads on the executor's blocking pool.

The core crates know nothing of an ECS (DECISIONS #9): the scene is fed by plain data. The
optional `pragma_renderer_ecs` bridge (M7) is the only crate that depends on `pragma_ecs`.

## 2. Crates and layers

| Layer | Crate | Contents |
|---|---|---|
| 0 | `pragma_renderer_core` | `Renderer`, render graph, `RenderFeature`, blackboard, frame loop, transient pool, GPU data (uniform rings, mesh pool, allocators), shader library, pipeline cache, assets and asset commands, settings, profiling hooks (scope sink, counters), recording and replay, debug views |
| 1 | `pragma_renderer_3d` | scene, views and cameras, visibility, batching, occlusion culling, depth prepass and motion vectors, clustered lighting, PBR materials, shadows, sky and IBL, fog, reflection probes, SSAO, skinning and morph targets, LOD, impostors and instance groups, clustered decals, debug lines |
| 1 | `pragma_renderer_2d` | sprites, atlases, batching, sorting layers, 2D cameras, text quads, 2D lighting and shadows, the UI path (triangles + scissor, 9-slice, MSDF text) |
| 1 | `pragma_renderer_post` | temporal AA and upscaling (TAAU), bloom, the spatial upscaler, color grading and screen effects |
| 1 | `pragma_renderer_vfx` | effect assets, GPU and engine-simulated particles, ribbons and trails, distortion |
| 2 | `pragma_renderer` | facade: re-exports, prelude, features |
| 3 | `pragma_renderer_ecs` | the `pragma_ecs` bridge (M7) |

The layer-1 crates depend only on the core, never on each other: 2D composes with 3D and post
through blackboard slots of the core (§5). A third-party technique (a terrain, a GI solution, a
deferred path) is a crate at layer 1 of its own workspace, with exactly the access the built-in
features have. All crates share one version (lockstep); users depend on the facade.

## 3. The frame

```
 engine thread                          renderer (single owner, &mut self)
 ─────────────                          ─────────────────────────────────────────────────────────
 simulation writes SceneCommands  ──►  1. extract   apply commands to the CPU scene (O(changes))
                                        2. prepare   features: CPU → GPU data, uploads, pipelines polled
                                        3. visibility per view: cull → sort keys → batches   [pool]
                                        4. graph     reuse the compiled graph of this shape, or compile
                                        5. record    passes record in parallel (CommandGraph)  [pool]
                                        6. submit    one Device::submit, then present
                                        7. report    FrameReport: outcome, timings, counters, warnings
```

```rust
// Sketch (M1–M3).
let mut commands = SceneCommands::new();               // plain data, Send: filled anywhere
let cube = commands.spawn_mesh(MeshInstance { mesh, material, transform, ..Default::default() });
renderer.apply(commands)?;                              // 1. extract
let report = renderer.render(&pool, FrameInput { time, dt })?; // 2–7: time is an input
match report.outcome {
    FrameOutcome::Presented => {}
    FrameOutcome::Skipped(reason) => {}                 // resize, occluded, …: not an error
}
```

- **Single owner.** `Renderer` owns the `pragma_rhi::Device` and is driven by one thread, like
  the device (pragma_rhi DECISIONS #14). It is `Send`, so an engine may run `render` as a pool
  task. The device can come from the application (`Renderer::from_device`), and between frames
  `device_mut` lends it to other users such as a GPU solver (DECISIONS #70, §3.2).
- **Scene updates are commands** (DECISIONS #11). `SceneCommands` records spawn / update /
  despawn of mesh instances, lights, cameras, sprites as plain data; ids are reserved when the
  command is recorded (like `pragma_ecs` deferred ids), so the simulation keeps them at once.
  Because commands are the only way in, **pipelined rendering** is free: the simulation of frame
  N+1 fills a new `SceneCommands` while `render` draws frame N.
- **The CPU scene is the authority.** Persistent objects live in SoA tables in the renderer;
  their GPU copies are updated by dirty ranges only, so a static scene costs nothing to extract
  and its transforms are uploaded once. Transient per-frame things (debug lines, immediate
  sprites) go through per-frame lists that reuse their memory.
- **Assets arrive the same way** (DECISIONS #30): `add_mesh` / `add_texture` / `add_material`
  and their replacement are commands with reserved ids, so a loader thread creates meshes as
  freely as the simulation creates objects.
- **Frames in flight** come from `pragma_rhi` (`begin_frame`, `PerFrame`); everything the CPU
  writes per frame (uniform rings, instance lists) is a `PerFrame` resource.

### 3.1 Determinism contract (M1, DECISIONS #42)

A frame is a pure function of its inputs, so that it can be recorded, replayed and profiled
(§12a; profiling itself is the profiler plugin's, DECISIONS #52):

- **Inputs**: scene and asset commands, `RenderSettings` (#34), surface sizes, `FrameInput`
  (time, delta, frame index). The renderer never reads a clock to decide what to draw; random
  numbers come from seeds (effect instance id, frame index); the TAA jitter follows the frame index.
- **Measured decisions are recorded**: dynamic resolution's scale (#32), the shadow update
  budget's choices (#21), the exposure adaptation step (#22), the frame at which a pipeline or an
  asset became ready. Live they come from measurements; in a replay they come from the record.
- **Run-time events are recorded too**: frames skipped by surface errors, feature quarantines
  and retries, hot-reloaded shader and asset sources, the frame at which new settings took effect,
  probe and impostor capture scheduling.
- **Parallelism never changes results**: fixed chunking and ordered merges (§14), the graph's
  derived order (§4), `pragma_rhi`'s topological submission. On the GPU, work that orders data is
  order-stable — compaction by prefix sums (particles, occlusion culling), stable sorts, cluster
  lists in item order; atomics only for order-independent integer sums (histograms, counters).

### 3.2 Sharing the device (DECISIONS #70)

A physics component can simulate water, wind or smoke on the GPU and have a feature draw the
result without a readback. It does not know the renderer, nor the renderer it: the application
connects them, and the renderer holds the device.

| When | The application | What follows |
|---|---|---|
| Start | joins the `DeviceRequirements` of both, makes the device, calls `Renderer::from_device`; the solver creates its buffers through `device_mut` | |
| Each frame | lends `device_mut` to the solver, which submits its steps; pushes the buffers of two states and the time between them as commands; calls `render` | one queue: the frame's passes see the finished steps |
| A pass | the feature declares the buffers as `GraphBinding::ExternalBuffer` and interpolates | without buffers it draws an analytic surface |
| A buffer goes | calls `release_external_buffer`, then its owner destroys it | frames in flight keep the memory until they are done |
| `DeviceLost`, from `render` or from the solver | makes a device again, calls `recover_with_device`, lets the solver create everything again | `device_epoch` differs; features forget foreign handles in `init` |
| Replay | records the solver's inputs with `record_input` and steps it at the same boundaries | the contents of foreign buffers are not in the stream |

## 4. The render graph (M1)

A frame is a graph of passes over *virtual* resources:

```rust
// Sketch (M1).
fn build(&self, graph: &mut RenderGraphBuilder, view: &ViewDesc) -> Result<(), RenderError> {
    let depth = graph.create_texture("depth", TextureDesc::depth(view.extent));
    let color = graph.slot::<SceneColor>();                 // blackboard, §5
    graph.raster_pass("opaque", |pass| {
        let depth = pass.write_depth(depth);
        let color = pass.write_color(color, LoadOp::Clear(Color::BLACK));
        pass.read_buffer(graph.slot::<ClusterLights>()?);
        graph.set_slot::<SceneColor>(color);                // the new version
        Ok(move |ctx: &PassContext, rp: &mut RenderPass| { /* draws */ Ok(()) })
    })
}
```

- **Versioned resources.** Every write produces a new version of a resource; a pass names the
  exact versions it reads and writes. Writing a version that has already been superseded is a
  build error (`RenderGraphError::StaleVersion`), so two writers can never race, and the order of
  passes follows from the data: read-after-write, write-after-read and write-after-write edges are
  derived, not declared. Independent passes keep registration order: the result is deterministic.
- **Compiled once per shape** (DECISIONS #12). The *shape* is the set of enabled features, their
  passes and resource declarations, the view slots and the settings that change passes. Compiling
  validates the graph (cycles, reads of never-written resources, usage conflicts inside a pass
  such as sampling an attachment), culls passes whose outputs nobody consumes (unless marked as
  having side effects), computes resource lifetimes and assigns physical resources, and turns the
  passes into a `pragma_rhi::CommandGraph` with `after` edges. The renderer compares declarations against eight recent
  shapes (#59). A hit reuses the compiled schedule and resource lifetimes. Features still
  declare passes each frame to refresh closures, bindings and physical assignments.
- **Parallel recording.** Independent passes can record concurrently on the pool (a `CommandEncoder` is plain
  data); the `CommandGraph` returns the buffers in topological order, which is the submission
  order. Barriers and layout transitions are the RHI's job; the graph checks what the RHI would
  reject at submission earlier and with a pass name.
- **Transient resources.** A virtual texture or buffer created in the graph gets a physical one
  from a pool keyed by descriptor; virtual resources whose lifetimes (in topological order) do
  not overlap share one physical resource (greedy interval assignment). The GPU executes
  submissions in order, so a physical resource is also reused across frames without per-frame
  copies. Physical resources unused for N frames are destroyed through the RHI's deferred
  destruction; a resize changes the shape and reassigns.
- **Imported and history resources.** The swapchain texture, render-to-texture targets and
  *history* resources (last frame's color, depth, luminance) are imported. History resources are
  part of the design from M1 so that temporal techniques (TAA, auto-exposure, temporal upscaling)
  are features, not rewrites.
- **Pass kinds:** raster, compute, transfer. Every pass carries a queue hint (`Graphics` today);
  async compute fits the same graph if the RHI gets it (§13).
- **Debugging.** The compiled graph exports to DOT and Mermaid (as `pragma_core`'s frame graph
  does) with physical resource assignment and culled passes.

## 5. Render features and the blackboard (M1)

The extension point (DECISIONS #13):

```rust
// Sketch (M1).
pub trait RenderFeature: Send + 'static {
    fn name(&self) -> &'static str;
    /// `Essential` failures fail the frame; `Optional` ones quarantine the feature.
    fn criticality(&self) -> Criticality;
    /// Shaders, layouts, pipelines, persistent GPU data. Called again after a device loss.
    fn init(&mut self, cx: &mut InitContext<'_>) -> Result<(), RenderError>;
    /// Per frame: CPU → GPU data of this feature, pipeline and asset polling.
    fn prepare(&mut self, cx: &mut PrepareContext<'_>) -> Result<(), RenderError>;
    /// Passes of one view that must stand before, between or in those of the scene: `Depth`, `Lighting`,
    /// `Opaque`, each for all features before the next. Nothing by default (M3d, DECISIONS #97).
    fn build_stage(&self, stage: BuildStage, graph: &mut RenderGraphBuilder, view: &ViewDesc)
        -> Result<(), RenderError> { Ok(()) }
    /// The passes of one view, after all stages. Refreshes frame-specific callbacks on cache hits.
    fn build(&self, graph: &mut RenderGraphBuilder, view: &ViewDesc) -> Result<(), RenderError>;
    /// The overlay stage of one surface, after all of its views: `Output` at native resolution
    /// (the UI path, overlay sprites). Nothing by default (R2, DECISIONS #56).
    fn build_overlay(&self, graph: &mut RenderGraphBuilder, target: &OverlayTarget)
        -> Result<(), RenderError> { Ok(()) }
}
```

- **Features are trait objects** in an ordered list given to the renderer: the set is open
  (third-party features are the point), and they are called a few times per frame, so dynamic
  dispatch costs nothing measurable. Per-draw work never goes through the trait.
- **The blackboard** connects features without making them depend on each other: typed slots
  (`SceneColor`, `SceneDepth`, `SceneNormals`, `SceneMotion`, `ClusterLights`, `ShadowMaps`,
  `Output`, …) hold the current version of a virtual resource. The 3D opaque feature writes
  `SceneColor`; 2D world sprites write it after; post reads it and writes `Output`. A deferred or
  visibility-buffer feature added later replaces the forward feature by writing the same slots, and
  everything downstream keeps working.
- **Fallback slots.** A slot has a fallback (a 1×1 texture of a neutral value, an empty buffer).
  When an optional feature is quarantined (§12), its slots fall back and the graph of the new
  shape compiles without it: losing SSAO leaves a picture without SSAO, not a black screen.
- **Asking for a slot.** A feature that reads a slot which is not made in every view, as the depth
  prepass, says so in `prepare` with `ask::<SceneDepth>(view)`; whoever makes it looks with
  `graph.asked` (DECISIONS #97).
- **Raw access.** A pass closure records with the `pragma_rhi` encoder directly; features can
  create their own RHI resources through their context. The renderer re-exports `pragma_rhi` so
  that features use exactly its version (DECISIONS #2).

## 6. 3D (`pragma_renderer_3d`; M3, M5)

Extension points (M3d, DECISIONS #96 to #106; guide: [`extensions.md`](extensions.md)). A crate can add to the 3D
path without a fork, and one that adds nothing pays nothing:

| Point | Type | Where in the frame |
|---|---|---|
| Light for each pixel: GI, reflections, occlusion, sun shadow | `LightingInput` | written in `Lighting`, read by the lit shaders in `Opaque` |
| Shapes that are no meshes | `SceneGeometry`, `GeometryFeature` | `Depth` and `Opaque`, after the scene's passes |
| Another look for meshes | `MaterialType`, `MaterialShading` | the scene's own passes and batches |
| What the scene has | `SceneData`, `VisibleObjects`, `SceneLayouts` | `prepare` after `Scene3d`, all passes, compute too |

Culling, lists, fades, picks, debug views and recovery stay with `Scene3d` and work for all of them.

### 6.1 Scene and views

- **Objects:** mesh instances (mesh, material, transform, bounds, flags: shadow caster, receiver,
  static — static casters are cached in shadows, §6.5), lights (directional, point, spot), cameras,
  reflection/environment settings. SoA tables keyed by generational ids; world bounds are recomputed
  on transform change only.
- **Lights are data, all of them dynamic.** There is no baking: a light is spawned, moved,
  recolored or removed by a scene command at any frame, and lighting and shadows follow in that
  frame. A light has a color, an intensity in **physical units** (directional: lux; point and
  spot: lumens; DECISIONS #22), a range, cone angles for spots, and `shadows`: whether they cast some, and for lamps
  how much that matters; everything else — which lights get shadows, at what resolution, how often
  they are redrawn — is the renderer's job (DECISIONS #21).
- **Large worlds** (DECISIONS #29, #73): every positioned object — mesh instances, lights,
  decals, probes, cameras, effect emitters — has an `f64` position; an instance group has an
  `f64` origin and `f32` local transforms; GPU particles live in emitter-local space. Depth is
  **reversed-Z** `Depth32Float` with an **infinite far plane**.
  - **Cells.** The renderer puts every object into a cell of 1024 m and uploads its `f32` transform
    inside that cell once. Per view a table holds each cell relative to the camera, computed in
    `f64`: a moving camera rewrites the table only.
  - **Spatial frames.** A program may add moving, rotating and nested coordinate systems (a ship, a
    planet) with `add_spatial_frame` and place objects and cameras in them. Each frame has its own
    cells. Moving a frame rewrites the tables, not its contents.
  - Everything a shader sees after `object_position` is camera-relative and world-oriented.
- **Views** are first-class: a camera on a surface, a render-to-texture camera, a shadow cascade
  and a split-screen half are all views (`ViewDesc`: matrices, viewport, target, render layers).
  Multiple windows are multiple surfaces, each with its views.

### 6.2 Visibility and batching

- **Draw distance and LOD** (DECISIONS #31): an object's draw distance (and the view's maximum)
  is tested first; a mesh with levels (`MeshData::with_lods`, made by the caller, #92) gets a level per view
  by projected size, with hysteresis (#93). Each level in use is one draw of the batch (#94). For a quarter
  of a second both levels are drawn, each pixel by exactly one of them, with shader variants for those
  objects only (#95). Shadow views pick their own levels. The last
  level may be an **impostor** (`MeshData::with_impostor`, DECISIONS #48, #205): pictures of the coarsest mesh from an
  octahedral grid of 8 by 8 directions with height, color, normal and what else the material says, taken at run time
  under a budget (`ImpostorSettings`) and drawn as one lit quad. It is a level like the others in all lists, so shadows,
  picks, motion and the cross-fade are theirs.
- **Small objects** (DECISIONS #46): an object whose projected bounding sphere is below
  `min_screen_size` pixels is culled, with hysteresis and a per-object `always_draw` opt-out
  (DECISIONS #80).
- **Instance groups** (DECISIONS #33, #203): one mesh and material at many places
  (foliage, rocks, props). An instance has a slot among the resident objects as every object has. A group sorts its own
  into tiles, cells halved until some 1,024 are in one; views cull tiles, then the instances
  of visible tiles in parallel, with LOD per instance.
- **Culling** (DECISIONS #78): coarse to fine. Render layers (a mask per object and per view) come
  first, then spatial frames, then their cells of 1024 m, then the objects in the cells that a
  plane cuts. A cell inside all planes needs no object tests. Each cell has two groups, one for
  objects over 512 m, so that they do not widen the bounds of the others. Bounds are boxes in the
  frame's axes relative to the cell, padded for `f32`, in blocks of 16 (structure of arrays), and
  are written when an object changes. Skinned objects have the box of their current palette.
  Large contents are tested on the pool, views side by side or the blocks of one view in fixed
  chunks, each result in its own place, so the result does not depend on the number of workers
  (DECISIONS #83). `ViewVolume` takes any view and projection.
- **Lists per view** (DECISIONS #79): the order is batch, then coarse distance of the group,
  front to back, then group. Groups are sorted and a counting sort by batch writes the list, so no
  object is sorted. A view whose camera, content and frames did not change keeps its result, and
  one that sees the same objects in the same order keeps its list. Transparent objects (M4) sort
  back to front by a `u64` key each.
  A group moves in the order only when it is more than one coarse step off.
- **Who sees what** (DECISIONS #81): `VisibleObjects` in the frame table has the visible instances
  and counts of every view, for features, passes and the engine.
- **Batching**: objects with the same pipeline, texture set and mesh become one instanced
  `draw_indexed` in a view; instance data is an index list into the resident object buffer (§9), in
  the per-frame ring. From M6 the opaque batches draw indirectly with instance lists compacted by
  GPU occlusion culling (§6.11); fully GPU-driven culling (§13) fills the same layout.

### 6.3 Lighting: clustered forward+ (DECISIONS #10)

1. **Depth prepass** (opaque and alpha-tested): early-z for the expensive shading pass. Today it
   runs in views that point or spot lights reach, or by a setting in all or none, and writes depth
   alone (DECISIONS #89, #90). When a feature asks for `SceneNormals`, a second target gets the
   normals of the meshes (SSAO #40, later SSR and contact shadows; DECISIONS #174). The motion
   of `SceneMotion` is made after the scene (#184). Object ids stay in the opaque pass (#89), but for views smoothed over time (#186). With
   MSAA there is a prepass with one sample for whoever reads it before the light (#133), so normals and
   depth need no resolve; ids are from sample 0 (DECISIONS #36).
2. **Cluster build** (CPU, DECISIONS #87): the view frustum is split into froxels (16 × 9 × 24 by
   default, exponential depth slices up to `cluster_far` or the farthest reach of a light in view,
   since the projection itself has no far plane; DECISIONS #29); they are made again only when the
   projection or that range changes.
3. **Light assignment** (CPU, DECISIONS #87): the lights that a view may see (by their influence
   radius, where a windowed falloff reaches zero; DECISIONS #46) are tested against the clusters,
   giving a per-cluster offset and count into one index list over one clustered-items buffer, the
   object buffer (DECISIONS #17, #86), which decals and reflection probes join. A cluster has a
   cap; it keeps the strongest lights, and the others are counted and reported. A view that no
   light reaches skips all of it. Directional lights are global.
4. **Opaque forward pass**: metallic-roughness PBR (GGX, Smith-correlated visibility, Schlick
   Fresnel; the glTF material model), lights, decals and reflection probes from the fragment's
   cluster, shadows, image-based ambient attenuated by SSAO, height fog; MSAA 4× with resolve when
   it is the anti-aliasing mode (it never combines with TAA, DECISIONS #49); output to the HDR
   `SceneColor` (`Rgba16Float`).
5. **Sky / background**, then **transparent** pass (`BuildStage::Transparent`; the farthest first, same lighting, one sample;
   DECISIONS #169), then 2D world sprites and post.

Forward+ was chosen for the base because it works on weak GPUs, supports MSAA and
transparency with the same shading, and scales to hundreds of lights; deferred and visibility
buffer paths can be added later as features writing the same slots (§13).

### 6.4 Materials

A material is a *material type* (Slang template + parameter layout + render state: opaque,
alpha-tested, transparent, double-sided, unlit) and a *material instance* (parameter values +
textures). Built-in types: `Pbr`, `Unlit`. Instances of one type store their parameters in one
storage buffer, and an object's record holds the index of its material there. A bind group (group 2)
belongs to a **texture set**: materials with the same textures share it, and their objects are
drawn together (DECISIONS #75).

**Custom types** (M3d, DECISIONS #100, #101) are a Slang struct with one function, `shade`, and
`Scene3d::add_material_type`. A material gets a type and eight rows of parameters with `set_material_shading`; the
rows live in a slot of the resident objects. Pipelines are registered cold and compiled by `prewarm`; until they are
there, the objects are drawn with the built-in shader. Two-sided is a property of the type. Moved vertices are not possible yet.

**Alpha** (M5a, DECISIONS #169). `MaterialDesc::alpha` is `Opaque`, `Mask` or `Blend`, for the built-in material and all types. Masked objects are in every pass that opaque ones
are in, with shaders of their own that discard; blended ones only in the transparent pass, which reads depth and has light, fog and
shadows like the rest.

**Maps** (M3f, DECISIONS #115 to #121). `MaterialDesc` has the textures of glTF 2.0: base color, normal, metallic
and roughness (B and G), occlusion (R, for the ambient light only) and emission, each times its number, with one sampler for all of
them. A type `with_maps` gets the same and two textures of its own.

- **A second shader**, `pragma::lit_maps`, has them. A material without maps has the shader, pipelines and bind group of
  before. With maps, bits in the material say which it has, and the shader reads only those; there is no variant for each
  combination. Its pipelines are made in the frame that first draws such a material, or before by `prewarm`.
- **Tangents** come from the vertices if the mesh has them, else from the derivatives of place and coordinates in each pixel.
  Both give the same normals for mirrored coordinates, skins, any scale and spatial frames.
- **Far away** the mean of several normals is shorter than 1, and what is missing makes the surface rougher, so highlights
  neither sparkle nor become mirrors. That needs the third channel of a normal map; two channels are enough for the normal itself.
- **What is missing** or has a format that a slot cannot use is neutral, with a warning in each frame.

**Materials at run time** (DECISIONS #122 to #125). A type is also added, replaced and removed after the renderer is
made, by commands: from Slang source with the `hot-reload` feature or from SPIR-V without it. A shipped game holds
SPIR-V only. A graph of nodes in the editor generates Slang and uses this same interface; the renderer does not know graphs.

- **Two versions at most:** the one that draws, and the newest, which takes over as a whole when all its pipelines are there. If it
  fails, the old one stays. A replacement drops what is on its way.
- **Compiled is what is used:** the vertex layouts of the type's objects and the passes that views have had lately. What is missing is drawn as built in,
  in the prepass and the color pass alike; only lamps are left out until their pipelines are there.
- **Run-time pipelines** stand next to the registry in the core, with ids that go stale, shared by equal shader and recipe, and destroyed with their
  last user once no frame on the GPU needs them. A frame starts at most four pipelines; `slangc`, the check of a module (#229) and the driver
  work on the executor.
- **Which version draws** depends on when a compilation ends, so a recording has these moments and a replay waits for them.

### 6.4a PBR quality tiers (DECISIONS #19)

One shading model (metallic-roughness, energy-consistent) at three levels of approximation,
selected by shader defs (§10), never by different material data:

| Tier | Direct light | Ambient / environment | Material extensions | Milestone |
|---|---|---|---|---|
| `Low` | GGX distribution times a line of the roughness, no visibility or Fresnel term (DECISIONS #136); a lower per-cluster light cap | two colors, from the sky or from the surroundings (#172); no cube map | ignored (the base layer is shaded) | M3 |
| `Medium` (default) | GGX, height-correlated Smith visibility, Schlick Fresnel | harmonics and split-sum reflections of the surroundings where the program sets them (#172, §6.6a); else two colors of the sky | ignored | M3, M5 |
| `High` (#198) | as `Medium`, plus the light that goes from bump to bump, from the table of the split sum | as `Medium`, plus specular occlusion; only with surroundings or probes, else it is `Medium` | clearcoat, anisotropy, sheen — compiled only into materials that use them | M5 |

- **The tier changes shading, never data.** A material instance has the same parameters and
  textures on every tier; extensions a tier does not evaluate fall back to the base layer. One
  set of assets runs on every machine, and `Low` is an approximation of the same look, not a
  different one (no Blinn-Phong path).
- **Per view, with a renderer default.** The 3D feature's settings (DECISIONS #34) set the default;
  a view may override it (a reflection probe or a minimap view on `Low` while the main camera is on
  `High`).
- **Switching never stalls.** The tier is part of the pipeline key and the graph shape: a change
  requests the new variants in the background (§10) and keeps drawing with the old ones until
  they are ready; `prewarm` can compile a tier ahead, behind a loading screen.
- **Cost model.** Per-pixel arithmetic grows from `Low` to `High`, but on most hardware the
  frame's PBR cost is dominated by texture bandwidth (packed channels, compressed formats, §11)
  and by light counts (clusters, §6.3), which no tier changes. The tiers are benchmarked
  (null backend: variant counts and compile times) and covered by golden images per tier (M8).

**What there is since M3h** (DECISIONS #128, #129, #135, #136): `PbrTier::Low` and `Medium`. `Medium` is the shading of before,
with the ambient light of before, until the program sets `Environment::surroundings` (§6.6a). `Low` differs only in what lights do. A tier with a number of
samples is a **mode**, four in all. The default mode has registered pipelines. The others get theirs while the program runs,
only for what is drawn, on the threads of `Scene3d::with_executor`; until they are there the view is drawn in the nearest mode that is.
`PbrSettings::prepare` has them made on a loading screen, `QualityStates` says how far they are.

**`High` since M5e** (DECISIONS #198) has no mode of its own: it draws the passes of `Medium` with other shaders in the opaque and the transparent pass. Those are made when an object is first seen with
them, one in a frame, and until then the object is drawn as in `Medium`.

### 6.5 Shadows (M5a, DECISIONS #20, #21, #47, #170, #171)

- **One atlas** for all lights: a square depth texture, 4096 by default, divided by a buddy allocator into square tiles from 128 texels up. The
  passes that fill it belong to no view (`RenderFeature::build_frame`), so every camera and every split screen reads the same maps of the lamps.
- **Sun:** up to four cascades for each camera with a perspective, one for a flat one. A cascade is a sphere around its part of the view: its size does not
  change when the camera turns, and its place moves by whole texels. Shaders take the first cascade that has the point and blend over the last tenth of it.
- **Spot and point lights:** a spot light has one tile up to about 57 degrees from its middle, a point light and a wider spot light six, one for each side of a
  cube, each a few texels wider than 90 degrees so that the filter never reads across a border.
- **Filter:** four bilinear comparisons for `Medium`, a tent over 3 by 3 texels; one for `Low`. The point is moved along its normal and a little
  towards the light, by numbers of texels, so the same settings are right for all lights and all sizes. Reversed depth, `f32`.
- **Casters** are culled for each tile by the same code and at the same time as those of the cameras, with levels of detail by their size in the tile, and drawn in the same
  batches with a shader that has only positions; materials with holes also read their alpha. Transparent ones cast nothing. Sides without a caster have no tile.
- **What it costs without shadows:** nothing. Lights ask for them (`shadows`, off by default). A view with shadows is drawn with variants of the shaders of their own
  (`SHADOWS`), only for objects that receive them.
- `wide_lamps` reads four texels more at the edges of a shadow close to its lamp, after the usual four (#235, #238).
- `soft_sun`, off, makes the shadows of the sun softer with the distance of their casters, for views with `Temporal` above the tier `Low`. A pass `3d soft sun` over depth and normals draws them before the opaque pass, which reads them as the lighting input for the sun and gets a table without cascades (#240).

#### Budget and caches (DECISIONS #21, #47, #171)

1. **Which lamps:** the 64 that give the most light at the place nearest to a camera, less for those that are small on the screen, times the number in `shadows`. One that has a shadow keeps it until
   another gives 1.25 times as much. Shadows come and go over `ShadowSettings::fade`; a lamp that comes into view has its own at once.
2. **How large:** by the size of the light on the screen, in powers of two. When not all have room, the lamps, not the cascades, get at most a half, a quarter and so on; larger again when a
   quarter of the atlas would stay free. A tile that changes its size is drawn in its new place first.
3. **When:** a tile is drawn when what it shows is another picture than the one that is there: another place of the light, another caster, a pose, other holes of its material. A list
   that is the same is not looked at again.
4. **How many:** `max_views_per_frame`, 16 by default. The order is the weight of the light times the frames that it waits, so none waits forever. What waits shows what it had,
   together with the matrix that it was drawn with.
5. **Still things**: `MeshInstance::is_static`, and what did not change for 30 frames, longer for what moves now and then (#223). When a tile is drawn again and its still casters are the
   same as before, they go into a second texture, at the same place. From then on the tile begins as a copy of it, and only what moves is drawn. The copy is of the blocks, 16 by 16 in a tile, that something moves in or did the last time. Where that was of use the last time, a tile that shows
   something else gets its still part into that texture at once. A cascade that moves on takes its still part along: a copy at the new place, with only the new blocks drawn (#225). A lamp that only turns has no new view (#226). The texture comes only while memory is to spare (#233), beside what other programs have of the card (#236); without it tiles are drawn whole.

`FrameCounters::shadows` has lights, tiles, those drawn, postponed and begun from the cache, draws and instances. `DebugView::Shadows` shows the cascades in colors, `DebugView::ShadowAtlas` the atlas.

### 6.6 Also in the 3D base

Image-based lighting from an image of the program or from the sky (§6.6a), later from the dynamic sky (§6.7); skinned meshes (joint
matrices from the engine, skinning in the vertex shader; the previous frame's joints are kept
for motion vectors); morph targets (sparse deltas, weights
per instance, applied before skinning in a compute pass into pages of vertices that instances have for themselves,
DECISIONS #41, #204); debug lines, boxes and spheres as an
immediate per-frame list (M3).

#### Current-pose skinning

Decision #58 brings the current pose forward for Choreia. The engine keeps
the glTF slot order. For each slot it multiplies the joint model matrix by
the inverse bind. The resulting affine map takes a bind vertex into actor
space. Root motion moves the actor through `MeshInstance::transform` once.
Camera-relative translation stays in the existing large-world path.

`MeshData::with_skin` appends four unsigned indices and four float weights
to the 32-byte vertex at upload. All lanes must be in range, even at zero
weight. The mesh records the highest slot plus one. Static vertices stay
32 bytes. Mesh bounds describe the bind pose.

`set_joint_palette` records a complete replacement for one instance. Extraction
applies these updates after ordinary scene commands. The last update wins.
The palette survives a transform or mesh update and goes away on despawn.
A missing or short palette skips the instance and produces a frame warning.
Supply a valid palette to resume drawing.

Palettes are in the per-frame ring, one contiguous run of 64-byte matrices per instance, limited
to the prefix the mesh needs and shared by all views. The object's record holds the place of the
first; zero selects static geometry in the wireframe pass.

The vertex shader blends four affine maps. It transforms the normal by the
inverse transpose of the blended linear part before applying the instance
normal matrix. For an absolute determinant at or below 1e-12 it keeps the
bind normal. Wireframe pulls the same positions and influences by corner.
Morph targets write the vertices before; joints then work on those.

#### Morph targets (DECISIONS #204)

`MeshData::with_morphs` keeps for each vertex the targets that move it, in one storage buffer (`GpuMorphs`). An instance
with weights that a view or a shadow has in a frame gets a region of vertices in the wide layout and a batch of its own,
which draws from there. The pass `morphs` stands before all others and writes only instances whose weights changed. While
a view is smoothed over time the vertices of the frame before are kept as well, and the motion pass reads them. The box of
the instance grows by the reach of its weights. Without weights nothing of this exists and nothing is written.

### 6.6a Light of the surroundings (M5b, DECISIONS #172, #173)

`Environment::surroundings` says what is around a scene: nothing (as before), its `Sky`, or an equirectangular image with a turn and the nits of its 1.

```text
Sky, sun on the ground ─┐
                        ├─ cube map, size² ─ halved down to 16² ─┬─ nine harmonics ─ uniform buffer
image ──────────────────┘                                        └─ GGX for each level ─ reflections, down to 4²
```

- **When:** in one compute pass, in the frame in which something that it is made of changed: a color, the image, its turn, the sun if there is a color of the ground, or the settings. In all other frames it costs
  nothing. What changes little by little, as with a sun that moves, is made over several frames (§6.7). While an image is on its way the scene has the light of the sky. Without memory for the maps too, with a warning, and the device is asked again every 30 frames.
- **Only the first step knows the source.** The dynamic sky (§6.7) and local probes (§6.9) put another one before the same rest.
- **`Medium`**: diffuse light from the harmonics; reflections from the level of the roughness, times two numbers of a table for reflectance and roughness (split-sum) that has the height-correlated visibility of the lamps.
  The table is made once for each device.
- **`Low`**: two colors, of the light around a normal straight up and straight down, and the shader of before. No cube map.
- **The lit shaders with it are variants**, `SURROUNDINGS`, with shadows and lighting inputs in them. A program that sets no surroundings makes none of them, no maps and no table.
- **Light of the ground:** `Environment::ground`, a color. The lower half of what lights surfaces is then that color times what falls on a flat ground: the upper half of the surroundings and the sun. The picture of the
  background stays. It works without surroundings too, there with the two colors of the sky.
- **The background** is the image where a camera shows the sky.

### 6.7 The sky of an atmosphere (M5c, DECISIONS #23, #177, #179)

`Environment::atmosphere` says what the air of the planet is made of. Everything that is outdoors follows from it and from the direction of the sun.

```text
air, color of the ground ── light left from space 256×64 ── light scattered often 32×32 ─┐
sun, height of the camera ───────────────────────────────────────────────────────────────┴─ sky 192×108 ─┬─ background, with the sun
                                                                                                         └─ surroundings (§6.6a)
on the CPU: the sun as it arrives, two colors of the sky, the air around the camera ── scene uniform and lights
```

- **The directional light is the sun above the air.** The CPU works out what arrives and gives that to the lights: white at noon, red and dim in the evening, none at night. No shader has to know.
- **The two colors of the built-in sky** are fitted to it on the CPU, about 0.2 ms in a frame in which the sun moved. `Low`, types without variants and the first frames read them.
- **Tables are made when what they depend on changed**: the first two with the air, the third with the sun or the height of the camera, in steps. In all other frames the sky is one fetch for each pixel of the background.
- **Surroundings in parts:** if they change by less than a quarter, new maps are made beside the old in 8 frames and then blended in over 16; then the next round begins. A jump is made at once, and what has stood still for
  30 frames ends as if made at once. It counts frames, so a replay shows the same.
- An image stays the alternative for indoor levels and painted skies. Clouds (C5) come between the table and those that read it.

**The night (M5d2, DECISIONS #192 to #196):** `Environment::night`, off by default. Without it nothing here is there.

```text
place and time ── Heavens ─┬─ Sun ── tables as above ──────────────┬─ background: both tables, Milky Way, discs
                           ├─ Moon, by its phase ── a second sky ──┴─ one image of the whole sky ── surroundings
                           └─ turn of the stars ── points in the pass "stars"
on the CPU: what arrives of Sun and Moon; the brighter one is the directional light
```

- A program may leave out `Heavens` and set directions by hand: other planets, or a moon that stands where it looks best.
- Stars are added in a pass of their own, before what is transparent; how many is found from the light of the sky, so none by day.
- The generated stars and Milky Way are there for whoever has no data. Real data is a file that a program gives.

**Limit until GI (§13):** indirect light comes from the environment only. In the base, local
reflection probes with their own ambient (§6.9), SSAO (§6.10) and specular occlusion (the `High`
tier) keep interiors from looking lit by the open sky; probe-based GI is what closes the gap.
Emissive materials glow but light nothing around them.

### 6.8 Fog (M3 height fog, M5 aerial perspective; DECISIONS #38)

Exponential height fog (density, height falloff, color, start distance) evaluated analytically in
the forward pass — opaque, transparent, world sprites and particles alike — and on the sky.

**Built (M3e, DECISIONS #114):** `Environment::fog`, for lit surfaces, material types, scene geometry that calls
`fogged`, the sky and clear colors. The CPU gives the shaders the logarithm of the density at the camera, worked out in
`f64` in the fog's own spatial frame, so it is exact at any distance from the origin and on a planet. It is one uniform
branch when it is off. Debug views, lines, the grid and outlines have none.

**Air (M5c, DECISIONS #178):** with an atmosphere (§6.7), `fogged` also has the light that the air scatters into the way to a surface and what it takes, before the fog: a formula by the height of both ends and the angle to the
sun, with the light around the camera. Volumetric
fog with light shafts is an optional feature on the cluster grid, planned for M6c.

### 6.9 Local reflection probes (M5e, DECISIONS #39, #199)

A `ReflectionProbe` is a box that the game places. Surfaces in it mirror what the probe caught, with parallax correction, and get their ambient light from its harmonics; at the border of the
box, and between two of them, the light goes over smoothly. Outside of every probe the light is that of the surroundings.

```text
frame 1 … 6      frame 7                     from frame 8                          then
a side each ──── levels, nine harmonics ──── blur of each roughness, in rows ────  fades in (0.5 s)
one view more    one compute pass            one compute pass                      nothing until it is caught again
```

- **One probe at a time**, the nearest without a map first, then those that changed, then those whose time has come. The spare cube takes the new picture, so the old one is seen until the new one is whole.
- **Kept** in one array of cube maps, `Rgba16Float`, with levels down to 4², and one uniform buffer of harmonics. `ProbeSettings` has the side, the number and the memory.
- **Found** through the clusters (§6.3): the numbers of the probes stand behind those of the lights of a cluster. A view without lights and probes skips both.
- **It sees** meshes, opaque and transparent, in all lights with shadows, the sky, air and fog. **It does not see** the disks of Sun and Moon and the stars, other probes, sprites and what features of others draw at the end, nor what is not loaded after 120 frames. What moves
  is where it was; a light that changes is followed only by a probe with `Every`.
- **`Low`** has none. A material type without the variants for probes has the light of the surroundings.
- **The device** needs arrays of cube maps and more bindings than WebGPU guarantees (§9). Without, probes are off with a warning and all else is drawn as before.

### 6.9a Patterns of spot lights (M5e, DECISIONS #200)

`SpotLight::pattern` is a texture along the cone. A compute pass brings it into a layer of one array, one texture in a frame and again when it changes; the shader multiplies the light with it. Nothing of it is there without a
light that has one.

### 6.10 Ambient occlusion (M5, DECISIONS #40)

GTAO at half resolution from depth and `SceneNormals`, bilateral upsampling and blur, no
temporal dependency; it attenuates ambient and environment light only. A quality setting with
an *off* level.

**Built (M5b, DECISIONS #174):** a feature of its own, `AmbientOcclusion`, for programs that list it, and off without `AmbientOcclusionSettings`. Three raster passes in `BuildStage::Lighting`: horizons at half resolution, a blur over 4 by 4 pixels
that stops at edges, and the way back to full resolution. It writes `LightingInput::AmbientOcclusion`, as an extension would. Reflections are darkened by less than diffuse light where a surface is smooth and is
looked at from the front, by a formula of the roughness and the angle. Off, it asks for no depth, no normals and draws nothing.

### 6.11 Occlusion culling (M6, DECISIONS #50)

Two-phase GPU occlusion culling on top of the CPU's batches: each opaque batch draws indirectly
(`pragma_rhi` indirect draws, DECISIONS #28), its instance list compacted on the GPU by prefix sums.

1. **Phase 1**: the depth prepass draws the instances visible last frame (a per-instance bit in a
   history buffer).
2. **HiZ**: a depth pyramid from that depth (reversed-Z: the minimum per texel; with MSAA, the
   farthest sample).
3. **Phase 2**: the remaining instances are tested against the pyramid; the newly visible ones are
   drawn, the bits updated. Nothing pops in: an object that becomes visible is drawn that frame.

Later passes and transparent draws use the final result; instance groups are tested per
instance; shadow views are not occlusion-culled in the base. A setting, off at `Low`. The CPU
draw stream (and the capture hash) does not depend on occlusion results.

## 7. 2D (`pragma_renderer_2d`; M4)

Built in M4a to M4c (DECISIONS #144 to #168), the feature `Scene2d`:

- **Sprites**: textured quads (position, rotation, scale, pivot, rectangle in texels, color, layer, z) from
  persistent objects or an immediate per-frame list; both share one order. They lie in the xy plane of a
  spatial frame at the height z, so a 3D camera sees the same sprite at the same place. Atlases are
  textures with numbered and named rectangles; the shader keeps every tap inside of them.
- **Order**: `(layer, z or y-sort, order of spawning)`, the same in every view. A draw is a run of
  neighbours with the same texture, filter and pipeline; nothing is moved to make a run longer.
- **Data**: a record of 64 bytes for each sprite in a resident buffer, corrected where it changed, and for
  each view a list of 8 bytes for each sprite it sees, as the stream of instances. The list stays while
  nothing the view sees changes: still sprites cost nothing. Lists are made in chunks on the pool; a
  sprite that covers a whole 2D view begins its list.
- **2D cameras** are views with an orthographic projection. Pixel-perfect mode draws at the size of
  the picture and brings it to the view by a whole number, with bars or cut.
- **Composition**: a layer is either *world* (drawn into `SceneColor` after the opaque scene, in nits,
  optionally depth-tested, tonemapped with the scene) or *overlay* (drawn into `Output` in display space).
  Overlay layers have views of their own (`ViewDesc::with_overlay`) which come after all views with a scene;
  the UI is on top. A program without `Scene3d` in its list has 2D alone.
- **Other kinds of items** (M4b, DECISIONS #156 to #161): a `Drawable` is a sprite, a tile map, a 9-slice, a
  text or a shape. All of them share the order, the lists, layers, cameras and picks above; each has a shader
  of its own, and a run ends where the kind changes. What a kind has beyond a sprite lies in a second
  resident buffer that the record names.
  - *Tile maps*: 2 bytes for each tile in a resident buffer, one quad for each visible part of 32 by 32; the
    pixel shader finds the tile. A changed tile sends 64 bytes. Animated tiles are a small table.
  - *9-slice*: one quad, borders in texels, edges stretched or repeated.
  - *Text*: glyphs from an atlas that the program brings, as coverage, distances (MSDF) or pictures; outline
    and shadow from the distance. Fonts, shaping and layout are out of scope.
  - *Shapes*: circle, ring, rectangle, line, arc, pie, triangle from their exact distance.
- **Pipelines** of all kinds are registered for `Renderer::prewarm`.
- **With the quality modes**: sprites come after the samples are resolved and at the view's full size.

Still to come:

- **Sprite materials** (DECISIONS #153): a run already ends where the pipeline changes.

### 7.1 2D lighting (M4c, DECISIONS #24, #162 to #168)

- **Lights**: `Light2d::{Global, Directional, Point, Spot}`, through `SceneCommands` like 3D lights. Intensities are
  relative, not physical units: in a light of 1 a surface shows its color as it is. Lamps have a height above the
  plane, so normal maps give relief.
- **Tiled forward shading**: the clusters of 3D (`pragma_renderer_core::clusters`, §6.3) with one slice assign the lamps
  to the tiles of a view on the CPU. The pixel shader goes through the lamps of its tile. Blended sprites are lit
  like opaque ones.
- **When a layer is lit**: when there is a light that the camera has and that is for the layer (`light_layers` on both). Else
  it is drawn by the shaders without light, unchanged. Overlay layers never are lit.
- **What light does**: sprites, 9-slices and tile maps have a normal map, emission and an emission map; text and shapes are
  flat. `Additive` and `Multiply` and what is `unlit` stay as they are.
- **In 3D views** a world layer with `scene_lights` gets the sun, the sky and the lamps of the 3D scene per pixel,
  diffuse, on the side that is seen. `Scene3d` publishes them in view space as `SceneLights` when somebody asks.
- **Data**: a header, the lights and the lists lie in the ring that the shaders read already; no further storage buffer.
- **Pixel art**: in pixel-perfect mode a pixel of the picture has one light, and lamps move by whole pixels.
- **Room for shadows** (§7.2): each lamp has a free number, and one function says how much of a light arrives.
- Emissive sprites do not light their neighbours (that is 2D GI, below); they glow through bloom (§8) once that exists.

### 7.2 2D shadows (M5, DECISIONS #25)

Built in M5g (DECISIONS #206, #209). Off until a light has `shadows`.

- **Occluders** are what is drawn in 2D with `casts_shadow` (sprites, tile maps, texts, shapes, panels), where it covers at
  least half, and polygons of the program (`Occluder2d`), which are not seen. Nothing darkens itself.
- **A picture of what stops light** for each view, `R8Unorm`, by default 1024 texels long: coverage, drawn at twice the size. It
  lies in the plane of the camera's spatial frame, on whole texels, and its scale moves in steps, so it stands still while the
  camera moves.
- **Rays** (`pragma/mask2d.slang`): a row of directions for each lamp with shadows. Each keeps where the first thing on its way
  begins and ends, as depths that are linear in what the thing hides of the lamp; further rows hold averages over more rays.
- **A mask**, `R8Unorm`: each lamp has a part of it for what it lights in the view, by default a texel for 2 by 2 pixels. The
  penumbra comes from the depth of the nearest thing against the size of the lamp. The lit shaders read it once for a lamp.
- **On change only**: the picture when something that stops light in it came, went or changed, or the view comes to the border
  of its margin; a row when its lamp or the picture changed; a part of the mask when its row or the view did. A scene that
  stands still has no pass for it.
- **Budget**: as for 3D shadows (DECISIONS #21), lights are ranked with hysteresis, those beyond `Shadow2dSettings::max_lights`
  shine through everything, with a fade.
- **Growth path**: a distance field, made by jump flooding from the same picture of what stops light, is the input of 2D global illumination by radiance
  cascades (light bouncing between sprites, emissive sprites lighting the scene), a feature after
  1.0 (§13).

### 7.3 UI path (M4, DECISIONS #35, #55; implemented in R2)

- **Overlay geometry**: indexed textured triangle lists with per-batch scissor rectangles, in
  display space after post — what immediate-mode UI libraries emit, so integrating one is a thin
  adapter. Drawn at native resolution, after the upscaler (#32), in the features' overlay stage
  (`build_overlay`, DECISIONS #56).

```rust
// The API of R2 (DECISIONS #55).
let atlas = commands.create_ui_texture(UiTextureDesc::new(UiTextureFormat::Coverage, 512, 512), None);
commands.update_ui_texture(atlas, x, y, glyph_image);          // partial update of a region
let mut frame = UiFrame::new(RenderTarget::Surface(window))    // one layer of one surface
    .with_layer(0)
    .with_layout_size(width, height)                           // the size the UI was laid out for
    .with_scale(1.0);                                          // logical → physical, if needed
frame.push_mesh(UiTexture::Page(atlas), Some(clip_rect), &vertices, &indices)?; // one batch
commands.set_ui(frame);                                        // retained until set again or cleared
```

- **Vertices** (`UiVertex`, 20 bytes): position in physical pixels (origin top-left, y down),
  texture coordinates, RGBA8 color sRGB-encoded with premultiplied alpha; decoded to linear in the
  shader, blended premultiplied in linear light.
- **Textures**: a white texel, UI texture pages (sRGB or linear premultiplied RGBA8, 8-bit
  coverage for glyph atlases; linear or nearest), or any texture asset.
- **Scissors** are scaled with the frame, rounded outwards, clipped to the surface; empty ones are
  culled and counted.
- **9-slice sprites** for panels and buttons; **MSDF text** (multi-channel distance-field glyphs
  from an engine-provided atlas) stays sharp at any scale.
- A UI framework (layout, widgets, input) stays out of scope.

## 8. Post-processing (`pragma_renderer_post`; M3, M5)

HDR scene color (linear, `Rgba16Float`) → exposure → tonemapping (ACES fitted, AgX, Reinhard, none)
→ output in the surface format (sRGB encoding by the format or in the shader).

**The output pass** (M3e, DECISIONS #113) belongs to the core, not to `pragma_renderer_post`: one fullscreen triangle for each
3D view, with one pipeline for each curve and target format, made when a view first needs it. `ViewDesc::tonemapping` picks
the curve; a `Camera` has `AgX` unless told otherwise. All curves leave middle gray where it is. The alpha of scene color says
how much of a texel is light of the scene: colors for the display (unlit materials, clear colors, lines, debug views) have 0
and go around the curve. UI comes after it, at native resolution, and never sees it. With a curve, half a step of
fixed noise prevents bands. Anti-aliasing and grading will come before or inside of it.

**`Develop`** (M5c, DECISIONS #180 to #182) is one feature for what a camera or an eye does with the light of a view. All of it is raster passes into small textures, and a view that wants none of it has none:

```text
SceneColor ─ meter, at most 96×54 ─┬─ histogram 64×1 ─ exposure 4×1, kept for the next frame ─ ViewExposure ─────┐
                                   └─ light around: 16×9 places × 16 parts of the range ─ SurroundingLight ─────┤─ output pass
SceneColor ─ halved up to 7 times ─ and back up ─ SceneBloom ───────────────────────────────────────────────────┘
```

The output pass has a variant for views in which `ViewExposure` was written; all others keep the shader that they had. Another feature may write these slots instead.

### Multisampling (M3h, DECISIONS #130, #133, #134)

`AntiAliasing`, off by default, is a view's own or the renderer's. The core makes the targets of such a view with four samples and turns
them into textures with one before anything else sees them:

1. `Depth` of all providers with **one** sample, and only if somebody reads depth: outlines, lines, lighting inputs.
2. `Lighting`.
3. `Depth` and `Opaque` with four samples of all features that say `RenderFeature::multisampled`.
4. The fixed function takes the mean of the samples, and a pass divides by their weights. Shaders have multiplied each color by a weight that falls
   with its brightness (`sample_color`), so an edge against a lamp is smooth *after* the tone curve.
5. `Opaque` of the features that cannot draw into four samples.

2x is in the enum and becomes off, because `pragma_rhi` has no two samples. A device without four samples gets one, with a report. Debug views have one.

### Anti-aliasing and temporal upscaling (M5, DECISIONS #49)

Built in M5d (DECISIONS #184 to #186) as the feature `Smooth` of the post crate.

- **One mode per 3D view**: off, MSAA 4× (§6.3) or `Temporal`; the two never combine. Where `Temporal` cannot be, a view has none: samples take memory that nobody asked for. FXAA went (DECISIONS #201). Off is the default;
  the levels `High` and `Ultra` (#207) choose `Temporal`. 2D views and overlays never use `Temporal`.
- **Motion** (`SceneMotion`): after the scene, one pass has the motion of the camera from the depth, what moved is drawn over
  it with its place and joints of the frame before, and what is transparent says how much it covers (the reactive mask). Only
  in views that need it. Particles (M6) write that cover too.
- **Temporal**: projection jitter from a Halton sequence indexed by the frame index; reprojection by
  `SceneMotion` with clamping to the mean and deviation around; a cut, another size and a lost device begin anew. Textures sample with
  a negative LOD bias by the scale (`View::texture_bias`: WebGPU samplers have no LOD bias).
- **With an internal resolution below the output** the same pass writes the size of the output and
  replaces the spatial upscaler — about 67 % scale shades about half the pixels with little loss.
- **Object ids** are drawn apart at the size of the view, without jitter, while someone wants them.

### Resolution scaling (M3, DECISIONS #32)

The 3D scene renders at an internal resolution (output × 0.5–1.0, or a fixed size) and an
edge-adaptive spatial upscaler with sharpening — or TAAU when TAA is on — brings it to the output;
overlay 2D and UI are drawn at native resolution afterwards. **Dynamic resolution** steers the scale
towards a target frame time with a damped controller (CPU frame time and present interval from M3,
GPU timings from M8). Transient targets are allocated at the maximum internal size and passes render
into a viewport, so a scale change never changes the graph's shape. The chosen scale is a recorded
input (§3.1).

As built (M3h, DECISIONS #131, #132): `RenderResolution` is a view's own or the renderer's. The core brings color to the view's size after `Opaque`, in
`BuildStage::Upscale`: with `Upscale` of `pragma_renderer_post` if the renderer has it, else with a bilinear filter; and by the nearest texel
depth and ids, if somebody reads them. Everything in `build` sees the view's size. At full size there is no pass more. `DynamicResolution` belongs to the
application: it feeds it with times and hands the scale on with `FrameInput::with_resolution_scale`.

### Exposure (M3 manual, M5 automatic; DECISIONS #22)

- **Units.** Lights in lux (directional) and lumens (point, spot; a spot keeps the intensity of a
  point light of the same lumens, so narrowing the cone does not change its brightness), emissive
  materials and the sky in nits (cd/m²). Physical values let a 100 000 lux sun and a 300 lux room
  coexist in one scene with one exposure model.
- **Camera exposure**: manual EV100, or a physical camera (aperture, shutter time, ISO) giving
  EV100; plus exposure compensation.
- **Automatic exposure** (M5c, DECISIONS #180; not the default): `Exposure::Auto`, measured by `Develop` (§8): the mean of the
  middle of a histogram that counts the middle of the picture more, in `[min_ev, max_ev]`. A slow layer adapts like an eye, a quick one answers small
  changes, highlights are protected by up to a stop. How bright the picture is falls with the light, by an `ExposureCurve` of four points
  (DECISIONS #190), so that an evening looks like one. `Camera::cuts` starts it anew. The exposure stays on the GPU in
  a history texture: no readback, no stall, and the same bytes in every replay.
- **Pre-exposure** (M3e, DECISIONS #111): scene color is not in nits but in **scene units**, nits times a power of two next to
  the view's exposure (`ViewDesc::pre_exposure`, `view.pre_exposure` in shaders). White is stored as 0.5 to 1 at any EV, so
  100,000 lux and starlight both stay within `Rgba16Float`'s range (≤ 65 504) and precision. The output pass
  applies the rest, a factor from 1 up to 2. With automatic exposure the scene is stored for the middle of the range, and the output pass
  applies the rest from the history texture: 9 stops to each side by default, for which half floats have room.

### Light reference and color

Physical units only help if their values are at hand:

- **[A table](light-reference.md)** (M3i, DECISIONS #140) gives illuminance of natural light and typical places in lux, lamps in
  lumens, screens and signs in nits, each with a range, a matching EV100 and its source. It is
  compiled from open sources and data sheets. Four scenes use its values and a gray card checks them.
- **Color temperature** (M3i, #138): `LinearRgba::black_body` for lamps, 1,000 to 15,000 K, and `LinearRgba::daylight` for the Sun, the sky
  and lamps that are made like them, 4,000 to 25,000 K; beyond, the ends count. Both have a luminance of 1, so the lumens, lux or nits of a light
  mean the same at every temperature. Some components are above 1 or below 0, as the color may lie outside of sRGB: that is right for light, not for a base color.
- **A color chart** (M3i, #139): 24 patches of our own with known reflectances under a known light. A test works out each in nits on the CPU and
  compares the linear capture; `pass_images` has a picture for each tone curve.
- **The order of the picture** (exposure, curve and encoding are there; the rest is planned for M5 and M6): light in physical units → global exposure → local exposure (a
  setting) → white balance → tone curve → grading → encoding for the display. Everything before the curve is linear.
- **HDR displays** change only the last steps: the curve gets the brightest value of the display, and the UI a paper white.

## 8a. Particles and effects (`pragma_renderer_vfx`; M6, DECISIONS #26–#28)

### Particles

- **Effects are data.** An effect asset is a list of emitters, each a set of modules: spawn (rate,
  bursts, shape), initial lifetime and velocity, forces (gravity, drag, curl noise), curves over a
  particle's life (size, color, opacity), rendering. The game spawns an instance
  (`spawn_effect(asset, transform)`), sets its parameters and stops it (spawning ends, live
  particles finish) through scene commands; no shaders to write. Assets reload at run time and
  keep the old version on an error. An editor is out of scope.
- **GPU simulation** (the main path): per emitter a pool of particles in storage buffers;
  compute passes emit, simulate and compact the live list; the draw is **indirect**, its count
  written by the GPU (`pragma_rhi` `draw_indirect`, added before M6, DECISIONS #28).
- **Engine-simulated particles**: when particles take part in gameplay (physics collisions,
  events), the engine simulates them and hands instances in; the same rendering code draws them.
- **Rendering**: billboards (camera-facing, velocity-aligned, fixed axis), mesh particles,
  ribbons and trails (strips from a particle's position history), flipbooks from an atlas with
  blending between frames, soft particles (fading where they meet geometry, from the depth
  prepass). Unlit or emissive by default (bloom makes them glow); lit particles evaluate light
  per vertex from the 3D clusters (§6.3) or the 2D tiles (§7.1).
- **Collisions** without a physics engine: against the depth buffer in 3D, against the occluder
  distance field in 2D (§7.2).
- **Sorting**: an emitter enters the 3D transparent sort by its distance and the 2D layer sort by
  its `(layer, z)` as one item; the core defines those sorted-item slots, so `vfx` depends on
  neither `3d` nor `2d`. Sorting within an emitter (on the GPU) is optional, for alpha-blended
  smoke; additive effects need none. Particles write the TAA reactive mask (§8).
- **Cost bounds**: a global budget of particles and simulated emitters, spawn-rate LOD by
  distance, emitters outside every view paused or simulated at a lower rate, and an optional
  **half-resolution transparency** pass with upsampling — fill rate, not simulation, is what smoke
  and fire cost. Counters in the frame report.

### Other effects (DECISIONS #27)

| Effect | Where | How |
|---|---|---|
| Decals (marks, stains, bullet holes) | `3d` | **clustered decals**: boxes assigned to the light clusters (§6.3), sampled from a decal atlas in the forward pass (albedo, normal, roughness blending); no G-buffer |
| Distortion (heat haze, shock waves, water) | `vfx` | after the transparent pass: a copy of `SceneColor` sampled with offsets that particles and meshes draw into a distortion target |
| Dissolve, shields, flickering | materials | custom material types (§6.4) with time and parameters |
| Outlines, highlights | `3d` | stencil (`pragma_rhi` stencil reference, §13) |
| Color grading, vignette, chromatic aberration, film grain | `post` | after tonemapping; grading by a 3D look-up table |

## 9. GPU data (M2)

- **Bind group frequencies** (DECISIONS #17), the convention every built-in and custom shader
  follows, so features compose: group 0 — frame and view (matrices, time, viewport, cluster
  parameters); group 1 — pass / feature (lights, cluster lists, shadow maps, environment);
  group 2 — material: the type's buffer and one texture set (DECISIONS #75), in a small layout for materials without maps and
  a larger one for those with maps (#117); group 3 — draw
  (DECISIONS #74, #79): 0 the draw's list of object slots and cell rows, by `first_instance`,
  1 the resident objects, 2 the ring as tables (cells per view, joint palettes). Four groups is
  WebGPU's default limit.
- **Binding budget** (DECISIONS #17): at `Low` and `Medium` the base fits WebGPU's default limits
  (16 sampled textures and 8 storage buffers per stage). Lights, decals and probes share one
  clustered-items buffer; decals one texture array, impostors a texture for each mesh with its material (#205); the global environment is
  a cube of its own beside the array of the probes (#199; at most 32 of them). Settings that need more
  (the `High` tier's material extensions, many probes) make the renderer request raised limits from
  the adapter; without them the setting degrades with a warning, the renderer still starts.
- **Per-frame ring**: one `PerFrame` uniform/storage buffer per frame slot, bump-allocated with
  `min_*_buffer_offset_alignment`, bound with dynamic offsets; grows (with a warning) when a frame
  overflows it, never silently drops data. It grows no further than the largest buffer or binding of the device, and a
  slot that is far larger than its frames need becomes smaller again (DECISIONS #256).
- **Mesh pool**: vertices and indices of all meshes live in a few large buffers (one per vertex
  layout class, split into pages no larger than the device's `max_buffer_size`), sub-allocated by an
  offset allocator (own, no `unsafe`, checked against an oracle). Vertices are stored in **compact
  formats** chosen at upload (DECISIONS #44): octahedral 16-bit normals and tangents, `f16` texture
  coordinates, 16-bit positions relative to the mesh's bounds within a tolerance (the scale folded
  into the object's transform), else `f32`; skinning and morph outputs in the scratch region stay
  unquantized. Growth adds pages and preserves existing offsets. Vacated ranges are reused, and a page that stays
  empty is given back (DECISIONS #256). A mesh
  starts at a multiple of its stride: draws bind whole pages and use the base vertex and the first
  index (DECISIONS #76), which is also what multi-draw-indirect needs (§13).
- **Resident objects** (DECISIONS #74): the core hands out 128-byte slots of one storage buffer. A
  slot holds the transform inside its cell, the normal matrix, the local bounds, and the material,
  palette and object index. Only changed slots are uploaded, close ones as one range; one
  buffer serves all frames in flight, because the queue orders the writes.
- **Cell tables** (DECISIONS #73, #79): per view 48 bytes in the ring for each cell that its lists
  name; `View::cell_table` is the place. With a moving camera over static objects these tables, the view uniforms and
  the parts of the lists that changed go up, and nothing else. The number of cells in the world has no limit
  (DECISIONS #255).
- **The ring's mirror**: a CPU copy per frame slot identifies adjacent dirty 64-byte chunks.
- **No per-frame heap allocation**: per-frame lists are `Vec`s cleared and reused; growth is
  amortized and goes through `try_reserve` → `RenderError::OutOfMemory`.

## 10. Shaders and pipelines (M2)

- **Slang modules shipped as SPIR-V** (DECISIONS #66; guide: [`shaders.md`](shaders.md)). Each crate
  has a `shaders/` directory with its modules, the compiled SPIR-V, a manifest of hashes and a
  generated `package.rs`: the `ShaderPackage` that a feature adds to the `ShaderLibrary`. The
  library maps a name and definitions to SPIR-V, knows which modules each root imports, and
  refuses SPIR-V compiled from other sources than it holds. A *shader variant* is (root, defs),
  from the fixed list of the package. `slangc` is a tool of developers and CI (DECISIONS #67).
- **Data access** (DECISIONS #66): `pragma.draw3d` alone knows how objects, materials and meshes
  are laid out; shaders call its functions, features outside `Scene3d` keep a `DrawObject` for each instance.
  Tests compare the offsets in the SPIR-V with the bytes Rust writes.
- **Permutation policy** (DECISIONS #16, #66): defs only for what changes bindings, vertex layout or
  structure — material type, vertex layout class (static, skinned, morphed, instance group,
  impostor; position format), PBR tier, MSAA, debug view. Fog, SSAO, decals, probes and shadows
  on/off are uniform branches on view parameters. Variant counts per material type are reported and
  bounded by a test; prewarm lists come from recorded sessions (§12a).
- **Hot reload** (feature `hot-reload`): `Renderer::reload_shader_module(compiler, name, source,
  executor)` compiles the dependent variants with the developer's `slangc` in the background; the
  new pipelines replace the old ones together when all are ready; on an error the old ones stay and
  the error goes to diagnostics. The output pass, the UI path and the mip generator are outside.
- **One module for each variant** (DECISIONS #71): everything that makes pipelines from a root
  with the same definitions shares its module. It is released by its last user, and not before
  every pipeline compiled from it has arrived.
- **Pipeline cache that never stalls a frame** (DECISIONS #15): a `PipelineKey` (variant, vertex
  layout, render state, target formats, sample count) maps to Compiling / Ready / Failed.
  Compilation goes through `Device::compile_render_pipeline` on the executor and is installed by
  `poll_*` in `prepare`. A draw whose pipeline is not ready is skipped or drawn with the
  material's fallback (a simple unlit pipeline compiled at startup) — per material type, and
  counted in the frame report. `Renderer::prewarm(keys, executor)` compiles a known set behind a loading
  screen and reports progress. The RHI's own cache deduplicates identical descriptors.

## 11. Assets and residency (M2)

- **Device-independent handles** (DECISIONS #14): `MeshId`, `TextureId`, `MaterialId` are the
  renderer's generational ids (on `pragma_core`'s `HandlePool`), not `pragma_rhi` handles. They
  survive a device loss: the renderer maps them to new RHI objects.
- **Data in, not files**: `MeshData` (attributes, indices, bounds), `ImageData` (format, extent,
  mips, bytes), `MaterialDesc`. Decoding glTF, PNG, KTX2 is the engine's (or an optional loader
  crate's, by a later decision): the renderer takes decoded data, validated (index ranges,
  formats, sizes against limits) into typed errors. At upload, in the asset's producer, vertices
  are quantized (DECISIONS #44) and triangles and vertices reordered for the vertex cache, less
  overdraw and fetch locality (DECISIONS #45; own implementation, skippable for data optimized
  offline). Compressed texture formats (BC, ASTC) are accepted where the device supports them
  (`pragma_rhi` optional device features, M2).
- **Commands** (DECISIONS #30): assets are added, replaced in place (same id; the old data is
  drawn until the new is ready) and removed through commands from any thread.
- **Asynchronous**: an asset command may carry a producer that runs on the
  executor's blocking pool (decode, file I/O). A producer can determine the size, format
  and mesh layout, so the destination is allocated after production. A selected completion
  stages data via `upload_buffer` or `upload_texture` on the device thread. These are also
  the final operations used by `Device::upload_async` for known destinations. The asset
  is *Pending* → *Ready* or *Failed*. GPU mip generation (compute) for textures without mips.
- **Fallbacks**: until a texture is ready (or if it failed), materials use a default (white,
  black, flat normal, or a magenta checker that makes a missing texture obvious); an object
  whose mesh is not ready is not drawn. Nothing waits.
- **Retention policy** for device-loss recovery: `KeepCpuCopy` (re-upload from RAM), or
  `Reload` (the frame report lists assets whose data the engine must provide again).
- **What does not fit** (DECISIONS #250): each asset is made by itself, also on a new device. One that finds no room is
  *Failed* and named; its data stay, and it is tried again when the renderer makes room. Commands that were on their way when
  the device was lost are done on the next one.
- **Memory accounting**: bytes per asset kind in the report; budgets and eviction after 1.0.

## 12. Failure model (DECISIONS #15)

Every failure is a typed `RenderError` (`#[non_exhaustive]`), returned from the call that observed
it, or a *degradation* recorded in the `FrameReport`. The policy, from the frame's point of view:

| Failure | Reaction |
|---|---|
| `SurfaceError::Outdated` / `Lost` | reconfigure the surface with the size it reports (`Surface::current_size`), `FrameOutcome::Skipped(Resized)`; never an error |
| the window has no size | `Skipped(Minimized)`, nothing is configured until it has one |
| `Lost` from `configure_surface` | the window is gone: `Skipped(WindowGone)` and a warning; `Renderer::replace_surface` gives the id a new one |
| `SurfaceError::Timeout` / `Occluded` | `Skipped`, the next frame tries again |
| the device lacks what the base needs | `RenderError::UnsupportedDevice` at creation, with the limit's name (DECISIONS #69) |
| a foreign buffer is dead | the feature that binds it fails, as below |
| the device is lost, or the GPU hung (`RenderError::is_device_lost`, DECISIONS #261) | `Renderer::recover(&adapter)`, or `recover_with_device` when others share it: a new device, `init` of every feature again, assets re-uploaded by their retention policy, the graph recompiled; every renderer id stays valid. Testable with `simulate_device_loss` on the null backend |
| shader or pipeline compilation fails | the previous variant stays, or the material's fallback; a warning. A full queue or a moment without memory is no failure: it is tried again (DECISIONS #251) |
| pipelines do not come | `Renderer::pending_pipelines` names them and their stage, and `RenderWarning::PipelinesStalled` tells after ten seconds without progress (DECISIONS #252) |
| a command for an id that was removed | it changes nothing and counts as `RenderWarning::StaleId` (DECISIONS #246) |
| a choice that cannot be | the nearest that can, or without it, and a warning that names it (DECISIONS #242, #257) |
| asset decoding or upload fails | the asset is *Failed*, fallbacks render; a warning |
| an optional feature fails (error, panic in a pass caught by `pragma_core`, `RhiError::InvalidCommand` naming its pass) | the frame is skipped, the feature is **quarantined**: its slots fall back, the graph is rebuilt without it, the report says why. It still takes its commands (DECISIONS #245), so the program can remove what was too much. `Renderer::retry_feature` re-enables it |
| the device has too little memory | the first time after other settings or another size the renderer gives back what it can make again, waits for the GPU and tries once more (DECISIONS #213). What is refused then is left out and reported, or fails the frame: `is_out_of_memory`. A lower `QualityLevel` is the answer; it comes at once and has all the room there is |
| an essential feature fails | the frame's `RenderError`, naming the feature and the pass |
| out of memory | transient pool trimmed and the allocation retried once; otherwise the typed error, the renderer stays usable |
| the device lost its uploads (`RhiError::UploadsDiscarded`) | assets are uploaded again, a feature that uploaded starts again, the frame is `Skipped(UploadsLost)`; `RenderWarning::UploadsLost`, and an error if it goes on (DECISIONS #262) |

What a frame needs at once and no thread of the executor has begun is compiled on the frame's own thread, so a frame
never waits for other work of the program (DECISIONS #247, #263). The waits that exist (`begin_frame`'s frame pacing, `wait_idle`
at shutdown and to make room) are those of `pragma_rhi`, for the GPU. They end after the limit of the device, 60 seconds or what the program gives with
`renderer.device_mut().set_wait_limit(..)`: a GPU that hangs is a lost device (DECISIONS #261). Diagnostics
are counters and a bounded ring of warnings in the report, not log spam; per-stage and per-pass
scopes go to an optional profile sink (§12a), read by the profiler plugin.

## 12a. Settings, profiling, replay and debugging

### Settings (M1 structure, M5 presets; DECISIONS #34)

**Built in M5g** (DECISIONS #207, #208): `Renderer::quality_settings(level)` asks the core and `RenderFeature::quality` of each
feature; a program changes single settings and applies them. With `Renderer::set_executor`, `apply_settings` makes them the
*coming* settings: in `prepare` a feature reads `PrepareContext::coming_settings`, starts the pipelines that they need for what is in the
scene (`start_pipelines`), and calls `hold_settings` while one is on its way. When nobody holds them any more they are the
settings of the next frame, all at once; `FrameReport::settings` says so. A feature that knows nothing of it only makes its
pipelines when it draws, as before. `FrameCounters::pipeline_stalls` counts what a frame made on its own thread. What is likely
to be drawn is registered in `init` (3D: `registry.rs`, for `InitContext` and `PrepareContext` alike), so that `prewarm` reaches it.

**What waits, and work in pieces** (DECISIONS #248, #254): equal settings change nothing, and settings given while others are
on their way wait behind them, only the newest. What has to be made once after a change, `recover` or `make_room` (shadow maps, the
reflections of surroundings, shadows of 2D lamps) asks `PrepareContext::take_work` for a part of
`WorkSettings::texels_per_frame`, the most important first; `FrameCounters::work` has what is left. That bounds texels and not
time: the triangles in a shadow map, lamps on a pixel, the number of views and the uploads of a frame have no bound yet.

One `RenderSettings` value holds every quality knob, with presets `Low`, `Medium`, `High`, `Ultra`.
The core owns the quality level, internal and dynamic resolution, MSAA, present mode and debug view;
every feature registers its own typed settings (anti-aliasing mode, PBR tier, shadow budgets, LOD
bias and impostors, occlusion culling, SSAO, probes, particle budget, post effects) with values for
each level, so third-party features join presets too. Frames in flight are fixed when the device is
created. `Renderer::apply_settings` validates the whole value and takes effect without a stall: new
shapes and variants are prepared in the background and swapped when ready; the report says when.

### Profiling hooks (M1 scopes and counters, M8 GPU timings; DECISIONS #52)

The profiler is not part of the renderer: it is the plugin
[`pragma.plugins-profiler`](https://github.com/razedproduction/pragma.plugins-profiler), which
collects, shows and exports profiles, runs replay benchmarks and captures hitches. The renderer
only provides what it alone can measure:

- **Scopes with stable names**: frame → stage (§3) → feature → pass, emitted as begin and end
  events to an optional `ProfileSink` registered on the `Renderer`, on the thread that runs the
  scope. The scopes `wait`, `acquire` and `present` inside `frame` hold what waits for the GPU and the display; the rest of
  `frame` is the work of the CPU. No sink, no events and no measurement. A sink only receives, so a frame is the same with
  a profiler attached or not (§3.1).
- **Counters** in every `FrameReport`: draws, batches, triangles, culled objects, uploads,
  pipeline compiles, shadow redraws and cache hits, particles, probe captures, transient memory.
- **GPU timings per pass** in the `FrameReport` from M8 (timestamp queries); dynamic resolution
  uses them (DECISIONS #32).

### Recording and replay (M2, DECISIONS #42)

```
live session ── FrameRecorder ──► capture (versioned: inputs + recorded decisions + asset data/hashes)
                                         │
             replay (null backend / GPU) ◄┘── per-frame capture hash must match ── test, bisect, profiler plugin
```

- **Recording** hooks only the command boundary (§3.1), so it costs nothing per draw; it is off
  by default. A v1 capture references asset batches by content hash. The application
  supplies its command and settings codec through `record_input` and the replay resolver.
  Resolve reloads, retries and recovery from the recorded events. A cut needs the
  corresponding starting state. Pipeline keys assume the same feature registration order.
- **Replay** feeds the inputs back; asynchronous completions (pipelines, assets) happen at the
  frames recorded. Every replayed frame's capture hash (§15) must equal the recorded one — a
  divergence is a determinism bug, reported with the first differing frame and pass.
- **Stream API**: captures are written, read and cut to a range of frames through the public
  API, so tools outside the renderer build on them. Replay benchmarks and hitch capture (a ring
  of recent inputs written out on a slow frame) are the profiler plugin's (DECISIONS #52).

### Debugging (M3, DECISIONS #36)

- **Debug view modes** per view: overdraw, lights per cluster, shadow atlas and cascades, LOD
  levels, albedo / normals / roughness / metallic and mip level (DECISIONS #175), wireframe (barycentric, no RHI polygon mode),
  mip levels, occlusion-culled objects (M6). Each mode is a graph shape: free when off.
  E4 replays opaque mesh batches only on diagnostic views. Normals and wireframe test
  against the original depth. Overdraw adds 1/8 per front-facing fragment without depth
  rejection. Wireframe pulls the u32 indices and packed 32-byte vertices from storage
  bindings using a non-indexed draw. Each corner receives a distinct barycentric basis
  vector, with perspective interpolation and derivative smoothing across clipped triangles.
  ID and depth writes stay in the original opaque pass. Debug shapes and outlines follow.
- **Screenshots** of the finished picture of a window or an offscreen surface, with UI: `Renderer::screenshot` and
  `poll_screenshot`, some frames later and without a stall. For the one frame a window is drawn into a texture (DECISIONS #189).
- **Captures**: `capture(view)` → an asynchronous readback of the HDR scene.
  E4 selects the HDR scene. A graph transfer marks the final scene texture as a copy
  source. After submission the renderer starts an RHI readback and retains one pending
  handle until polled. It never uses the blocking surface reader on this path.
- **Picking**: an optional object-id target; `pick(view, x, y)` answers
  asynchronously. Implemented in R3 (DECISIONS #57) as `Renderer::pick(target, x, y)` over the
  `SceneObjectIds` slot (`R32Uint` indices into a per-frame table of stable `u64` object ids),
  answered in `FrameReport::picks`; the 3D opaque pass writes the ids (DECISIONS #89);
  selection outlines (`SelectionOutline`) and the object-id debug view read the same target.

## 13. Growth paths

The base is designed so that each of these is a new feature (and, where noted, an RHI addition),
not a change of the base:

| Technique | Needs in the base (already designed) | Needs in `pragma_rhi` |
|---|---|---|
| Fully GPU-driven culling (frustum, LOD and batching on the GPU, one draw per pipeline) | instance index lists, resident object buffers, mesh pool, GPU occlusion culling (§6.11) | multi-draw-indirect (count) |
| Visibility buffer / deferred | blackboard slots, versioned graph, material table | indirect draws; texture binding arrays (bindless) |
| Motion blur, temporal reuse in other features (SSAO, SSR) | `SceneMotion`, history resources, TAA (§8) | — |
| SSR (planned for M6, see the roadmap), contact shadows (SSAO is in the base, §6.10) | depth prepass, `SceneNormals` slot | — |
| Bindless materials | material table in storage buffers | texture binding arrays (device feature) |
| 2D GI (radiance cascades) | the 2D occluder distance field (§7.2), emission of sprites, compute passes | — |
| GI (probes, DDGI) | compute passes, history resources, cluster grid, the sky's environment (§6.7), reflection probes (§6.9) | — (ray queries later) |
| Hardware ray tracing | the graph's pass kinds, resident buffers | acceleration structures, ray queries (needs `pragma_rhi`) |
| Texture streaming, memory budgets | asset commands with replace in place (§11), mip-level debug view | — |
| Async compute | per-pass queue hint | a second queue (not in `pragma_rhi` today) |
| Variable-rate shading, mesh shaders | the graph's pass kinds, the mesh pool | not in `pragma_rhi` today |

### RHI additions (planned upstream work)

`pragma_rhi` is part of the same ecosystem and is extended where the renderer needs it, through
its own process (a decision record, the null backend first, oracles and golden scenes). Under
pragma_rhi DECISIONS #27 every item below is additive — new methods, new descriptors, new
variants of `#[non_exhaustive]` enums — so it is a minor release (1.x) of `pragma_rhi`:

| Addition | Needed by | Notes |
|---|---|---|
| Optional device features and BC1–7 / ASTC 4×4 LDR | M2, shipped in `pragma_rhi` 1.2.0 | the base runs without them |
| `RenderPass::set_stencil_reference`, `set_blend_constant` | M5 | stencil masks, outlines, decals |
| `multisampled: true` for sampled 2D textures, in the native backend and its shader check | the shader resolve of DECISIONS #130: the nearest depth, a defined sample for ids, no weights in the shaders that draw | Null has it; native refuses it (DECISIONS #133) |
| `sample_count: 2`, and a query for the sample counts of a format | `AntiAliasing::Msaa2` | today the renderer finds out by making a small texture |
| Timestamp queries | M8 (GPU timings per pass, dynamic resolution on GPU time; DECISIONS #32, #52) | the null backend returns zeros |
| `draw_indirect`, `draw_indexed_indirect`, `dispatch_workgroups_indirect` | M6 (GPU particles and GPU occlusion culling, DECISIONS #28, #50) | `BufferUsages::INDIRECT` already exists |
| Render bundles (recorded and validated once, executed per frame) | M8 (stable draw streams, DECISIONS #51) | not in `pragma_rhi` yet; secondary command buffers on Vulkan |
| Multi-draw-indirect (count), texture binding arrays | after 1.0 | device features |
| Persistent pipeline cache across runs (DECISIONS #16) | after M8, if first-run compilation still shows | Vulkan's pipeline cache |
| Parallel encoding of a submission (pragma_rhi DECISIONS #15) | if M8 benchmarks show `submit` on the frame thread dominates | no API change |

## 14. Performance rules

- **Zero heap allocations per steady-state frame** (no scene changes, no new shapes) is the
  target. M1 checks one fixed shape in `crates/pragma_renderer_core/tests/alloc.rs`: an
  offscreen null clear using `Renderer::render_into`. The process-wide counter covers the
  caller and recording workers. Other shapes need their own measurements.
- **Parallel by default**: culling, sorting, per-view work and recording on the engine's pool;
  determinism kept by fixed chunking and ordered merges.
- **Do work on change**: extract is O(changes), graph compilation per shape, cluster bounds per
  projection, bind groups and pipelines cached.
- **Draw less at no visible cost** (DECISIONS #44–#51): compact vertex formats and optimized
  index order, small-object culling and light influence radii, static shadow caches, impostors,
  two-phase occlusion culling, temporal upscaling, render bundles for stable draw streams.
- **Data-oriented**: SoA tables, `u64` sort keys, index lists, no per-object boxes or trait calls.
- **Budgets** (targets verified by benchmarks on the null backend in M3/M8, 8 logical cores):
  culling 100 000 objects ≤ 1 ms; sorting and batching 50 000 visible draws ≤ 1 ms; frame
  overhead of the graph ≤ 2 µs per pass; a 10 000-draw frame (prepare → submit, null backend)
  ≤ 2 ms on 1 worker. The bench gate (M8) fails a PR that regresses beyond noise, as in
  `pragma_rhi`.

## 15. Verification

- **Null backend everywhere**: the whole frame (graph, features, uploads, recovery) runs in CI
  without a GPU. Draws do not change pixels there, so features are also tested through a
  **frame capture**: the renderer's own draw stream (passes, pipelines, batches, instance ranges)
  hashed per frame and compared on 1 and N workers.
- **Golden images** on lavapipe, compared with `tests/expected` (DECISIONS #108): scenes per feature (lit spheres, clustered lights, shadows, sprites and
  layers, tonemapping, 2D over 3D, TAA with motion, impostors against their meshes).
- **Oracles** (proptest and cargo-fuzz with shared decoders): the graph compiler (order respects
  every derived edge, culling, no two live virtual resources share a physical one), the offset allocator (no overlap, full
  coalescing), sorting and batching (same draws as a naive sort), the index optimizer (same
  triangles and winding), vertex quantization (error within its tolerance).
- **Recovery tests**: device loss with assets pending, pipelines compiling and frames in flight;
  surface loss and resize; quarantine and retry of a failing feature.
- **Replays** (DECISIONS #42): recorded sessions are regression tests; their per-frame capture
  hashes must hold on 1 and N workers and across commits that do not change rendering.
- **Example with a window** (DECISIONS #37): a separate `examples/` workspace with `winit`, for
  real swapchains, resize, minimize and device-loss simulation by key.
- **Example `render_sim`**: the vertical slice (scene, lights, sprites, post) on the null backend
  with a per-frame capture hash, and on software adapters with image hashes.
