//! The renderer of the window: what it shows, in which quality, and the times of its frames.

use std::error::Error;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use pragma_renderer::core::{
    AntiAliasing, AutoExposure, DynamicResolution, DynamicResolutionSettings, FrameInput,
    FrameOutcome, FrameReport, ProfileSink, QualityLevel as Quality, RenderError, RenderResolution,
    RenderTarget, Renderer, RendererDescriptor, Screenshot, SkipReason, SurfaceDesc, SurfaceId,
    TextureId, Tonemapping,
};
use pragma_renderer::d2::{PixelFit, Scene2d};
use pragma_renderer::d3::{
    AmbientOcclusion, AmbientOcclusionQuality, AmbientOcclusionSettings, Atmosphere, Camera,
    CameraId, DirectionalLight, Environment, Exposure, Heavens, MilkyWay, NightSky, PbrSettings,
    PbrTier, ProbeRefresh, QualityMode, QualityStates, Scene3d, Scene3dCommands, ShadowSettings,
    SkyPlace, SkyTime, StarCatalogue, Surroundings, SurroundingsImage, generated_milky_way,
};
use pragma_renderer::post::{BloomSettings, Develop, LocalExposureSettings, Smooth, Upscale};
use pragma_renderer::pragma_math::{DVec3, Quat};
use pragma_renderer::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer::pragma_rhi::pragma_core::tasks::{AsyncConfig, Executor};
use pragma_renderer::pragma_rhi::{Adapter, RhiError, Surface};

use crate::flat::{Flat, Textures};
use crate::many::Many;
use crate::memory::Memory;
use crate::reference::{Place, Spawned};
use crate::rooms::{self, Built, Rooms};
use crate::surround;

/// What the window shows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    /// A 3D scene.
    Place(Place),
    /// Sprites alone.
    Flat,
    /// A tile map with a panel, text and shapes over it.
    Level,
    /// Sprites in and over the scene at noon.
    Both,
    /// The sprites at night, in the light of lamps.
    Night,
    /// Sprites in the light of the street at night.
    Lit,
    /// Two rooms, through whose door the camera goes.
    Rooms,
    /// A field of many things, the far ones as impostors.
    Field,
    /// Things that change their shape.
    Faces,
}

impl Kind {
    /// The 3D scene, if there is one.
    fn place(self) -> Option<Place> {
        match self {
            Self::Place(place) => Some(place),
            Self::Flat | Self::Level | Self::Night | Self::Rooms | Self::Field | Self::Faces => {
                None
            }
            Self::Both => Some(Place::Noon),
            Self::Lit => Some(Place::Street),
        }
    }

    /// Whether there is anything in 3D.
    fn is_deep(self) -> bool {
        self == Self::Rooms || self.is_many() || self.place().is_some()
    }

    /// Whether it is one of [`Many`].
    pub fn is_many(self) -> bool {
        matches!(self, Self::Field | Self::Faces)
    }

    /// For the title.
    pub fn name(self) -> &'static str {
        match self {
            Self::Rooms => "two rooms",
            Self::Field => "a field",
            Self::Faces => "faces",
            Self::Place(place) => place.name(),
            Self::Flat => "sprites",
            Self::Level => "tile map",
            Self::Both => "noon with sprites",
            Self::Night => "sprites at night",
            Self::Lit => "street with sprites",
        }
    }
}

/// What the keys change.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Look {
    /// The scene.
    pub kind: Kind,
    /// How the pixel art is brought to the window; smooth without it.
    pub fit: Option<PixelFit>,
    /// The tone curve.
    pub curve: Tonemapping,
    /// In stops, on top of what a light meter shows in the scene.
    pub brighter: f32,
    /// Sizes of maps, tier of the shading, ambient occlusion. Samples and scale are below: this one's until a
    /// key says something else.
    pub quality: Quality,
    /// The samples.
    pub samples: AntiAliasing,
    /// The resolution of the scene.
    pub resolution: RenderResolution,
    /// Whether the lights of a 3D scene have shadows.
    pub shadows: bool,
    /// Whether those of the sun get softer with the distance of what casts them.
    pub soft_sun: bool,
    /// What its surfaces mirror.
    pub around: Around,
    /// Whether the exposure follows the light, dark places are brought nearer to bright ones, and there is bloom.
    pub eye: bool,
    /// What the rooms have.
    pub finer: Finer,
}

