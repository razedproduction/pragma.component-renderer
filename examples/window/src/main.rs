//! 3D and 2D in a window: the scenes of `docs/light-reference.md`, a world of sprites, and both together,
//! with resize, minimize, a lost device, and tone curve, exposure, tier, samples and scale by key
//! (DECISIONS.md #37, #141, #154).
//!
//! ```text
//! cd examples
//! cargo run --release
//! cargo run --release -- --frames 600    # without a hand: goes through everything, then exits
//! cargo run --release -- --target-ms 3   # the dynamic scale aims at 3 ms, without vertical sync
//! ```
//!
//! `README.md` beside the workspace has the keys.

#[path = "../../../crates/pragma_renderer/examples/support/faces.rs"]
#[allow(missing_docs, missing_debug_implementations)]
mod faces;
#[path = "../../../crates/pragma_renderer/examples/support/field.rs"]
#[allow(missing_docs, missing_debug_implementations)]
mod field;
mod flat;
#[path = "../../../crates/pragma_renderer/examples/support/kinds.rs"]
#[allow(missing_docs)]
mod kinds;
#[path = "../../../crates/pragma_renderer/examples/support/lit.rs"]
#[allow(missing_docs)]
mod lit;
mod many;
mod memory;
#[path = "../../../crates/pragma_renderer/examples/support/models/mod.rs"]
#[allow(missing_docs)]
mod models;
#[path = "../../../crates/pragma_renderer/examples/support/reference.rs"]
#[allow(missing_docs, missing_debug_implementations)]
mod reference;
#[path = "../../../crates/pragma_renderer/examples/support/rooms.rs"]
#[allow(missing_docs)]
mod rooms;
mod script;
#[path = "../../../crates/pragma_renderer/examples/support/sprites.rs"]
#[allow(missing_docs)]
mod sprites;
#[path = "../../../crates/pragma_renderer/examples/support/surround.rs"]
#[allow(missing_docs)]
mod surround;
mod view;

use std::error::Error;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant};

