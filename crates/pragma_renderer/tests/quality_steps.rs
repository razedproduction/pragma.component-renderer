//! The four levels of quality (DECISIONS.md #34, #207): going from one to another while running, and devices that have no room
//! for one.
#![cfg(feature = "3d")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::panic
)]

#[path = "../../pragma_renderer_core/tests/support/gpu.rs"]
mod gpu;

use pragma_renderer::core::{
    AntiAliasing, FrameInput, FrameReport, LargeTransform, LinearRgba, MaterialDesc, MeshData,
    QualityLevel as Quality, RenderFeature, RenderSettings, RenderTarget, Renderer,
    RendererDescriptor, SurfaceDesc, SurfaceId,
};
use pragma_renderer::d3::{
    Background, Camera, CameraId, DirectionalLight, Environment, Exposure, Light, MeshInstance,
    PbrSettings, QualityStates, Scene3d, Scene3dCommands, ShadowSettings, Surroundings,
    SurroundingsSettings,
};
use pragma_renderer::post::{Develop, Smooth, Upscale};
use pragma_renderer::pragma_math::{DVec3, Quat, Vec3};
use pragma_renderer::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer::pragma_rhi::pragma_core::tasks::{AsyncConfig, Executor};
use pragma_renderer::pragma_rhi::{
    self as rhi, Adapter, BufferDescriptor, BufferUsages, Instance, InstanceDescriptor, Limits,
    NullConfig,
};

const SIZE: u32 = 96;

/// Two blocks on a floor with the sun, a lamp and what the metal one mirrors.
struct Stage {
    renderer: Renderer,
    surface: SurfaceId,
    pool: ThreadPool,
    _executor: Executor,
    input: FrameInput,
    camera: (CameraId, Camera),
    quality: Quality,
}

impl Stage {
    fn new(adapter: &Adapter, quality: Quality) -> Self {
        Self::sized(adapter, quality, (SIZE, SIZE))
    }

    fn sized(adapter: &Adapter, quality: Quality, (width, height): (u32, u32)) -> Self {
        let pool = ThreadPool::new(PoolConfig::default().with_workers(2)).unwrap();
        let executor = Executor::new(&pool, AsyncConfig::default()).unwrap();
        let features: Vec<Box<dyn RenderFeature>> = vec![
            Box::new(Scene3d::new().with_executor(&executor)),
            Box::new(Upscale::new()),
            Box::new(Smooth::new()),
            Box::new(Develop::new()),
        ];
        let mut renderer =
            Renderer::new(adapter, &RendererDescriptor::default(), features).unwrap();
        let surface = renderer
            .add_offscreen_surface(&SurfaceDesc {
                width,
                height,
                ..SurfaceDesc::default()
            })
            .unwrap();
        let camera = Camera {
            background: Background::Sky,
            position: DVec3::new(3.0, 3.0, 6.0),
            rotation: Quat::look_to_rh(Vec3::new(-3.0, -3.0, -6.0), Vec3::Y).conjugate(),
            exposure: Exposure::Ev100(10.0),
            ..Camera::new(RenderTarget::Surface(surface))
        };
        let mut c = renderer.commands();
        let id = c.spawn_camera(camera);
        c.set_environment(Environment {
            surroundings: Surroundings::Sky,
            ..Environment::default()
        });
        let cube = c.add_mesh(MeshData::cuboid(Vec3::ONE).unwrap());
        for (place, size, metallic) in [
            (DVec3::new(0.0, -1.0, 0.0), Vec3::new(40.0, 0.2, 40.0), 0.0),
            (DVec3::new(-1.0, 0.0, 0.0), Vec3::new(1.0, 2.0, 1.0), 0.0),
            (DVec3::new(1.0, 0.0, 0.0), Vec3::new(1.0, 2.0, 1.0), 1.0),
        ] {
            let material = c.add_material(MaterialDesc {
                metallic,
                roughness: 0.3,
                base_color: LinearRgba::rgb(0.6, 0.5, 0.4),
                ..MaterialDesc::default()
            });
            let place = LargeTransform::new(place, Quat::IDENTITY, size);
            let _ = c.spawn_mesh(MeshInstance::new(cube, material, place));
        }
        let _ = c.spawn_light(Light::Directional(DirectionalLight {
            illuminance: 3_000.0,
            shadows: true,
            ..DirectionalLight::default()
        }));
        renderer.apply(c).unwrap();
        let mut stage = Self {
            renderer,
            surface,
            pool,
            _executor: executor,
            input: FrameInput::fixed(0, 1.0 / 60.0),
            camera: (id, camera),
            quality,
        };
        stage.set(quality);
        stage
    }

    /// What the window does for its key.
    fn set(&mut self, quality: Quality) {
        self.quality = quality;
        let settings = self.renderer.quality_settings(quality);
        self.renderer.apply_settings(settings).unwrap();
    }