impl Look {
    /// All that belongs to a quality.
    pub fn with_quality(self, quality: Quality) -> Self {
        Self {
            quality,
            samples: quality.into(),
            resolution: quality.into(),
            ..self
        }
    }

    /// The tier of the shading.
    fn tier(self) -> PbrTier {
        if self.kind == Kind::Rooms && self.finer == Finer::High {
            PbrTier::High
        } else {
            self.quality.into()
        }
    }
}

/// What the rooms have besides walls and lamps, each with all before it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Finer {
    /// Nothing.
    Nothing,
    /// A picture in front of a lamp.
    Pattern,
    /// A reflection probe in each room.
    Probes,
    /// The highest tier, with lacquer and velvet.
    High,
}

impl Finer {
    /// The one after it.
    pub fn next(self) -> Self {
        match self {
            Self::Nothing => Self::Pattern,
            Self::Pattern => Self::Probes,
            Self::Probes => Self::High,
            Self::High => Self::Nothing,
        }
    }

    /// For the title.
    pub fn name(self) -> &'static str {
        match self {
            Self::Nothing => "",
            Self::Pattern => ", a picture of light",
            Self::Probes => ", with probes",
            Self::High => ", with probes and finer materials",
        }
    }
}

/// Where the ambient light of a 3D scene comes from.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Around {
    /// From two colors.
    Nothing,
    /// From the sky, with ambient occlusion.
    Sky,
    /// From an image, with ambient occlusion.
    Image,
    /// From the sky that air makes of the light of the sun, which goes up and down by day.
    Air,
    /// The same with stars, a Milky Way and the Moon: a night of a minute.
    Night,
}

impl Around {
    /// The one after it.
    pub fn next(self) -> Self {
        match self {
            Self::Nothing => Self::Sky,
            Self::Sky => Self::Image,
            Self::Image => Self::Air,
            Self::Air => Self::Night,
            Self::Night => Self::Nothing,
        }
    }

    /// For the title.
    pub fn name(self) -> &'static str {
        match self {
            Self::Nothing => "",
            Self::Sky => ", sky around",
            Self::Image => ", image around",
            Self::Air => ", sky of air",
            Self::Night => ", a night",
        }
    }
}

/// So many tries in a row may lack the memory for the lowest quality before the program gives up, with a pause after each:
/// another program may give some back.
const PATIENCE: u32 = 60;
const PAUSE: Duration = Duration::from_millis(50);

/// The scale follows the times of the frames.
pub const DYNAMIC: RenderResolution = RenderResolution::Dynamic {
    least: 0.5,
    most: 1.0,
};

/// Adds up what `render()` waits for the GPU and the display: that is no work of the CPU.
#[derive(Debug, Default)]
struct Waits {
    begun: Mutex<Option<Instant>>,
    nanos: AtomicU64,
}

impl Waits {
    fn is_wait(name: &str) -> bool {
        matches!(name, "wait" | "acquire" | "present")
    }

    fn take(&self) -> Duration {
        Duration::from_nanos(self.nanos.swap(0, Ordering::Relaxed))
    }
}

impl ProfileSink for Waits {
    fn begin(&self, name: &'static str) {
        if Self::is_wait(name)
            && let Ok(mut begun) = self.begun.lock()
        {
            *begun = Some(Instant::now());
        }
    }

    fn end(&self, name: &'static str) {
        if Self::is_wait(name)
            && let Ok(mut begun) = self.begun.lock()
            && let Some(begun) = begun.take()
        {
            let nanos = u64::try_from(begun.elapsed().as_nanos()).unwrap_or(u64::MAX);
            self.nanos.fetch_add(nanos, Ordering::Relaxed);
        }
    }
}

