# Code review after M5

One line-by-line review of the renderer at `3a06362`. Report only: no product code was changed. Paths are
relative to `crates/pragma_renderer_<area>/`; `core/src/…` is `crates/pragma_renderer_core/src/…`.

**Status.** *Confirmed*: reproduced, or it follows from the code without a further assumption (the table says
which). *Plausible*: the details say what is missing. **Severity.** *High*: a common scenario ends in a broken or
useless state. *Medium*: a broken state or lost work in a scenario that a shipped game meets. *Low*: rare, small,
or a misleading message.

## Summary

- 28 findings: 4 high, 7 medium, 17 low. 22 are confirmed, 6 of them by a reproduction; 6 are plausible.
- **The weak place is what happens after an error**, not the drawing. When memory runs out or the device is lost,
  the renderer reports it well, but the way back has holes: one asset that does not fit keeps the device lost (1),
  the commands with which a program answers are thrown away (3), and starting a feature again leaks what it had (7).
- **Settings that change in every frame never arrive** (2): a slider shows nothing until it is let go.
- **The shaders are in good order.** All loops have a bound, divisions are guarded, and no Rust/Slang layout
  mismatch was found. There is no `unsafe` in the renderer.
- **The GPU work of one frame has no upper bound** (4). `6dd335f` limits memory and removes a NaN; it does not
  limit work.

| # | Severity | Status | Where | Problem | What leads to it | Suggested fix |
|---|---|---|---|---|---|---|
| 1 | High | confirmed, reproduced | `core/src/assets.rs:1820` | `recover` fails as a whole when one asset does not fit; the device stays lost | the new device has less free memory than the old one | mark that asset as failed, report it, go on |
| 2 | High | confirmed, reproduced | `core/src/renderer.rs:928` | settings applied in every frame never take effect | a slider in an options menu, with an executor set | let the waiting set finish, keep only the newest behind it |
| 3 | High | confirmed, reproduced | `core/src/renderer.rs:2714`, `:2743` | commands for a quarantined feature are thrown away, also the one that removes the cause | one tile map too large, then `despawn_sprite` | go on extracting in quarantine, or keep the queue |
| 4 | High | plausible | `core/src/renderer.rs:2516` | the whole frame is one submit without a limit on its work | many views, casters, lamps per pixel or pixels on a slow GPU | a limit on work per frame, see special point 3 |
| 5 | Medium | confirmed, reproduced | `core/src/pipeline.rs:610`, `:651` | a full executor queue marks pipelines as failed | the game's own tasks fill the shared queue of 1024 | on `Overloaded` leave the pipeline cold and try again |
| 6 | Medium | confirmed, reproduced | `core/src/mesh_pool.rs:55` | mesh memory is never given back | large level, then a small one | free empty pages, at least in `make_room` |
| 7 | Medium | confirmed, reproduced | `2d/src/ui/renderer.rs:557` and others | `init` on a live device leaks everything the feature had | out of memory in the UI, then `make_room` or `retry_feature` | release first when the device is alive |
| 8 | Medium | confirmed from the code | `core/src/pipeline.rs:687`, `core/src/finish.rs:117` | one moment without memory gives a pipeline up for good | compile while memory is short, then free some | `make_room` clears failures caused by memory |
| 9 | Medium | confirmed from the code | `core/src/renderer.rs:2682` | asset commands are lost when the device is lost during extract | device lost while a level loads | put the undone commands back in the queue |
| 10 | Medium | confirmed from the code | `core/src/renderer.rs:2352` | waiting settings are dropped when making room fails | device lost in `make_room` | take them out only after it succeeded |
| 11 | Medium | plausible | not found | a pipeline stays pending for ever | seen once in CI, see special point 1 | first a message that names the keys |
| 12 | Low | confirmed from the code | `core/src/gpu.rs:480` | the ring doubles without regard to the largest buffer and never shrinks | one frame with a little more than half of the limit | cap at the limit, not below what is needed |
| 13 | Low | confirmed from the code | `core/src/renderer.rs:2843` | the old object buffer leaks when a bind group cannot be made | out of memory while objects grow | destroy it on both paths |
| 14 | Low | confirmed from the code | `3d/src/shadows.rs:1376` | shadow tiles count as drawn though the frame failed | an error in `need` or `pipeline` after the tiles were planned | set `pending` before the first step that can fail |
| 15 | Low | confirmed from the code | `core/src/pipeline.rs:471` | a retired recipe registered again counts as pending for ever | `prewarm`, then `retire` and `register` of the same recipe | register makes it start, or progress names it |
| 16 | Low | confirmed from the code | `core/src/renderer.rs:351`, `3d/src/surroundings.rs:1195`, `sky_tables.rs:493`, `night_sky.rs:681` | a sampler leaks at each failed try | a try every 30 frames without memory | make samplers last, or destroy them on error |
| 17 | Low | confirmed from the code | `3d/src/shadows.rs:2654`, `quality.rs:747` | the first of two objects leaks when the second fails | out of memory between the two | destroy the first |
| 18 | Low | confirmed from the code | `3d/src/motion.rs:425` | poses that do not fit fail the whole frame | skinned meshes near the ring's limit | leave that object out and say so |
| 19 | Low | confirmed from the code | `2d/src/scene/store.rs:636` | the sprite that failed is not refreshed again | host memory runs out in `refresh` | mark it dirty again |
| 20 | Low | confirmed from the code | `core/src/assets/mips.rs:119` | mips of a texture that the device can hold are refused | 16384×16384 RGBA8 where a binding holds 128 MiB | make them in stripes |
| 21 | Low | confirmed from the code | `core/src/pipeline.rs` hot reload | surroundings vanish for up to 30 frames while a shader is reloaded | development only | keep the old pipeline until then |
| 22 | Low | confirmed from the code | `2d/src/scene/kinds.rs:471` | a triangle whose corners are equal is reported as "not finite" | an animation that shrinks to a point | draw nothing when the outline is 0 |
| 23 | Low | confirmed from the code | `examples/window/src/view.rs:922` | the window repeats `recover` ten times at the same quality, then ends | finding 1 in the example | lower the quality on out of memory |
| 24 | Low | confirmed from the code | `core/src/frame.rs:262`, `core/src/pipeline.rs:362` | two documents are wrong | reading them | see details |
| 25 | Low | plausible | `3d/src/forward.rs:825` | a mesh replaced around a failed frame is drawn with old data | `replace_mesh` in the frame after a failure | touch all instances after a failed frame |
| 26 | Low | plausible | `3d/src/material_types.rs:1066` | a new version of a material type is lost with the device | device lost while its pipelines are made | put it back before returning |
| 27 | Low | plausible | `core/shaders/pragma/rescale.slang` | a sum of additive colours can be infinite and spread as NaN | many bright additive sprites on one pixel | clamp to 65504 when reading |
| 28 | Low | plausible | `core/src/shader.rs:664` | sources are hashed again for each waiting pipeline in each frame | hundreds of pipelines on their way | compare once per library revision |