use pragma_renderer::core::{
    AntiAliasing, QualityLevel as Quality, RenderResolution, Screenshot, SurfaceDesc, Tonemapping,
};
use pragma_renderer::d2::PixelFit;
use pragma_renderer::d3::StarCatalogue;
use pragma_renderer::pragma_rhi::{Backends, Instance, InstanceDescriptor, PresentMode};
use reference::Place;
use script::{Script, Step};
use view::{Around, DYNAMIC, Finer, Kind, Look, Shown, View};
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::{ElementState, KeyEvent, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::window::{Window, WindowId};

type Res<T> = Result<T, Box<dyn Error>>;

const KEYS: &str = "\
1 to 5  color chart, by a candle, in a room, in a street at night, at noon
6       sprites: a world in pixel art
7       sprites in and over the scene at noon
8       a large tile map with a panel, text and shapes over it
9       the world in pixel art at night, with lamps and relief
0       sprites in the light of the street at night
R       two rooms, as they are; again: with a picture in front of a lamp, with reflection probes too, and
        with finer light, lacquer and velvet
F       a field of 10,000 teapots and Suzannes, the far ones as impostors; again: some that change their shape
P       pixel art: whole pixels with bars, whole pixels cut, smooth
T       tone curve: AgX, ACES, Reinhard, none
+ -     exposure, half a stop (also up and down)
Q       quality: low, medium, high, ultra; sets edges and scale too
M       edges: as they are, 4 samples, smoothed over time
S       scale: 1, 0.75, 0.5, dynamic
H       shadows: none, of every light in 3D
O       shadows of the sun: as usual, softer with the distance (smoothed over time, not in low)
E       what surfaces mirror in 3D: nothing, the sky, an image, the sky of air with a day of a minute,
        and a night of a minute with stars and the Moon
B       the eye: exposure that follows the light, local exposure, bloom
Space   camera stops or moves
V       a picture of the window, as window-1.bmp and so on
U       the memory in use: shown or not
N       minimize
L       lose the device
Esc     quit";

struct Options {
    /// Goes through all steps in about so many frames, then ends.
    frames: Option<u32>,
    vsync: bool,
    /// What the dynamic scale aims at; the display's time when there is none.
    target: Option<Duration>,
    size: PhysicalSize<u32>,
    /// The run without a hand writes its pictures, too.
    pictures: bool,
    quality: Quality,
    /// For the night, in place of the generated ones: a file of `tools/stars.py`.
    stars: Option<StarCatalogue>,
}

fn options() -> Res<Options> {
    let mut options = Options {
        frames: None,
        vsync: true,
        target: None,
        size: PhysicalSize::new(1280, 720),
        pictures: false,
        quality: Quality::Medium,
        stars: None,
    };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or_else(|| format!("{arg} needs a value"));
        match arg.as_str() {
            "--frames" => options.frames = Some(value()?.parse()?),
            "--pictures" => options.pictures = true,
            "--quality" => {
                options.quality = Quality::named(&value()?)
                    .ok_or("--quality needs low, medium, high or ultra")?;
            }
            "--stars" => {
                options.stars = Some(StarCatalogue::from_bytes(&std::fs::read(value()?)?)?)
            }
            "--no-vsync" => options.vsync = false,
            "--target-ms" => {
                let time: f64 = value()?.parse()?;
                if !(time > 0.0 && time < 1000.0) {
                    return Err("--target-ms needs a time over 0 and under 1000".into());
                }
                options.target = Some(Duration::from_secs_f64(time / 1000.0));
                // With it every picture takes at least as long as the display does.
                options.vsync = false;
            }
            "--size" => {
                let value = value()?;
                let (width, height) = value.split_once('x').ok_or("--size needs WIDTHxHEIGHT")?;
                options.size = PhysicalSize::new(width.parse()?, height.parse()?);
            }
            other => return Err(format!("unknown argument `{other}`").into()),
        }
    }
    if options.frames.is_some() && options.quality != Quality::Medium {
        return Err("--frames goes through all qualities; leave --quality out".into());
    }
    Ok(options)
}

struct App {
    options: Options,
    // Before the window: the surface goes first.
    view: Option<View>,
    window: Option<Arc<Window>>,
    script: Option<Script>,
    last: Instant,
    /// Since the title was written: frames, and the longest work of the CPU among them.
    titled: Instant,
    frames: u32,
    cpu: Duration,
    /// The pictures that were written.
    pictures: u32,
    result: Res<()>,
}

impl App {
    fn open(&mut self, events: &ActiveEventLoop) -> Res<()> {
        let attributes = Window::default_attributes()
            .with_title("pragma renderer")
            .with_inner_size(self.options.size);
        let window = Arc::new(events.create_window(attributes)?);
        let instance = Instance::new(&InstanceDescriptor {
            backends: Backends::VULKAN,
            ..InstanceDescriptor::default()
        });
        // First: it says why there is no GPU.
        let mut adapters = instance.try_adapters()?.into_iter();
        let surface = instance.create_surface(window.clone())?;
        let adapter = adapters
            .find(|adapter| adapter.surface_capabilities(&surface).is_supported())
            .ok_or("no GPU presents to this window")?;
        println!("adapter: {}", adapter.info().name);
        let hertz = window
            .current_monitor()
            .and_then(|monitor| monitor.refresh_rate_millihertz())
            .map_or(60.0, |rate| f64::from(rate) / 1000.0)
            .max(1.0);
        println!("display: {hertz:.1} Hz");
        let size = window.inner_size();
        let desc = SurfaceDesc {
            width: size.width,
            height: size.height,
            present_mode: if self.options.vsync {
                PresentMode::Fifo
            } else {
                PresentMode::Immediate
            },
        };
        let look = Look {
            kind: Kind::Place(Place::Room),
            fit: Some(PixelFit::Letterbox),
            curve: Tonemapping::AgX,
            brighter: 0.0,
            quality: Quality::Medium,
            samples: AntiAliasing::Off,
            resolution: RenderResolution::Native,
            shadows: false,
            soft_sun: false,
            around: Around::Nothing,
            eye: false,
            finer: Finer::Nothing,
        }
        .with_quality(self.options.quality);
        let target = self.options.target;
        let target = target.unwrap_or(Duration::from_secs_f64(1.0 / hertz));
        let mut view = View::new(adapter, surface, &desc, look, target)?;
        if let Some(stars) = self.options.stars.take() {
            view.set_stars(stars)?;
        }
        self.view = Some(view);
        self.window = Some(window);
        self.last = Instant::now();
        self.titled = self.last;
        Ok(())
    }