/// The times of a frame.
#[derive(Debug, Clone, Copy, Default)]
pub struct Times {
    /// From the present before to this one.
    pub interval: Duration,
    /// `render()` without its waits.
    pub cpu: Duration,
}

/// What became of a frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shown {
    /// It is on the screen.
    Presented,
    /// Not this time, as while the window is minimized.
    Skipped(SkipReason),
    /// The device was lost and a new one made. The next frame draws again.
    Recovered,
}

/// A renderer that draws to one window.
pub struct View {
    renderer: Renderer,
    adapter: Adapter,
    surface: SurfaceId,
    pool: ThreadPool,
    // Pipelines of other tiers and sample counts are made beside the frames.
    waits: Arc<Waits>,
    report: FrameReport,
    input: FrameInput,
    look: Look,
    camera: CameraId,
    spawned: Option<Spawned>,
    /// Whether its lights have shadows.
    shadows: bool,
    /// What is around it.
    around: Around,
    /// What of the [`Look`] is in the settings.
    set: Option<Look>,
    /// The quality that the device had no memory for, until the user takes another one.
    refused: Option<Quality>,
    /// Frames one after the other in which the device had no memory for something.
    poor: u32,
    memory: Memory,
    /// Whether the line about the memory is shown.
    pub counts: bool,
    /// For [`Around::Image`], from its first time on.
    image: Option<TextureId>,
    /// For [`Around::Night`], and when that night began.
    milky_way: Option<TextureId>,
    dusk: f64,
    textures: Textures,
    flat: Option<Flat>,
    rooms: Option<Built>,
    many: Option<Many>,
    /// Seconds in which things moved.
    time: f64,
    dynamic: DynamicResolution,
    presented: Option<Instant>,
    times: Times,
    /// The camera goes to and fro.
    pub moving: bool,
    swing: f32,
    /// A screenshot is on its way.
    asked: bool,
}

impl View {
    /// The renderer on `adapter`, which presents to `surface`. `target` is the time between two pictures
    /// of the display.
    pub fn new(
        adapter: Adapter,
        surface: Surface,
        desc: &SurfaceDesc,
        look: Look,
        target: Duration,
    ) -> Result<Self, Box<dyn Error>> {
        let pool = ThreadPool::new(PoolConfig::default())?;
        let executor = Executor::new(&pool, AsyncConfig::default())?;
        let mut renderer = Renderer::new(
            &adapter,
            &RendererDescriptor::default(),
            vec![
                // The inputs are for the ambient occlusion.
                Box::new(
                    Scene3d::new()
                        .with_executor(&executor)
                        .with_lighting_inputs(),
                ),
                // Off without settings.
                Box::new(AmbientOcclusion::new()),
                Box::new(Scene2d::new()?),
                Box::new(Upscale::new()),
                // The same.
                Box::new(Develop::new()),
                Box::new(Smooth::new()),
            ],
        )?;
        let waits = Arc::new(Waits::default());
        // Other settings come when all that they need is there.
        renderer.set_executor(Some(executor));
        renderer.set_profile_sink(Some(waits.clone()));
        let surface = renderer.add_surface(surface, desc)?;
        let input = FrameInput::fixed(0, 1.0 / 60.0);
        let mut commands = renderer.commands();
        let camera = commands.spawn_camera(Camera::new(RenderTarget::Surface(surface)));
        let textures = Textures::new(&mut commands)?;
        let memory = Memory::new(&mut commands, RenderTarget::Surface(surface))?;
        renderer.apply(commands)?;
        let mut view = Self {
            report: FrameReport::clone(&renderer.render(&pool, &input)?),
            renderer,
            adapter,
            surface,
            pool,
            waits,
            input,
            look,
            camera,
            spawned: None,
            shadows: false,
            around: Around::Nothing,
            set: None,
            refused: None,
            poor: 0,
            memory,
            counts: true,
            image: None,
            milky_way: None,
            dusk: 0.0,
            textures,
            flat: None,
            rooms: None,
            many: None,
            time: 0.0,
            dynamic: DynamicResolution::new(DynamicResolutionSettings {
                target,
                ..DynamicResolutionSettings::default()
            }),
            presented: None,
            times: Times::default(),
            moving: true,
            swing: 0.0,
            asked: false,
        };
        view.show(look)?;
        Ok(view)
    }

