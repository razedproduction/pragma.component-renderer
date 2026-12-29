# Scene data on the GPU

What a feature after `Scene3d` can read of the scene, and how the bytes are laid out (DECISIONS #102).

**Read this first.** Shaders should not need this page. The functions of `pragma.draw3d` and
`pragma.lights` read all of this and follow semver, see [Shaders](shaders.md#the-stable-interface). This
page is for code that reads the bytes in another way: a tool, or a shader in another language.

## Version

This page describes `pragma_renderer_3d::SCENE_DATA_VERSION` **7**.

- The number changes whenever a layout on this page does, in any release, also a patch release.
- Compare it in code that relies on this page, and refuse to run with another number.
- Version 2 (DECISIONS #111, #114): the light in all of it is in scene units, `background.xyz` holds the
  camera's color, and the scene uniform ends with the fog.
- Version 3 (DECISIONS #135): the tables are those of version 2. The view's uniform has two values more, and shaders write scene color
  through `sample_color`: SPIR-V from before would draw wrong colors in views with several samples.
- Version 4 (DECISIONS #177, #178): the scene uniform ends with the air between the camera and what it sees. A view with air and
  without a fog has a fog of nothing: `fog_color.w` is 0 or more.
- Version 6 (DECISIONS #217): the scene uniform ends with the first 256 lights of the view.
- A test compares the tables below with the compiled shaders, and the tables with the number.

## Where it is

| What | Rust | Group and binding | Lives |
|---|---|---|---|
| View uniform | `PassContext::view_bind_group` | 0, 0, dynamic offset | this frame |
| Scene uniform | `SceneView::bind_group` | 1, 0, dynamic offset | this frame |
| Lists | `PassContext::instance_bind_group`, offset 0 | 3, 0 | this frame |
| Resident slots | the same | 3, 1 | stays, changes in place |
| Ring | the same | 3, 2 | this frame |

`SceneLayouts` has the layouts, for vertex, fragment and compute shaders. Lists and ring are the same buffer:
as pairs of `uint` at binding 0, as `float4` at binding 2.

In Rust, `SceneData` in the frame table gives each view its instances, lights and clusters.
`VisibleObjects` says which mesh instances are in a view, and with `resident()` what a list of all of them
needs. Read both in `prepare` of a feature after `Scene3d`, or in any pass.

## Scene units

Light is stored times the view's pre-exposure: a power of two that is chosen so that what the camera is exposed
for is close to 1. It is `view.pre_exposure` in shaders and `ViewDesc::pre_exposure` in Rust. Divide by it for
nits and lux. The scene uniform has light in these units. Lights and materials belong to all views, so their
slots stay in candela and nits, and `pragma.lights` and `pragma.materials` multiply when they read them.

## A view's list

`SceneView::objects()` is a range of instances: indices of binding 0. An entry is two words.

| Bits | Word 0 | Word 1 |
|---|---|---|
| low | 25: the slot of the object | 28: the row of its cell in the view's table |
| high | 7: the step of a fade between two levels of detail; the highest: the old level | 4: 8 and the level of detail; 0 without levels |

The list is an **upper bound** of what the view shows. It has what the CPU could not rule out; culling on the
GPU will be able to draw less of it later. Never count on an object in it being visible. An object between
two levels is in it twice.

A row of the cell table is three `float4` of binding 2, from `view.cell_table` on: the rows of the rotation of
the cell into the world, and in `w` its place relative to the camera before that rotation. An entry of a list is
good only in its own view, because each view has its own table.

## An object's slot

`ObjectData`, 128 bytes, at binding 1.

| Offset | Member | Content |
|---|---|---|
| 0 | `model` | Four columns: the mesh's space to the cell. In the `w` of the columns: the low corner of the mesh's bounds, then 1 for a mesh with compact vertices |
| 64 | `normal_x` | First column of the normal matrix; `w`: x of the high corner |
| 80 | `normal_y` | Second column; `w`: y of the high corner |
| 96 | `normal_z` | Third column; `w`: z of the high corner |
| 112 | `refs` | The object index, the first joint (0: no skin), the material, and the color and variation of an [instance of a group](#the-look-of-an-instance); 0 for all other objects |

With compact vertices and no skin the matrix starts from 0 to 1 within the bounds; `object_box` handles that.

Slots hold other things as well: lights, below, and the eight rows of a material type's parameters. Only an entry
of a list tells that a slot is an object.

### The look of an instance

The last number of `refs`: in the lowest 8 bits what the square root of the red part of the color is below 1, in
255 steps; in the next ones that of green and of blue; and in the highest 8 the variation from 0 to 1. So 0 is
white without a variation. `object_tint` and `object_variation` of `pragma.draw3d` read it; the base color that
`load_material` gives has the tint already.

## A light's slot

The second half of a slot. The first half is there for a spot light with a pattern only.

| Offset | Content |
|---|---|
| 0, 16, 32 | To the right and up in its pattern, so long that its edges are at 1 where it is as far ahead, and where the light shines: the first three columns, in the space of the cell |
| 64 | Its place in its cell; `w`: 1 over the square of its reach |
| 80 | Its color times its intensity in candela, without the pre-exposure |
| 96 | Against the direction of a spot light, scaled; `w`: the summand. (0, 0, 0, 1) for a point light |
| 112 | 1 for a spot light, 0 for a point light |
| 116 | The number of its shadow, from 1; 0 without one. The renderer's own: it changes when lights change places |
| 120 | The number of its pattern, from 1; 0 without one. The renderer's own as well |

## The scene uniform

`Scene`, 12,544 bytes. Light is in scene units.

| Offset | Member | Content |
|---|---|---|
| 0 | `light_direction` | Where the Sun's light goes; `w`: 1 if there is one |
| 16 | `light_illuminance` | Color times lux, in scene units; `w`: the bits of the place of the shadows of the view, plus 1, or 0. The renderer's own |
| 32 | `sky_zenith` | In nits, in scene units |
| 48 | `sky_horizon` | |
| 64 | `sky_ground` | |
| 80 | `background` | The color of the camera when the sky is not drawn, as shown on the screen; `w`: 1 when the sky is drawn |
| 96 | `light_forward` | Where the camera looks; `w`: 1 with a perspective |
| 112 | `light_tiles` | Tiles for each pixel in x and y; factor and summand of the slice |
| 128 | `light_grid` | Columns, rows, slices; where the list of lights starts |
| 144 | `light_lists` | Where the clusters and the numbers of lights start; how many lights; the most of a cluster |
| 160 | `fog_axis` | Up in the world of the camera, times the falloff of the fog for each metre; `w`: the natural logarithm of the density at the camera |
| 176 | `fog_color` | The light of dense fog; `w`: the distance where it starts, in metres; below 0: the view has neither fog nor air |
| 192 | `air_rayleigh` | What the molecules of the air scatter at the camera for each metre; `w`: one over the height in which their density falls to 1/e |
| 208 | `air_mie` | What the dust scatters there, and what it takes from the light; one over its height; its anisotropy |
| 224 | `air_around` | The light that the air gets from all sides, in scene units; `w`: 1 if the view has air |
| 240 | `shown` | What the light of the scene is shown with, in the frame before: by it lamps are left out that nobody sees; 0 where that is not known. The renderer's own |
| 256 | `lamps` | Three for each of the first 256 lights of the view's list: where it is from the camera, and one over the square of its reach; its light in scene units, and in the bits of `w` the number of its shadow and, from bit 16 on, that of its pattern; its axis as in a light's slot, but in the world of the camera. What is behind the last light is not written |

The last three places count pairs of `uint` at binding 0:

- **Lights:** an entry is the light's slot and the row of its cell.
- **Clusters:** one entry for each, first along x, then y, then the slices: where its numbers start, and
  how many in the low 8 bits. In the next 8 bits: how many reflection probes stand behind the lights; their numbers are places in a table that is the renderer's own.
- **Numbers:** 16 bits each, four in an entry: indices of the list of lights.

The slice of a view depth `d` is `floor(l * factor + summand)`, with `l = log2(d)` for a perspective and
`l = d` otherwise.
