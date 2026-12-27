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
| `P` | pixel art: whole pixels with bars, whole pixels cut, smooth with a camera that turns |
| `T` | tone curve: AgX, ACES, Reinhard, none |
| `+` `-`, up and down | exposure, half a stop |
| `Q` | tier: `Medium`, `Low` |
| `M` | edges: as they are, 4 samples, FXAA, smoothed over time |
| `V` | a picture of the window, as `window-1.bmp` and so on; also in the run without a hand with `--pictures` |
| `S` | scale: 1, 0.75, 0.5, dynamic |
| `H` | shadows of every light in the 3D scenes: none, on |
| `E` | what surfaces mirror in the 3D scenes: nothing, the sky, an image, the sky of an atmosphere with a day of a minute; all but the first with ambient occlusion |
| `B` | the eye: an exposure that follows the light, dark places nearer to bright ones, and bloom |
| `Space` | the camera stops or moves |
| `N` | minimize |
| `L` | lose the device, as after a driver update; the program makes a new one |
| `Esc` | quit |

The title says what is on, the size of the 3D scene in pixels, the frame rate, and the longest work of the CPU in the last half second.

| Option | Does |
|---|---|
| `--frames N` | without a hand on the keyboard: goes through all of the above in about `N` frames, prints a line for each step, and exits with an error if one fails or takes over 30 seconds |
| `--target-ms T` | the dynamic scale aims at `T` milliseconds, without waiting for the display. With `--frames` the scale has to come to rest, and has to be lower if the GPU is too slow |
| `--no-vsync` | does not wait for the display |
| `--size WxH` | the size at the start, 1280x720 |

**To copy from it:** the surface before the choice of the GPU, `render_into`, what to do for each `FrameOutcome`, recovery of a lost device (`window/src/view.rs`), and dynamic resolution
from real frame times: a `ProfileSink` takes the waits for the GPU and the display off the time of `render`.

On Linux it needs X11 or XWayland.