    /// What is shown.
    pub fn look(&self) -> Look {
        self.look
    }

    /// Shows something else from the next frame on.
    pub fn show(&mut self, look: Look) -> Result<(), Box<dyn Error>> {
        let rooms = |look: Look| (look.finer, look.shadows);
        if look.kind != self.look.kind
            || (look.kind == Kind::Rooms && rooms(look) != rooms(self.look))
            || (look.kind.is_many() && look.shadows != self.look.shadows)
        {
            self.clear()?;
        }
        if let Some(flat) = &mut self.flat
            && !look.kind.is_deep()
            && look.fit != self.look.fit
        {
            let mut commands = self.renderer.commands();
            flat.fit(&mut commands, look.fit);
            self.renderer.apply(commands)?;
        }
        if look.quality != self.look.quality {
            self.refused = None;
        }
        self.look = look;
        Ok(())
    }

    fn clear(&mut self) -> Result<(), RenderError> {
        if let Some(spawned) = self.spawned.take() {
            let mut commands = self.renderer.commands();
            spawned.remove(&mut commands);
            self.renderer.apply(commands)?;
        }
        if let Some(rooms) = self.rooms.take() {
            let mut commands = self.renderer.commands();
            rooms.remove(&mut commands);
            self.renderer.apply(commands)?;
        }
        if let Some(many) = self.many.take() {
            let mut commands = self.renderer.commands();
            many.remove(&mut commands);
            self.renderer.apply(commands)?;
        }
        if let Some(flat) = self.flat.take() {
            let mut commands = self.renderer.commands();
            flat.remove(&mut commands);
            self.renderer.apply(commands)?;
        }
        Ok(())
    }

    /// The window has another size; none while it is minimized.
    pub fn resize(&mut self, width: u32, height: u32) -> Result<(), RenderError> {
        self.renderer.resize_surface(self.surface, width, height)
    }

    /// The size of the pictures that are presented.
    pub fn size(&self) -> (u32, u32) {
        self.renderer
            .surface_configuration(self.surface)
            .map_or((0, 0), |config| (config.width, config.height))
    }

    /// Asks for the finished picture; [`Self::picture`] gives it. Nothing while another one is on its way.
    pub fn take_picture(&mut self) -> Result<(), RenderError> {
        if !std::mem::replace(&mut self.asked, true) {
            self.renderer.screenshot(self.surface)?;
        }
        Ok(())
    }

    /// The picture once it is there. A lost device takes it away.
    pub fn picture(&mut self) -> Option<Result<Screenshot, RenderError>> {
        let picture = self.renderer.poll_screenshot()?;
        self.asked = false;
        Some(picture)
    }

    /// As if the driver had been updated or the GPU had hung.
    pub fn lose_device(&mut self) {
        self.renderer.simulate_device_loss();
    }

    /// The times of the last frame that was presented.
    pub fn times(&self) -> Times {
        self.times
    }

    /// The dynamic scale of the next frame.
    pub fn scale(&self) -> f32 {
        self.dynamic.scale().get()
    }

    /// Whether the last frame had shadows, with every map of them drawn at some time.
    pub fn has_shadows(&self) -> bool {
        let shadows = self.report.counters.shadows;
        shadows.views > 0 && shadows.starved == 0
    }

