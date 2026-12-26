//! A 3D scene in a window: the scenes of `docs/light-reference.md` with resize, minimize, a lost device,
//! and tone curve, exposure, tier, samples and scale by key (DECISIONS.md #37, #141).
//!
//! ```text
//! cd examples
//! cargo run --release
//! cargo run --release -- --frames 600    # without a hand: goes through everything, then exits
//! ```
//!
//! `README.md` beside the workspace has the keys.

#[path = "../../../crates/pragma_renderer/examples/support/models/mod.rs"]
#[allow(missing_docs)]
mod models;
#[path = "../../../crates/pragma_renderer/examples/support/reference.rs"]
#[allow(missing_docs, missing_debug_implementations)]
mod reference;
mod script;
mod view;

use std::error::Error;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant};

use pragma_renderer::core::{AntiAliasing, RenderResolution, SurfaceDesc, Tonemapping};
use pragma_renderer::d3::PbrTier;
use pragma_renderer::pragma_rhi::{Backends, Instance, InstanceDescriptor, PresentMode};
use reference::Place;
use script::{Script, Step};
use view::{DYNAMIC, Look, Shown, View};
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::{ElementState, KeyEvent, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::window::{Window, WindowId};

type Res<T> = Result<T, Box<dyn Error>>;

const KEYS: &str = "\
1 to 5  color chart, by a candle, in a room, in a street at night, at noon
T       tone curve: AgX, ACES, Reinhard, none
+ -     exposure, half a stop (also up and down)
Q       tier: Medium, Low
M       samples: 1, 4
S       scale: 1, 0.75, 0.5, dynamic
Space   camera stops or moves
N       minimize
L       lose the device
Esc     quit";

struct Options {
    /// Goes through all steps in about so many frames, then ends.
    frames: Option<u32>,
    vsync: bool,
    size: PhysicalSize<u32>,
}

fn options() -> Res<Options> {
    let mut options = Options {
        frames: None,
        vsync: true,
        size: PhysicalSize::new(1280, 720),
    };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or_else(|| format!("{arg} needs a value"));
        match arg.as_str() {
            "--frames" => options.frames = Some(value()?.parse()?),
            "--no-vsync" => options.vsync = false,
            "--size" => {
                let value = value()?;
                let (width, height) = value.split_once('x').ok_or("--size needs WIDTHxHEIGHT")?;
                options.size = PhysicalSize::new(width.parse()?, height.parse()?);
            }
            other => return Err(format!("unknown argument `{other}`").into()),
        }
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
            place: Place::Room,
            curve: Tonemapping::AgX,
            brighter: 0.0,
            tier: PbrTier::Medium,
            samples: AntiAliasing::Off,
            resolution: RenderResolution::Native,
        };
        let target = Duration::from_secs_f64(1.0 / hertz);
        self.view = Some(View::new(adapter, surface, &desc, look, target)?);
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
        }
        Ok(())
    }

    fn key(&mut self, events: &ActiveEventLoop, key: KeyCode) -> Res<()> {
        let Some(view) = &mut self.view else {
            return Ok(());
        };
        let mut look = view.look();
        match key {
            KeyCode::Digit1 => look.place = Place::Chart,
            KeyCode::Digit2 => look.place = Place::Candle,
            KeyCode::Digit3 => look.place = Place::Room,
            KeyCode::Digit4 => look.place = Place::Street,
            KeyCode::Digit5 => look.place = Place::Noon,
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
                look.tier = match look.tier {
                    PbrTier::Medium => PbrTier::Low,
                    _ => PbrTier::Medium,
                }
            }
            KeyCode::KeyM => {
                look.samples = match look.samples {
                    AntiAliasing::Off => AntiAliasing::Msaa4,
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
            KeyCode::Space => view.moving = !view.moving,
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

/// What the title says.
fn title(view: &View, rate: f64, cpu: Duration) -> String {
    let look = view.look();
    let scale = match look.resolution {
        RenderResolution::Native => "1".to_owned(),
        RenderResolution::Scale(scale) => scale.to_string(),
        _ => format!("dynamic {:.2}", view.scale()),
    };
    let samples = match look.samples {
        AntiAliasing::Msaa4 => 4,
        _ => 1,
    };
    let (width, height) = view.scene_size();
    format!(
        "{} | {:?} {:+.1} | {:?}{} | samples {samples} | scale {scale} ({width}x{height}) | {rate:.0} fps, CPU at most {:.2} ms",
        look.place.name(),
        look.curve,
        look.brighter,
        look.tier,
        if view.settled() { "" } else { " (on its way)" },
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
        .map(|frames| Script::new(frames, options.size.into()));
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