    fn frame(&mut self) -> FrameReport {
        let report = self.renderer.render(&self.pool, &self.input).unwrap();
        self.input = self.input.next(1.0 / 60.0);
        assert!(report.presented());
        report
    }

    /// Whether the last frame had everything of its quality.
    fn arrived(&self) -> bool {
        let states = self.renderer.frame_data::<QualityStates>();
        let drawn = states.and_then(|states| states.drawn(self.camera.0));
        let full = self.quality >= Quality::High;
        let settings = self.renderer.quality_settings(self.quality);
        drawn.is_some_and(|drawn| {
            Some(&drawn.mode.anti_aliasing) == settings.get()
                && Some(drawn.mode.tier) == settings.get::<PbrSettings>().map(|pbr| pbr.tier)
                && (drawn.scene_size == (SIZE, SIZE)) == full
        })
    }

    /// The picture once nothing changes it any more.
    fn picture(&mut self) -> Vec<u8> {
        for _ in 0..400 {
            self.frame();
            if self.arrived() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(self.arrived(), "{:?}", self.quality);
        for _ in 0..40 {
            self.frame();
        }
        let last = self.frame();
        assert!(last.warnings.is_empty(), "{:?}", last.warnings);
        assert!(last.quarantined.is_empty());
        self.renderer.read_surface(self.surface).unwrap()
    }
}

/// Up to the best and down again: each picture is the one of a renderer that never had another quality.
#[test]
fn nothing_stays_of_the_quality_before() {
    for adapter in gpu::gpu_adapters() {
        let fresh = Quality::ALL.map(|quality| Stage::new(&adapter, quality).picture());
        for (i, a) in fresh.iter().enumerate() {
            for b in fresh.iter().skip(i + 1) {
                assert!(a != b, "two qualities look the same");
            }
        }
        let mut stage = Stage::new(&adapter, Quality::Low);
        for index in [0, 1, 2, 3, 2, 1, 0, 3, 0] {
            let quality = Quality::ALL[index];
            stage.set(quality);
            let picture = stage.picture();
            let differences = picture
                .iter()
                .zip(&fresh[index])
                .map(|(a, b)| a.abs_diff(*b));
            let most = differences.clone().max().unwrap();
            let mean = differences.map(f64::from).sum::<f64>() / picture.len() as f64;
            // Frames that are gathered over time are not the same ones.
            let (most_allowed, mean_allowed) = match stage.renderer.settings().get() {
                Some(AntiAliasing::Temporal) => (24, 0.3),
                _ => (1, 0.05),
            };
            assert!(
                most <= most_allowed && mean < mean_allowed,
                "{quality:?}: {most}, {mean}"
            );
        }
    }
}

/// A device without textures of the size gets the shadows of a lower level, and all else.
#[test]
fn small_devices() {
    let with = |level, size| {
        let mut limits = Limits::default();
        limits.max_texture_dimension_2d = size;
        let mut settings = RenderSettings::default();
        Scene3d::new().quality(level, &limits, &mut settings);
        let shadows = *settings.get::<ShadowSettings>().unwrap();
        assert_eq!(settings.get::<SurroundingsSettings>().unwrap().size, 512);
        (shadows.atlas_size, shadows.cascade_size, shadows.cascades)
    };
    assert_eq!(with(Quality::Ultra, 16384), (8192, 2048, 4));
    assert_eq!(with(Quality::Ultra, 8192), (8192, 2048, 4));
    assert_eq!(with(Quality::Ultra, 4096), (4096, 2048, 3));
    assert_eq!(with(Quality::Ultra, 2048), (2048, 1024, 2));
}

/// A device with this much memory.
fn with(budget: u64) -> Adapter {
    let instance = Instance::new(&InstanceDescriptor {
        null: NullConfig {
            memory_budget: budget,
            ..NullConfig::default()
        },
        ..InstanceDescriptor::null()
    });
    instance.adapters().remove(0)
}

fn used(stage: &Stage) -> u64 {
    stage.renderer.device().allocated_bytes().unwrap()
}

/// As large as a window: what a frame draws into takes memory too.
const WINDOW: (u32, u32) = (1920, 1080);

/// What a program does that knows nothing of frames on their way: a level lower for each refusal. The levels it asked for,
/// once 60 frames in a row had all that belongs to theirs.
fn step_down(stage: &mut Stage, from: Quality) -> Vec<Quality> {
    let mut asked = vec![from];
    stage.set(from);
    let mut good = 0;
    while good < 60 {
        let refused = match stage.renderer.render(&stage.pool, &stage.input) {
            Ok(report) => {
                let shadows = report.counters.shadows;
                good = if shadows.views > 0 && shadows.starved == 0 {
                    good + 1
                } else {
                    0
                };
                let refused = report.is_out_of_memory();
                assert!(refused || report.makes_room || report.quarantined.is_empty());
                refused
            }
            Err(error) if error.is_out_of_memory() => true,
            Err(error) => panic!("{error}"),
        };
        stage.input = stage.input.next(1.0 / 60.0);
        if refused {
            let lower = asked.last().unwrap().lower().expect("low has room");
            asked.push(lower);
            stage.set(lower);
            good = 0;
        }
    }
    asked
}

/// One refusal costs one level: the program ends with the best that the device has room for, whichever that is, and gets
/// a better one as soon as there is room.
#[test]
fn a_refusal_costs_one_level() {
    let alone = Quality::ALL.map(|quality| {
        let mut stage = Stage::sized(&with(4 << 30), quality, WINDOW);
        // Until all of the level is there, and nothing of what it was drawn with before.
        let (mut same, mut before) = (0, 0);
        while same < 150 {
            stage.frame();
            let now = used(&stage);
            let arrived = stage.renderer.coming_settings().is_none()
                && stage.renderer.compiling_pipelines() == 0
                && now == before;
            same = if arrived { same + 1 } else { 0 };
            before = now;
        }
        before
    });
    println!("{:?}", alone.map(|bytes| bytes >> 20));
    let room = 24 << 20;
    for (best, &bytes) in alone.iter().enumerate() {
        let mut stage = Stage::sized(&with(bytes + room), Quality::Low, WINDOW);
        for _ in 0..30 {
            stage.frame();
        }
        let mut expected = Quality::ALL[best..].to_vec();
        expected.reverse();
        assert_eq!(step_down(&mut stage, Quality::Ultra), expected);
    }
    // With room for the larger of two, going from one to the other is never refused.
    for from in 0..4 {
        for to in (0..4).filter(|to| *to != from) {
            let bytes = alone[from].max(alone[to]) + room;
            let mut stage = Stage::sized(&with(bytes), Quality::ALL[from], WINDOW);
            assert_eq!(step_down(&mut stage, Quality::ALL[from]).len(), 1);
            let to = Quality::ALL[to];
            assert_eq!(step_down(&mut stage, to), [to], "from {from}");
        }
    }
    // Something else has the memory for a while.
    let mut stage = Stage::sized(&with(alone[3] + room), Quality::Low, WINDOW);
    let other = stage
        .renderer
        .device_mut()
        .create_buffer(&BufferDescriptor {
            label: Some("something else"),
            size: alone[3] - alone[2],
            usage: BufferUsages::COPY_DST,
        });
    let down = step_down(&mut stage, Quality::Ultra);
    assert_eq!(down, [Quality::Ultra, Quality::High]);
    let device = stage.renderer.device_mut();
    device.destroy_buffer(other.unwrap()).unwrap();
    assert_eq!(step_down(&mut stage, Quality::Ultra), [Quality::Ultra]);
}

/// On a card of 1 GB, which gives a program 861 MB: where the maps of two levels leave too little, they are never there at
/// once, and nothing is refused (DECISIONS.md #233).
#[test]
fn the_old_level_goes_before_the_new_one_comes() {
    let limit = 861u64 << 20;
    // What the scene of a program has besides: the more, the less room there is for two levels.
    for other in [120u64, 240] {
        let mut stage = Stage::sized(&with(limit), Quality::High, WINDOW);
        let _other = stage
            .renderer
            .device_mut()
            .create_buffer(&BufferDescriptor {
                label: Some("something else"),
                size: other << 20,
                usage: BufferUsages::COPY_DST,
            })
            .unwrap();
        for quality in [Quality::High, Quality::Ultra, Quality::High, Quality::Ultra] {
            let before = used(&stage);
            stage.set(quality);
            let mut most = 0;
            for _ in 0..200 {
                let report = stage.frame();
                assert!(!report.is_out_of_memory(), "{:?}", report.warnings);
                most = most.max(used(&stage));
            }
            let settled = before.max(used(&stage));
            assert!(
                most <= settled + (32 << 20),
                "{quality:?}: {most}, {settled}"
            );
        }
    }
}

/// The best level with room for its maps, before anything of it is made: what is there now goes for it, and what
/// something else holds does not.
#[test]
fn a_level_without_room_is_not_tried() {
    let mut roomy = Stage::sized(&with(4 << 30), Quality::Ultra, WINDOW);
    assert!(!step_down(&mut roomy, Quality::Ultra).is_empty());
    let ultra = used(&roomy);
    // The maps of `Ultra` take 256 MB, those of `High` and `Medium` 64.
    for (budget, best) in [
        (ultra + (24 << 20), Quality::Ultra),
        (ultra - (32 << 20), Quality::High),
    ] {
        let mut stage = Stage::sized(&with(budget), Quality::Medium, WINDOW);
        assert_eq!(step_down(&mut stage, Quality::Medium), [Quality::Medium]);
        let fits = |level| stage.renderer.fitting_quality(level).unwrap();
        assert_eq!(fits(Quality::Ultra), best);
        assert_eq!(fits(Quality::Medium), Quality::Medium);
        assert_eq!(fits(Quality::Low), Quality::Low);
        assert_eq!(step_down(&mut stage, best), [best]);
    }
}

/// The same with a real driver, which has less than the 256 MB for the shadows of `Ultra`: `High` is what fits, and
/// who asks for `Ultra` all the same ends there, with one refusal.
#[test]
fn a_gpu_with_little_memory() {
    for adapter in gpu::gpu_adapters() {
        let adapter = adapter.with_memory_limit(240 << 20);
        let mut stage = Stage::new(&adapter, Quality::Low);
        assert_eq!(step_down(&mut stage, Quality::Low), [Quality::Low]);
        let fits = stage.renderer.fitting_quality(Quality::Ultra).unwrap();
        assert_eq!(fits, Quality::High);
        let asked = step_down(&mut stage, Quality::Ultra);
        assert_eq!(asked, [Quality::Ultra, Quality::High]);
        let now = stage.renderer.device().memory_budget().unwrap();
        assert!(now.allocated <= now.limit, "{now:?}");
    }
}

/// On a card of 1 GiB, of which others hold a half, `Ultra` is not what fits, and `High` has all of its own, the cache of
/// its shadows too (DECISIONS.md #236).
#[test]
fn a_card_that_others_use_too() {
    let card = |heap: u64| with(heap).with_memory_limit(heap - (heap >> 3));
    for (heap, best) in [(984 << 20, Quality::High), (4 << 30, Quality::Ultra)] {
        let mut stage = Stage::sized(&card(heap), Quality::Low, WINDOW);
        assert_eq!(step_down(&mut stage, Quality::Low), [Quality::Low]);
        let fits = |stage: &Stage, level| stage.renderer.fitting_quality(level).unwrap();
        assert_eq!(fits(&stage, Quality::Ultra), best);
        assert_eq!(fits(&stage, Quality::High), Quality::High);
        assert_eq!(step_down(&mut stage, best), [best]);
        assert_eq!(fits(&stage, Quality::Ultra), best);
        let spare =
            pragma_renderer::core::spare_memory(&stage.renderer.device().memory_budget().unwrap());
        assert!(spare.free >= spare.all >> 3, "{spare:?}");
    }
}

/// A device with room for the maps of a quality, but not beside those of the one before: it waits until these are gone, and
/// nobody hears of a refusal.
#[test]
fn room_for_one_at_a_time() {
    let mut alone = Stage::new(&with(4 << 30), Quality::Ultra);
    for _ in 0..30 {
        alone.frame();
    }
    // What the other quality has besides its maps for shadows, which take 64 MB.
    let mut stage = Stage::new(&with(used(&alone) + (32 << 20)), Quality::Medium);
    for quality in [
        Quality::Medium,
        Quality::Ultra,
        Quality::Medium,
        Quality::Ultra,
    ] {
        stage.set(quality);
        let (mut without, mut frames) = (0, 0);
        let mut drawn = false;
        while !drawn || frames < 20 {
            let report = stage.frame();
            assert!(!report.is_out_of_memory(), "{:?}", report.warnings);
            let shadows = report.counters.shadows;
            drawn = shadows.views > 0 && shadows.starved == 0;
            without += u32::from(!drawn);
            frames += 1;
            assert!(frames < 100, "{quality:?} has no shadows");
        }
        println!("{quality:?}: {without} frames without shadows");
    }
}

/// Without the memory for the best the frames go on, their warnings say so, and the one below works.
#[test]
fn too_little_memory() {
    let instance = Instance::new(&InstanceDescriptor {
        null: NullConfig {
            memory_budget: 160 << 20,
            ..NullConfig::default()
        },
        ..InstanceDescriptor::null()
    });
    let adapter = instance.adapters().remove(0);
    let mut stage = Stage::new(&adapter, Quality::Medium);
    let some = |stage: &mut Stage| {
        // Nothing is final before the pipelines are there.
        stage.frame();
        while stage.renderer.compiling_pipelines() > 0 {
            stage.frame();
        }
        let mut poor = 0;
        for _ in 0..30 {
            poor += u32::from(stage.frame().is_out_of_memory());
        }
        (poor, stage.frame().is_out_of_memory())
    };
    assert_eq!(some(&mut stage), (0, false));
    stage.set(Quality::Ultra);
    assert!(some(&mut stage).0 > 12, "nobody says that it is too much");
    stage.set(Quality::High);
    assert!(!some(&mut stage).1);
}