    /// Whether the last frame had the settings, tier and samples that were asked for: their pipelines take a
    /// moment the first time.
    pub fn settled(&self) -> bool {
        if self.renderer.coming_settings().is_some() {
            return false;
        }
        if !self.look.kind.is_deep() {
            return true;
        }
        self.renderer
            .frame_data::<QualityStates>()
            .and_then(|states| states.drawn(self.camera))
            .is_some_and(|drawn| {
                drawn.mode == QualityMode::new(self.look.tier(), self.look.samples)
            })
    }

    /// The pixels of the 3D scene in the last frame.
    pub fn scene_size(&self) -> (u32, u32) {
        if !self.look.kind.is_deep() {
            return self.size();
        }
        self.renderer
            .frame_data::<QualityStates>()
            .and_then(|states| states.drawn(self.camera))
            .map_or((0, 0), |drawn| drawn.scene_size)
    }

    /// Draws a frame, `delta` after the one before.
    pub fn frame(&mut self, delta: Duration) -> Result<Shown, Box<dyn Error>> {
        self.place(delta)?;
        let delta = delta.as_secs_f32().min(0.1);
        self.input = self.input.next(delta);
        if self.look.resolution == DYNAMIC {
            self.input = self.input.with_resolution_scale(self.dynamic.scale());
        }
        let start = Instant::now();
        let drawn = self
            .renderer
            .render_into(&self.pool, &self.input, &mut self.report);
        let (end, waits) = (Instant::now(), self.waits.take());
        match drawn {
            Ok(()) => {}
            Err(RenderError::Rhi(RhiError::DeviceLost)) => {
                self.recover()?;
                return Ok(Shown::Recovered);
            }
            Err(err) if err.is_out_of_memory() => {
                self.lower(&err.to_string())?;
                return Ok(Shown::Skipped(SkipReason::MakesRoom));
            }
            Err(err) => return Err(err.into()),
        }
        for warning in &self.report.warnings {
            eprintln!("warning: {warning:?}");
        }
        // The renderer tries once more by itself in a frame that makes room: until then nothing is decided.
        if !self.report.makes_room {
            let broken = self.report.quarantined.first().copied();
            let refused = self.report.is_out_of_memory();
            if refused && (self.look.quality != Quality::Low || broken.is_some()) {
                self.lower(broken.unwrap_or("something was left out"))?;
            } else if let Some(name) = broken {
                return Err(format!("the feature `{name}` failed").into());
            } else {
                self.poor = 0;
            }
        }
        match self.report.outcome {
            FrameOutcome::Presented => {
                // A pause has no interval.
                if let Some(before) = self.presented.replace(end) {
                    self.times = Times {
                        interval: end.duration_since(before),
                        cpu: end.duration_since(start).saturating_sub(waits),
                    };
                    if self.look.resolution == DYNAMIC {
                        self.dynamic.update(self.times.cpu, self.times.interval);
                    }
                }
                Ok(Shown::Presented)
            }
            FrameOutcome::Skipped(reason) => {
                self.presented = None;
                Ok(Shown::Skipped(reason))
            }
            other => Err(format!("{other:?}").into()),
        }
    }

    /// The device has too little memory for this quality: the next lower one. For the lowest it is asked again for a while.
    fn lower(&mut self, what: &str) -> Result<(), Box<dyn Error>> {
        let quality = self.look.quality;
        let Some(lower) = quality.lower() else {
            self.poor += 1;
            if self.poor > PATIENCE {
                let low = quality.name();
                return Err(format!(
                    "the GPU has too little free memory even for the quality `{low}`: {what}. \
                     Close other programs that use it, or make the window smaller"
                )
                .into());
            }
            std::thread::sleep(PAUSE);
            return Ok(self.settle()?);
        };
        let (asked, had) = (quality.name(), lower.name());
        eprintln!("warning: the GPU has too little memory for `{asked}`; `{had}` it is");
        self.poor = 0;
        self.show(self.look.with_quality(lower))?;
        self.refused = Some(quality);
        // The renderer gives back what there is before it makes anything of the lower one.
        Ok(self.settle()?)
    }

