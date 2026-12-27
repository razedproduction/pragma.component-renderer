//! The four qualities of the examples: going from one to another while running, and devices that have no room
//! for one.
#![cfg(feature = "3d")]
#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

#[path = "../../pragma_renderer_core/tests/support/gpu.rs"]
mod gpu;
#[path = "../examples/support/quality.rs"]
mod quality;

use pragma_renderer::core::{
    AntiAliasing, FrameInput, FrameReport, LargeTransform, LinearRgba, MaterialDesc, MeshData,
    RenderFeature, RenderSettings, RenderTarget, Renderer, RendererDescriptor, SurfaceDesc,
    SurfaceId,
};
use pragma_renderer::d3::{
    Background, Camera, CameraId, DirectionalLight, Environment, Exposure, Light, MeshInstance,
    QualityStates, Scene3d, Scene3dCommands, Surroundings,
};
use pragma_renderer::post::{Develop, Smooth, Upscale};
use pragma_renderer::pragma_math::{DVec3, Quat, Vec3};
use pragma_renderer::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer::pragma_rhi::pragma_core::tasks::{AsyncConfig, Executor};
use pragma_renderer::pragma_rhi::{
    self as rhi, Adapter, Instance, InstanceDescriptor, Limits, NullConfig,
};
use quality::{Quality, is_too_much};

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
                width: SIZE,
                height: SIZE,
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
        let mut settings = RenderSettings::default();
        quality.apply(&mut settings, true);
        self.renderer.apply_settings(settings).unwrap();
        self.camera.1.tier = Some(quality.tier());
        self.camera.1.anti_aliasing = Some(quality.samples());
        self.camera.1.resolution = Some(quality.resolution());
        let mut c = self.renderer.commands();
        c.update_camera(self.camera.0, self.camera.1);
        self.renderer.apply(c).unwrap();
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
        let full = self.quality != Quality::Low;
        drawn.is_some_and(|drawn| {
            drawn.mode.tier == self.quality.tier()
                && drawn.mode.anti_aliasing == self.quality.samples()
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
            let (most_allowed, mean_allowed) = match quality.samples() {
                AntiAliasing::Temporal => (24, 0.3),
                _ => (1, 0.05),
            };
            assert!(
                most <= most_allowed && mean < mean_allowed,
                "{quality:?}: {most}, {mean}"
            );
        }
    }
}

/// A device without textures of the size gets the next lower quality.
#[test]
fn small_devices() {
    let with = |size| {
        let mut limits = Limits::default();
        limits.max_texture_dimension_2d = size;
        limits
    };
    assert_eq!(Quality::Ultra.within(&with(16384)), Quality::Ultra);
    assert_eq!(Quality::Ultra.within(&with(8192)), Quality::Ultra);
    assert_eq!(Quality::Ultra.within(&with(4096)), Quality::High);
    assert_eq!(Quality::Medium.within(&with(4096)), Quality::Medium);
    assert_eq!(Quality::Ultra.within(&with(2048)), Quality::Low);
    assert_eq!(Quality::Low.within(&with(1024)), Quality::Low);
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
        let mut poor = 0;
        for _ in 0..30 {
            poor += u32::from(is_too_much(&stage.frame().warnings));
        }
        (poor, is_too_much(&stage.frame().warnings))
    };
    assert_eq!(some(&mut stage), (0, false));
    stage.set(Quality::Ultra);
    assert!(some(&mut stage).0 > 12, "nobody says that it is too much");
    stage.set(Quality::High);
    assert!(!some(&mut stage).1);
}