## Details

The reproductions ran on the null backend with a scene of the built-in features: `s.r` is the `Renderer`,
`s.frame()` renders one frame, `null()` is the null adapter.

### 1. `recover` fails as a whole when one asset does not fit

`AssetStore::restore` uploads each asset with `?`. The first that does not fit ends `recover`; the device stays
lost and every frame answers `DeviceLost`. In normal use the same refusal costs one asset and one warning. After a
device loss less memory is the normal case: other programs took it, or the driver was reset.

```rust
let now = s.r.device().memory_budget()?.allocated;             // 152 MiB, one texture of 64 MiB in it
s.r.simulate_device_loss();
s.r.recover(&adapter.with_memory_limit(now - (40 << 20)))      // Err(OutOfMemory { bytes: 67108864 })
s.r.device().is_lost()                                         // true, also after further tries
```

The program cannot help itself: a lower level needs a renderer that works, and commands that remove assets are
applied by a frame. Decision #213 (making room) does not cover `recover`.

### 2. Settings applied in every frame never take effect

With an executor, `apply_settings` writes `coming = Some((settings, false))`. `ready` becomes true in `prepare` of
the next frame at the earliest, and the settings come at the start of the frame after that. A call between the two
sets `ready` back, even when the settings are equal.

```rust
for _ in 0..2000 { s.r.apply_settings(new())?; changed += (s.frame()?.settings == Changed) as u32; }
// changed == 0; without further calls the settings come with the next frame
```

