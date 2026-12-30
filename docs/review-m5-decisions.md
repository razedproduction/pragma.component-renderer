# A look back at the decisions, before M6

2026-12-30, of `main` at `3a06362`. The question: do the decisions behind the renderer hold against the owner's principle: **flexible**, **reliable**, **fast in all scenarios**. No product code was changed. The owner decides what is repaired.

## Summary

The base holds. Precision at 1.5 × 10¹¹ m, recovery of a lost device, the same picture on one and four workers, 2D without 3D, and a scene of one's own in place of `Scene3d` all worked from outside, without a message of the validation layer.

There are 21 findings: 5 of high importance, 9 of medium and 7 of low. Two patterns stand behind most of them:

- **What is not at the wheel is not told.** The renderer reports well what it refuses. It reports badly what waits, what is cut by a shared limit, and what is dropped while something else is broken.
- **One of each.** One world, one list of features, one set of settings, one shadow atlas for each renderer. That is right for a game with one camera and in the way of an editor.

The five that matter most:

1. `render()` can wait without limit for a pipeline when the program's threads are busy (F1).
2. A feature in quarantine loses all changes of its scene, so after its return the picture is wrong (F2).
3. `RenderSettings` can be neither copied, compared nor saved, and applying one resets all that it does not name (F3).
4. All cameras share one sky, one sun and one scene (F4).
5. The 65,537th occupied cell of the world is refused by order of arrival, also when it holds what is right in front of the camera (F5).

F3 and F4 change the public API, so they are cheapest now. F1 and F2 are faults of reliability.

**How to read the evidence.** *Run*: seen on lavapipe with a program of [`review-m5-decisions/`](review-m5-decisions). *Read*: from the code only. lavapipe says nothing about the speed of a GPU, and nothing here is concluded about it.

## Findings

Size: S is up to a day, M some days, L a week or more. These are guesses. "Before M6" is a recommendation.

