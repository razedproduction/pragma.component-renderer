# Speed: what the renderer spends its time on (M5i)

A search through the whole renderer for time that is spent for nothing, 2026-12-29. Each finding had an experiment to measure it with; the times of the GTX 650 decide what is repaired, the dearest first. What the [first](#round-1-what-was-built-and-what-was-not) and the [second](#round-2-what-was-built-and-what-was-not) round decided and [what is asked now](#round-3-what-is-asked-now) come before the findings as they were written.

The rule of the owner is speed without any loss of quality. So a remedy keeps the picture the same byte for byte, or this record says in numbers by how much it differs. What costs quality is not taken; it stands in a [list of its own](#what-would-cost-quality).

lavapipe draws with the CPU and says nothing about the time of a GPU. Here it only says that an experiment runs, and what it does to the picture. All times of GPUs below are of the coordinator's GTX 650 at 1920 by 1080, of `1795394`, medians in ms.

## How to measure

`tools/try.py` builds `frame_budget` and measures all experiments in one go, `relief` and `court` at 1920 by 1080 with everything of `High`: each scene as it is, with each experiment, and as it is again, so that one sees what a difference is worth. It prints the passes that changed, and how much the picture did.

```powershell
python tools/try.py                                # everything, both scenes
python tools/try.py --times 3 lamp_pack cascade_shift # some of them, the median of three runs
python tools/try.py lamp_pack -- --size 1280x720 --quality medium --shadows all
```

`frame_budget --try NAME` is one of them. The shaders are in `crates/pragma_renderer/examples/experiments`: `NAME.patch` is the change, `NAME/` the compiled shaders of the views that these scenes have. `tools/experiments.py` compiles them again after a change of the sources. All of it goes away at the end of part 2. Without `--try` the renderer has nothing of them.

A **remedy** is what could be built. A **probe** leaves something out to say what it costs, so its picture is wrong and its time is the most that any remedy could gain there.

## Where a frame went

`relief` and `court` with `--quality high --shadows all --around sky --develop exposure,bloom,local`, 71.8 and 67.9 ms together; pixels are those of 1920 by 1080, so 2.07 million. *Reads* are of one pixel, in textures.

| Pass | Reads | Writes | `relief` | `court` | The most that experiments ask about |
|---|---|---|---|---|---|
| opaque | up to 3 maps with anisotropy; 4 of the shadow map for each lamp and for the sun, 8 between two cascades; 2 of the surroundings; 1 of the occlusion; from storage buffers: the object, the material twice, 6 to 8 rows for each lamp | color 8 bytes; depth is only compared | 49.6 | 27.5 | 1 to 5 below |
| shadow maps | vertices only, holes: 1 | depth 4 bytes | 0 at rest | 16.1 | 6, 7 |
| ambient occlusion, half size | 36 of the depth, 2 more | 4 bytes for a quarter of the pixels | 8.0 | 8.3 | 8 |
| occlusion: blur, half size | 16 of 4 bytes | 4 bytes for a quarter | 2.2 | 2.1 | 8 |
| occlusion: spread | 4 of 4 bytes, 5 of the depth | 4 bytes | 3.4 | 3.3 | 8 |
| temporal | 9 of 8 bytes, 5 of the history of 8 bytes, 5 of the depth, 2 of the motion, 1 of 2 bytes | 18 bytes: the color twice, and 2 | 4.9 | 4.9 | 9 |
| upscale (`Low`, `Medium`) | 12 of 8 bytes | 8 bytes | 4.5 | 2.0 | 10 |
| sharpen (`Low`, `Medium`) | 5 of 8 bytes | 8 bytes | 1.2 | 1.2 | 10 |
| depth prepass | none | depth 4 bytes | 1.0 | 2.9 | |
| output with exposure, bloom, local exposure | 3 to 4 | 4 bytes | 1.1 | 1.1 | 10 |
| bloom, all steps | 4 each | 8 bytes for a third of the pixels | 0.9 | 0.9 | |
| motion | 1 of the depth | 8 bytes | 0.5 | 0.5 | |

`upscale` and `sharpen` are of `Low`, and their times too. The opaque pass is more than two thirds of `relief`, so most of this record is about it. What it is made of there, sun and eight lamps:

| | GPU ms | Over the row before |
|---|---|---|
| no maps, no shadows, no surroundings | 16.6 | |
| with a normal map and all others | 19.9 | 3.3 |
| and `--around sky` | 29.9 | 10.0 |
| no maps, `--shadows all` | 40.8 | 24.2 over the first row |
| all of it | 50.1 | |

## Round 1: what was built and what was not

GTX 650, `50df897`, the change of a whole frame in ms (`relief` 71.89, `court` 67.84). *Picture* is how many bytes of the last one differ there, and by how much at most, of 255.

| Experiment | `relief` | `court` | Picture | |
|---|---|---|---|---|
| `lamps_uniform` | −5.94 | −2.17 | 3 by 1; 41,111 by 1 | **built**, for 256 lamps (#217) |
| `shadow_seen` | −3.12 | −0.12 | 9 by 1; 97,400, most 6 | **built** with another bound, 1 at most (#219) |
| `ao_float` | −1.78 | −1.71 | 326,270, most 4; 167,523, most 8 | not built: up to 43 at edges in other scenes. **Built instead:** one product for the bytes (#218), to be measured |
| `shadow_tap1` | −4.33 | −0.35 | most 3; most 37 | a loss of quality: [for the owner](#what-would-cost-quality) |
| `ao_linear` | +0.20 | −0.22 | most 35 | dropped |
| `ao_once`, `ao_spread` | −0.15, −0.09 | +0.03, 0 | | dropped |
| `light_once`, `material_once` | +0.07, −0.09 | +0.21, +0.04 | | dropped: the compiler of the driver does it |
| `sky_masking` | −0.16 | +0.32 | | dropped, and no question any more |
| `temporal_one_target`, `temporal_weights` | −0.14, 0 | −0.19, 0 | same | dropped |

| Probe | `relief` | `court` |
|---|---|---|
| `probe_material` | −7.85 | −3.05 |
| `probe_shadow_taps` | −5.71 | −0.19 |
| `probe_shadow_math` | −3.64 | −4.53 |
| `probe_ao_reads` | −1.46 | −1.93 |
| `probe_temporal_samples`, `_history` | −1.09, −0.28 | −1.06, −0.30 |
| `probe_sky_reads`, `_math` | −0.90, −0.15 | +0.14, −0.14 |

What it says: the light of the surroundings is not in its reads nor in its polynomial. Reads of memory that is not in a cache are dear, arithmetic that is made twice is not. Occlusion is arithmetic for the most part.

The repairs of `pragma_rhi` on its own branch take 13 to 17 % off whole frames with the same picture. What is built here is to be measured again with them.

## Round 2: what was built and what was not

GTX 650, `a1b3d0a` with the repairs of `pragma_rhi`, the change of a whole frame in ms. `relief` takes 52.39 there and `court` 59.11, for 72.5 and 68.7 at the end of M5g with the `pragma_rhi` of then.

| Experiment | `relief` | `court` | Picture | |
|---|---|---|---|---|
| `shadow_still` | 0 | −9.49 | same | **built** (#223): what rests is kept in the cache of the shadow maps |
| `ao_math` | −2.12 | −1.35 | 3,002 by 1; 28,690 by 1 | **built** (#224) |
| `shadow_rank` | 0 | −1.63 | by 1 | not built. 16 maps are drawn with it as without, but others: it counts how long a map waits before it knows whether anything in it changed, so maps with nothing new push back those that have. The time was the difference between those maps; on the CPU it saves 0.15 ms |
| `lamp_face` | +0.35 | +0.78 | same; 52 bytes by 1 | dropped |

| Probe | `relief` | `court` |
|---|---|---|
| `probe_flat`: triangles, vertices, fog and the write alone | −34.09 | −20.56 |
| `probe_lamps`: no lamps | −27.02 | −17.79 |
| `probe_lamp_shadow`: lamps without shadows, neither math nor reads | −15.89 | −8.74 |
| `probe_lamp_model`: lamps without a highlight | −4.09 | −4.97 |
| `probe_sun`, `probe_sun_shadow` | −3.48, −1.52 | −1.80, −0.67 |
| `probe_around`: no light of the surroundings | +5.95 | −2.86 |
| `probe_material_maps`, `probe_material_reads` | −4.70, −1.44 | −0.08, −1.43 |
| `probe_ao_blur`, `probe_ao_spread` | −0.26, −0.53 | −0.36, −0.56 |
| `probe_fog` | +0.10 | −0.04 |
| `probe_shadow_draws`: shadow maps with nothing in them | −0.13 | −16.07 |

Without the light of the surroundings `relief` gets *slower*, as that light is what a faint lamp is compared with (#219): in the dark the shadow of every lamp is asked for.

`shadow_still` had 3.87 ms in the pass `3d shadow cache`. That is not the copying, which is in `3d shadows`: it is what stands still being drawn into the cache, in about half of the frames, for the cascades of the sun. The camera of `court` walks, so every few frames a cascade moves on. It was drawn whole then, and its still part once more into the cache in the next frame. Now a map whose cache was of use the last time has its still part drawn into the cache at once, and takes it from there: once instead of twice.

What was asked before the round:

**a. Shadow maps of `court`.** 123 views have shadows there; in each frame 16 are drawn, which is the most that `High` allows, and 82 wait. No object says that it stands still, so each of the 16 is drawn whole: 1,653 instances of the statues in 99 draws, of which 40 walk. With `shadow_still` it is 95 instances in 25 draws, and the 16 begin with a copy from the cache. So 94 % of what is drawn is what did not move. While a lamp or the camera's cascade is new, its views are drawn whole as before. When the program does say it, `--shadows still`, the numbers are the same.

**b. Occlusion.** For each slice the shader made an axis with a cross product and a normalisation, the projected normal and its length, the angle of the normal, two cosines of angles that are sines of it, and two integrals with a sine and a cosine each. In the plane of a slice the normal has two coordinates, and one of them, along the direction to the camera, is the same for all slices. What is left is a sine and a cosine for the direction, three arc cosines and four roots. The steps to both sides share their root and their offset. The formula was compared with the old one for 20,000 random surfaces and horizons: 2 in 10^13 at most.

**c. Shadow math of `court`.** The sun is not asked where a surface is turned away from it, nor is a lamp, nor one out of reach. Two cascades are read only in the last tenth of one. So nothing is done for nothing in the choice; it has to be the lamps, up to 13 in a cluster, each with a turn into its axes and the choice of a side. The two probes say how much is of which.

**d. The rest of the opaque pass of `relief`.** The probes above leave out one thing each, from the triangles to the fog, so that their sum can be held against the whole.

## Round 3: what is asked now

With #223 and #224, `d61cb60`, `relief` takes 49.55 and `court` 47.21. `3d shadows` of `court` has 4.00 in the median and 8.02 in 95 of 100 frames, `3d shadow cache` 4.43 and 8.94 in the 125 of 240 frames that have it.

| Experiment | Kind | What it is | Last picture on lavapipe |
|---|---|---|---|
| `shadow_copy` | remedy | the still part comes from the cache with `copy_texture_to_texture`, not with a shader that writes depth | same |
| `shadow_touched` | remedy | only the sixteenths of a tile that something moves in, or did the last time, are taken from the cache again | same |
| both, `shadow_copy,shadow_touched` | remedy | | same |
| `cascade_shift` | remedy | a cascade that moves on takes what it has with it, and only the strip that is new is drawn | same |
| `cascade_one` | remedy | one cascade moves on in a frame, the others in the next ones | same |
| `lamp_pack` | remedy | a pixel goes on to its next lamp whose shadow it needs, and then looks it up. So pixels side by side look up together, whichever lamps they are | same |
| `probe_shadow_copies`, `probe_shadow_draws` | probe | shadow maps without the copies, and without what is drawn | |
| `probe_lamp_ask` | probe | shadows of lamps are asked for as they are, but `lamp_shadow` is not called | |
| `probe_lamp_static` | probe | all lamps read the rows of the first one: as many reads, from a place that is known beforehand | |
| `probe_lamp_turn` | probe | neither the turn into the axes of a lamp nor the choice of a side | |

**`pragma_rhi` measures no copies.** The times of passes are of render and compute passes. So `GPU passes` leaves out what `shadow_copy` and `cascade_shift` copy, and only `frame to frame` has it. Judge those two by that line. A time for copies is missing in `pragma_rhi`.

**The cascades.** They move in steps of a sixteenth of their width, 128 whole texels of 2048. Their depths moved in the same steps, so a map could not be taken along. With `cascade_shift` the depths move in steps of half the width, and the map is a quarter of its width deeper at each end for that: with 32 bits of depth nothing is lost, and there is a little more in the map. What moves on goes from the cache to its new place in the atlas, the strip is drawn there, and all of it goes back into the cache: two copies and a strip, for a whole tile drawn anew. The experiment does not see when something that rests changes in the same frame in which a cascade moves on; what is built would draw it whole then.

`cascade_one` lets a cascade be used some frames longer than it was meant for. The part of what the camera sees that is out of it then has the shadow of the next cascade, as at its edge.

**The shadows of lamps.** What was supposed and what was found:

- The records of the shadows are in a uniform buffer already, since #170: three rows of 16 bytes for each lamp and one for all.
- The clusters are not too coarse. In `relief` a pixel has 7.95 lamps in its cluster and 7.38 of them light it. In `court` it is 7.12 and 3.59.
- In `relief` 2.97 shadows are looked up for a pixel, between none and 7 of them. In `court` 3.59, all that light it.
- *The strongest lamps first* would make that 2.65 at best, if the order cost nothing. Sorted by the middle of a cluster it is 4.01, more than now. Not taken.
- A spot light chooses no side of a cube as it is. Of the cube only one row is read, that of the side.
- The light of the surroundings is in what a lamp is compared with. Without it a pixel of `relief` looks up 4.33 shadows and not 2.97; so `probe_around` was slower.

## Findings

As they were written before the first round. The numbers of their experiments are in the table above.

### 1. The lamps are read from storage buffers, for each pixel and each lamp

`lights.slang`, `lamp_for`. For each lamp a pixel reads its number and cell from the ring, three rows of the cell's place, three of the light and its shadow's number: about eight reads of plain memory, which a GTX 650 does not cache as it does a uniform buffer. Then it moves the place and turns the axis into the space of the camera, the same for all two million pixels, and multiplies with the exposure.

*Remedy:* `lamps_uniform`. The view's uniform block has a row of 48 bytes for each lamp, in the space of the camera and with the exposure in it. 64 of them here; a block may have 16 KiB on every device, room for more than 300, and 64 KiB on the GTX 650. A view with more lamps takes today's way. The place is written once in a frame and view: 64 lamps are 3 KiB.

### 2. The light of a lamp

`lights.slang`, `direct_light`. The square of the roughness and a root for the masking are made again for each lamp, though they are of the surface. The power of five is a `pow`. *Remedy:* `light_once`. And a lamp that is behind the surface or out of reach is shaded with nothing: `lamp_skip` steps over it. That was refused by `pragma_rhi` as a `continue` (rule `loop-exit`); it is an `if` around the light now.

### 3. Shadows are the dearest thing in the renderer

24 to 27 ms of `relief`. `lamp_shadow` and `sun_shadow` in `shadows.slang`: four compared reads for each lamp, each of them filtered by the card over four texels, and before them the choice of a side of the cube, a row of the table and the offset along the normal.

- `probe_shadow_taps` has all of the arithmetic and no read, `probe_shadow_math` neither. They say which of both to work on.
- *Remedy:* `shadow_seen`. The light of the lamp is made first. Its shadow is looked up only if all of its light is more than 1/1024 of the light that the surface has already plus 1 % of white over 1024. So a shadow is left out where all of the light that it could take away is less than a thousandth of the pixel, for each lamp. White is what the exposure of the view says that it is. It also leaves out what `lamp_skip` does.
- The order of the lamps would make it better, the strongest first; they are in the order of the clusters now.

### 4. The light of the surroundings

10 ms of `relief`, for only two reads more: one of a cube for the mirror image, one of a table. The diffuse part is no read at all: it is nine numbers for each color in a uniform block already. So the time has to be in one of these:

- the two reads: `probe_sky_reads` has none of them;
- the polynomial and the masking of the mirror image: `probe_sky_math` has neither;
- *the lamps.* In a view with surroundings each light has a more exact masking, with two roots (#198), so that lamps and surroundings agree. In `relief` that is for nine lights. `sky_masking` has the one of views without surroundings, to say what it costs. One of the roots is of the surface alone: `light_once` makes it once for all lights, and the picture stays.

### 5. The material is read twice

`maps.slang`, `mapped_point`: `load_material` reads its 48 bytes from the storage buffer, and `material_maps`, `alpha_cutoff` and `material_layers` read them again. *Remedy:* `material_once`. `probe_material` has constants in place of all of it: the most that a material in flat varyings could give.

Not in an experiment: *what is off still costs a question.* Fog, the sun, layers of materials and inputs of extensions are asked for in uniforms. Those are the same for all pixels and cheap on every GPU; if the sums do not come out with what is above, they are next.

### 6. Shadow maps are drawn again although nothing moved

The cache of shadow maps (#170) keeps what stands still apart from what moves. But an object only stands still for it if the program says so, `MeshInstance::is_static`. In `court --shadows all` no object says so, and in each frame 7 to 16 views are drawn whole: 14.5 ms. With `--shadows still`, where the same objects say it, 2.8.

*Remedy:* the renderer sees it itself. It has the frame in which each slot changed. An object that did not change for 30 frames goes to those that stand still; one that moves goes back at once, and the still part of the maps that show it is drawn once more. So that one that moves now and then does not do that each time, it waits twice as long after each return, up to 960 frames. The pictures are the same, as the map with the cache already is.

### 7. Views of shadow maps are culled and then postponed

`shadows.rs`, `plan`: in `court` at `High` 123 views of shadow maps are looked for in each frame, 16 are drawn and 82 postponed. Which of them comes first does not depend on what is in it. *Remedy:* `shadow_rank` chooses first and looks into twice as many as there is room for. It is on the CPU. In this container culling takes 0.88 ms instead of 1.09 with it, and the whole of `render()` 1.90 instead of 2.17. So most of culling is something else: without shadows it takes 0.04.

### 8. Ambient occlusion

14 ms together at `High`.

- `side_horizon` reads the full depth, up to a quarter of the picture away: each read is another part of memory. *Remedy:* `ao_linear`, a pass that writes the distance of each pixel that is used, a quarter of them in 4 bytes, and reads that. **It is another picture**: a step is rounded to two pixels. Which of the two is nearer to the truth is not measured.
- For each read the shader makes a place from a depth with the whole projection. *Remedy:* `ao_once` makes the constants once, the same picture.
- `fs_horizons` packs the depth in three of four bytes, `fs_blur` unpacks 16 of them and `fs_spread` four. *Remedy:* `ao_float`, a target of two half floats: `Rg16Float`, the same size.
- `fs_spread` takes a power that is 1 by default. *Remedy:* `ao_spread` asks.
- `probe_ao_reads` has all of the arithmetic and none of the reads.

### 9. Smoothing over time

4.9 ms whatever the scene. `temporal.slang` writes the picture twice, as the history and as the color of the scene: 8 bytes each. *Remedy:* `temporal_one_target` writes it once; the passes after it read the history. `temporal_weights` makes the weights of the nine neighbours from two times three. `probe_temporal_samples` reads five of nine, `probe_temporal_history` one of the history for five.

### 10. Passes that could be one

`sharpen` and `output` both go over the whole picture: `output` could sharpen, and save the write and the read of 8 bytes for each pixel. Of the 1.2 ms the five reads stay. The effects between them read the picture before it is sharpened then, which is another picture, though hardly. *No experiment:* the most that it can give is known, 1.2 ms at `Low` and `Medium`. So it comes after what is above.

### 11. Drawing order

- *Between batches* the order is that of the pipeline and the material, not of the distance. In a view with a depth prepass that costs nothing in the opaque pass. To sort them by distance would change which of two surfaces at the same place is seen: with `GreaterEqual` the last one wins. Not taken (#216).
- *Within a batch* objects are drawn near to far by groups, and by their slots within a group.
- The prepass is on now where a pixel is dear: with lamps, shadows or surroundings.

### 12. What was looked at and is as it should be

- A frame that is like the one before allocates nothing on the CPU, and `frame_budget` prints how many allocations the GPU has, after the memory (39 in `court` at `High` with all shadows).
- Maps that a material does not have are not sampled. A variant of the shader without maps draws what has none.
- Targets of the shadow maps are not cleared but drawn over in the tiles that are new.

## Goals

At 1920 by 1080 on the GTX 650, `--quality high` with everything. They are what I think can be reached without another picture; the experiments say whether that is so.

| | Now | Goal | By |
|---|---|---|---|
| opaque, `relief` | 49.6 | 35 | 1, 3, then what round 2 finds |
| opaque, `court` | 27.5 | 20 | 1, 3, `lamp_face` |
| shadow maps, `court`, where most stands still | 16.1 | 4 | 6 |
| ambient occlusion | 13.7 | 10 | #218, `ao_math` |
| `render()` on the CPU, `court` | 3.2 to 3.7 | 2.5 | 7 |

Rounds of repairs and times go on until no item that is left has 2 % of a frame.

## What would cost quality

None of these is taken. They are for the owner.

| | What it would give | What it would cost |
|---|---|---|
| `shadow_tap1`: one read of the shadow map for four, as `Low` has it | 4.3 ms of `relief`, 0.4 of `court` | edges of shadows show the texels of the map: 3 of 255 in `relief`, 37 in `court` |

## What a gain could pay for

At the same level, once the time is there. Each can be measured today with a switch.

| Level | First | Switch | What it brings |
|---|---|---|---|
| `Low` | four reads for each shadow, as `Medium` | `--tier medium` with `--quality low` | soft edges of shadows |
| `Medium` | all pixels instead of two thirds of each side | `--scale 1` | sharp textures and edges |
| `High` | cascades of the sun up to 200 m, four of them | the shadows of `--quality ultra` | shadows of far things |
| `Ultra` | nothing before its 82.5 and 93.0 ms are less | | |

## Questions

1. *Memory for the cache of what rests (#223).* A program that says nothing gets a second shadow map now, 64 MB at `Medium`, while an eighth of the memory stays free beside it. It goes when that falls to a sixteenth. Is that the right share?