    fn frame(&mut self) -> Res<bool> {
        let (Some(view), Some(window)) = (&mut self.view, &self.window) else {
            return Ok(false);
        };
        let now = Instant::now();
        let shown = view.frame(now.duration_since(self.last))?;
        self.last = now;
        match shown {
            Shown::Presented => {
                self.frames += 1;
                self.cpu = self.cpu.max(view.times().cpu);
            }
            Shown::Recovered => println!("the device was lost; there is a new one"),
            // Nothing to draw to: other programs get the time.
            Shown::Skipped(_) => std::thread::sleep(Duration::from_millis(5)),
        }
        let since = self.titled.elapsed();
        if since > Duration::from_millis(500) {
            window.set_title(&title(
                view,
                f64::from(self.frames) / since.as_secs_f64(),
                self.cpu,
            ));
            (self.titled, self.frames, self.cpu) = (Instant::now(), 0, Duration::ZERO);
        }
        // A lost device takes one away.
        if let Some(Ok(picture)) = view.picture() {
            if let Some(script) = &mut self.script {
                script.picture(&picture)?;
            }
            if self.script.is_none() || self.options.pictures {
                self.pictures += 1;
                let name = format!("window-{}.bmp", self.pictures);
                std::fs::write(&name, bmp(&picture)?)?;
                println!("{name}: {}x{}", picture.width, picture.height);
            }
        }
        let Some(script) = &mut self.script else {
            return Ok(false);
        };
        let size = window.inner_size();
        match script.after(shown, view, (size.width, size.height))? {
            Some(step) => self.step(step).map(|()| false),
            None => Ok(self.script.as_ref().is_some_and(Script::is_done)),
        }
    }

    fn step(&mut self, step: Step) -> Res<()> {
        let (Some(view), Some(window)) = (&mut self.view, &self.window) else {
            return Ok(());
        };
        match step {
            Step::Look(look) => view.show(look)?,
            Step::Resize(width, height) => {
                // With a size the window has it at once, and no event comes.
                if let Some(size) = window.request_inner_size(PhysicalSize::new(width, height)) {
                    view.resize(size.width, size.height)?;
                }
            }
            Step::Minimize => {
                window.set_minimized(true);
                // Windows says so with a size of 0. X11 leaves the size alone, so the program without a
                // hand says it.
                if self.script.is_some() && !cfg!(windows) {
                    view.resize(0, 0)?;
                }
            }
            Step::Restore => {
                window.set_minimized(false);
                if self.script.is_some() && !cfg!(windows) {
                    let size = window.inner_size();
                    view.resize(size.width, size.height)?;
                }
            }
            Step::LoseDevice => view.lose_device(),
            Step::Picture => view.take_picture()?,
        }
        Ok(())
    }