Decision #207 says that a second call replaces what still waits. It does not say that nothing may ever arrive,
and its aim (no stall, no half-changed picture) does not need that. Each call also sets `tried = false`. When
memory is short, the "once" of decision #213 is then lost: the renderer waits for the GPU and makes room again and
again.

**Fix:** if the new settings are equal, keep `ready`. If others are waiting, let them finish and keep the newest as
the next ones.

### 3. Commands for a quarantined feature are thrown away

`extract` skips quarantined features and then clears all queues. So the program cannot take away what caused the
quarantine, and everything it creates meanwhile is lost for good, though it holds valid ids.

```rust
// 64 MiB limit; a tile map of 6000 x 6000 does not fit, "2d" is quarantined
c.despawn_sprite(map); let b = c.spawn_sprite(Sprite::default()); s.r.apply(c)?;
s.frame().warnings                                 // [CommandsDropped { count: 2 }]
s.r.apply_settings(RenderSettings::default())?;    // makes room, starts 2d again: the map is still there
s.frame().quarantined                              // ["2d"], in every further frame
c.despawn_sprite(map); s.r.apply(c)?; s.r.apply_settings(RenderSettings::default())?;
s.frame()                                          // 2d is back, but only 1 of 2 sprites
```

The comment in the code gives a reason for commands that nobody reads ("not kept forever"). That fits types
without a feature, not a feature that `retry_feature` brings back. `docs/architecture.md:996` promises the retry
and does not mention the loss.

One object too large takes out the whole 2D scene. That is the documented failure model; this finding is what makes
it permanent. **Fix:** `extract` runs in quarantine too, since it needs no GPU, or the queue is kept.

### 4. The GPU work of one frame has no upper bound

