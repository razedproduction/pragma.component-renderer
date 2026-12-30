//! Work that is done once comes in pieces (DECISIONS.md #254): after other settings, on a new device, and at the start.
#![cfg(all(feature = "2d", feature = "3d"))]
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
    QualityLevel, RenderFeature, RenderResolution, RenderSettings, RenderTarget, Renderer,
    RendererDescriptor, SurfaceDesc, SurfaceId, WorkCounts, WorkSettings,
};
use pragma_renderer::d2::{
    Camera2d, Light2d, Occluder2d, PointLight2d, Polygon2d, Scene2d, Scene2dCommands, Shadow2d,
    Sprite, SpriteTransform,
};
use pragma_renderer::d3::{
    Camera, DirectionalLight, Environment, Light, MeshInstance, PointLight, Scene3d,
    Scene3dCommands, Surroundings,
};
use pragma_renderer::pragma_math::{DVec2, DVec3, Quat, Vec2, Vec3};
use pragma_renderer::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer::pragma_rhi::{self as rhi, Adapter, Instance, InstanceDescriptor};

fn null() -> Adapter {
    Instance::new(&InstanceDescriptor::null())
        .adapters()
        .remove(0)
}

struct Stage {
    renderer: Renderer,
    surface: SurfaceId,
    pool: ThreadPool,
    input: FrameInput,
}

impl Stage {
    fn new(adapter: &Adapter, feature: Box<dyn RenderFeature>) -> Self {
        let mut renderer =
            Renderer::new(adapter, &RendererDescriptor::default(), vec![feature]).unwrap();
        let surface = renderer
            .add_offscreen_surface(&SurfaceDesc {
                width: 96,
                height: 96,
                ..SurfaceDesc::default()
            })
            .unwrap();
        Self {
            renderer,
            surface,
            pool: ThreadPool::new(PoolConfig::default().with_workers(2)).unwrap(),
            input: FrameInput::fixed(0, 1.0 / 60.0),
        }
    }

    fn frame(&mut self) -> FrameReport {
        self.input = self.input.next(1.0 / 60.0);
        let report = self.renderer.render(&self.pool, &self.input).unwrap();
        assert_eq!(report.warnings, []);
        report
    }

    fn set(&mut self, level: QualityLevel, texels_per_frame: u64) {
        let mut settings: RenderSettings = self.renderer.quality_settings(level);
        settings.set(WorkSettings { texels_per_frame });
        settings.set(AntiAliasing::Off);
        settings.set(RenderResolution::Native);
        self.renderer.apply_settings(settings).unwrap();
    }

    /// The frames from the first one with such work until nothing waits any more.
    fn settle(&mut self) -> Vec<WorkCounts> {
        let first = |stage: &mut Self| Some(stage.frame().counters.work).filter(|w| w.texels != 0);
        let mut all = vec![(0..9).find_map(|_| first(self)).expect("no work")];
        while all.last().is_none_or(|last: &WorkCounts| last.waiting != 0) {
            all.push(self.frame().counters.work);
            assert!(all.len() < 200, "{all:?}");
        }
        all
    }

    /// The picture when all shadows are there in full.
    fn picture(&mut self) -> Option<Vec<u8>> {
        for _ in 0..40 {
            self.frame();
        }
        assert_eq!(self.frame().counters.work, WorkCounts::default());
        self.renderer.read_surface(self.surface).ok()
    }
}