| | Problem | Place | Breaking case | Kind | Direction | Size | Before M6 | Evidence |
|---|---|---|---|---|---|---|---|---|
| **High** | | | | | | | | |
| F1 | The thread of the frame waits without limit for a pipeline that is made in the background | `core/src/pipeline.rs:546` `finish_now`, `:511` `require_compute`, `:276` `arrive`; #212 | the executor's threads load a level; a prewarmed scene turns its atmosphere on: one frame took 5.2 s, as long as the thread was kept | crutch | compile on the frame's own thread what has not begun; leave out or fall back with a warning when it takes longer | M | yes | run |
| F2 | While a feature is in quarantine, commands for it are thrown away | `core/src/renderer.rs:2742`; #15, #109 | a sprite is removed and another added in that time: after `retry_feature` the removed one is back and the new one is missing, for good | crutch | a feature in quarantine still gets `extract`, or the report says that its scene must be given again | M | yes | run |
| F3 | `RenderSettings` has no `Clone`, comparison or form for a file, and a new one replaces all | `core/src/frame.rs:514`; #34, #207 | `High`, then one change of the shadows from a new value: the tier of `High` is gone, without a word | compromise, about to become a crutch | bounds on `set` while nothing is published; levels as differences | M to L | yes, the bounds | run |
| F4 | One `Environment`, one sun and one set of objects for all cameras | `3d/src/scene.rs:700`, `:441`; #23 | an editor's preview of a material, a room behind a portal, a cockpit's screen: the sun of the world lights them all | compromise, unwritten | a scene id at cameras, lights, instances and environments, with a default one | L | decide the API, build later | run |
| F5 | 65,536 cells of 1024 m for all that is in the world; the next one is refused by order of arrival | `core/src/spatial.rs:24`, `:535`; #73 | 70,000 rocks 2 km apart, then a station 30 m ahead: the station is not drawn, thousands of invisible rocks are kept | compromise, with a wrong choice of victim | objects that no camera reaches give up their cell; or cells that grow with emptiness | M | yes | run |
| **Medium** | | | | | | | | |
| F6 | A queue that is full for a moment makes a pipeline fail for good | `core/src/pipeline.rs:679`, `:724`, `:951`; #15 | a prewarm of 304 pipelines and a queue of 4: 240 fail; an atmosphere is then left out in every frame although nothing is wrong with it | crutch | "overloaded" means "later", not "failed" | S | yes | run |
| F7 | A pipeline can stay pending for ever, and nobody says so | `core/src/pipeline.rs:603`, `core/src/runtime.rs:30`; #15, #207 | busy threads: a loading screen that waits for `pending == 0` never ends; `FrameReport::settings` stays `Waiting`; no warning in 3,729 frames | crutch | a warning after some frames without progress; begun and never begun counted apart | S | yes | run |
| F8 | A mesh has one of two vertex layouts, and the steps for a feature name one | `core/src/assets.rs:1305`, `:1372`; `docs/shaders.md` "A feature with shaders"; #45 | a ball of radius 1 is drawn as rubbish by a feature written after the page, without an error | crutch | say it in the steps and at `GpuMesh`; a call that gives the layout of a mesh | S | yes | run |
| F9 | Some choices are still changed or ignored in silence | see [the list](#f9-choices-that-disappear); #242 | `Camera::resolution = Scale(0.3)` is drawn at full size; the same value in the settings is an error | crutch, small ones | finish what #242 began | M | yes | run, partly read |
| F10 | Shadows that do not fit are left out, and only a counter knows | `3d/src/shadows.rs:34`, `:1237`, `:1445`; #21 | defaults and a fifth camera: its sun has no shadow; the 65th lamp has none on any card and with any settings | compromise | smaller cascades before none; the number of lamps as a setting; a warning | M | the warning | run, lamps read |
| F11 | The list of features is fixed when the renderer is made, and two of a kind are not refused | `core/src/renderer.rs:1147`, `:1421`; #13 | two `Scene3d` are accepted, then every frame is an error that names neither cause nor remedy | compromise | refuse equal names; add and remove at run time | S; M | equal names | run, the rest read |
| F12 | `Scene3d` is replaced whole or not at all | `docs/extensions.md` "Replacing what is built in"; `3d/src/scene.rs:138`; #103 | a projection of one's own (headset, portal, tiled wall); a light model for all materials; other culling | compromise | the projection first, as a matrix; the rest by need | S for the projection | the projection | read |
| F13 | The RHI waits for the GPU without limit | `pragma_rhi_vk` at `e7c6ad5`: `transfer/graphics.rs:966`, `transfer/staging.rs:672`, `transfer/present.rs:908` | a GPU that hangs and is not reset by its driver: `render` never returns | for the owner of the RHI | a limit that the caller gives, then a lost device | not known | report it now | read |
| F14 | About a million resident slots for instances, lights and materials together | `core/src/gpu.rs:34` (128 bytes), `core/src/requirements.rs`, `core/src/renderer.rs` `required_limits`; #69, #74 | a world with 1.1 million single objects on a card with gigabytes: refused at 128 MiB, the default limit of WebGPU | compromise, with a way out that no page names | name `required_limits` in the error and in the docs | S | the text | read |
| **Low** | | | | | | | | |
| F15 | World sprites get the light of the 3D scene and not its shadows, and the API does not say so | `2d/src/layer.rs:101`; #166 | a person as a sprite in the shade of a house is as bright as in the sun | honest compromise | one sentence at `scene_lights` | S | the sentence | read |
| F16 | An overlay layer is described as "in display space", but its places are those of the camera | `2d/src/layer.rs:36`; #149 | a HUD placed in pixels is off the screen; it needs a camera of its own | compromise | an example of a HUD | S | no | run |
| F17 | A feature put around another loses what the trait gets later | `core/src/feature.rs:119`; #13 | a wrapper that does not pass on a new method with a default: the inner feature quietly does without it | compromise | say it in the docs, or a helper that passes all on | S | no | read |
| F18 | Morph targets are kept in full floats | `core/src/assets/morph.rs`; #204, question 34 | 52 shapes of 5,000 moved points with normals and tangents: 10.4 MB for one head | honest compromise | leave it | M | no | read |
| F19 | Impostors missed their goal | roadmap, question 10; #205 | 0.63 and 1.07 where 0.6 and 1.05 were the goal | honest compromise | accept it | none | close the box | read |
| F20 | The first texts that a stranger reads are old | `README.md:32` "M2 in review"; `pragma_renderer/src/lib.rs:4` "M1" | who comes to the project takes shadows, 2D and settings for missing | — | write them anew | S | yes | read |
| F21 | All times are of one card | roadmap, "The end of M5"; M6 asks for a newer one | not known: whether the choices that were made by its times are right elsewhere | open | see [below](#f21-one-card) | S | yes, as planned | read |

`core`, `2d` and `3d` in the places are `crates/pragma_renderer_core`, `_2d` and `_3d`.

## The known suspects

| Suspect | Answer |
|---|---|
| One sky for all cameras | It is more than the sky: sun, fog, surroundings and objects are one for each renderer. A compromise that no decision states. Settle the API before publishing (F4) |
| World sprites receive no shadows | An honest compromise: the roadmap gives the reason and the cost. What is missing is a word to the developer (F15) |
| Full floats for morph targets | An honest compromise. It costs memory only. The layout is not public, so half floats can come later without a break (F18) |
| The impostor goal | Accept it. It is chosen for each mesh, off by default, and the docs say when it is worth it. Both numbers are of one GTX 650 and were not checked here (F19) |
| Can a pipeline stay pending for ever? | **Yes.** The renderer depends on threads of the program and has no limit of time. A caller sees `pending > 0`, `SettingsState::Waiting` and `compiling_pipelines() > 0`, for ever and without a warning. Pictures go on in the mode that is there (F7). If a feature needs the pipeline in this frame, `render` does not return (F1). A full queue instead makes it fail for good (F6) |

## Details

### F1: a frame that waits for the program's threads

`PrepareContext::require_compute_pipelines` and `finish_now` make cold pipelines at once. For those that a prewarm has begun they wait, with `device.wait_compute_pipeline`. "Begun" also means *in the queue*. If the threads of the executor are at work on something else, nobody makes the pipeline, and the frame waits for them.

`probes starved`: one blocking thread, held by a job of the program. All pipelines are prewarmed. The scene is drawn without trouble. Then the program sets an atmosphere:

```text
  2 s of frames later: PrewarmProgress { ready: 60, pending: 244, failed: 0 }, 0 warnings
  a frame with an atmosphere took 5.233202079s, stalls 3, warnings []
```

The job was let go after 5 s. Without that the call would not have returned. If the job itself waits for the next frame, it is a deadlock.

The same call is used by the sky tables, the surroundings, the stars, morph targets, reflection probes and automatic exposure, so any of them can do it. `docs/architecture.md:1001` says "No call blocks indefinitely", and #15 is named "degrade, never stall".

Prewarming makes it worse: without it the same frame makes the pipelines itself and is only slow. So whoever follows the advice is hit. A job that has not begun can be taken back and compiled on the frame's thread. Whether the RHI can take one back is not known; ask its owner.

### F2: quarantine loses the scene

A feature that fails is left out, and `retry_feature` brings it back. In between, "commands of types no active feature drains are dropped". `init` restores what was on the device, but the CPU side of the feature missed all changes. `probes quarantine`:

```text
  before: left [0, 255, 0], right [0, 0, 0]
  the next frame: Presented, [CommandsDropped { count: 2 }], quarantined ["flaky 2d"]
  after the retry (the left one was removed, the right one added): left [0, 255, 0], right [0, 0, 0]
```

- Nothing repairs it later: the program has an id of a sprite that the scene never got.
- The renderer retries by itself after other settings (#213), so it can happen without the program's hand.
- The documentation of `CommandsDropped` gives another reason: "because a queue could not grow".
- In a game in 2D the picture is empty while the outcome says `Presented`: `Scene2d` is optional even when it is all there is.

The UI path does not have this fault: its pages have a mirror that takes every command (#109). That is the pattern to follow. The failure in the probe is made by a wrapper around `Scene2d`; the way through the renderer is the real one.

### F3: settings as a value

- `set` takes any `Send + Sync + 'static`. So `RenderSettings` cannot be cloned, compared, or written to a file. The roadmap promises all three ("Settings that a project owns").
- `apply_settings` takes the whole value, and `settings()` lends a reference. To change one thing, a program has to build all of it again: `quality_settings(level)`, then each of its own changes. Otherwise the rest falls back to the defaults. `probes silent`: `High` sets `PbrSettings`; after a new value with `ShadowSettings` alone it is `None`.
- A type that nobody reads is taken without a word (F9).

Adding `Clone + PartialEq` and a form for a file to `set` later breaks every extension that has a type without them. The bounds are worth deciding before M6 adds settings for particles, decals and grading. How a project's own levels work can follow.

### F4: one world for each renderer

`far_world` gives a cockpit's screen a camera, a model and a lamp on a render layer of their own. The sun of the world lights the model all the same, because `DirectionalLight` has no layers. The model came out white at an exposure for a room. A second `Scene3d` is no way out (F11), and a second renderer has its own device and shares nothing.

What a camera can have for itself today: `Camera::fog` on or off, a plain background, exposure, layers of objects and lamps. What it cannot: a sky, a sun, surroundings, an atmosphere. Lamps on a layer light every object that such a camera sees.

A cheap first step is layers for the directional light and more than one of them. It does not solve the preview of a material under another sky. A `SceneId` at cameras, lights, instances and the environment does, and with a default it changes no program. Its cost is that the light data, the surroundings and the cascades are kept for each scene. Added after publishing it touches most public types of `Scene3d`.

### F5: cells

An object is stored in a cell of 1024 m. #73 states the limit of 65,536, and the refusal is reported with its count and reason. That part is good. The fault is who is refused. `far_world`:

```text
  frame 38: warning ContentSkipped { kind: "mesh instance", count: 4468, error: LimitExceeded { limit: "spatial cells", required: 65537, available: 65536 } }
  objects CullCounts { …, frustum: 65537, small: 65534, drawn: 5 }
  the station in the middle: [123, 144, 182]      (the planet behind it; the station is red)
```

The renderer draws 5 objects, holds 65,536 cells for rocks that nobody sees, and refuses the one thing in front of the camera. Removing another object does not help, since a rock that waited longer takes its cell. A program can only remove enough rocks itself. The number is reached by things that are far apart, not by many things: 70,000 trees in a forest take a few hundred cells.

What the table costs each view at 65,536 cells was not measured.

### F6 and F7: overload and waiting

`probes overloaded` prewarms 304 pipelines with a queue of 4: 240 `PipelineFailed` with `Overloaded { capacity: 4 }`, and an atmosphere is left out in each later frame. A prewarm by hand with a longer queue brought all 304. So the state is not lost, but only a program that knows this gets out. The default queue is 1,024, so a program meets it when it shares the executor with its own loading.

`probes waiting` asks for `Msaa4` while the threads are busy. After 3 s and 3,729 frames the report says `Waiting`, 7 pipelines compile, and there are 0 warnings.

Two things around it:

- The executor is given in three places: `Scene3d::with_executor`, `Renderer::set_executor` and `Renderer::prewarm`. With the first alone the report says `Current` while the pipelines of the new mode are still on their way, so it looks finished when it is not. Seen with the same probe before the second call was added.
- `PrewarmProgress::pending` counts pipelines that nobody has asked for as well. A loop over `pipeline_keys()` without a prewarm of all of them never ends. The word "deferred" in its documentation is the only hint.

### F8: two layouts of vertices

A mesh gets the compact layout if its size and its texture coordinates allow it, else the wide one. The page for feature authors gives one `VertexBufferLayout`, and `GpuMesh` says "static ones use `VERTEX_ATTRIBUTES`", which is true for compact meshes only. My first version of `own_part` followed it: the cube was right and the balls were a heap of triangles. The size of the mesh decides, so it works in a test and fails with real content.

The example `custom_shader` skips wide meshes, which hides them without a word. `samples/sdf_geometry` does the same.

### F9: choices that disappear

#242 made `SettingIgnored` for `soft_sun` and `wide_lamps`. These remain:

| Choice | What happens | Evidence |
|---|---|---|
| `Camera::resolution` with a scale outside of 0.5 to 1 | drawn at full size (`3d/src/forward.rs:2183`) | run |
| Settings of a feature that is not there, such as `BloomSettings` without `Develop`, or any type at all | taken; the report is empty | run |
| A camera whose target is gone | not drawn, no `StaleId`, no warning (`3d/src/forward.rs:2118`; 2D: `2d/src/scene/mod.rs`, `add_views`) | run for 3D |
| `ViewDesc` of a feature with a number of samples other than 4, `Temporal` without an identity, a resolution that cannot be made | 1 sample, `Off`, `Native` (`core/src/feature.rs:1287`) | read |
| A scale under 0.5 | an error in the settings; a fixed size does the same without one | run, read |

Each is small. Together they mean that a developer cannot rely on "no word, so it works".

### F10: room for shadows

With the defaults the atlas is 4096 wide and the sun takes 4 × 1024² for each camera. `probes worlds`, cameras with a sun:

```text
  4 cameras: shadow views 16, starved 0, warnings []
  5 cameras: shadow views 16, starved 4, warnings []
  6 cameras: shadow views 16, starved 8, warnings []
```

An editor with four views and a preview, or a game with a minimap in 3D, is there. The answer for lamps is good: they get smaller while not all have room. Cascades do not, and the documentation of `ShadowCounts::starved` speaks of lamps only. A program can set `cascade_size` or `atlas_size`, if it finds the counter.

At most 64 lamps have shadows in a frame. It is a constant, so a strong card cannot have more.

### F11 and F12: what can be replaced

`own_part` shows that a scene can be replaced whole, and that is a strong result. In between it is thin:

- No public call adds, removes, turns off or reorders a feature after the start. A game that turns off ambient occlusion in its menu needs the feature to have a switch, or a new renderer.
- The order of the list matters, and a wrong one is not reported.
- `Projection` is perspective or orthographic. `ViewDesc::new` takes any matrix, but only for views of one's own features, and `Scene3d` draws its cameras only. So a headset with uneven eyes or a portal with a cut near plane is not possible with the built-in scene.
- Culling, clusters, shadows and the light of materials cannot be exchanged one by one. The docs say so honestly for sun and lamps.
- Scene geometry of an extension casts no shadows, and sprites have no materials of their own (#153). Both are written down. Vertices moved by material types are planned for M6a.

### F13: for the owner of the RHI

The waits for fences and semaphores have a limit of `u64::MAX`. A driver that resets a hung GPU ends them with a lost device, and the renderer handles that well. Without a reset the program hangs. How often that happens is not known. A test with a shader that never ends on a card without a timeout would settle it.

### F21: one card

The choices that rest on times (a depth prepass only with lamps, clusters on the CPU, where materials are read, the size of impostors) come from one GTX 650. M6 already begins with a measurement on a newer card. Measure these choices again there before M6 builds on them. Three more claims have no test or measurement behind them that I found:

- the budget of 1 ms for the culling of 100,000 objects as a guard; its bench is planned for M8,
- `Ultra` on a card that can carry it,
- "zero heap allocations per steady-state frame" (`README.md:141`) for a real scene; the README itself limits the guarantee.

## The twelve questions

| | Question | Answer |
|---|---|---|
| 1 | Freedom | whole features yes, parts of `Scene3d` no: F11, F12 |
| 2 | Silence | the remaining cases: F3, F7, F9, F10 |
| 3 | Failure | a lost device holds; quarantine and busy threads do not: F1, F2, F6, F13. Exhausted memory was read, not run: the renderer gives back what it can and tries once more (#213) |
| 4 | Growth | single walls that are shared by all: F5, F10, F14. 4,096 lights for a view and 255 for a cluster are reported |
| 5 | Unused | holds: pure 2D has 8 passes for three views with lights and shadows, and none of 3D |
| 6 | Scenarios | 2D and distance hold; several cameras do not: F4, F10 |
| 7 | Change at run time | objects, lights, materials and levels hold; settings and features: F3, F11 |
| 8 | Same result | holds for workers and after a lost device, run. A replay needs the same executor, read |
| 9 | Burden | F3, F7 (three executors), F8, F16 |
| 10 | Borders | F13 belongs to the RHI. A job taken back (F1) may need it too. Nothing was found that the renderer does for the engine |
| 11 | Trust | F1 contradicts a sentence of the architecture; F20, F21 |
| 12 | Later | F3 and F4 first, then F11 and the projection of F12 |

## Decisions that hold

- **Places in cells and spatial frames** (#29, #73): the ship's picture did not change by one pixel while it drove 30 km at 1.5 × 10¹¹ m, and a house on a planet stood where it should. Only the number of cells is a finding.
- **Commands with ids at once** (#11, #30), and ids that outlive a device (#14).
- **Lost devices** (#14, #125): the same picture byte for byte after a simulated loss, also with a feature of one's own.
- **Features on a blackboard** (#13, #97): 2D sprites were hidden correctly behind the cube of a scene that the renderer knows nothing of.
- **The tone curve as a feature** (#103, #113): writing `Output` was enough.
- **The program chooses the adapter** (#68), and refusal below a stated minimum (#69).
- **Errors with a count and a reason**: `LimitExceeded { limit, required, available }` told at once what was wrong in every case that is reported.
- **Compiled shaders in the crate, one tool for extensions** (#66, #67): my shaders built at the first try.
- **Time as an input** (#42): two runs and any number of workers have the same hash.
- **Making room before giving up** (#213) and **settings that wait** (#207), apart from F7. Read only.

## The three programs

They are in [`review-m5-decisions/`](review-m5-decisions), a workspace of its own that neither the renderer's workspace nor its CI knows. They use the facade crate and its public API.

```bash
cd docs/review-m5-decisions && cargo run --release --bin game_2d
```

Likewise `far_world`, `own_part` and `probes [starved|waiting|overloaded|silent|quarantine|worlds]`. Pictures go to `pictures/`. `PRAGMA_ADAPTER` names another adapter than lavapipe.

### (a) `game_2d`: a 2D game

A tile map, a hero, a torch with shadows, a HUD, a minimap, 200 bullets for each frame, a tile dug out, levels of quality, another level.

- **Worked:** all of it, with 6 draws, a minimap from a second camera without any 3D, and a change of quality at run time.
- **Stuck:** the HUD did not appear (F16). `Camera2d::over` was the answer, found by reading the source.
- **Not said by the docs:** how to begin. There is no example of a game in 2D, only tests and `render_sim`.
- **By hand:** changing the level means keeping and removing each id. There is no way to clear a scene or to remove a group of things.

### (b) `far_world`: an enormous world

A planet in a frame that turns, a ship in a frame of its own, a landing, a cockpit's screen, a belt of 70,000 rocks.

- **Worked:** the precision, with objects of 1 m and 6,371 km in one picture, and moving frames.
- **Impossible:** light of its own for the cockpit (F4), and more than 65,536 places far from each other (F5).
- **Not said:** what a program should do at that limit. #73 has the number; the pages for users do not.

### (c) `own_part`: the main part replaced

No `Scene3d`: objects, camera, sun, sky and tone curve are of the program, with Slang shaders of its own. `Scene2d` draws into the same picture.

- **Worked:** depth between my cube and a sprite, precision at 10⁹ m, a lost device, 1 and 4 workers with the same hash and pixels. About 400 lines, a third of them descriptions of pipelines.
- **Stuck:** the vertex layout (F8), which cost the most time of all.
- **By hand:** `DrawObject` wants a `MeshInstance` with a `MaterialId`, also in a scene without materials. After a lost device the feature has to forget its `DrawObject`s itself.
- **Not said:** how a feature writes `Output` in code. `docs/extensions.md` has one sentence; there is no sample.

## What was run and what was read

**Run**, all in `--release` on lavapipe (llvmpipe, LLVM 20.1.2, Mesa 25.2.8, Vulkan 1.4) with four CPU cores: the three programs and six probes. The three programs were run once more with validation and synchronization validation (`tools/validated.py`): no message. The probes were not.

**Read:** README, CONTRIBUTING, the architecture, the pages for extensions and shaders, the roadmap's plans, gaps and end of M5, and `DECISIONS.md`, the longer rows only in part. The public API of all crates. Of the implementation: most of the core, the 3D scene, shadows and forward pass in part, the public types of 2D.

**Not covered:**

- Real cards, windows, Windows, drivers other than lavapipe, and every question of speed.
- Exhausted memory was not run.
- The renderer's own tests were not run; their results in the roadmap are taken as given.
- `pragma_renderer_post` beyond its settings, text and slices of the 2D scene, the editor's picks and outlines, replay, hot reload.
- Growth of lights, materials and views by 10 and 100 times was read, not run; only cells and shadow views were.
- Errors in single lines: that review runs beside this one.
