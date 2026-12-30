# Shaders

The renderer's shaders are [Slang](https://shader-slang.org) modules, compiled to SPIR-V with one
pinned `slangc` (DECISIONS #66, #67). The crates carry both the sources and the SPIR-V, so a game
needs no compiler to build or run. This page is for two readers: who changes a shader of the
renderer, and who writes shaders on top of it.

## The tool

`tools/shaders.py` needs Python 3.11 and nothing else.

```bash
python tools/shaders.py fetch               # the pinned slangc into target/slang (Linux and Windows, x86-64)
python tools/shaders.py build [DIR...]      # compile; write SPIR-V, manifest.json and package.rs
python tools/shaders.py check [DIR...]      # compile again; fail if the committed files differ
python tools/shaders.py verify [DIR...]     # compare hashes only; needs no compiler
```

`--slangc PATH` or `PRAGMA_SLANGC` names another copy of the same version; any other version is
refused, because it gives other bytes. `check --spirv-val` also runs `spirv-val` over the result.

A **package** is a directory with a `shaders.toml`:

```text
shaders/
  shaders.toml          crates to import from, extra variants
  game/hologram.slang   module game::hologram, a root: it has [shader("...")] entry points
  game/rim.slang        module game::rim, to import
  compiled/*.spv        written by the tool, committed
  manifest.json         written: compiler, arguments, hashes of every source and output
  package.rs            written: the ShaderPackage expression to include!
```

A **root** is a file with a `[shader("...")]` attribute, or one that takes such a file in with `#include`.
A file that is only there to be included, as `pragma/material_entries.slang`, is named under `includes` in the
`shaders.toml` of its package, and is no root itself.

```toml
crates = ["pragma_renderer_core", "pragma_renderer_3d"]

[[variant]]
root = "game::hologram"
defs = { SCANLINES = true }
```

Every root is compiled without definitions, and once more for each `[[variant]]`. The list is
fixed at build time: the library finds a variant by its definitions and never makes a new one. Use
a definition only for what changes bindings, vertex layout or structure; anything else is a branch
on a uniform (DECISIONS #16).

## A feature with shaders

How to change the light of the scene, draw shapes that are no meshes, or give meshes another look is in
[Writing an extension](extensions.md). This part is about any other feature that draws or computes something.

`crates/pragma_renderer/examples/custom_shader` is a complete feature with its own shaders,
built and run in CI. The steps:

1. Write `shaders.toml` and the `.slang` files in your crate and run
   `python tools/shaders.py build path/to/shaders`. The tool finds the renderer's modules through
   `cargo metadata`, in the exact revision your workspace uses.
2. Include the package: `static SHADERS: ShaderPackage = include!("../shaders/package.rs");`
3. In `RenderFeature::init`, add the packages you import from and your own, then create the module
   and register the pipeline:

   ```rust,ignore
   cx.shaders().add_package(&pragma_renderer::d3::SHADERS)?;
   cx.shaders().add_package(&SHADERS)?;
   let module = cx.shader_module_with("game::hologram", defs)?;
   let (device, cache) = cx.pipeline_parts();
   let pipeline = cache.startup_with(device, "game::hologram", defs, &descriptor)?;
   cx.release_shader_module(module)?;
   ```

   A mesh has compact or wide vertices, by its size and its texture
   coordinates, so make a pipeline for each: `GpuMesh::layout_of(compact, skinned)` is the vertex buffer of
   the descriptor, and `mesh.vertex_layout()` that of a mesh. The shader is the same for both. Vertices read in the wrong
   layout are a heap of triangles, without an error.

   The module is shared by everyone who asks for the same variant, so never destroy it. Release
   it when you make no more pipelines from it, or keep it: it is released with your feature.

4. In `prepare`, take `cx.current_pipeline(pipeline)`, so that a hot reload reaches you. Keep one
   `d3::DrawObject` per instance and `update` it when the instance or its mesh changed; it stays on
   the device, and a moving camera changes nothing. With materials of your own, keep them in one
   `ResidentBuffer`, bind it as group 2 and give `update` the index: `object_material` returns it in
   the shader, so objects of different materials go in one draw. Then, for
   each of `cx.views()`, ask `cx.sees(view, frame, &instance.bounds(&mesh))` and list what the view
   sees with `cx.list_objects(view, &[object.listed()…])`, which returns the range of instances to
   draw **in that view**: its table has only the cells of what is listed for it. `release` the
   object when it is gone.
5. In the pass, bind the view (group 0) and `ctx.instance_bind_group()` with the offset 0 (group 3)
   once, and draw with the ranges of `view.index()`. Bind an empty group for a group you do not
   use: a draw needs every group of its layout. For the scene's light in group 1, and to do this in a compute
   shader, see [Scene data](extensions.md#scene-data).

SPIR-V fits only the sources it was compiled from. The package stores a hash of every module it
imports; after an update of the renderer that changed one, creating the shader module fails with
`ShaderError::Stale` instead of reading data at old offsets. Run `build` again.

## The stable interface

What is marked `public` in these modules follows the crate's semver. Everything else, and above
all how data is laid out and bound, may change in any version. `ObjectRef` and `Material` may get
more fields.

| Module | Crate | Public |
|---|---|---|
| `pragma.view` | core | `View`, `view`, `clip_position`, `view_ray`, `display_color`, `display_referred`, `sample_color`, `sample_brightness` |
| `pragma.numbers` | core | `to_whole`, `pixel_at`: a float that is a whole number as an integer, for what a pixel does often |
| `pragma.fullscreen` | core | `fullscreen_position` |
| `pragma.color` | core | `srgb_to_linear`, `linear_to_srgb` |
| `pragma.screen` | core | `screen_position`, `screen_normal` |
| `pragma.scene3d` | 3d | `Scene`, `scene`, `sky_radiance`, `has_fog`, `fogged`, `fog_amount`, `fog_along`, `background_color` |
| `pragma.lights` | 3d | `Surface`, `lit_surface`, `direct_light`, `LocalLights`, `lights_at`, `LocalLight`, `local_light`, `local_lights` (also for a surface that sends other light already), `cluster_is_full`, `ViewLight`, `view_light`, `view_light_count` |
| `pragma.normals` | core | `encode_normal`, `has_normal`, `decode_normal`: what `SceneNormals` holds |
| `pragma.shading` | 3d | `surface_color`, `shade_surface`, `far_light`, `has_sun`, `sun_light`, `ambient_light`, `ambient_radiance` |
| `pragma.material` | 3d | `IMaterialShader`, `ShadingPoint`; with it all modules a material type needs |
| `pragma.maps` | 3d | `type_texture_0`, `type_texture_1`; for roots with `MATERIAL_MAPS` as 1 |
| `pragma.materials` | 3d | `load_material`, `material_alpha`, `alpha_cutoff`, `pattern_shadow`, `MaterialParameters`, `material_parameters` |
| `pragma.vertices` | 3d | `pull_position` |
| `pragma.draw3d` | 3d | `ObjectRef`, `object_ref`, `object_id`, `object_material`, `object_tint`, `object_variation`, `object_position`, `object_normal`, `vertex_normal`, `unpack_position`, `skin_matrix`, `skin_position`, `skin_normal`, `Material`, `ObjectBox`, `object_box`, `MeshLayout`, `mesh_layout`, `table_row`, `object_detail`, `faded_out`, `pattern`, `detail_level`, `skin_matrix_at` |

**Definitions** that these modules know: `INPUTS` for lighting inputs, `SHADOWS` for views with shadows (and lighting inputs), `SURROUNDINGS`, always with `SHADOWS`, for scenes with `Environment::surroundings`, and `TIER_LOW` for the cheaper light of `PbrTier::Low`. With `SURROUNDINGS` there are three more: `TIER_HIGH` for `PbrTier::High`, `PATTERNS` for patterns of spot lights (it is in `TIER_HIGH` and in `PROBES`),
and `PROBES` for reflection probes, which have an array of cube maps: a device without `DeviceFeatures::CUBE_ARRAY_TEXTURES` refuses such a shader. `surface_color`, `shade_surface`, `far_light`, `ambient_radiance` and `lights_at` do what each of them asks. What they give keeps
its meaning, so a shader is the same text with and without them.

**Textures** of a material are read with `view.texture_bias`: zero but in views that are smoothed over time with a smaller scene, which can show finer texels than one frame has. `load_material` does it. For a texture of your own write
`if (view.texture_bias == 0.0) { … Sample … } else { … SampleBias … }`: a bias of zero may cost as much as any other. Without it your material is a little softer in those views.

**What a pass writes into scene color goes through `sample_color`** if the pass can have four samples. `surface_color` and `display_color` do it. In a view
with one sample it changes nothing.

All light in these modules is in **scene units**: nits, lux or candela times `view.pre_exposure`
([Light and the screen](extensions.md#light-and-the-screen)).

`pragma.draw3d` is the only module that knows how objects, materials and meshes are stored; shaders
reach that data through its functions, and Rust code through `DrawObject`. A later change of the
layout changes these functions, and shaders compile again as they are.

`LightData`, `CellPlace`, `SlotRows` and the functions around them in `pragma.draw3d`, `shading_point` and `shading_point_with` in `pragma.material`,
`MapFrame`, `map_frame`, `map_frame_skinned`, `mapped_point` and `world_normal` in `pragma.maps`, `MaterialMaps`, `material_maps` and `sample_map` in `pragma.materials`, and the `light_` members of
`Scene`, are public for the renderer's own modules only and may change in any version.

What each module binds, so that a shader of yours knows what is free:

| Group | Bound by | Free for you |
|---|---|---|
| 0 | `pragma.view` | no |
| 1 | `pragma.scene3d`; with `INPUTS` or `SHADOWS`, `pragma.shading`; with `SHADOWS`, 6 to 9 too, with `SURROUNDINGS`, 10 to 13, with `PATTERNS`, 15 and 16, and with `PROBES`, 14 and 17 | if you import neither |
| 2 | `pragma.materials` (0 to 2), `pragma.vertices` (3, 4), `pragma.maps` (5 to 10) | if you import neither |
| 3 | `pragma.draw3d` | if you do not import it |

While an object changes from one level of detail to the other, the scene's lists have it twice. A shader
that draws those lists passes `object_detail(instance)` to the fragments as `nointerpolation` and
discards where `faded_out(detail, pixel)` says so. Do that in a variant for these objects, as `lit.slang`
does with `FADE`: a shader with `discard` is slower for everything it draws. Objects that a feature draws
through `DrawObject` have one level and need none of this.

A material with the built-in model takes all point and spot lights in one call; one with a model of
its own goes through them:

```hlsl
import pragma.lights;

LocalLights lights = lights_at(surface, sv_position.xy);
for (uint i = 0u; i < lights.count; ++i)
{
    LocalLight light = local_light(lights, i);
    color += my_model(light.direction, light.illuminance);
}
```

`surface` is from `lit_surface`, so that shadows know the normal; a camera-relative position alone works too. `lights_at` finds the cluster of the pixel; a view that no light
reaches has a count of 0 (DECISIONS #87, #88).

Positions come out camera-relative and normals in the world's orientation, whatever spatial frame an
object is in (DECISIONS #73).

`load_material`, `material_parameters`, `pull_position` and the skinning functions read what `Scene3d` binds for
the meshes that it draws, so they work in material types only.

## Rules for shaders

- **`SV_VulkanVertexID` and `SV_VulkanInstanceID`**, never `SV_VertexID` or `SV_InstanceID`: those
  subtract the first vertex and instance and need an optional device feature. The tool refuses
  them.
- **`column_major` on every matrix** in a buffer that Rust writes. In `mul(matrix, vector)` the
  matrix comes first; `m[row][column]`. SPIR-V calls this layout `RowMajor`, because Slang names
  rows columns there; the bytes are the ones Rust writes.
- **No structure that ends in a runtime array.** Make two bindings, as `pragma/outline.slang`.
- **No array of the shader's own with an index that is only known while it runs.** Some GPUs keep such an
  array in slow memory: on a GTX 650 it made the upscaler take 31 ms instead of 2.4 (DECISIONS #137). Put
  `[ForceUnroll]` in front of a loop over a local array. Write a small table as a `switch` or as bits; a
  `static const` array becomes a variable as well. Buffers and textures are not meant. A test looks
  for it in the SPIR-V of all packages here; `dynamic_arrays` in
  `crates/pragma_renderer_core/tests/support/spirv.rs` does it, if you want it for yours.
- **Derivatives before any branch that differs between pixels**: `ddx`, `ddy`, `fwidth` and `Sample`, which
  takes them by itself. Behind one, or behind such a `return`, their value is undefined. A test looks for
  it in the SPIR-V of all packages here (`torn_derivatives`, in the same file). It takes everything
  interpolated, sampled or loaded from a texture for different in each pixel, and what comes from flat
  inputs and buffers for the same. It lets a `discard` before a derivative pass: SPIR-V does not promise the
  value there either, but GPUs keep such pixels for their neighbours, and the shaders for levels of detail
  have always relied on it.
- **`module` names** must not be the name of a variable you use: modules are called
  `pragma_view`, imports go by path (`import pragma.view;`).
- Dynamic indices into vectors and `column_major` matrices, and texels added up in a loop, were
  forbidden while Direct3D 12 was reached through wgpu. That is over (DECISIONS #107). Comments in
  `pragma/wire.slang`, `pragma/mips.slang` and `pragma/outline.slang` still give it as the reason for
  how they are written; they stay as they are, because their sources are part of every hash.

## Hot reload

With the feature `hot-reload` a development build replaces a module while it runs:

```rust,ignore
let compiler = SlangCompiler::new("target/slang/bin/slangc")?;
renderer.reload_shader_module(&compiler, "pragma::draw3d", new_source, &executor)?;
```

The renderer compiles every registered variant that imports the module, in the background, and
switches all of them in one frame. If one fails, all old ones stay and the report has a
`PipelineFailed` warning; `ShaderError::Compile` holds Slang's own message with file, line and
column. A compiler that is missing or of another version is `CompilerMissing` or
`CompilerVersion`. `slangc` is started directly, never through a shell; sources reach it as files.

`ShaderError::Compile::messages` has the same message by message, each with file, line and column.

With this feature a material type can also come from Slang text while the program runs, without a file or a package:
[Types that come and go](extensions.md#types-that-come-and-go). A reload of a module of the library compiles these types again.

A reload lives in memory. Save the source and run `build` to keep it. The output pass and the UI
path are not registered and keep their pipelines; the mip generator too.
