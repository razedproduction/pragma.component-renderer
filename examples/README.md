# Examples with a window

A workspace of its own with its own lock file, so that the crates of a windowing library stay out of the renderer
([DECISIONS.md](../DECISIONS.md) #37, #141). Examples without a window are in `crates/pragma_renderer/examples`, extensions in `samples`.

```bash
cd examples
cargo run --release
```

`window` shows the scenes of the [light reference](../docs/light-reference.md). Resize it, minimize it, and:

| Key | Does |
|---|---|
| `1` to `5` | color chart, by a candle, in a room, in a street at night, at noon |
| `T` | tone curve: AgX, ACES, Reinhard, none |
| `+` `-`, up and down | exposure, half a stop |
| `Q` | tier: `Medium`, `Low` |
| `M` | samples: 1, 4 |
| `S` | scale: 1, 0.75, 0.5, dynamic |
| `Space` | the camera stops or moves |
| `N` | minimize |
| `L` | lose the device, as after a driver update; the program makes a new one |
| `Esc` | quit |

The title says what is on, the size of the 3D scene in pixels, the frame rate, and the longest work of the CPU in the last half second.

| Option | Does |
|---|---|
| `--frames N` | without a hand on the keyboard: goes through all of the above in about `N` frames, prints a line for each step, and exits with an error if one fails or takes over 30 seconds |
| `--no-vsync` | does not wait for the display |
| `--size WxH` | the size at the start, 1280x720 |

**To copy from it:** the surface before the choice of the GPU, `render_into`, what to do for each `FrameOutcome`, recovery of a lost device (`window/src/view.rs`), and dynamic resolution
from real frame times: a `ProfileSink` takes the waits for the GPU and the display off the time of `render`.

2D and its composition with the 3D scene join in M4. On Linux it needs X11 or XWayland.