    /// The stars of the nights.
    pub fn set_stars(&mut self, stars: StarCatalogue) -> Result<(), RenderError> {
        let mut commands = self.renderer.commands();
        commands.set_stars(Some(Arc::new(stars)));
        self.renderer.apply(commands)
    }

    /// The quality that the key goes to.
    pub fn next_quality(&self) -> Quality {
        quality_after(self.look.quality, self.refused)
    }

    /// Why the quality is not the one that was asked for: that one.
    pub const fn refused(&self) -> Option<Quality> {
        self.refused
    }

    /// Brings the settings of the renderer to what is to be seen.
    fn settle(&mut self) -> Result<(), RenderError> {
        // What the GPU has no room for is not tried. The rest is found out by a frame.
        let asked = self.look.quality;
        let fits = self.renderer.fitting_quality(asked)?;
        if fits != asked {
            eprintln!(
                "warning: the GPU has no room for `{}`; `{}` it is",
                asked.name(),
                fits.name()
            );
            self.look = self.look.with_quality(fits);
            self.refused = Some(asked);
        }
        let look = self.look;
        let mut settings = self.renderer.quality_settings(look.quality);
        settings.change::<PbrSettings>(|pbr| pbr.tier = look.tier());
        settings.set(look.samples);
        settings.set(look.resolution);
        settings.change::<BloomSettings>(|bloom| bloom.enabled = look.eye);
        settings.change::<LocalExposureSettings>(|local| local.enabled = look.eye);
        settings.change::<ShadowSettings>(|shadows| shadows.soft_sun = look.soft_sun);
        if look.around == Around::Nothing {
            settings.change::<AmbientOcclusionSettings>(|occlusion| {
                occlusion.quality = AmbientOcclusionQuality::Off;
            });
        }
        self.renderer.apply_settings(settings)?;
        self.set = Some(look);
        Ok(())
    }

    /// Whether the settings are those of the look, as far as they know of it.
    fn is_set(&self) -> bool {
        let of = |look: Look| {
            (
                (look.eye, look.quality, look.tier()),
                (look.samples, look.resolution),
                (look.around != Around::Nothing, look.soft_sun),
            )
        };
        self.set.is_some_and(|set| of(set) == of(self.look))
    }