    fn key(&mut self, events: &ActiveEventLoop, key: KeyCode) -> Res<()> {
        let Some(view) = &mut self.view else {
            return Ok(());
        };
        let mut look = view.look();
        match key {
            KeyCode::Digit1 => look.kind = Kind::Place(Place::Chart),
            KeyCode::Digit2 => look.kind = Kind::Place(Place::Candle),
            KeyCode::Digit3 => look.kind = Kind::Place(Place::Room),
            KeyCode::Digit4 => look.kind = Kind::Place(Place::Street),
            KeyCode::Digit5 => look.kind = Kind::Place(Place::Noon),
            KeyCode::Digit6 => look.kind = Kind::Flat,
            KeyCode::Digit7 => look.kind = Kind::Both,
            KeyCode::Digit8 => look.kind = Kind::Level,
            KeyCode::Digit9 => look.kind = Kind::Night,
            KeyCode::Digit0 => look.kind = Kind::Lit,
            KeyCode::KeyF if look.kind == Kind::Field => look.kind = Kind::Faces,
            KeyCode::KeyF => look.kind = Kind::Field,
            KeyCode::KeyR if look.kind == Kind::Rooms => look.finer = look.finer.next(),
            KeyCode::KeyR => look.kind = Kind::Rooms,
            KeyCode::KeyP => {
                look.fit = match look.fit {
                    Some(PixelFit::Letterbox) => Some(PixelFit::Cut),
                    Some(_) => None,
                    None => Some(PixelFit::Letterbox),
                }
            }
            KeyCode::KeyT => {
                look.curve = match look.curve {
                    Tonemapping::AgX => Tonemapping::Aces,
                    Tonemapping::Aces => Tonemapping::Reinhard,
                    Tonemapping::Reinhard => Tonemapping::None,
                    _ => Tonemapping::AgX,
                }
            }
            KeyCode::Equal | KeyCode::NumpadAdd | KeyCode::ArrowUp => look.brighter += 0.5,
            KeyCode::Minus | KeyCode::NumpadSubtract | KeyCode::ArrowDown => look.brighter -= 0.5,
            KeyCode::KeyQ => {
                look = look.with_quality(view.next_quality());
            }
            KeyCode::KeyM => {
                look.samples = match look.samples {
                    AntiAliasing::Off => AntiAliasing::Msaa4,
                    AntiAliasing::Msaa4 => AntiAliasing::Temporal,
                    _ => AntiAliasing::Off,
                }
            }
            KeyCode::KeyS => {
                look.resolution = match look.resolution {
                    RenderResolution::Native => RenderResolution::Scale(0.75),
                    RenderResolution::Scale(scale) if scale > 0.6 => RenderResolution::Scale(0.5),
                    RenderResolution::Scale(_) => DYNAMIC,
                    _ => RenderResolution::Native,
                }
            }
            KeyCode::KeyH => look.shadows = !look.shadows,
            KeyCode::KeyO => look.soft_sun = !look.soft_sun,
            KeyCode::KeyE => look.around = look.around.next(),
            KeyCode::KeyB => look.eye = !look.eye,
            KeyCode::Space => view.moving = !view.moving,
            KeyCode::KeyU => view.counts = !view.counts,
            KeyCode::KeyV => view.take_picture()?,
            KeyCode::KeyN => self.step(Step::Minimize)?,
            KeyCode::KeyL => self.step(Step::LoseDevice)?,
            KeyCode::Escape => events.exit(),
            _ => {}
        }
        if let Some(view) = &mut self.view
            && look != view.look()
        {
            view.show(look)?;
        }
        Ok(())
    }

    /// Ends the program at an error, which then is its result.
    fn check(&mut self, events: &ActiveEventLoop, result: Res<()>) {
        if let Err(err) = result {
            self.result = Err(err);
            events.exit();
        }
    }
}

