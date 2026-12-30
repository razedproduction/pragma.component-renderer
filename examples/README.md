# Examples with a window

A workspace of its own with its own lock file, so that the crates of a windowing library stay out of the renderer
([DECISIONS.md](../DECISIONS.md) #37, #141). Examples without a window are in `crates/pragma_renderer/examples`, extensions in `samples`.

```bash
cd examples
cargo run --release
```

`window` shows the scenes of the [light reference](../docs/light-reference.md), a small world of sprites, and both together. Resize it, minimize it, and:

| Key | Does |
|---|---|
| `1` to `5` | color chart, by a candle, in a room, in a street at night, at noon |
| `6` | sprites: a world in pixel art, sorted by y, with light and a bar over it |
| `7` | sprites in and over the scene at noon |
| `8` | a map of 1024 by 1024 tiles, animated and changing, with a panel, text and shapes over it |
| `9` | the world of `6` at night: fires, the Moon and a torch, with normal maps |
| `0` | sprites in the light of the lamps in the street at night |
| `R` | two rooms with teapots and Suzannes, through whose door the camera goes; again: with a picture in front of a lamp, then with a reflection probe in each room, then with the tier `High`, lacquer and velvet |
| `F` | a field of 10,000 teapots and Suzannes in instance groups, a tenth of them hopping, the far ones as impostors; again: some that change their shape by weights and joints |
| `P` | pixel art: whole pixels with bars, whole pixels cut, smooth with a camera that turns |
| `T` | tone curve: AgX, ACES, Reinhard, none |
| `+` `-`, up and down | exposure, half a stop |
| `Q` | quality: low, medium, high, ultra, see below. It sets edges and scale too; `M` and `S` then change those alone. Where the GPU has no memory for one, the next lower one is shown and the lower left corner and the title say so; `Q` then goes on from the lowest and asks for that one again when it is its turn |
| `M` | edges: as they are, 4 samples, smoothed over time |
| `V` | a picture of the window, as `window-1.bmp` and so on; also in the run without a hand with `--pictures` |
| `S` | scale: 1, 0.75, 0.5, dynamic |
| `H` | shadows of every light in the 3D scenes: none, on |
| `O` | shadows of the sun, with `H`: as usual, or softer the farther away what casts them is (`ShadowSettings::soft_sun`). For edges that are smoothed over time (`M`), not in the quality low; `5` shows them by day |
| `E` | what surfaces mirror in the 3D scenes: nothing, the sky, an image, the sky of an atmosphere with a day of a minute, 15 seconds of it night, and a night of a minute with stars, a Milky Way and a full moon; all but the first with ambient occlusion |
| `B` | the eye: an exposure that follows the light, dark places nearer to bright ones, and bloom |
| `Space` | the camera stops or moves |
| `U` | the memory in use, in the lower left corner: shown, as at the start, or not |
| `N` | minimize |
| `L` | lose the device, as after a driver update; the program makes a new one |
| `Esc` | quit |

The title says what is on, the size of the 3D scene in pixels, the frame rate, and the longest work of the CPU in the last half second.

| Option | Does |
|---|---|
| `--frames N` | without a hand on the keyboard: goes through all of the above in about `N` frames, prints a line for each step, and exits with an error if one fails or takes over 30 seconds |
| `--target-ms T` | the dynamic scale aims at `T` milliseconds, without waiting for the display. With `--frames` the scale has to come to rest, and has to be lower if the GPU is too slow |
| `--quality NAME` | the quality at the start: `low`, `medium`, `high` or `ultra`; `medium` without it. Not together with `--frames`, which goes through all four |
| `--stars FILE` | the stars of that night: a catalogue that `tools/stars.py` made. Without it they are generated |
| `--no-vsync` | does not wait for the display |
| `--size WxH` | the size at the start, 1280x720 |

**The four qualities** are the levels of the library: `Renderer::quality_settings(QualityLevel::High)` gives settings, `Renderer::apply_settings` takes them, and what you change in between is yours. The numbers are a proposal. They turn nothing on that belongs to the scene: which lights have
shadows, surroundings, automatic exposure, glow. A program that asks for no level has the defaults, which are close to `medium` but draw all pixels as they are and have no occlusion. Here occlusion is off where the scene has no surroundings, and the glow follows `B`. With `Renderer::set_executor`, as here, the old picture stays until the new pipelines are there.

| | low | medium | high | ultra |
|---|---|---|---|---|
| Resolution and edges | 0.75 of each side, as they are | two thirds of each side, smoothed over time | all pixels, smoothed over time | as high |
| Tier of the light | `Low` | `Medium` | `Medium` | `High` |
| Shadow map | 2048, 16 MB | 4096, 64 MB | 4096, 64 MB | 8192, **256 MB** |
| Shadows of the Sun | 2 cascades of 1024, to 50 m | the defaults | 3 cascades of 2048 | 4 cascades of 2048, to 200 m |
| Ambient occlusion | none | `Low` | `High` | `High` |
| What surfaces mirror | 32 pixels | 128 | 256 | 512 |
| Sides of reflection probes | 64 pixels | 128 | 128 | 256 |
| Patterns of lamps | 128 pixels | 256 | 256 | 512 |
| Memory of impostors | 16 MB | 64 MB | 64 MB | 128 MB |
| 2D lamps with shadows, texels of what stops light, rays, pixels for a texel of the mask | 4, 512, 512, 3 | 8, 1024, 1024, 2 | 16, 1024, 2048, 2 | 32, 2048, 4096, 1 |

**Ultra needs a card with much memory.** Its shadow map takes 256 MB, and as much again as soon as things that never move (`MeshInstance::is_static`) stand beside others that do. At 1920 by 1080 with the Sun, eight lamps, automatic exposure and bloom (`frame_budget --scene relief`) the renderer has 105, 148, 225 and 441 MB in the four qualities.
A device that has no textures of that size, or no memory for it, gets the next lower quality and the program says so in a warning. From high to ultra the difference is small as long as nothing is far away or close to a lamp: look at the edges of shadows and at shadows beyond 50 m.

**The line about memory** begins with a quality that was refused, if one was. It counts this program alone, not all of the computer. `GPU` is what the renderer has allocated on the device; how much the card has is not known to it. `RAM` is what the process has in memory, on Linux only: Windows tells it through a function that takes unsafe code or another
crate. On a software renderer such as lavapipe the memory of the GPU is a part of `RAM`. A MB is 1,048,576 bytes. The line lies over the finished picture, and is renewed twice in a second.

**To copy from it:** the surface before the choice of the GPU, `render_into`, what to do for each `FrameOutcome`, recovery of a lost device (`window/src/view.rs`), and dynamic resolution
from real frame times: a `ProfileSink` takes the waits for the GPU and the display off the time of `render`.

On Linux it needs X11 or XWayland.