    /// The scene and its camera.
    fn place(&mut self, delta: Duration) -> Result<(), Box<dyn Error>> {
        let mut commands = self.renderer.commands();
        let target = RenderTarget::Surface(self.surface);
        if self.moving {
            self.time += delta.as_secs_f64();
            self.swing = (self.swing + delta.as_secs_f32() * 0.5) % std::f32::consts::TAU;
        }
        let size = self.size();
        let device = self.renderer.device();
        let used = device.memory_report().map(|report| report.allocated);
        let refused = self.refused.map(|refused| (refused, self.look.quality));
        self.memory
            .step(&mut commands, (self.counts, refused), size, used);
        if self.look.kind == Kind::Rooms {
            self.renderer.apply(commands)?;
            return self.walk(target);
        }
        if self.look.kind.is_many() {
            self.renderer.apply(commands)?;
            return self.pass(target);
        }
        let Some(scene) = self.look.kind.place().map(Place::scene) else {
            let flat = match &mut self.flat {
                Some(flat) => flat,
                none => {
                    commands.update_camera(
                        self.camera,
                        Camera {
                            active: false,
                            ..Camera::new(target)
                        },
                    );
                    let make = match self.look.kind {
                        Kind::Level => Flat::level,
                        Kind::Night => Flat::night,
                        _ => Flat::field,
                    };
                    none.insert(make(&mut commands, target, self.textures, self.look.fit)?)
                }
            };
            flat.step(&mut commands, self.time);
            self.renderer.apply(commands)?;
            return Ok(());
        };
        let spawned = match &mut self.spawned {
            Some(spawned) => spawned,
            none => {
                self.shadows = false;
                self.around = Around::Nothing;
                none.insert(scene.spawn(&mut commands)?)
            }
        };
        if self.shadows != self.look.shadows {
            self.shadows = self.look.shadows;
            spawned.shadows(&mut commands, &scene, self.shadows);
        }
        let changed = self.around != self.look.around;
        if changed {
            self.around = self.look.around;
            let surroundings = match self.around {
                Around::Nothing => Surroundings::None,
                Around::Sky | Around::Air | Around::Night => Surroundings::Sky,
                Around::Image => {
                    let image = match self.image {
                        Some(image) => image,
                        None => *self.image.insert(commands.add_texture(surround::image()?)),
                    };
                    // As bright as the light of the scene: the image is one at noon.
                    let intensity = 1000.0 * scene.lux / 100_000.0;
                    Surroundings::Image(SurroundingsImage {
                        intensity,
                        ..SurroundingsImage::new(image)
                    })
                }
            };
            commands.set_environment(Environment {
                surroundings,
                atmosphere: (self.around == Around::Air).then(Atmosphere::default),
                ..scene.environment()
            });
            self.dusk = self.time;
            // The sun of the scene again.
            spawned.shadows(&mut commands, &scene, self.shadows);
        }
        if self.around == Around::Air {
            // A day of a minute: up to 57 degrees, down to 20 below the horizon. It is night for some 15 seconds.
            let height = 0.325 + 0.675 * (self.time as f32 * 0.1).cos();
            spawned.sun(&mut commands, &scene, height, self.shadows);
        }
        if self.around == Around::Night {
            // Midsummer in the Alps, by a full moon in the south, where the camera looks: from the last light to the
            // first in a minute, and again.
            let hours = 18.8 + (self.time - self.dusk) * 0.15 % 9.0;
            let place = SkyPlace {
                north: std::f64::consts::PI,
                ..SkyPlace::new(47.0, 8.0)
            };
            let heavens = Heavens::at(place, SkyTime::utc(2024, 6, 21, hours));
            let map = match self.milky_way {
                Some(map) => map,
                None => *self
                    .milky_way
                    .insert(commands.add_texture(generated_milky_way(1)?)),
            };
            let sun = DirectionalLight {
                shadows: self.shadows,
                ..heavens.sun()
            };
            spawned.sunlight(&mut commands, &scene, sun);
            commands.set_environment(Environment {
                surroundings: Surroundings::Sky,
                atmosphere: Some(Atmosphere::default()),
                night: Some(NightSky {
                    milky_way: Some(MilkyWay::new(map)),
                    ..heavens.night()
                }),
                ..scene.environment()
            });
        }
        if !self.is_set() {
            self.settle()?;
        }
        let turn = Quat::from_rotation_y(self.swing.sin() * 0.25);
        let camera = scene.camera(target);
        let kind = self.look.kind;
        if matches!(kind, Kind::Both | Kind::Lit) && self.flat.is_none() {
            // What the exposure of the scene shows as white.
            let white = 1.2 * camera.exposure.ev100().exp2();
            let lit = kind == Kind::Lit;
            let signs = Flat::signs(&mut commands, target, self.textures, white, lit)?;
            self.flat = Some(signs);
        }
        commands.update_camera(
            self.camera,
            Camera {
                position: turn.as_dquat() * camera.position,
                rotation: turn * camera.rotation,
                exposure: if self.look.eye {
                    Exposure::Auto(AutoExposure::default())
                } else {
                    Exposure::Ev100(camera.exposure.ev100())
                },
                exposure_compensation: self.look.brighter,
                tonemapping: self.look.curve,
                ..camera
            },
        );
        self.renderer.apply(commands)?;
        Ok(())
    }