/// A picture as a file that every viewer opens: 32 bits for each pixel, the first row on top.
fn bmp(picture: &Screenshot) -> Res<Vec<u8>> {
    let size = u32::try_from(picture.pixels.len())?;
    let mut file = b"BM".to_vec();
    let rows = -i32::try_from(picture.height)?;
    for word in [size + 54, 0, 54, 40, picture.width, rows.cast_unsigned()] {
        file.extend(word.to_le_bytes());
    }
    // One plane of 32 bits, not compressed.
    for word in [1 | 32 << 16, 0, size, 2835, 2835, 0, 0] {
        file.extend(u32::to_le_bytes(word));
    }
    let blue_first = |rgba: &[u8; 4]| [rgba[2], rgba[1], rgba[0], 255];
    file.extend(
        picture
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(blue_first),
    );
    Ok(file)
}

/// What the title says.
fn title(view: &View, rate: f64, cpu: Duration) -> String {
    let look = view.look();
    let scale = match look.resolution {
        RenderResolution::Native => "1".to_owned(),
        RenderResolution::Scale(scale) => scale.to_string(),
        _ => format!("dynamic {:.2}", view.scale()),
    };
    let samples = match look.samples {
        AntiAliasing::Msaa4 => "4 samples",
        AntiAliasing::Temporal => "over time",
        _ => "1 sample",
    };
    let (width, height) = view.scene_size();
    let refused = view.refused().map_or_else(String::new, |refused| {
        format!(" (too little memory for {})", refused.name())
    });
    format!(
        "{} | {:?} {:+.1} | {}{refused}{}{}{}{} | {samples} | scale {scale} ({width}x{height}) | {rate:.0} fps, CPU at most {:.2} ms",
        look.kind.name(),
        look.curve,
        look.brighter,
        look.quality.name(),
        if view.settled() { "" } else { " (on its way)" },
        match (look.shadows, look.soft_sun) {
            (true, true) => ", shadows, soft sun",
            (true, false) => ", shadows",
            _ => "",
        },
        if look.kind == Kind::Rooms {
            look.finer.name()
        } else if look.kind.is_many() {
            ""
        } else {
            look.around.name()
        },
        if look.eye { ", eye" } else { "" },
        cpu.as_secs_f64() * 1e3,
    )
}

impl ApplicationHandler for App {
    fn resumed(&mut self, events: &ActiveEventLoop) {
        if self.view.is_none() {
            let opened = self.open(events);
            self.check(events, opened);
        }
    }

    fn window_event(&mut self, events: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        let result = match event {
            WindowEvent::CloseRequested => {
                events.exit();
                Ok(())
            }
            WindowEvent::Resized(size) => match &mut self.view {
                Some(view) => view.resize(size.width, size.height).map_err(Into::into),
                None => Ok(()),
            },
            // While somebody pulls at a border, Windows asks for pictures here alone.
            WindowEvent::RedrawRequested => self.frame().map(|_| ()),
            WindowEvent::KeyboardInput {
                event:
                    KeyEvent {
                        physical_key: PhysicalKey::Code(key),
                        state: ElementState::Pressed,
                        ..
                    },
                ..
            } => self.key(events, key),
            _ => Ok(()),
        };
        self.check(events, result);
    }

    fn about_to_wait(&mut self, events: &ActiveEventLoop) {
        if events.exiting() {
            return;
        }
        match self.frame() {
            Ok(false) => {}
            Ok(true) => events.exit(),
            Err(err) => self.check(events, Err(err)),
        }
    }
}

fn run() -> Res<()> {
    let options = options()?;
    let events = EventLoop::new()?;
    events.set_control_flow(ControlFlow::Poll);
    let script = options
        .frames
        .map(|frames| Script::new(frames, options.size.into(), options.target));
    if script.is_none() {
        println!("{KEYS}");
    }
    let mut app = App {
        script,
        options,
        view: None,
        window: None,
        last: Instant::now(),
        titled: Instant::now(),
        frames: 0,
        cpu: Duration::ZERO,
        pictures: 0,
        result: Ok(()),
    };
    events.run_app(&mut app)?;
    app.result?;
    match app.script {
        Some(script) => script.finish(),
        None => Ok(()),
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("window: {err}");
            ExitCode::FAILURE
        }
    }
}
