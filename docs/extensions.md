# Writing an extension

How a crate of your own adds to the 3D picture without a fork. There are four ways in, and most
techniques need one or two of them:

| You have | Use | Sample |
|---|---|---|
| Light: global illumination, reflections, occlusion, shadows of your own | [Lighting inputs](#lighting-inputs) | `samples/bounce_light` |
| Shapes that are no meshes: voxels, distance fields, terrain, water | [Scene geometry](#scene-geometry) | `samples/sdf_geometry` |
| Another look for meshes | [Material types](#material-types) | `samples/toon_material`, `samples/soft_materials` |
| A look that changes while the program runs | [Types that come and go](#types-that-come-and-go) | `samples/gallery/examples/soft.rs` |
| A need to know what the scene has: culling, decals, ray tracing | [Scene data](#scene-data) | `samples/gallery/tests/scene_data.rs` |

Anything else, such as a pass after the scene or an effect on the finished picture, is an ordinary
`RenderFeature`: [Shaders](shaders.md#a-feature-with-shaders) has the steps, and `examples/custom_shader`
is one.

The samples are a workspace of their own that sees only the public API. Look at all of them at once:

```bash
cd samples
cargo run --release -p gallery -- --adapter any --out target/pictures
```

The decisions behind this page are #96 to #105 in `DECISIONS.md`.

## A crate

1. Depend on `pragma_renderer`. Everything is under `core`, `d3`, `pragma_rhi` and `pragma_math`.
2. Put the shaders in `shaders/`, with a `shaders.toml` that names the crates to import from:

   ```toml
   crates = ["pragma_renderer_core", "pragma_renderer_3d"]
   ```

3. Compile them and commit the result. Users of your crate need no compiler.

   ```bash
   python tools/shaders.py fetch
   python tools/shaders.py build path/to/your/shaders
   ```

   The tool is one Python file without dependencies. From another repository, run it out of a clone of this
   one: it finds the modules to import through `cargo metadata` of **your** crate, in the revision that you
   depend on.

4. After an update of the renderer, build again. If a module that you import changed, making your shader fails
   with `ShaderError::Stale` and says so; nothing reads data at old offsets.

## The order of a frame

`prepare` of all features runs first, in the order of the list given to `Renderer::new`. Then, for each view,
the passes are declared in stages. Every feature is called for a stage before the next one begins:

| Stage | Who | What is there afterwards |
|---|---|---|
| `Depth` | `Scene3d`, scene geometry | `SceneDepth`, if the view has a prepass |
| `Lighting` | your light | what `LightingInput::set` was given |
| `Opaque` | `Scene3d`, scene geometry | `SceneColor`, `SceneDepth`, `SceneObjectIds` if the view has ids |
| `Transparent` | `Scene3d` | what lets light through, in `SceneColor` |
| `AfterScene` | `Scene3d`, yours | `SceneMotion`, if somebody needs it |
| `Upscale` | `Smooth`, `Upscale` of the post crate, or yours | `SceneColor` in the size of the view; only in views with another [resolution](#quality-samples-and-resolution), and in those that are smoothed over time |
| `ObjectIds` | `Scene3d`, scene geometry | `SceneObjectIds`, only in views that are smoothed over time and only while somebody wants ids |
| `build` | outlines, debug lines, post, your effects | `Output` |

List `Scene3d` first and your features after it.

A prepass is not there in every view. Say in `prepare` that you need one, for each view:

```rust,ignore
cx.ask::<SceneDepth>(view);
```

That works in the frame it is said in, and whatever `DepthPrepass` is set to. In the stage, look with
`graph.written_slot::<SceneDepth>()` and do nothing when it is `None`.

## Light and the screen

Scene color is not in nits. All light that the renderer's modules give is in **scene units**: times `view.pre_exposure`, a power
of two that belongs to the exposure of the view (DECISIONS #111). So a shader that works with light from
`shade_surface`, `sky_radiance`, `local_light` or a `Material` has nothing to do. What you bring yourself, you scale once:

| You have | Write |
|---|---|
| a constant or a table in nits | `radiance * view.pre_exposure` |
| a color for the display: a marker, a label, a hologram | `display_color(rgb)`, which exposure, tone curve and fog leave alone |
| the same, blended | the opacity in alpha and `DISPLAY_BLEND` as the blend state |
| a value in nits to show or to store | divide by `view.pre_exposure` |

**Alpha of scene color** is how much of a texel is light of the scene: 1 for what is lit, 0 for colors for the display. The tone curve
is applied to that part. `surface_color` and `display_color` write it for you. (DECISIONS #113)

**Fog.** Material types are seen through the fog without a change. Scene geometry ends with `surface_color(surface, material, pixel)`, which has light, fog and the
alpha, or with `fogged(color, position)` once, last. Without fog that is one branch. What you draw over the scene in a pass of your
own gets fog only if it calls `fogged`. (DECISIONS #114)

**In Rust**, `ViewDesc::exposure()` is all of the exposure and `ViewDesc::pre_exposure()` the part that is in scene color already;
`view.exposure` in shaders is the rest, from 1 up to 2. A texture that lives longer than a frame holds light in the scene units of
the frame that wrote it: multiply by the new pre-exposure over the old one when you read it.

## Lighting inputs

A lighting input is a texture of a view that the lit shaders read at the pixel.

| Input | Meaning | Replaces | Needs depth |
|---|---|---|---|
| `IndirectDiffuse` | mean radiance around the surface, in scene units, weighted by the cosine | the built-in ambient light, by its alpha | yes |
| `Reflections` | radiance from the mirror direction, in scene units, blurred for the roughness | the built-in sky's reflection, by its alpha | yes |
| `AmbientOcclusion` | red: a factor on both of the above | | yes |
| `SunShadow` | red: a factor on the directional light | | yes |

"Needs depth" is about you, not about the renderer: to know which surface a pixel shows before it is lit, you
need this frame's depth, so `ask` for it. An input that comes from the last frame or is the same everywhere needs none.

1. The application makes the scene with `Scene3d::new().with_lighting_inputs()`. That compiles a second set of the lit
   pipelines; without it, a set input is reported and not used.
2. In `BuildStage::Lighting`, draw or compute your texture and call `LightingInput::IndirectDiffuse.set(graph, texture)`.

What nobody sets changes nothing, and a view in which nothing is set is drawn with the ordinary shaders. An alpha
below 1 blends: a technique that knows only what is on the screen leaves the rest to the built-in light, or to
the one before it, which `LightingInput::get` returns.

**Where is the surface?** `pragma.screen` has `screen_position(pixel, depth)` and `screen_normal(depth, pixel, position)`. The
normal is that of the flat surface through the neighbouring pixels; where a surface is one pixel wide it is the direction to the camera. Smooth normals of the meshes are in the slot `SceneNormals`: `cx.ask_all::<SceneNormals>()` in `prepare` as for depth, `graph.written_slot::<SceneNormals>()` in
`BuildStage::Lighting`, and in the shader `has_normal` and `decode_normal` of `pragma.normals`, which give the normal in the space of the view. They have no normal maps. The slot is empty in views that show scene geometry which writes no
normals, and a texel may have none: take `screen_normal` there. `AmbientOcclusion` in `pragma_renderer_3d` is written with these means alone, to copy from (DECISIONS #174).

**Data by place in the world**, such as probes, voxels or a distance field: bind it in your own pass, find the position of
each pixel from depth, and gather it there. Positions in shaders are camera-relative, so subtract
`ViewDesc::origin` in `f64` on the CPU, for each view. A small table can go into the frame's ring:

```rust,ignore
let (table, bytes) = cx.ring().alloc(size, RingUse::Table)?;   // read with `table_row(table.offset / 16 + row)`
```

The depth texture is bound as `TextureSampleType::Float { filterable: false }`, which is what Slang's `Texture2D<float>` is.

Transparent surfaces will not see these inputs: the textures hold one surface for each pixel.

## Exposure, bloom and what is remembered

A view that asks for [automatic exposure](architecture.md#exposure-m3-manual-m5-automatic-decisions-22) says so with `ViewDesc::auto_exposure`. `Develop` answers it, and so can a feature of yours, listed in its place: write
the slot `ViewExposure` in `build`, and if you like `SceneBloom` and `SurroundingLight`; their documentation says what is in them. The output pass reads what was written. If nobody writes `ViewExposure`, the view is shown with the
middle of its range and the next report has a warning.

What you draw **before** `Develop` is measured and glows, what comes after it does not: list a feature that adds light to `SceneColor` ahead of it.

To remember something of a view from one frame to the next, as an exposure or the picture itself, key it by `ViewDesc::identity`: the number of the camera, and its cuts. Another number of cuts means that what was before does not count. Views without an
identity remember nothing. A view that a feature of yours adds gets one by `with_identity`. Take the time between frames from `FrameInput` and never from a clock, or replays differ.

## Quality, samples and resolution

A camera or the settings choose a tier, a number of samples and a resolution for the scene. An extension that knows nothing of it keeps working:

| Yours | In `Low` | With four samples | At another resolution |
|---|---|---|---|
| Material type | its own variant with `TIER_LOW`, else that of `Medium` | nothing to do: the renderer makes the pipelines | nothing to do |
| Scene geometry | nothing to do; compile with `TIER_LOW` for the cheaper light | drawn after the meshes with one sample, without smooth edges, or say `MULTISAMPLED` | nothing to do |
| Lighting input | nothing to do | nothing to do: `SceneDepth` has one sample | nothing to do in a raster pass; in a compute pass read the used part, see below |
| Pass in `build` | nothing to do | nothing to do | nothing to do: everything has the view's size |

**Tiers.** `direct_light`, and with it `shade_surface`, is cheaper in `Low` once a type is compiled with `TIER_LOW = true`; ambient light is the same in both tiers. A type that calls one of them gains from the four variants: add them
to `shaders.toml`, each with and without `FADE` and `INPUTS`, as `samples/toon_material` does. `samples/soft_materials` has none and is drawn as in `Medium`.

**Smooth edges for scene geometry.** Say `const MULTISAMPLED: bool = true`, and make a second set of pipelines whose `MultisampleState` has a count of 4; `pass.samples()` says
which one a pass needs. The depth pass comes with both. End the color with `sample_color`: `surface_color` and `display_color` do that already,
a color of your own does not. A feature that draws in `BuildStage::Opaque` itself does the same with `RenderFeature::multisampled` and `ViewDesc::samples`.

**Views that are smoothed over time** (`AntiAliasing::Temporal`, `ViewDesc::is_temporal`). In the stages of the scene `pragma.view` has all matrices moved by a part of a pixel (`ViewDesc::jitter`), so a pass there has nothing to do. After
`Upscale` nothing is moved: a pass in `build` that tests `SceneDepth` against lines of its own sees depth that shakes by less than a pixel of the scene. Three things are for you:

- *Something of yours that moves* gets the motion of the camera alone and leaves a short trail. Draw it once more in `AfterScene` into the slot `SceneMotion`, with the depth test at equal: how far each point came since the last frame, as parts of the picture. `PrepareContext::last_view` is the view of the
  frame before, and `last_frame_pose` a spatial frame's place then, once you asked with `keep_frame_poses`.
- *Object ids*: there is no target for them in `Opaque`. Scene geometry is drawn once more for them by itself. A feature that draws in `Opaque` without it draws them in `ObjectIds`, where nothing is moved and everything has the size of the view.
- *A smoothing of your own*: answer `RenderFeature::smooths` and write `SceneColor` in the stage. `cx.ask::<SceneMotion>(view)` gives you the motion in any view with one sample that has a frame before it.

**A part of the targets.** With `RenderResolution::Dynamic` a frame uses the upper left part of its textures. The renderer sets the viewport of each raster pass in `Depth`, `Lighting` and
`Opaque` to that part; a pass that draws no picture of the view, as a table or a shadow map, says `RasterPass::full_size`. `view.viewport` is the used part in pixels and
`view.used` the same as a part of the texture: multiply texture coordinates with it. `ViewDesc::scene_size` has it for a compute pass.

**Pipelines.** They need threads: give the scene an executor with `Scene3d::with_executor`. Without, every view stays in the default mode and a warning says why.

## Scene geometry

Implement `SceneGeometry` and give `GeometryFeature::new(yours)` to the renderer. `init`, `extract` and `prepare` are those
of a feature. `draw` is called **once per pass**, not per object, with everything bound:

| Group | What | Who binds it |
|---|---|---|
| 0 | the view (`pragma.view`) | the renderer |
| 1 | the scene (`pragma.scene3d`), with the lighting inputs if `pass.lighting_inputs()` | the renderer |
| 2 | yours | you, through `pass.state()` |
| 3 | lists, resident objects, the ring (`pragma.draw3d`) | the renderer |

Make the pipelines in `init` against the `SceneLayouts` it gets, for these passes:

| `pass.kind()` | Targets | Depth |
|---|---|---|
| `Depth` | none | `Greater`, written |
| `Color` | `SceneLayouts::color_targets(pass.object_ids())` | `GreaterEqual`, written |

A depth pass has one color target more, `SCENE_NORMALS_FORMAT`, where `pass.normals()` says so. That is only so if you say `const NORMALS: bool = true`; else views that show something
of yours have no `SceneNormals`, and who wants them takes them from depth.

Return without drawing for a kind you do not know. Motion vectors will be another kind, and shadow maps may be one.

Rules that make it work everywhere:

- Take the projection from `pragma.view` alone: `clip_position`, `view_ray`, `screen_position`. A view may be orthographic
  today and a shadow map tomorrow.
- A shader that writes depth (`SV_Depth`) writes it **a hair farther in the depth pass** than in the color pass:
  `depth * 0.99999`. Two pipelines need not round alike, and the color pass must not fail against itself.
- Return `surface_color(lit_surface(position, normal, material), material, pixel)`, and it looks like a mesh
  with that material, with lamps, lighting inputs and fog; `shade_surface` is the light alone. If you compile the shader with `INPUTS` as well, say
  `const LIGHTING_INPUTS: bool = true`; without, your surface gets the built-in ambient light there.
- For shadows on your surface compile it with `SHADOWS` too, make pipelines against `SceneLayouts::scene_with_shadows`, say `const SHADOWS: bool = true`, and use them
  where `pass.shadows()`. Your surface casts none yet.
- For the light of `Environment::surroundings` the same with `SHADOWS` and `SURROUNDINGS`, `SceneLayouts::scene_with_surroundings`, `const SURROUNDINGS: bool = true` and `pass.surroundings()`. Without, it has the light of the `Sky` there.
- **Mirrors show it:** reflection probes draw the scene from their place, as views of their own that `ViewDesc::is_capture` tells apart, and call your geometry for them. A feature that is not a
  `SceneGeometry` says `fn in_captures(&self) -> bool { true }` if what it draws belongs into them; else its stages are not called there. They have no ids, no exposure of their own and no edges to smooth.
- Write `object_id(...)` into the second target when the pass has ids: that is all picks and outlines need.
- Say in `is_empty` when a view shows nothing of yours. It then gets no passes; an empty pass costs time too.
- Leave out what a view cannot see: `cx.sees(view, frame, &bounds)`.

A `DrawObject` with the box of the shape gives you the place, the object id and precision far from the origin:
`object_box(instance)` in the shader has its centre and axes.

If your code fails in `init`, `prepare` or `build_stage`, the feature is left out and the frame is drawn without it. When
`draw` fails, the commands of that frame are already half written: that one frame is skipped, and the next has no such feature. So
check what can fail in `prepare`.

## Material types

A type is one function in Slang:

```hlsl
import pragma.material;

struct Flat : IMaterialShader
{
    static float3 shade<let LIGHTS : bool>(ShadingPoint p)
    {
        MaterialParameters q = material_parameters(p.object);
        return p.material.base_color.rgb * q.rows[0].rgb * ambient_radiance(p.normal(), p.pixel);
    }
};
#define MATERIAL Flat
#include "pragma/material_entries.slang"
```

The included file has all entry points: vertices of every layout, skinned too, object ids, views with and without lamps.
Put the loop over the lamps into `if (LIGHTS)`; [Shaders](shaders.md#the-stable-interface) shows it. The type needs three variants
beside the plain one, for objects between two levels of detail and for lighting inputs:

```toml
[[variant]]
root = "my::flat"
defs = { FADE = true }

[[variant]]
root = "my::flat"
defs = { INPUTS = true }

[[variant]]
root = "my::flat"
defs = { FADE = true, INPUTS = true }
```

In Rust, add the type before the renderer is made, and put it on any material:

```rust,ignore
let mut scene = Scene3d::new();
let flat = scene.add_material_type(MaterialType::new(&SHADERS, "my::flat"));
// later
let mut shading = MaterialShading::new(flat);
shading.parameters[0] = [1.0, 0.5, 0.2, 0.0];
commands.set_material_shading(material, Some(shading));
```

- **Maps** and two textures of the type's own: [below](#maps-and-textures-of-a-type).
- **Parameters** are eight rows of four floats. Color, texture, metal, roughness and emission stay those of the
  `MaterialDesc`. Changing a parameter uploads 128 bytes and touches no object.
- **Without room** for its parameters on the device a material keeps the built-in look, each frame says so in its warnings,
  and the type comes as soon as something else is removed. The parameters are remembered meanwhile.
- **Two sides:** `MaterialType::new(..).with_two_sides()` in Rust **and** `#define MATERIAL_TWO_SIDED 1` before the
  `#include`. Nothing is culled, and `p.normal()` is on the side that is seen.
- **Pipelines** are compiled when the application calls `Renderer::prewarm` with the keys of `Renderer::pipeline_keys`.
  Until they are there, objects are drawn with the built-in shader and the material's own values, so no frame waits and
  nothing is missing. A type has 32 of them, and 64 in a scene with lighting inputs; they are compiled off the frame thread.
- A type whose shader is missing or stale is drawn as the built-in one, and each frame says so in its warnings.

Not possible yet: moving vertices.

### Holes, transparency, shadows and surroundings of a type

`MaterialDesc::alpha` works for types too: the entries discard where a masked material has a hole, before `shade` is called, and put the
alpha of a blended one behind the color that `shade` returns, which is without it. `p.material.base_color.a` has the alpha.
Each needs variants of the root:

| Variant | For | Without it |
|---|---|---|
| `ALPHA = true` | materials with `Mask` or `Blend` | those are drawn as built in |
| `ALPHA = true, INPUTS = true` | the same in scenes with lighting inputs | the same |
| `SHADOWS = true`, and with `FADE = true` | shadows on objects of the type, in views that have some | the type is drawn as ever, no shadow falls on it |
| `ALPHA = true, SHADOWS = true` | both | no shadow falls on them |
| `SHADOWS = true, SURROUNDINGS = true`, and with `FADE = true` or `ALPHA = true` | scenes with `Environment::surroundings` | the type has the light of the `Sky` there |
| the same three with `TIER_HIGH = true` | `PbrTier::High` | the type is drawn as in `Medium` |
| the same three with `PATTERNS = true` | scenes with a pattern in front of a spot light | the lamp shines on the type without it |
| the same three with `PROBES = true`, and with both `PROBES` and `TIER_HIGH` | scenes with reflection probes | the type has the light of the surroundings, or of the `Sky`, in their boxes too |

`SHADOWS` has the lighting inputs in it, so there is no variant with both. For the sun and the lamps the shader has to say where the surface is:

```hlsl
LocalLight sun = sun_light(p.surface(), p.pixel);           // not sun_light(p.pixel)
LocalLights lights = lights_at(p.surface(), p.pixel);       // not lights_at(p.position, p.pixel)
```

`ambient_light(surface, pixel)` has the surroundings with `SURROUNDINGS`, and `far_light(surface, material, pixel, occlusion)` darkens what is mirrored by less than what is diffuse.

`shade_surface` does it already. Without the surface the sun has no shadow, and those of lamps are less exact. Objects **cast** shadows whatever their type is, by their mesh and the alpha of
their material. `samples/toon_material` has all variants.

### Maps and textures of a type

A type gets the normal, roughness, metallic, occlusion and emission maps of its materials, and two textures of its own, when
both sides say so: `MaterialType::new(..).with_maps()` in Rust, and in the shader

```hlsl
#define MATERIAL_MAPS 1
import pragma.maps;

struct Cloth : IMaterialShader
{
    static float3 shade<let LIGHTS : bool>(ShadingPoint p)
    {
        // Outside of branches: it samples with derivatives.
        float thickness = type_texture_0(p.uv).r;
        ...
    }
};
#define MATERIAL Cloth
#include "pragma/material_entries.slang"
```

`samples/toon_material/shaders/toon/cloth.slang` is a whole one. What the shader finds in `ShadingPoint`:

- `p.normal()` has the normal map in it, in the world and on the side that is seen; `p.mesh_normal()` is without it.
- `p.material` has roughness, metallic and emission times their maps. The roughness has the bumps in it that are smaller than
  a pixel (DECISIONS #119), so use it as it is.
- `p.occlusion` is for ambient light only: multiply `ambient_radiance` with it, or give it to `far_light`. It is 1 in a type
  without maps.

```rust,ignore
let cloth = scene.add_material_type(MaterialType::new(&SHADERS, "my::cloth").with_maps());
let mut shading = MaterialShading::new(cloth);
shading.textures = [Some(thickness), None];
```

- `type_texture_0` and `type_texture_1` take any format, and are white where there is no texture. They use the sampler of the material
  (`MaterialDesc::sampler`), as its maps do.
- `SceneCommands::replace_texture` and the other commands for textures work as with maps: no object and no shading has to be set again.
- A type without `with_maps` ignores maps and `textures`, and its pipelines and bind groups stay the small ones.
- `DebugView::Normals` shows the normal map on types with one side. A type with two sides shows the normals of the mesh there.

### Types that come and go

A type can also be added, replaced and removed after the renderer was made (DECISIONS #122 to #125). The scene needs threads to compile on:

```rust,ignore
let scene = Scene3d::new().with_executor(&executor);
// later, in any frame
let program = MaterialProgram::from_package(&MaterialType::new(&SHADERS, "my::flat"))?;
let flat = commands.add_material_type(program);
commands.set_material_shading(material, Some(MaterialShading::new(flat)));
commands.replace_material_type(flat, other_program);
commands.remove_material_type(flat);
```

| A program from | Needs | For |
|---|---|---|
| `MaterialProgram::from_package` | nothing | types that are built with the program |
| `MaterialProgram::from_spirv` | nothing | files of a shipped game, mods |
| `MaterialProgram::from_slang` | the feature `hot-reload`, `slangc`, `Scene3d::with_shader_compiler` | editors |

- **No frame waits for a compilation.** The version that works draws until every pipeline of the new one is there; then all of it changes in one frame. A type
  without a working version is drawn as built in. A frame makes at most one shader module and starts four pipelines.
  Making the module is work on the frame's thread: 5 to 9 ms for the types of the samples on a desktop CPU, up to 15 ms on the PC with the GTX 650. In a game, add types on a loading screen.
- **The newest wins.** A replacement drops the one that is on its way and stops its `slangc`.
- **Materials keep** their parameters and textures when their type is replaced. Changing those never compiles anything. If the rows mean
  something else in the new program, set them again.
- **What became of it:** `renderer.frame_data::<MaterialTypeStates>()`, by id: the program that draws, the newest one, whether something is on its
  way, and the last error. An error is also one warning in the frame that finds it.
- **Errors in Slang** come one by one: `MaterialTypeError::messages` has severity, code, file, line and column. A generator that writes `#line 1 "node:12"`
  before the text of a node gets `node:12` back as the file, with the line in that node.
- **SPIR-V and Slang text** need `.with_two_sides()` and `.with_maps()` on the program where the shader has them, as `MaterialType` does.
- **SPIR-V from files:** store `SCENE_DATA_VERSION` next to it and give it to `from_spirv`, which refuses another one. `Plain` and `Fade` are
  needed, `Inputs` and `FadeInputs` as well in a scene with lighting inputs; those with `Alpha` and `Shadows` [as above](#holes-transparency-shadows-and-surroundings-of-a-type). The device validates the words, and what does not fit is an error; a shader
  that is valid and wrong draws something wrong. SPIR-V of strangers cannot make the renderer panic, but a valid endless loop can still
  cost the device, as from any shader: remove the type before `Renderer::recover`.
- **Only what is used is compiled:** the vertex layouts of the objects, the passes of the last 600 to 1200 frames, lamps when there are some. What is new
  is drawn as built in until its pipelines are there, so a type may show as built in for some frames when, say, its first skinned object comes.
- **A removed type** leaves its materials drawn as built in, with a warning. Its id is stale and never names a later type.
- **Limits:** 256 types, 2048 pipelines for all types that came at run time, 256 KiB of Slang, 512 KiB of SPIR-V for a variant.
- After a lost device all of it comes back. A recording replays if the same commands are sent, for types from Slang with the same `slangc`.

`cargo run --release -p gallery --example soft -- --adapter any --out pictures`, in `samples`, does all of this and prints how long it takes.

## 2D: views, layers and passes

What a feature of your own meets when sprites are there (DECISIONS #149, #152):

- `ViewDesc::is_overlay()`: a view over the finished picture, for overlay layers. It has no scene and no output pass. Skip it in `prepare` if you draw into `SceneColor`.
- A view of a 2D camera has a `SceneColor` and no `SceneDepth`: its version in the graph is 0. Clear depth to 0 there, or do not ask for it.
- `RasterPass::read_depth` tests against the scene without writing. The pass loads and stores the texture: `pragma_rhi` has no depth attachment for reading alone.
- `ViewDesc::with_layers` and `RenderLayers` say what a view shows, for sprites and meshes alike.
- Give ids only when `PrepareContext::may_have_object_ids(view)` says that somebody may ask.
- `Assets::missing_texture()` is what to draw when a texture has failed or gone.
- The place in the list of features is the order inside of a stage: `Scene3d`, `Scene2d`, `SelectionOutline`, `DebugLines`, `UiRenderer`.

### The lights of the 3D scene in your own shaders

`Scene3d` hands out what lights a 3D view, in view space and with its lists of lamps for each cluster, when a feature asks: call
`SceneLights::ask` on the one in `ExtractContext::table` in every `extract`, and read `SceneLights::of(view)` in `prepare`, after
`Scene3d` in the list of features. It is `None` in a program without `Scene3d`. The sprites of a layer with `scene_lights` do it this way.
For lights of your own, `pragma_renderer_core::clusters` does the assignment: `Grid::fit`, then `Lists::assign`.

## Scene data

Features after `Scene3d` read in `prepare`, and all passes with `PassContext::data`:

| Type | What |
|---|---|
| `SceneData` | for each view: group 1 with its offset, its range of instances, its number of lights, its clusters |
| `VisibleObjects` | which instances each view shows and at which level; `resident()`: all there are |

For a pipeline, take `SceneLayouts::new(cx)` in `init`: groups 0, 1 and 3 may be used in compute shaders too. In the
shader, go through the functions, not through the bytes:

| Function | Module | Gives |
|---|---|---|
| `object_box(instance)` | `pragma.draw3d` | the box of an object, camera-relative |
| `object_id`, `object_material` | `pragma.draw3d` | what it is |
| `object_tint`, `object_variation` | `pragma.draw3d` | the color and the number that an instance of a group has of its own; white and 0 for others |
| `view_light_count()`, `view_light(i)` | `pragma.lights` | the lamps of the view |
| `lights_at(position, pixel)` | `pragma.lights` | those of a cluster |

`SceneView::objects()` is what the CPU could not rule out. Take it as an upper bound: culling on the GPU will shorten what
is drawn, not this range. For a list of your own, give `Listed` entries to `cx.list_objects(view, …)`; a list is good in its
own view only.

Tools that must read the bytes find them in [Scene data](scene-data.md), with a version to check.

## What to test

The samples' tests are a list to copy: `samples/gallery/tests/extensions.rs`. An extension should give

- the same picture with the depth prepass on and off (`DepthPrepass`);
- the same picture with 1, 2 and 4 workers;
- the same picture after `Renderer::simulate_device_loss` and `recover`: keep nothing from the device across `init`;
- a picture that looks alike in each tier, with four samples and at half the resolution;
- the same light in nits (`Renderer::capture`) at two exposures some stops apart;
- nothing but fog in dense fog;
- a frame without warnings on the smallest device you support;
- no passes and no uploads when there is nothing to do;
- no message of the validation layer: `python tools/validated.py -- your program`.

## Replacing what is built in

| Built in | How |
|---|---|
| The sky | `Background::Color`, and draw your own in `BuildStage::Opaque` with a depth test against 0, the far plane |
| Its ambient light and reflection | `IndirectDiffuse` and `Reflections` with alpha 1 |
| The sun's shading, the lamps | not one by one; a scene without them has none |
| The upscaler | a feature with `BuildStage::Upscale` |
| Exposure and tone mapping | a feature after the others that writes `Output`: scene color times `view.exposure`, then your curve where the alpha is 1. `ViewDesc::tonemapping` says what the camera asked for |

## Limits on small cards

Vulkan guarantees 16 sampled images and 4 storage buffers for a shader stage, and 4 bound groups. The scene uses
all four groups. In a lit fragment shader it takes 3 storage buffers in group 3 and one in group 2, and with lighting
inputs 5 textures, or 11 with the maps of a material (7 without lighting inputs): a provider with a shader of its own has one storage buffer left for itself, in group 2. A shader without resident objects takes
`BindLayouts::draw_data` and `PassContext::draw_data_bind_group` for group 3, and has two left (decision #156). Of the 12 uniform buffers that
are guaranteed for a stage the lit shaders take 5 at most. Patterns of lights and `High` take one more of them and 15 textures; reflection probes 16 textures, 7 uniform and 7 storage
buffers and `CUBE_ARRAY_TEXTURES`. `SceneLayouts::scene_with_patterns` and `scene_with_probes` are the layouts, `None` where the device has less. Do not rely on
descriptor indexing or multi-draw indirect.