    /// The rooms, with a camera that goes from the first to the second and back in 25 seconds.
    fn walk(&mut self, target: RenderTarget) -> Result<(), Box<dyn Error>> {
        let mut commands = self.renderer.commands();
        let Look {
            finer,
            shadows,
            eye,
            ..
        } = self.look;
        if self.rooms.is_none() {
            let rooms = Rooms {
                probes: matches!(finer, Finer::Probes | Finer::High).then_some(ProbeRefresh::Once),
                pattern: finer != Finer::Nothing,
                layers: finer == Finer::High,
                shadows,
                ball: false,
                still: true,
            };
            self.rooms = Some(rooms::build(&mut commands, rooms)?);
        }
        if !self.is_set() {
            self.settle()?;
        }
        let far = 4.3 * (1.0 - f64::cos(self.time * 0.25));
        commands.update_camera(
            self.camera,
            Camera {
                position: DVec3::new(0.9 - far * 0.08, 2.1, 3.6 - far),
                rotation: Quat::from_rotation_y(0.12 + self.swing.sin() * 0.25)
                    * Quat::from_rotation_x(-0.16),
                exposure: if eye {
                    Exposure::Auto(AutoExposure::default())
                } else {
                    Exposure::Ev100(5.5)
                },
                exposure_compensation: self.look.brighter,
                tonemapping: self.look.curve,
                ..Camera::new(target)
            },
        );
        self.renderer.apply(commands)?;
        Ok(())
    }

    /// The things of [`Many`].
    fn pass(&mut self, target: RenderTarget) -> Result<(), Box<dyn Error>> {
        let mut commands = self.renderer.commands();
        let look = self.look;
        let many = match &mut self.many {
            Some(many) => many,
            none => none.insert(Many::new(&mut commands, look.kind, look.shadows)?),
        };
        let camera = many.step(&mut commands, self.time, target)?;
        if !self.is_set() {
            self.settle()?;
        }
        commands.update_camera(
            self.camera,
            Camera {
                rotation: Quat::from_rotation_y(self.swing.sin() * 0.25) * camera.rotation,
                exposure: if look.eye {
                    Exposure::Auto(AutoExposure::default())
                } else {
                    camera.exposure
                },
                exposure_compensation: look.brighter,
                tonemapping: look.curve,
                ..camera
            },
        );
        self.renderer.apply(commands)?;
        Ok(())
    }

    /// A new device on the same GPU. After a real loss it may take a moment until there is one. With too little memory
    /// for this quality, as when another program took it, the next lower one comes to it.
    fn recover(&mut self) -> Result<(), RenderError> {
        self.presented = None;
        let mut tries = 0;
        loop {
            match self.renderer.recover(&self.adapter) {
                Ok(()) => return Ok(()),
                Err(err) if tries == 10 => return Err(err),
                Err(err) => {
                    let quality = self.look.quality;
                    if let (true, Some(lower)) = (err.is_out_of_memory(), quality.lower()) {
                        let (asked, had) = (quality.name(), lower.name());
                        eprintln!(
                            "warning: no memory for `{asked}` on the new device; `{had}` it is"
                        );
                        self.look = self.look.with_quality(lower);
                        self.refused = Some(quality);
                        // The rest of the settings follows with the next frame.
                        let settings = self.renderer.quality_settings(lower);
                        self.renderer.apply_settings(settings)?;
                        continue;
                    }
                    tries += 1;
                    std::thread::sleep(Duration::from_millis(200));
                }
            }
        }
    }
}

/// The next better one; after the best, and instead of one that was just refused, the cheapest. So the key goes through all
/// others before it asks for that one again: by then there may be room, and nothing is tried without the key.
fn quality_after(quality: Quality, refused: Option<Quality>) -> Quality {
    let next = quality.higher().filter(|next| Some(*next) != refused);
    next.unwrap_or(Quality::Low)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_key_goes_on_after_a_refusal() {
        let all = [Quality::Medium, Quality::High, Quality::Ultra, Quality::Low];
        let mut quality = Quality::Low;
        for expected in all {
            quality = quality_after(quality, None);
            assert_eq!(quality, expected);
        }
        // `Ultra` was refused, `High` is shown: first the others, then it is asked for again.
        quality = quality_after(Quality::High, Some(Quality::Ultra));
        assert_eq!(quality, Quality::Low);
        for expected in all {
            quality = quality_after(quality, None);
            assert_eq!(quality, expected);
        }
    }
}