/// A floor with blocks, the sun, lamps with shadows, and metal that mirrors the sky.
fn room(adapter: &Adapter) -> Stage {
    let mut stage = Stage::new(adapter, Box::new(Scene3d::new()));
    let mut c = stage.renderer.commands();
    let _ = c.spawn_camera(Camera {
        position: DVec3::new(3.0, 5.0, 9.0),
        rotation: Quat::look_to_rh(Vec3::new(-3.0, -5.0, -9.0), Vec3::Y).conjugate(),
        ..Camera::new(RenderTarget::Surface(stage.surface))
    });
    c.set_environment(Environment {
        surroundings: Surroundings::Sky,
        ..Environment::default()
    });
    let _ = c.spawn_light(Light::Directional(DirectionalLight {
        shadows: true,
        ..DirectionalLight::default()
    }));
    let cube = c.add_mesh(MeshData::cuboid(Vec3::ONE).unwrap());
    let metal = c.add_material(MaterialDesc {
        metallic: 1.0,
        roughness: 0.4,
        base_color: LinearRgba::WHITE,
        ..MaterialDesc::default()
    });
    for i in 0..12u8 {
        let turn = f32::from(i);
        let at = DVec3::new(
            f64::from(turn.cos() * 3.0),
            0.0,
            f64::from(turn.sin() * 3.0),
        );
        let _ = c.spawn_mesh(MeshInstance::new(
            cube,
            metal,
            LargeTransform::from_translation(at),
        ));
        let _ = c.spawn_light(Light::Point(PointLight {
            position: at * 0.6 + DVec3::Y * 1.5,
            shadows: Some(0.1),
            ..PointLight::default()
        }));
    }
    stage.renderer.apply(c).unwrap();
    stage
}

/// Lamps around posts that stop their light.
fn yard(adapter: &Adapter) -> Stage {
    let mut stage = Stage::new(adapter, Box::new(Scene2d::new().unwrap()));
    let mut c = stage.renderer.commands();
    let _ = c.spawn_camera_2d(Camera2d::new(RenderTarget::Surface(stage.surface)));
    let _ = c.spawn_sprite(Sprite::new(None, Vec2::splat(200.0)));
    for i in 0..12u8 {
        let turn = f32::from(i) * 0.5;
        let at = DVec2::new(f64::from(turn.cos() * 2.5), f64::from(turn.sin() * 2.5));
        let _ = c.spawn_occluder_2d(Occluder2d {
            transform: SpriteTransform::at(at.x * 1.5, at.y * 1.5),
            ..Occluder2d::new(Polygon2d::rectangle(Vec2::splat(0.4)).unwrap())
        });
        let _ = c.spawn_light_2d(Light2d::Point(PointLight2d {
            position: at,
            range: 6.0,
            shadows: Some(Shadow2d::default()),
            ..PointLight2d::default()
        }));
    }
    stage.renderer.apply(c).unwrap();
    stage
}

/// The most that a frame may do, and the most that one piece of these scenes takes.
const MOST: u64 = 32 << 20;

/// No frame after a change does more than it may, all of it comes, and then the picture is the same as if it had come
/// at once.
#[test]
fn a_change_comes_in_pieces() {
    for adapter in gpu::gpu_adapters().into_iter().chain([null()]) {
        for scene in [room, yard] {
            let mut stage = scene(&adapter);
            stage.set(QualityLevel::Medium, MOST);
            stage.settle();
            stage.set(QualityLevel::Ultra, MOST);
            let work = stage.settle();
            println!("{work:?}");
            assert!(work.len() > 2, "{work:?}");
            assert!(work.iter().all(|work| work.texels <= MOST), "{work:?}");
            let picture = stage.picture();
            let mut at_once = scene(&adapter);
            at_once.set(QualityLevel::Ultra, u64::MAX);
            assert_eq!(at_once.settle().len(), 1);
            assert!(picture == at_once.picture());
        }
    }
}

/// So does what a new device has to have, and what is made again for lack of memory.
#[test]
fn a_new_device_gets_it_in_pieces() {
    let adapter = null();
    for scene in [room, yard] {
        let mut stage = scene(&adapter);
        stage.set(QualityLevel::Ultra, MOST);
        let first = stage.settle();
        stage.renderer.simulate_device_loss();
        stage.renderer.recover(&adapter).unwrap();
        let again = stage.settle();
        assert_eq!(first, again);
        assert!(again.iter().all(|work| work.texels <= MOST), "{again:?}");
    }
}

/// Without any room there is still one piece in each frame.
#[test]
fn something_comes_in_each_frame() {
    for scene in [room, yard] {
        let mut stage = scene(&null());
        stage.set(QualityLevel::Low, 0);
        let work = stage.settle();
        assert!(
            work.len() > 3 && work.iter().all(|work| work.texels > 0),
            "{work:?}"
        );
    }
}