See [special point 3](#special-point-3-the-ultra-hang-and-6dd335f). Confirmed from the code: one frame is one command
buffer in one `vkQueueSubmit`, and several parts of its work grow without a limit. Missing for "confirmed": a
measurement on the GTX 650 that such a frame takes longer than the driver allows.

### 5. A full executor queue marks pipelines as failed

`Executor::unblock` answers `Overloaded` when more jobs wait than `blocking_capacity` allows (1024 by default). The
queue is shared with the game. `prewarm` and `start` take that for a compile error and set `failed`; `start` never
tries such a pipeline again.

```rust
let small = Executor::new(&pool, AsyncConfig::default().with_blocking_threads(1).with_blocking_capacity(2))?;
s.r.prewarm(&keys, &small)?;   // 493 keys
// 300 frames later: ready 159, failed 334 (178 and 315 in another run); PipelineFailed { Task(Overloaded { capacity: 2 }) }
s.r.prewarm(&keys, &large)?;   // now all 493 are ready
```

Material types made at run time have no such second chance: their `failed` bits are never cleared.

### 6. Mesh memory is never given back

A `MeshPool` page is never destroyed, also not in `make_room`.

```rust
// 3 MiB at the start; 40 meshes of 200,000 vertices: 310 MiB
for id in ids { c.remove_mesh(id); }
// 200 frames later: 310 MiB
```

The room is used again for other meshes, so this is no endless leak. It hurts on a card with 1 GB: after a large
level, textures and shadow maps have 300 MiB less, and a lower quality level does not bring them back.

### 7. `init` on a live device leaks

`UiRenderer::init` says "A device recovered: every GPU object is new" and replaces its tables. But `retry_feature`
and `make_room` run `init` on the device that is still alive, where the old objects are still there.

```rust
// 8 UI textures of 4 MiB: 35 MiB. A UI frame too large for the ring quarantines "ui"; then
s.r.retry_feature("ui")?;      // 99, 131, 163, 195 MiB: 32 MiB more at each retry
```

The renderer does this by itself when memory is short, which is the worst moment. The same pattern:

- `Smooth::init` (`post/src/smooth.rs:375`) forgets four textures of full size per camera;
- `Develop::init` (`post/src/develop.rs:416`) forgets the exposure textures;
- `Scene2d::init` forgets shadow and mask textures, groups and layouts.

`UiRenderer` also has no `make_room` of its own.

### 8. One moment without memory gives a pipeline up for good

`compile_now`, `finish_now` and `start` set `failed` for every error but a lost device. `finish.rs` sets
`Stage::Failed` in the same way. Nothing clears them when memory is free again; only an explicit `prewarm` helps for
registered pipelines, and nothing for the stages in `finish.rs`. The effect is an object, a tone curve or a pass
that is missing until the program ends.

### 9. Asset commands are lost when the device is lost during extract

`extract` drains all asset commands into a `Vec` and applies them with `?`. When the device is lost at the third of
a hundred, the other 97 are gone. The documentation of `recover` promises that pending commands survive. The program
holds ids that never become ready and gets no warning. The same holds for asynchronous assets in `complete`.

### 10. Waiting settings are dropped when making room fails

`match self.coming.take()` takes the settings out, then `self.make_room()?` may fail, for example because the device
is lost in `wait_idle`. The new settings are gone and the old ones stay; after `recover` nothing says so. This is the
overlap "change the level, and the device is lost at that moment".

### 11. A pipeline that stays pending

See [special point 1](#special-point-1-can-a-pipeline-stay-pending-for-ever).

### 12. The ring doubles

`RingSlot::ensure` takes the larger of what is needed and twice the old size. With a limit of 256 MiB and 200 MiB in
use, a frame that needs 201 MiB asks for 400 MiB and fails, though it would fit. After one large frame the memory of
every slot stays large for good, also in `make_room`.

### 13 to 17. Leaks and wrong bookkeeping after an error

- **13:** `sync_objects` calls `slot.use_objects(...)?` before it destroys `done.replaced`.
- **14:** `draw_unit` sets `tile.drawn` and `fresh`. `check_last` forgets them after a failed frame only when `pending`
  was set, and that happens after `need(...)?` and `pipeline(...)?`. A static light then keeps an empty or old shadow
  until it moves.
- **15:** `progress` counts an entry that is neither active, failed nor retired as pending. A recipe retired and
  registered again is in that state until somebody starts it. Only material types of a running program retire
  pipelines, so the gallery in CI does not reach this.
- **16:** a device keeps at most 4000 samplers alive. With two at each try and a try every 30 frames that is about a quarter of an hour, then
  each further sampler fails with "out of memory, 0 bytes", which does not say what is missing.
- **17:** in `OnDevice::new` the atlas leaks when `ShadowBindings::new` fails: up to 256 MiB. In `Skies::advance` the
  first request is lost when the second fails.

### 18 to 23. Smaller cases

- **18:** `write_joints(cx, old)?` leaves `prepare` of an essential feature, so one palette too many costs the whole
  picture. The palettes of the current frame (`forward.rs:1019`) behave in the same way.
- **19:** `refresh` clears `entry.dirty` before the steps that can fail. "What is left stays to be done" is therefore
  not true for the sprite that failed.
- **20:** the scratch buffer holds the whole second level. For 16384×16384 RGBA8 it is 256 MiB; the texture fails with
  "scratch exceeds storage binding limit". Devices that allow larger bindings are not affected if the program asks for
  them.
- **21:** compute pipelines have no old version to fall back to while a reload is on its way.
- **22:** `area / around` is 0/0, and NaN is treated as an error on purpose.
- **23:** the example shows how a program should react, so it should answer an out-of-memory error with a lower level,
  as it does everywhere else.

### 24. Two documents

- `CommandsDropped` says "because a queue could not grow". It is also reported for a quarantined feature (3) and for a
  type that no feature reads.
- `PipelineCache::register` says 128 pipelines per shader root; the code allows 512 (`MAX_VARIANTS`).

### 25 to 28. Plausible

- **25:** batches are compared with the meshes to find replaced ones. After a failed frame there may be no batches, and
  the change is then marked as seen. Missing: a test that shows a wrong picture.
- **26:** `slot.next.take()` is followed by `slot.fail(..)?`. Missing: proof that `fail` returns the lost device in a
  state in which `recover` would have used the version.
- **27:** the 2D shaders clamp each sprite to 65504, not the sum in the 16-bit target. `inf * 0` in the filter gives
  NaN. Missing: a picture. The temporal and exposure shaders do guard against it.
- **28:** `ShaderLibrary::variant` hashes the source of every import, and `arrive` calls it for each pipeline whose
  module is still checked. Missing: a measurement. This is waste and no wrong result.

## Special point 1: can a pipeline stay pending for ever?

**Short answer: most likely yes, but the cause is not found. A slow machine does not explain the failure.**

**Why not a slow machine.** `gallery::compile` gives up after 10,000 frames, not after a time. On a slower machine
frames take longer too, so the number of frames needed hardly changes.

| | Frames until all 759 pipelines were there |
|---|---|
| Null backend, more than 400 galleries | no stall |
| lavapipe, 43 galleries, several processes at once | 533 to 1,714 |
| Limit | 10,000 |

- The longest pause without progress in the runs that recorded it was 0.8 s.
- In the failed CI run the other three tests of the file took about as long as in the rerun that passed (192 to 242 s
  against 194 to 214 s), so the machine was not much slower.
- The test failed 146 s after the last other test had ended. 10,000 frames of 2 ms sleep and 10 to 12 ms of drawing
  take 120 to 146 s. That fits one gallery that ran into the limit without getting on.

**Refuted by reading**

| Suspicion | Why not |
|---|---|
| Lost wakeup in the blocking pool of `pragma_async` | the queue is filled and read under one lock; its threads never end for idleness; one that cannot be started is an error or leaves the others at work |
| Dropped job | the handle then answers `Cancelled`, which counts as failed and gives another message |
| Swallowed compile error | sets `failed`; the test then says "pipelines failed" |
| A job that hangs in the driver | dropping the executor joins its threads, so the test would have hung and not failed |
| Shader module released too early | gives an error ("nobody uses it"), not an endless wait |
| Finding 15 | the gallery retires no pipeline |

**What to do.** Let `gallery::compile` stop after a time *without progress* (say 60 s) and print the pending keys, and
for each whether it waits for its module, for the pipeline or is cold. The next failure then names the place. The
renderer itself has the same blind spot: `PrewarmProgress` has numbers only.

For a player the effect would be small but lasting: the object is drawn with its fallback or not at all, and settings
that wait for this pipeline never come.

## Special point 2: device loss, settings, exhausted memory

**What holds.** A lost device is reported by every call and never causes a panic, as far as reading shows. A second loss after a recovery takes the same path,
and the features make their objects anew. Making room happens once per change of settings and does not loop by itself.
Quarantine keeps the rest of the picture. The window example answers correctly in all cases but 23.

**What does not hold**

| Scenario | What happens | Finding |
|---|---|---|
| Device lost, less memory afterwards | never recovers | 1 |
| Device lost while assets are applied | assets missing without a word | 9 |
| Device lost while settings come | the settings are forgotten | 10 |
| Settings changed in every frame | they never come | 2 |
| The same while memory is short | a wait for the GPU in every such frame | 2 |
| Out of memory in 2D or UI, the program removes the cause | the removal is thrown away | 3 |
| Out of memory, the feature starts again | needs more memory than before | 7 |
| Out of memory while a pipeline is made | missing until the end of the program | 8 |
| Large level, then a small one | 3D mesh memory stays taken | 6 |

## Special point 3: the Ultra hang and `6dd335f`

**Short answer: no, the work of one submit is not bounded for every setting, resolution and scene.** `6dd335f` is a
sound fix for memory (829 to 445 MiB on the way from High to Ultra, by its own message) and for a NaN in exposure and
history. It does not touch the amount of work.

One frame is one `submit_ref` (`core/src/renderer.rs:2516`), and `pragma_rhi_vk` makes of it one command buffer and one
`vkQueueSubmit` (`transfer/dispatch.rs:2644`). Windows resets a driver whose GPU does not answer for about 2 s.

**Bounded in each frame**

| Part | Bound at Ultra |
|---|---|
| Shadow tiles | 32 tiles of at most 2048², plus copies from the cache; any `u32` is accepted as the setting |
| Probes, light patterns | one side or one blur step; one texture |
| Impostors | 4 pictures and 200,000 triangles |
| 2D shadows | 32 lights × 4096 rays × at most some 2,900 steps, about 0.4 billion samples per view |
| Bloom, smoothing, enlarging | a fixed number of passes over the picture |

**Not bounded**

1. **Shadow triangles.** Each tile draws *all* casters in reach. 32 tiles over a scene of 2 million triangles are
   64 million triangles in one submit.
2. **Lamps per pixel.** Up to 255 in a cluster, each with up to 8 shadow comparisons. At 1920×1080 that is over
   4 billion comparisons for one layer of surfaces, and more with overdraw when the prepass is off.
3. **Number of views**: cameras, render textures, split screen. Every limit above counts per frame or per view, never
   for the sum of all work.
4. **The first frame after a change.** After a change of settings, `recover` or `make_room` all shadow tiles, tables and
   histories are made at once. Surroundings that appear or change at once take some 70 million samples at Ultra in that
   one frame.
5. **Uploads and mips.** All assets that arrive in a frame are uploaded and get their mips in that frame. Nothing limits
   the number of bytes.
6. **Overdraw in 2D and with transparent materials.**

Nothing notices a slow GPU in time either: the dynamic resolution knows the CPU time and the interval between
pictures, not the time of the GPU, and works only when it is switched on.

**What this means for the GTX 650.** Point 4 fits the report best: the change to Ultra puts the most expensive frame
right after the change. That is a likely explanation and no proof; memory pressure fits as well.

**What would make it safe,** the owner's choice: spread the first frame after a change over several; split a large
frame into several submits; or measure GPU time and lower the shadow tiles per frame above a limit. A setting would then
be reached a little later and never be refused.

## For the owners of the RHI and the core

- **Waits without an end** (`pragma_rhi_vk`): `wait_semaphores(.., u64::MAX)` in `transfer.rs:1178`,
  `transfer/staging.rs:672` and `transfer/present.rs:908`, `wait_for_fences(.., u64::MAX)` in
  `transfer/graphics.rs:966`. `Gate::drain` in `transfer/jobs.rs` waits for the driver in the same way. If the GPU hangs
  and the driver does not reset it, the program hangs too. `docs/architecture.md:1003` says "No call blocks
  indefinitely". Wanted: a time limit that ends in `DeviceLost`.
- **No sampler left** is reported as out of memory with 0 bytes. Wanted: an error that names the limit.
- **GPU time of a submit** is needed for a limit on work (special point 3).
- Nothing was found in `pragma_async`; its blocking pool was read in full.

## What was read

**In full** (without the tests inside the files, unless noted)

- *core:* all sources and shaders, except the last methods of `commands.rs`.
- *3d:* `shadows`, `shadow_fit`, `soft_sun`, `registry`, `quality`, `surroundings`, `probes`, `groups`, `motion`,
  `material_types`, `night_sky`, `night`, `sky_tables`, `patterns`, `data`, `batch`, `object`, `lod`,
  `ambient_occlusion`, `rich`, `stars`, `heavens`, `inputs`, `scene`; all shaders but part of `materials`.
- *2d:* `tiles`, `sprite`, `light`, `occluder`, all of `scene/` and `ui/`; all shaders.
- *post:* all sources and shaders. *renderer* (the facade) and *vfx* (a stub): all.
- *window:* `main`, `memory`, `view`, `script`.
- *samples:* `gallery`, `sdf_geometry`, `bounce_light`, `soft_materials`, their shaders and those of `toon_material`.

**In part**

- *3d:* `forward` (to line 3795 of 4126), `visibility` (gaps at 1100–1264 and after 2000), `impostors`, `lights`,
  `morphs`, `material`, `extras` (the last 5 to 10 %), `pipelines` (to 886), `geometry` (to 520), `outline` (to 419),
  `debug` (to 646 of 768), `atmosphere` (checks only), `materials.slang`.
- *2d:* `camera` (from line 150). *samples:* `toon_material/src/lib.rs`, `gallery/tests/extensions.rs` (one test).
- *RHI:* only what the special points needed.

**Not read**

- *3d:* `material_type.rs`, `lib.rs`. *2d:* `atlas`, `drawable`, `layer`, `lib`, `shape`, `slice`, `text`.
- *window:* `flat.rs`, `many.rs`. The examples in `crates/pragma_renderer/examples`, `tools/`, and the tests, which were
  only searched when a finding needed it.

**Skipped as generated:** `shaders/package.rs`, `shaders/manifest.json`, `shaders/compiled/*.spv` in every crate and
sample.

## What was run and what was only read

- **Run on the null backend:** the reproductions of 1, 2, 3, 5, 6 and 7, each twice.
- **Run on lavapipe and on the null backend:** the gallery start of special point 1.
- **Not run:** the repository's own test suite, apart from one try of `the_prepass_changes_nothing`, which was stopped
  after 110 s without a result. No real GPU, no window, no Windows.
- Everything else is from reading. Numbers for GPU work are arithmetic from limits in the code, not measurements.
