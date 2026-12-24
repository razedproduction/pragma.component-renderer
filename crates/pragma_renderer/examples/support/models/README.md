# Models for the comparison pictures

Test data of the examples. No library contains it, and the published crates do not need it.

## `suzanne.bin`

Blender's test model Suzanne, from the Khronos glTF sample assets:
<https://github.com/KhronosGroup/glTF-Sample-Assets/tree/6927e3f720516e33929f0361d564a2c075f4b3d2/Models/Suzanne>
(`glTF/Suzanne.gltf` and `glTF/Suzanne.bin`, SHA-256 `b85c2727aa41318e00673d8892f5879d46fb6e476e280f28ee1febd07602b6b8`).

Licence: **CC0-1.0**, <https://creativecommons.org/publicdomain/zero/1.0/legalcode>. The model's
`LICENSE.md` applies it to all files of the model; its `README.md` says: (c) 2017, UX3D; Norbert
Nopper for everything.

Positions, normals and UVs are the file's own values. Equal vertices were joined (11808 to 2012)
and tangents, material and textures left out. Little endian: `u32` vertex count, `u32` index
count, 8 `f32` for each vertex (position, normal, UV), `u16` indices.

## The Utah teapot, in `mod.rs`

Control points and patches from `src/fg_teapot_data.h` of freeglut, at
<https://github.com/freeglut/freeglut/tree/9306405d405e77b978e067a46b193ce524b1d6fe>. They are
Martin Newell's teapot of 1975 (28 patches: rim, body, lid, handle, spout) with the four of the
bottom that Frank Crow added. The header stores a quarter or a half of each part, z up. It also
quotes the original file of 28 patches and 269 points, as Philip Schneider sent it in 1990: times
1.4 / 0.397163 and raised by 0.15, all 28 agree with the table to 0.000003.

The header's licence:

> Permission is hereby granted, free of charge, to any person obtaining a copy of this software
> and associated documentation files (the "Software"), to deal in the Software without
> restriction, including without limitation the rights to use, copy, modify, merge, publish,
> distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the
> Software is furnished to do so, subject to the following conditions:
>
> The above copyright notice and this permission notice shall be included in all copies or
> substantial portions of the Software.
>
> THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING
> BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND
> NONINFRINGEMENT. IN NO EVENT SHALL PAWEL W. OLSZTA BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
> LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN
> CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.

## Levels of detail

The renderer has no simplifier (DECISIONS.md #31): levels come from the caller, and here from the
example code. The teapot's are the same patches with 12, 6 and 3 steps: 9120, 2256 and 552
triangles. There is no coarser Suzanne to be had, so `simplify.rs` makes hers from the full model of
3936 triangles by edge collapses in the order of their quadric error, about 1000, 250 and 64. A
collapse moves a vertex onto a neighbour, so all that is left are vertices of the original with
their own normals and UVs. The last one has lost its face; it is meant for a few dozen pixels.
