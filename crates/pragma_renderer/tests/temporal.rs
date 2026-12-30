//! Edges that are smoothed over time and in one picture (DECISIONS.md #184 to #189): the motion of every pixel
//! against points that are projected here, in 64 bits; the picture of a camera that stands still against one that
//! was drawn far larger; and the trail behind something that moves as a number.
// Test helpers outside `#[test]` functions may panic on a broken setup.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation
)]

#[path = "../../pragma_renderer_core/tests/support/gpu.rs"]
mod gpu;
#[path = "../examples/support/models/mod.rs"]
mod models;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use pragma_renderer::core::{
    AlphaMode, AntiAliasing, AutoExposure, BindingBudget, BuildStage, Criticality,
    DeviceRequirements, FrameInput, FrameRecorder, FrameReport, HdrImage, ImportedTexture,
    InitContext, LargeTransform, LastExposure, LinearRgba, MaterialDesc, MeshData, PrepareContext,
    RenderError, RenderFeature, RenderGraphBuilder, RenderResolution, RenderSettings, RenderTarget,
    RenderWarning, Renderer, RendererDescriptor, ReplayEvent, SCENE_COLOR_FORMAT, SceneColor,
    SceneCommands, SceneMotion, SpatialFrame, SurfaceDesc, SurfaceId, TextureDesc, Tonemapping,
    ViewDesc, ViewIndex,
};
use pragma_renderer::d2::{
    Layer, LayerDesc, Scene2d, Scene2dCommands, Sprite, SpriteBlend, SpriteTransform,
};
use pragma_renderer::d3::{
    Camera, CameraId, DirectionalLight, Environment, Exposure, Light, MeshInstance, MeshInstanceId,
    PbrTier, PointLight, Projection, QualityStates, Scene3d, Scene3dCommands, Sky,
};
use pragma_renderer::post::{
    BloomSettings, Develop, LocalExposureSettings, Smooth, TemporalSettings, Upscale,
};
use pragma_renderer::pragma_math::{Affine3, DQuat, DVec3, Quat, Vec2, Vec3};
use pragma_renderer::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer::pragma_rhi::pragma_core::tasks::{AsyncConfig, Executor};
use pragma_renderer::pragma_rhi::{
    self as rhi, Adapter, Extent3d, Instance, InstanceDescriptor, Limits, NullConfig,
    TexelCopyBufferLayout, TexelCopyTextureInfo, TextureDescriptor, TextureFormat, TextureUsages,
    TextureViewDescriptor,
};

const SIZE: (u32, u32) = (160, 120);
/// Far from the origin of the world, where 32 bits have steps of half a metre.
const FAR: DVec3 = DVec3::new(6.0e6, -2.0e6, 4.0e6);

/// Shows the motion in place of the picture.
struct ShowMotion;

impl RenderFeature for ShowMotion {
    fn name(&self) -> &'static str {
        "show motion"
    }

    fn criticality(&self) -> Criticality {
        Criticality::Essential
    }

    fn init(&mut self, _: &mut InitContext<'_>) -> Result<(), RenderError> {
        Ok(())
    }

    fn prepare(&mut self, _: &mut PrepareContext<'_>) -> Result<(), RenderError> {
        Ok(())
    }

    fn build_stage(
        &self,
        stage: BuildStage,
        graph: &mut RenderGraphBuilder,
        _: &ViewDesc,
    ) -> Result<(), RenderError> {
        if stage == BuildStage::Upscale
            && let Some(motion) = graph.written_slot::<SceneMotion>()
        {
            graph.set_slot::<SceneColor>(motion);
        }
        Ok(())
    }

    fn build(&self, _: &mut RenderGraphBuilder, _: &ViewDesc) -> Result<(), RenderError> {
        Ok(())
    }
}

struct Stage {
    renderer: Renderer,
    surface: SurfaceId,
    pool: ThreadPool,
    input: FrameInput,
    resolution: RenderResolution,
    size: (u32, u32),
    camera: (CameraId, Camera),
    spawned: Vec<(MeshInstanceId, MeshInstance)>,
}

impl Stage {
    fn new(
        adapter: &Adapter,
        workers: usize,
        mode: AntiAliasing,
        resolution: RenderResolution,
        size: (u32, u32),
        last: Option<Box<dyn RenderFeature>>,
    ) -> Self {
        let mut features: Vec<Box<dyn RenderFeature>> =
            vec![Box::new(Upscale::new()), Box::new(Smooth::new())];
        features.extend(last);
        Self::with(adapter, workers, mode, resolution, size, features)
    }

    /// With the 3D scene, and `after` it.
    fn with(
        adapter: &Adapter,
        workers: usize,
        mode: AntiAliasing,
        resolution: RenderResolution,
        size: (u32, u32),
        after: Vec<Box<dyn RenderFeature>>,
    ) -> Self {
        let pool = ThreadPool::new(PoolConfig::default().with_workers(workers)).unwrap();
        let executor = Executor::new(&pool, AsyncConfig::default()).unwrap();
        let mut features: Vec<Box<dyn RenderFeature>> =
            vec![Box::new(Scene3d::new().with_executor(&executor))];
        features.extend(after);
        let renderer = Renderer::new(adapter, &RendererDescriptor::default(), features).unwrap();
        Self::on(renderer, pool, mode, resolution, size)
    }

    fn of(
        renderer: Renderer,
        workers: usize,
        mode: AntiAliasing,
        resolution: RenderResolution,
        size: (u32, u32),
    ) -> Self {
        let pool = ThreadPool::new(PoolConfig::default().with_workers(workers)).unwrap();
        Self::on(renderer, pool, mode, resolution, size)
    }

    fn on(
        mut renderer: Renderer,
        pool: ThreadPool,
        mode: AntiAliasing,
        resolution: RenderResolution,
        size: (u32, u32),
    ) -> Self {
        let mut settings = RenderSettings::default();
        settings.set(mode);
        settings.set(resolution);
        renderer.apply_settings(settings).unwrap();
        let surface = renderer
            .add_offscreen_surface(&SurfaceDesc {
                width: size.0,
                height: size.1,
                ..SurfaceDesc::default()
            })
            .unwrap();
        let camera = Camera {
            position: FAR,
            projection: Projection::Perspective {
                fov_y: 0.9,
                near: 0.1,
            },
            // The light in the picture is that in nits.
            exposure: Exposure::Ev100(-0.5),
            tonemapping: Tonemapping::None,
            ..Camera::new(RenderTarget::Surface(surface))
        };
        let mut commands = renderer.commands();
        let id = commands.spawn_camera(camera);
        renderer.apply(commands).unwrap();
        Self {
            renderer,
            surface,
            pool,
            resolution,
            size,
            input: FrameInput::fixed(0, 1.0 / 60.0),
            camera: (id, camera),
            spawned: Vec::new(),
        }
    }

    fn apply<T>(&mut self, fill: impl FnOnce(&mut SceneCommands) -> T) -> T {
        let mut commands = self.renderer.commands();
        let out = fill(&mut commands);
        self.renderer.apply(commands).unwrap();
        out
    }

    /// Frames until the scene has its resolution.
    fn settle(&mut self) {
        let scaled = self.resolution != RenderResolution::Native;
        for _ in 0..2_000 {
            let _ = self.frame();
            let states = self.renderer.frame_data::<QualityStates>().unwrap();
            if states
                .cameras()
                .all(|(_, drawn)| (drawn.scene_size.0 != self.size.0) == scaled)
            {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("the resolution never came");
    }

    /// Frames until the scene has its tier.
    fn settle_tier(&mut self) {
        let wanted = self.camera.1.tier;
        for _ in 0..2_000 {
            let _ = self.frame();
            let states = self.renderer.frame_data::<QualityStates>().unwrap();
            if states
                .cameras()
                .all(|(_, drawn)| Some(drawn.mode.tier) == wanted)
            {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("the tier never came");
    }

    fn look(&mut self, change: impl FnOnce(&mut Camera)) {
        change(&mut self.camera.1);
        let (id, camera) = self.camera;
        self.apply(|c| c.update_camera(id, camera));
    }

    fn frame(&mut self) -> FrameReport {
        let report = self.renderer.render(&self.pool, &self.input).unwrap();
        self.input = self.input.next(1.0 / 60.0);
        assert!(report.presented() && report.quarantined.is_empty());
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
        report
    }

    fn picture(&mut self) -> Vec<u8> {
        let _ = self.frame();
        self.renderer.read_surface(self.surface).unwrap()
    }

    /// The light of the next frame; more frames may come after it until it is there.
    fn light(&mut self) -> HdrImage {
        self.renderer.capture(ViewIndex(0)).unwrap();
        for _ in 0..8 {
            let _ = self.frame();
            if let Some(image) = self.renderer.poll_capture() {
                return image.unwrap();
            }
        }
        panic!("no picture");
    }
}

fn half(bits: [u8; 2]) -> f64 {
    let bits = u32::from(u16::from_le_bytes(bits));
    let (exponent, mantissa) = (bits >> 10 & 31, bits & 1023);
    assert!(exponent < 31, "not finite");
    let size = match exponent {
        0 => f64::from(mantissa) / 1024.0 / 16384.0,
        _ => (1.0 + f64::from(mantissa) / 1024.0) * 2f64.powi(exponent as i32 - 15),
    };
    if bits >> 15 == 1 { -size } else { size }
}

fn texel(image: &HdrImage, x: u32, y: u32) -> [f64; 4] {
    let at = ((y * image.width + x) * 8) as usize;
    [0, 2, 4, 6].map(|i| half([image.pixels[at + i], image.pixels[at + i + 1]]))
}

/// A camera with its own arithmetic: along -Z, x to the right, y up.
#[derive(Clone, Copy)]
struct Eye {
    position: DVec3,
    rotation: DQuat,
}

const FOV: f64 = 0.9f32 as f64;

impl Eye {
    fn ray(&self, u: f64, v: f64) -> DVec3 {
        let tan = (FOV * 0.5).tan();
        let aspect = f64::from(SIZE.0) / f64::from(SIZE.1);
        let x = (u * 2.0 - 1.0) * tan * aspect;
        self.rotation * DVec3::new(x, (1.0 - v * 2.0) * tan, -1.0)
    }

    /// Where a point, or with `w` 0 a direction, is in the picture.
    fn place(&self, point: DVec3, w: f64) -> (f64, f64) {
        let p = self.rotation.conjugate() * (point - self.position * w);
        let tan = (FOV * 0.5).tan();
        let aspect = f64::from(SIZE.0) / f64::from(SIZE.1);
        let x = p.x / -p.z / tan / aspect;
        (x * 0.5 + 0.5, 0.5 - p.y / -p.z / tan * 0.5)
    }
}

/// From the place in a mesh to that in the world.
type Place = Box<dyn Fn(DVec3) -> DVec3>;

fn placed(at: LargeTransform) -> Place {
    Box::new(move |p| at.translation + at.rotation.as_dquat() * (p * at.scale.as_dvec3()))
}

/// Half the thickness of a plate, which is 1.6 by 1.2 otherwise.
const THICK: f64 = 0.02;

/// Where in the plate a ray hits its front, and how far that is.
fn hit(eye: &Eye, ray: DVec3, place: &Place) -> Option<(f64, DVec3)> {
    let corner = place(DVec3::new(0.0, 0.0, THICK));
    let a = place(DVec3::new(1.0, 0.0, THICK)) - corner;
    let b = place(DVec3::new(0.0, 1.0, THICK)) - corner;
    let normal = a.cross(b);
    let t = (corner - eye.position).dot(normal) / ray.dot(normal);
    let p = eye.position + ray * t - corner;
    let (aa, ab, bb) = (a.dot(a), a.dot(b), b.dot(b));
    let det = aa * bb - ab * ab;
    let x = (p.dot(a) * bb - p.dot(b) * ab) / det;
    let y = (p.dot(b) * aa - p.dot(a) * ab) / det;
    (t > 0.0).then_some((t, DVec3::new(x, y, THICK)))
}

fn transform(x: f64, y: f64, z: f64, turn: f32) -> LargeTransform {
    LargeTransform::new(
        FAR + DVec3::new(x, y, z),
        Quat::from_axis_angle(Vec3::new(0.3, 0.9, 0.1).normalize_or_zero(), turn),
        Vec3::new(1.0, 1.1, 1.0),
    )
}

/// Palettes of the frame before, for which there is no room, cost their motion and not the picture.
#[test]
fn old_palettes_without_room_do_not_end_the_frame() {
    let desc = RendererDescriptor::default();
    let adapters = Instance::new(&InstanceDescriptor::null()).adapters();
    for adapter in adapters.into_iter().chain(gpu::gpu_adapters()) {
        let needs =
            DeviceRequirements::renderer(&adapter, &desc, BindingBudget::default()).unwrap();
        let mut limits = needs.limits;
        limits.max_storage_buffer_binding_size = 64 << 10;
        let device = DeviceRequirements::new(limits, needs.features)
            .request(&adapter, &desc)
            .unwrap();
        let features: Vec<Box<dyn RenderFeature>> = vec![
            Box::new(Scene3d::new()),
            Box::new(Upscale::new()),
            Box::new(Smooth::new()),
        ];
        let renderer =
            Renderer::from_device(device, &desc, features, BindingBudget::default()).unwrap();
        let mode = AntiAliasing::Temporal;
        let mut stage = Stage::of(renderer, 2, mode, RenderResolution::Native, SIZE);
        let skinned = stage.apply(|c| {
            let material = c.add_material(MaterialDesc::default());
            let points = vec![Vec3::ZERO, Vec3::X, Vec3::Y];
            let skin = MeshData::new(points, vec![0, 1, 2]).unwrap();
            let skin = skin.with_skin(vec![[255, 0, 0, 0]; 3], vec![[1.0, 0.0, 0.0, 0.0]; 3]);
            let mesh = c.add_mesh(skin.unwrap());
            [-0.6, 0.6].map(|x| {
                c.spawn_mesh(MeshInstance::new(
                    mesh,
                    material,
                    transform(x, 0.0, -5.0, 0.0),
                ))
            })
        });
        // The settings come with their pipelines.
        for frame in 0..100 {
            std::thread::sleep(std::time::Duration::from_millis(2));
            stage.apply(|c| {
                let moved = Affine3::from_translation(Vec3::new(0.0, 0.01 * frame as f32, 0.0));
                for id in skinned {
                    c.set_joint_palette(id, &[moved; 256]).unwrap();
                }
            });
            let report = stage.renderer.render(&stage.pool, &stage.input).unwrap();
            stage.input = stage.input.next(1.0 / 60.0);
            assert!(report.presented(), "{:?}", report.warnings);
            assert_eq!(report.counters.instances, 2, "{:?}", report.warnings);
        }
    }
}

/// What stands still, what is moved, what has a frame of its own that moves, and what its joints move: each
/// texel says where its point was, whatever the camera did and however large the scene is drawn.
#[test]
fn motion_of_points() {
    for adapter in gpu::gpu_adapters() {
        for resolution in [RenderResolution::Native, RenderResolution::Scale(0.5)] {
            motion_at(&adapter, resolution);
        }
    }
}

fn motion_at(adapter: &Adapter, resolution: RenderResolution) {
    let show = Box::new(ShowMotion);
    let mode = AntiAliasing::Temporal;
    let mut stage = Stage::new(adapter, 2, mode, resolution, SIZE, Some(show));
    let size = Vec3::new(1.6, 1.2, THICK as f32 * 2.0);
    let still = transform(-1.6, 0.9, -5.0, 0.2);
    let moved = [
        transform(1.4, 0.8, -4.5, -0.3),
        transform(1.5, 0.75, -4.6, -0.2),
    ];
    let in_frame = LargeTransform::new(
        DVec3::new(0.0, 0.1, 0.0),
        Quat::from_rotation_z(0.2),
        Vec3::ONE,
    );
    let frames = [(-1.5, 0.1), (-1.42, 0.16)].map(|(x, turn)| {
        SpatialFrame::new(
            FAR + DVec3::new(x, -1.0, -4.8),
            DQuat::from_rotation_y(turn),
        )
    });
    let skinned = transform(1.5, -1.0, -4.7, 0.1);
    let joints = [(0.0, 0.0), (0.08, 0.15)].map(|(up, turn)| {
        Affine3::from_rotation_translation(Quat::from_rotation_z(turn), Vec3::new(up, up, 0.05))
    });
    let (mover, bent, frame) = stage.apply(|c| {
        c.set_environment(Environment::default());
        let material = c.add_material(MaterialDesc::default());
        let plate = c.add_mesh(MeshData::cuboid(size).unwrap());
        let skin = MeshData::cuboid(size).unwrap();
        let count = skin.positions().len();
        let skin = skin.with_skin(vec![[0; 4]; count], vec![[1.0, 0.0, 0.0, 0.0]; count]);
        let skin = c.add_mesh(skin.unwrap());
        let _ = c.spawn_mesh(MeshInstance::new(plate, material, still));
        let mover = c.spawn_mesh(MeshInstance::new(plate, material, moved[0]));
        let frame = c.add_spatial_frame(frames[0]);
        let mut inside = MeshInstance::new(plate, material, in_frame);
        inside.frame = Some(frame);
        let _ = c.spawn_mesh(inside);
        let bent = c.spawn_mesh(MeshInstance::new(skin, material, skinned));
        c.set_joint_palette(bent, &joints[..1]).unwrap();
        (mover, bent, frame)
    });
    stage.settle();
    let eyes = [
        Eye {
            position: FAR,
            rotation: DQuat::IDENTITY,
        },
        Eye {
            position: FAR + DVec3::new(0.05, -0.03, 0.08),
            rotation: Quat::from_euler(0.02, -0.01, 0.03).as_dquat(),
        },
    ];
    stage.apply(|c| {
        c.set_mesh_transform(mover, moved[1]);
        c.set_joint_palette(bent, &joints[1..]).unwrap();
        c.update_spatial_frame(frame, frames[1]);
    });
    stage.look(|camera| {
        camera.position = eyes[1].position;
        camera.rotation = eyes[1].rotation.as_quat();
    });
    let framed = |i: usize| -> Place {
        let SpatialFrame {
            translation,
            rotation,
            ..
        } = frames[i];
        let inner = placed(in_frame);
        Box::new(move |p| translation + rotation * inner(p))
    };
    let skin = |i: usize| -> Place {
        let outer = placed(skinned);
        let (turn, up) = [(0.0f64, 0.0f64), (0.15f32.into(), 0.08f32.into())][i];
        let by = DVec3::new(up, up, 0.05f32.into());
        Box::new(move |p| outer(DQuat::from_rotation_z(turn) * p + by))
    };
    let now = [placed(still), placed(moved[1]), framed(1), skin(1)];
    let before = [placed(still), placed(moved[0]), framed(0), skin(0)];
    let jitter = jitter(stage.input.frame(), resolution);
    let image = stage.light();
    let seen = check_motion(&image, jitter, &eyes, &now, &before);
    let least = image.width * image.height / 40;
    assert!(seen.iter().all(|count| *count > least), "{seen:?}");
    // And the frame after it everything stands still, what moved as well.
    let jitter = self::jitter(stage.input.frame(), resolution);
    let image = stage.light();
    let _ = check_motion(&image, jitter, &[eyes[1], eyes[1]], &now, &now);
}

/// How far the picture of a frame is moved, in pixels of the view to the right and down.
fn jitter(frame: u64, resolution: RenderResolution) -> (f64, f64) {
    let count = match resolution {
        RenderResolution::Native => 8,
        _ => 32,
    };
    let at = (frame % count) as u32 + 1;
    // The digits of `at` mirrored at the point.
    let twos = f64::from(at.reverse_bits()) / 2f64.powi(32);
    let threes = f64::from(at % 3) / 3.0 + f64::from(at / 3 % 3) / 9.0;
    let threes = threes + f64::from(at / 9 % 3) / 27.0 + f64::from(at / 27 % 3) / 81.0;
    // The renderer brings the motion to the size of the view here, between its texels.
    let ratio = if count == 8 { 1.0 } else { 2.0 };
    ((twos - 0.5) * ratio, (threes - 0.5) * ratio)
}

/// How many texels show each of the plates, and what is behind them.
fn check_motion(
    image: &HdrImage,
    (right, down): (f64, f64),
    eyes: &[Eye; 2],
    now: &[Place],
    before: &[Place],
) -> [u32; 5] {
    let mut seen = [0; 5];
    let mut worst = 0.0f64;
    // At the border there is nothing to be between.
    for y in 1..image.height - 1 {
        for x in 1..image.width - 1 {
            let u = (f64::from(x) + 0.5 - right) / f64::from(image.width);
            let v = (f64::from(y) + 0.5 - down) / f64::from(image.height);
            let ray = eyes[1].ray(u, v);
            let hits = now.iter().map(|place| hit(&eyes[1], ray, place));
            let hits: Vec<_> = hits.collect();
            let within = |p: DVec3, by: f64| p.x.abs() < 0.8 + by && p.y.abs() < 0.6 + by;
            let on = |by: f64| {
                let near = |h: &Option<(f64, DVec3)>| h.is_some_and(|(_, p)| within(p, by));
                hits.iter().filter(|h| near(h)).count()
            };
            let (at, point, w) = match (on(-0.1), on(0.1)) {
                (1, 1) => {
                    let on = |h: &Option<(f64, DVec3)>| h.is_some_and(|(_, p)| within(p, 0.0));
                    let at = hits.iter().position(on).unwrap();
                    (at, before[at](hits[at].unwrap().1), 1.0)
                }
                (0, 0) => (4, ray, 0.0),
                _ => continue,
            };
            seen[at] += 1;
            let (bu, bv) = eyes[0].place(point, w);
            let found = texel(image, x, y);
            let away = [
                (found[0] - (u - bu)) * f64::from(image.width),
                (found[1] - (v - bv)) * f64::from(image.height),
            ];
            let away = away[0].hypot(away[1]);
            worst = worst.max(away);
            assert!(
                away < 0.01,
                "{x} {y} on {at}: {found:?}, not {:?}",
                (u - bu, v - bv)
            );
        }
    }
    println!("{seen:?}, at most {worst:.4} texels away");
    seen
}

fn linear(byte: u8) -> f64 {
    let c = f64::from(byte) / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// The teapot and Suzanne on a floor, with fine stripes far away. Nothing is brighter than white.
fn models(stage: &mut Stage) -> MeshInstanceId {
    let mut spawned = Vec::new();
    let suzanne = stage.apply(|c| {
        c.set_environment(Environment {
            sky: Sky {
                zenith: LinearRgba::rgb(0.2, 0.25, 0.35),
                horizon: LinearRgba::rgb(0.3, 0.3, 0.3),
                ground: LinearRgba::rgb(0.1, 0.1, 0.1),
            },
            ..Environment::default()
        });
        let _ = c.spawn_light(Light::Directional(DirectionalLight {
            direction: Vec3::new(-0.4, -0.8, -0.5),
            illuminance: 1.4,
            ..DirectionalLight::default()
        }));
        let mut spawn = |mesh, color: [f32; 3], [x, y, z]: [f64; 3], turn, scale| {
            let material = c.add_material(MaterialDesc {
                base_color: LinearRgba::rgb(color[0], color[1], color[2]),
                roughness: 0.8,
                ..MaterialDesc::default()
            });
            let mesh = c.add_mesh(mesh);
            let place = LargeTransform::new(
                FAR + DVec3::new(x, y, z),
                Quat::from_rotation_y(turn),
                Vec3::splat(scale),
            );
            let mut instance = MeshInstance::new(mesh, material, place);
            instance.object = spawned.len() as u64 + 1;
            let id = c.spawn_mesh(instance);
            spawned.push((id, instance));
            id
        };
        let floor = MeshData::cuboid(Vec3::new(20.0, 0.1, 20.0)).unwrap();
        let _ = spawn(floor, [0.5, 0.5, 0.5], [0.0, -1.2, -8.0], 0.0, 1.0);
        for i in 0..24 {
            let post = MeshData::cuboid(Vec3::new(0.04, 3.0, 0.04)).unwrap();
            let x = f64::from(i) * 0.31 - 3.6;
            let _ = spawn(post, [0.9, 0.9, 0.85], [x, 0.3, -9.0], 0.3, 1.0);
        }
        let teapot = models::teapot(8).unwrap();
        let _ = spawn(teapot, [0.8, 0.3, 0.2], [-1.0, -1.1, -4.6], 0.5, 0.5);
        let suzanne = models::suzanne().unwrap();
        spawn(suzanne, [0.3, 0.5, 0.8], [1.0, -0.2, -4.6], -0.4, 0.8)
    });
    stage.spawned = spawned;
    suzanne
}

/// A picture that is as good as there is: `by` times `by` pixels for each.
fn fine(adapter: &Adapter, by: u32) -> Vec<f64> {
    let large = (SIZE.0 * by, SIZE.1 * by);
    let native = RenderResolution::Native;
    let mut stage = Stage::new(adapter, 2, AntiAliasing::Off, native, large, None);
    let _ = models(&mut stage);
    let _ = stage.frame();
    let picture = stage.picture();
    let mut out = vec![0.0; (SIZE.0 * SIZE.1 * 3) as usize];
    for (at, pixel) in picture.chunks(4).enumerate() {
        let (x, y) = (at as u32 % large.0 / by, at as u32 / large.0 / by);
        for i in 0..3 {
            out[((y * SIZE.0 + x) * 3) as usize + i] += linear(pixel[i]) / f64::from(by * by);
        }
    }
    out
}

/// The root of the mean square, in display values.
fn away(picture: &[u8], right: &[f64]) -> f64 {
    let colors = picture.chunks(4).flat_map(|p| [p[0], p[1], p[2]]);
    let sum: f64 = colors
        .zip(right)
        .map(|(c, r)| (linear(c) - r).powi(2))
        .sum();
    (sum / right.len() as f64).sqrt()
}

/// What a camera that stands still sees comes to what a picture with 64 samples in each pixel has, also from a
/// scene with a fourth of the pixels, and stays there.
#[test]
fn a_still_camera() {
    for adapter in gpu::gpu_adapters() {
        let right = fine(&adapter, 8);
        let half = RenderResolution::Scale(0.5);
        let native = RenderResolution::Native;
        let mut found = Vec::new();
        for (mode, resolution, frames) in [
            (AntiAliasing::Off, native, 1),
            (AntiAliasing::Temporal, native, 64),
            (AntiAliasing::Off, half, 1),
            (AntiAliasing::Temporal, half, 128),
        ] {
            let mut stage = Stage::new(&adapter, 2, mode, resolution, SIZE, None);
            let _ = models(&mut stage);
            stage.settle();
            for _ in 0..frames {
                let _ = stage.frame();
            }
            let first = stage.picture();
            let least = away(&first, &right);
            let mut calm = 0.0f64;
            let before: Vec<_> = first
                .chunks(4)
                .flat_map(|p| [p[0], p[1], p[2]])
                .map(linear)
                .collect();
            for _ in 0..8 {
                calm = calm.max(away(&stage.picture(), &before));
            }
            println!("{mode:?} {resolution:?}: {least:.5} away, {calm:.5} from frame to frame");
            found.push((least, calm));
        }
        let [off, temporal, off_half, temporal_half] = found[..] else {
            panic!("four modes");
        };
        assert!(temporal.0 < off.0 * 0.55 && temporal.1 < off.0 * 0.12);
        // Better than all of the pixels without it.
        assert!(temporal_half.0 < off_half.0 * 0.55 && temporal_half.0 < off.0 * 0.7);
        assert!(temporal_half.1 < off_half.0 * 0.12);
    }
}

fn suzanne_at(step: u32) -> LargeTransform {
    LargeTransform::new(
        FAR + DVec3::new(-1.9 + 0.1 * f64::from(step), -0.2, -4.0),
        Quat::from_rotation_y(-0.4),
        Vec3::splat(0.6),
    )
}

/// How much of a moving Suzanne is still there where she was one, two, three and more frames ago, as a part of
/// what sets her apart from what is behind her. She goes nearly four pixels in each frame.
#[test]
fn no_ghost() {
    const STEPS: u32 = 24;
    for adapter in gpu::gpu_adapters() {
        for resolution in [RenderResolution::Native, RenderResolution::Scale(0.5)] {
            // One pixel tells whether she is there, so without smoothing.
            let off = AntiAliasing::Off;
            let native = RenderResolution::Native;
            let mut plain = Stage::new(&adapter, 2, off, native, SIZE, None);
            let suzanne = models(&mut plain);
            let mut poses = Vec::new();
            for step in STEPS - 6..=STEPS {
                plain.apply(|c| c.set_mesh_transform(suzanne, suzanne_at(step)));
                poses.push(plain.picture());
            }
            plain.apply(|c| c.despawn_mesh(suzanne));
            let empty = plain.picture();

            let mode = AntiAliasing::Temporal;
            let mut stage = Stage::new(&adapter, 2, mode, resolution, SIZE, None);
            let suzanne = models(&mut stage);
            stage.apply(|c| c.set_mesh_transform(suzanne, suzanne_at(0)));
            stage.settle();
            // The settings come when their pipelines are there. How much is left depends on where in their pixels the
            // frames are sampled, which goes by the number of the frame: two frames ago it is 0.10 to 0.21 of her at
            // half the size.
            while stage.input.frame() % 32 != 3 {
                let _ = stage.frame();
            }
            let mut last = Vec::new();
            for step in 1..=STEPS {
                stage.apply(|c| c.set_mesh_transform(suzanne, suzanne_at(step)));
                last = stage.picture();
            }
            let color = |picture: &[u8], at: usize| [0, 1, 2].map(|i| linear(picture[at * 4 + i]));
            let there = |pose: usize, at: usize| {
                let (a, b) = (color(&poses[pose], at), color(&empty, at));
                a.iter().zip(b).any(|(a, b)| (a - b).abs() > 0.02)
            };
            let count = (SIZE.0 * SIZE.1) as usize;
            let mut left = [0.0f64; 6];
            for (ago, left) in left.iter_mut().enumerate() {
                let was = poses.len() - 2 - ago;
                let (mut sum, mut all) = (0.0, 0.0);
                for at in 1..count - 1 {
                    // Not beside her: half of such a pixel may be hers.
                    let since = (was + 1..poses.len())
                        .any(|pose| [at - 1, at, at + 1].iter().any(|at| there(pose, *at)));
                    if since || !there(was, at) {
                        continue;
                    }
                    let (is, b) = (color(&last, at), color(&empty, at));
                    let her = color(&poses[was], at);
                    for i in 0..3 {
                        sum += (is[i] - b[i]) * (her[i] - b[i]);
                        all += (her[i] - b[i]).powi(2);
                    }
                }
                *left = sum / all;
            }
            println!("{resolution:?}: {left:.3?}");
            let most = match resolution {
                RenderResolution::Native => [0.2, 0.1, 0.07, 0.04, 0.04, 0.04],
                // A pixel of the scene is two of these.
                _ => [0.33, 0.14, 0.09, 0.06, 0.06, 0.07],
            };
            assert!(left.iter().zip(most).all(|(left, most)| *left < most));
        }
    }
}

/// A cut, a lost device and another size leave nothing of what was before: the picture is that of a renderer that
/// has just begun. Without one of them it is not.
#[test]
fn it_begins_anew() {
    let there = |camera: &mut Camera| {
        camera.position = FAR + DVec3::new(0.6, 0.2, 0.4);
        camera.rotation = Quat::from_rotation_y(0.15);
    };
    for adapter in gpu::gpu_adapters() {
        let mode = AntiAliasing::Temporal;
        let new = |size| Stage::new(&adapter, 2, mode, RenderResolution::Native, size, None);
        let mut fresh = new(SIZE);
        let _ = models(&mut fresh);
        fresh.look(there);
        for _ in 0..9 {
            fresh.input = fresh.input.next(1.0 / 60.0);
        }
        let begun = fresh.picture();
        let after = |what: &str| {
            let mut stage = new(if what == "size" { (96, 128) } else { SIZE });
            let _ = models(&mut stage);
            for _ in 0..9 {
                let _ = stage.frame();
            }
            stage.look(there);
            match what {
                "cut" => stage.look(|camera| camera.cuts += 1),
                "size" => {
                    let id = stage.surface;
                    stage.renderer.resize_surface(id, SIZE.0, SIZE.1).unwrap();
                }
                "loss" => {
                    stage.renderer.simulate_device_loss();
                    let lost = stage.renderer.render(&stage.pool, &stage.input);
                    assert!(lost.unwrap_err().is_device_lost());
                    stage.renderer.recover(&adapter).unwrap();
                }
                _ => {}
            }
            stage.picture()
        };
        for what in ["cut", "size", "loss"] {
            assert!(after(what) == begun, "{what}");
        }
        assert!(after("nothing") != begun);
    }
}

/// The origin of the world is moved by ten kilometres, and everything with it: nobody sees when.
#[test]
fn a_moved_origin() {
    for adapter in gpu::gpu_adapters() {
        let play = |moved: bool| {
            let mode = AntiAliasing::Temporal;
            let native = RenderResolution::Native;
            let mut stage = Stage::new(&adapter, 2, mode, native, SIZE, None);
            let _ = models(&mut stage);
            let mut pictures = Vec::new();
            for step in 0..12 {
                let mut position = FAR + DVec3::new(0.02 * f64::from(step), 0.0, 0.0);
                if moved && step >= 8 {
                    position += DVec3::new(10_000.0, -300.0, 7_000.0);
                }
                stage.look(|camera| camera.position = position);
                if moved && step == 8 {
                    let spawned = stage.spawned.clone();
                    stage.apply(|c| {
                        for (id, mut instance) in spawned {
                            instance.transform.translation += DVec3::new(10_000.0, -300.0, 7_000.0);
                            c.set_mesh_transform(id, instance.transform);
                        }
                    });
                }
                pictures.push(stage.picture());
            }
            pictures
        };
        let (still, moved) = (play(false), play(true));
        for (step, (a, b)) in still.iter().zip(&moved).enumerate() {
            let most = a.iter().zip(b).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
            let count = a.iter().zip(b).filter(|(a, b)| a != b).count();
            println!("{step}: at most {most}, {count} values");
            assert!(most <= 2, "{step}");
        }
    }
}

/// One and four workers show the same, and a recording as well, whatever was seen before it began.
#[test]
fn runs_are_the_same() {
    fn step(stage: &mut Renderer, (id, mut camera): (CameraId, Camera), at: u32) {
        camera.position = FAR + DVec3::new(0.03 * f64::from(at), 0.0, 0.0);
        camera.anti_aliasing = Some(match at % 16 {
            9 => AntiAliasing::Msaa4,
            _ => AntiAliasing::Temporal,
        });
        let mut commands = stage.commands();
        commands.update_camera(id, camera);
        stage.apply(commands).unwrap();
    }
    for adapter in gpu::gpu_adapters() {
        let new = |workers| {
            let mode = AntiAliasing::Temporal;
            let native = RenderResolution::Native;
            let mut stage = Stage::new(&adapter, workers, mode, native, SIZE, None);
            let _ = models(&mut stage);
            stage
        };
        let play = |workers| {
            let mut stage = new(workers);
            let picture = |at| {
                step(&mut stage.renderer, stage.camera, at);
                stage.picture()
            };
            (0..12).map(picture).collect::<Vec<_>>()
        };
        assert!(play(1) == play(4));

        let mut live = new(2);
        for at in 0..5 {
            step(&mut live.renderer, live.camera, at);
            let _ = live.frame();
        }
        live.renderer.start_recording();
        for at in 5..15u32 {
            live.renderer.record_input(&at.to_le_bytes()).unwrap();
            step(&mut live.renderer, live.camera, at);
            let _ = live.frame();
        }
        let bytes = live.renderer.finish_recording().unwrap().write().unwrap();
        let recording = FrameRecorder::read(&bytes).unwrap();
        for workers in [1, 4] {
            let mut other = new(workers);
            for at in 20..23 {
                step(&mut other.renderer, other.camera, at);
                let _ = other.frame();
            }
            let camera = other.camera;
            recording
                .replay(&mut other.renderer, &other.pool, |renderer, frame| {
                    for event in &frame.events {
                        if let ReplayEvent::Payload(at) = event {
                            let at = u32::from_le_bytes(at[..4].try_into().unwrap());
                            step(renderer, camera, at);
                        }
                    }
                    Ok(())
                })
                .unwrap();
            let [a, b] =
                [&mut other, &mut live].map(|s| s.renderer.read_surface(s.surface).unwrap());
            assert!(a == b, "{workers} workers");
        }
    }
}

/// What is under a pixel is what is there without smoothing, in every frame: ids have no jitter.
#[test]
fn picks_do_not_shake() {
    for adapter in gpu::gpu_adapters() {
        let picks = |mode, resolution, frames: u32| {
            let mut stage = Stage::new(&adapter, 2, mode, resolution, SIZE, None);
            let _ = models(&mut stage);
            stage.settle();
            for _ in 0..frames {
                let _ = stage.frame();
            }
            let target = stage.camera.1.target;
            let all: Vec<_> = (0..SIZE.1 / 2)
                .flat_map(|y| (0..SIZE.0 / 2).map(move |x| (x * 2, y * 2)))
                .map(|(x, y)| stage.renderer.pick(target, x, y))
                .collect();
            let mut found = std::collections::HashMap::new();
            for _ in 0..8 {
                let report = stage.frame();
                found.extend(report.picks.iter().map(|p| (p.request, p.object)));
            }
            all.iter().map(|pick| found[pick]).collect::<Vec<_>>()
        };
        let native = RenderResolution::Native;
        let right = picks(AntiAliasing::Off, native, 0);
        assert!(right.iter().flatten().count() > 1000);
        for frames in [1, 2, 3] {
            for resolution in [native, RenderResolution::Scale(0.5)] {
                assert!(picks(AntiAliasing::Temporal, resolution, frames) == right);
            }
        }
    }
}

/// The shadow of what lets a part of the light through is a pattern of points; over time it is an even gray, as
/// dark as the surface is opaque, also with the smaller filter of the lowest tier (DECISIONS.md #188).
#[test]
fn a_pattern_becomes_gray() {
    for adapter in gpu::gpu_adapters() {
        for (tier, once, most) in [(PbrTier::Medium, 0.05, 0.025), (PbrTier::Low, 0.2, 0.06)] {
            let show = |mode, alpha: Option<f32>| {
                let native = RenderResolution::Native;
                let mut stage = Stage::new(&adapter, 2, mode, native, SIZE, None);
                stage.look(|camera| {
                    camera.tier = Some(tier);
                    camera.rotation = Quat::from_rotation_x(-0.6);
                });
                stage.apply(|c| {
                    let dark = LinearRgba::BLACK;
                    c.set_environment(Environment {
                        sky: Sky {
                            zenith: dark,
                            horizon: dark,
                            ground: dark,
                        },
                        ..Environment::default()
                    });
                    let _ = c.spawn_light(Light::Directional(DirectionalLight {
                        direction: Vec3::NEG_Y,
                        illuminance: 3.0,
                        shadows: true,
                        ..DirectionalLight::default()
                    }));
                    let white = c.add_material(MaterialDesc {
                        roughness: 1.0,
                        ..MaterialDesc::default()
                    });
                    let mesh = c.add_mesh(MeshData::cuboid(Vec3::new(30.0, 0.1, 30.0)).unwrap());
                    let at = |y| {
                        let at = FAR + DVec3::new(0.0, y, -4.0);
                        LargeTransform::new(at, Quat::IDENTITY, Vec3::ONE)
                    };
                    let _ = c.spawn_mesh(MeshInstance::new(mesh, white, at(-3.0)));
                    if let Some(alpha) = alpha {
                        let glass = c.add_material(MaterialDesc {
                            base_color: LinearRgba::new(1.0, 1.0, 1.0, alpha),
                            alpha: AlphaMode::Blend,
                            pattern_shadow: true,
                            ..MaterialDesc::default()
                        });
                        // Over the camera.
                        let _ = c.spawn_mesh(MeshInstance::new(mesh, glass, at(4.0)));
                    }
                });
                stage.settle_tier();
                for _ in 0..64 {
                    let _ = stage.frame();
                }
                let light = stage.light();
                // Below the end of the floor.
                (SIZE.1 / 2..SIZE.1)
                    .flat_map(|y| (0..SIZE.0).map(move |x| (x, y)))
                    .map(|(x, y)| texel(&light, x, y)[1])
                    .collect::<Vec<_>>()
            };
            let off = AntiAliasing::Off;
            let lit = show(off, None);
            for alpha in [0.35f32, 0.5, 0.6] {
                let [without, with] = [off, AntiAliasing::Temporal].map(|mode| {
                    let shown = show(mode, Some(alpha));
                    let through: Vec<_> = shown.iter().zip(&lit).map(|(a, b)| a / b).collect();
                    let right = 1.0 - f64::from(alpha);
                    let mean = through.iter().sum::<f64>() / through.len() as f64;
                    let sum: f64 = through.iter().map(|t| (t - right).powi(2)).sum();
                    (mean, (sum / through.len() as f64).sqrt())
                });
                println!("{tier:?} {alpha}: {without:.4?} in one picture, {with:.4?} over time");
                assert!((with.0 - (1.0 - f64::from(alpha))).abs() < 0.03);
                assert!(with.1 < most, "{}", with.1);
                assert!(alpha == 0.5 || without.1 > once);
            }
        }
    }
}

/// The history is in light, not in what the exposure made of it: another exposure is there at once and leaves
/// nothing of the one before, and the measured one with bloom comes to what it does without smoothing.
#[test]
fn an_exposure_that_changes() {
    let mean = |picture: &[u8]| {
        let light = picture.chunks(4).map(|p| linear(p[1]));
        light.sum::<f64>() / f64::from(SIZE.0 * SIZE.1)
    };
    for adapter in gpu::gpu_adapters() {
        for resolution in [RenderResolution::Native, RenderResolution::Scale(0.5)] {
            let mode = AntiAliasing::Temporal;
            let play = |ev: fn(u32) -> f32| {
                let mut stage = Stage::new(&adapter, 2, mode, resolution, SIZE, None);
                let _ = models(&mut stage);
                stage.settle();
                stage.look(|camera| camera.cuts += 1);
                // The number of frames until there differs, and the jitter with it.
                stage.input = FrameInput::fixed(1000, 1.0 / 60.0);
                for at in 0..12 {
                    stage.look(|camera| camera.exposure = Exposure::Ev100(ev(at)));
                    let _ = stage.frame();
                }
                stage.picture()
            };
            // Three stops.
            let (same, changed) = (play(|_| 0.0), play(|at| if at < 11 { 3.0 } else { 0.0 }));
            let pairs = || same.iter().zip(&changed);
            let most = pairs().map(|(a, b)| a.abs_diff(*b)).max().unwrap();
            let far = pairs().filter(|(a, b)| a.abs_diff(**b) > 2).count();
            println!("{resolution:?}: at most {most}, {far} values by more than 2");
            assert!(far < same.len() / 200, "{far}");
        }
        let eye = |mode| {
            let native = RenderResolution::Native;
            let develop = Box::new(Develop::new());
            let mut stage = Stage::new(&adapter, 2, mode, native, SIZE, Some(develop));
            let mut settings = RenderSettings::default();
            settings.set(mode);
            settings.set(BloomSettings {
                enabled: true,
                ..BloomSettings::default()
            });
            stage.renderer.apply_settings(settings).unwrap();
            let _ = models(&mut stage);
            stage.look(|camera| camera.exposure = Exposure::Auto(AutoExposure::default()));
            let mut means = Vec::new();
            for at in 0..90 {
                if at == 40 {
                    // Much more light at once.
                    stage.apply(|c| {
                        let _ = c.spawn_light(Light::Point(PointLight {
                            position: FAR + DVec3::new(0.0, 2.0, -3.0),
                            lumens: 2_000.0,
                            ..PointLight::default()
                        }));
                    });
                }
                means.push(mean(&stage.picture()));
            }
            means
        };
        let (off, over_time) = (eye(AntiAliasing::Off), eye(AntiAliasing::Temporal));
        for at in [30, 39, 42, 45, 50, 60, 89] {
            let (a, b) = (off[at], over_time[at]);
            println!("{at}: {a:.4} without, {b:.4} over time");
            // What stands still takes some frames to follow a light.
            let most = match at {
                40..45 => 0.15,
                45..70 => 0.06,
                _ => 0.02,
            };
            assert!((a / b - 1.0).abs() < most, "{at}");
        }
    }
}

/// A screenshot is the picture of its frame, and that of the frames after it is as it would have been
/// (DECISIONS.md #189).
#[test]
fn a_screenshot_is_the_picture() {
    for adapter in gpu::gpu_adapters() {
        let play = |shot: Option<u32>| {
            let (mode, native) = (AntiAliasing::Temporal, RenderResolution::Native);
            let mut stage = Stage::new(&adapter, 2, mode, native, SIZE, None);
            let _ = models(&mut stage);
            let mut pictures = Vec::new();
            for at in 0..12u32 {
                let x = 0.05 * f64::from(at);
                stage.look(|camera| camera.position = FAR + DVec3::new(x, 0.0, 0.0));
                if shot == Some(at) {
                    stage.renderer.screenshot(stage.surface).unwrap();
                }
                pictures.push(stage.picture());
            }
            (pictures, stage.renderer.poll_screenshot())
        };
        let (usual, none) = play(None);
        assert!(none.is_none());
        let (pictures, shot) = play(Some(5));
        assert!(pictures == usual);
        let shot = shot.unwrap().unwrap();
        assert_eq!((shot.width, shot.height, shot.frame), (SIZE.0, SIZE.1, 5));
        assert!(shot.pixels == usual[5]);
    }
}

/// A device with fewer color attachments than gathering takes: its views have no smooth edges, the first
/// report says so, and four samples do not come by themselves: they take memory that nobody asked for.
#[test]
fn a_device_that_cannot_gather() {
    for (targets, drawn) in [(3, AntiAliasing::Temporal), (2, AntiAliasing::Off)] {
        let mut limits = Limits::default();
        limits.max_color_attachments = targets;
        let desc = InstanceDescriptor {
            null: NullConfig {
                limits,
                ..NullConfig::default()
            },
            ..InstanceDescriptor::null()
        };
        let adapter = Instance::new(&desc).adapters().remove(0);
        let mode = AntiAliasing::Temporal;
        let mut stage = Stage::new(&adapter, 1, mode, RenderResolution::Native, SIZE, None);
        let _ = models(&mut stage);
        for frame in 0..3 {
            let report = stage.renderer.render(&stage.pool, &stage.input).unwrap();
            stage.input = stage.input.next(1.0 / 60.0);
            assert!(report.presented() && report.quarantined.is_empty());
            // The first report says what the device has not.
            assert!(frame == 0 || report.warnings.is_empty());
            let reduced = report.warnings.iter().any(|warning| {
                matches!(
                    warning,
                    RenderWarning::AntiAliasingReduced {
                        requested: AntiAliasing::Temporal,
                        enabled: AntiAliasing::Off
                    }
                )
            });
            assert_eq!(reduced, frame == 0 && drawn == AntiAliasing::Off);
        }
        let states = stage.renderer.frame_data::<QualityStates>().unwrap();
        let (_, state) = states.cameras().next().unwrap();
        assert_eq!(state.mode.anti_aliasing, drawn);
    }
}

/// A texture with `bytes` in it.
fn uploaded(
    cx: &mut InitContext<'_>,
    (width, height): (u32, u32),
    format: TextureFormat,
    bytes: &[u8],
) -> Result<ImportedTexture, RenderError> {
    let usage = TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST;
    let size = Extent3d {
        width,
        height,
        depth_or_array_layers: 1,
    };
    let device = cx.device();
    let texture = device.create_texture(&TextureDescriptor {
        size,
        format,
        usage,
        ..TextureDescriptor::default()
    })?;
    let layout = TexelCopyBufferLayout {
        bytes_per_row: Some(width * format.block_size()),
        ..TexelCopyBufferLayout::default()
    };
    device.upload_texture(TexelCopyTextureInfo::new(texture), bytes, layout, size)?;
    Ok(ImportedTexture {
        view: device.create_texture_view(texture, &TextureViewDescriptor::default())?,
        desc: TextureDesc::new(width, height, format),
        usage,
    })
}

/// The frame of [`Broken`] and [`BrokenExposure`].
const BROKEN_AT: u64 = 40;

/// In one frame the scene is a gray picture with a block of 16 by 16 pixels of something else in it, as a broken shader,
/// a driver or memory that nobody wrote may leave it there.
struct Broken {
    frame: Arc<AtomicU64>,
    block: [u16; 4],
    image: Option<ImportedTexture>,
}

const GRAY: [u16; 4] = [0x3400, 0x3400, 0x3400, 0x3c00];

impl RenderFeature for Broken {
    fn name(&self) -> &'static str {
        "broken"
    }

    fn criticality(&self) -> Criticality {
        Criticality::Essential
    }

    fn init(&mut self, cx: &mut InitContext<'_>) -> Result<(), RenderError> {
        let (width, height) = SIZE;
        let mut bytes = Vec::new();
        for (y, x) in (0..height).flat_map(|y| (0..width).map(move |x| (y, x))) {
            let inside = (48..64).contains(&x) && (32..48).contains(&y);
            for half in if inside { self.block } else { GRAY } {
                bytes.extend(half.to_le_bytes());
            }
        }
        self.image = Some(uploaded(cx, SIZE, SCENE_COLOR_FORMAT, &bytes)?);
        Ok(())
    }

    fn prepare(&mut self, cx: &mut PrepareContext<'_>) -> Result<(), RenderError> {
        self.frame.store(cx.input().frame(), Ordering::Relaxed);
        Ok(())
    }

    fn build_stage(
        &self,
        stage: BuildStage,
        graph: &mut RenderGraphBuilder,
        _: &ViewDesc,
    ) -> Result<(), RenderError> {
        if stage == BuildStage::Upscale
            && self.frame.load(Ordering::Relaxed) == BROKEN_AT
            && let Some(image) = self.image
        {
            let image = graph.import_texture("broken", image);
            graph.set_slot::<SceneColor>(image);
        }
        Ok(())
    }

    fn build(&self, _: &mut RenderGraphBuilder, _: &ViewDesc) -> Result<(), RenderError> {
        Ok(())
    }
}

/// In one frame, what is kept of the exposure of the one before is `kept`: the slow and the quick layer.
struct BrokenExposure {
    frame: Arc<AtomicU64>,
    kept: [f32; 2],
    image: Option<ImportedTexture>,
}

impl RenderFeature for BrokenExposure {
    fn name(&self) -> &'static str {
        "broken exposure"
    }

    fn criticality(&self) -> Criticality {
        Criticality::Essential
    }

    fn init(&mut self, cx: &mut InitContext<'_>) -> Result<(), RenderError> {
        // `expose` in `develop.slang`: no cut so far, and there was a meter.
        let [slow, quick] = self.kept;
        let factor = (-quick).exp2();
        let texels = [
            [factor, 0.0, 0.0, 0.0],
            [0.0; 4],
            [slow, quick, 0.0, 1.0],
            [0.0; 4],
        ];
        let bytes: Vec<u8> = texels
            .iter()
            .flatten()
            .flat_map(|x| x.to_le_bytes())
            .collect();
        let format = TextureFormat::Rgba32Float;
        self.image = Some(uploaded(cx, (4, 1), format, &bytes)?);
        Ok(())
    }

    fn prepare(&mut self, cx: &mut PrepareContext<'_>) -> Result<(), RenderError> {
        self.frame.store(cx.input().frame(), Ordering::Relaxed);
        Ok(())
    }

    fn build_stage(
        &self,
        stage: BuildStage,
        graph: &mut RenderGraphBuilder,
        _: &ViewDesc,
    ) -> Result<(), RenderError> {
        if stage == BuildStage::Upscale
            && self.frame.load(Ordering::Relaxed) == BROKEN_AT
            && let Some(image) = self.image
        {
            let image = graph.import_texture("broken exposure", image);
            graph.set_slot::<LastExposure>(image);
        }
        Ok(())
    }

    fn build(&self, _: &mut RenderGraphBuilder, _: &ViewDesc) -> Result<(), RenderError> {
        Ok(())
    }
}

/// The picture some seconds after a frame in which something was `broken`, with the eye and gathered frames.
/// `new` is that of [`TemporalSettings`].
fn seconds_after(adapter: &Adapter, new: f32, broken: Box<dyn RenderFeature>) -> Vec<u8> {
    let after: Vec<Box<dyn RenderFeature>> = vec![
        broken,
        Box::new(Upscale::new()),
        Box::new(Develop::new()),
        Box::new(Smooth::new()),
    ];
    let mode = AntiAliasing::Temporal;
    let mut stage = Stage::with(adapter, 1, mode, RenderResolution::Native, SIZE, after);
    let mut settings = RenderSettings::default();
    settings.set(mode);
    settings.change::<TemporalSettings>(|temporal| temporal.new = new);
    settings.change::<BloomSettings>(|bloom| bloom.enabled = true);
    settings.change::<LocalExposureSettings>(|local| local.enabled = true);
    stage.renderer.apply_settings(settings).unwrap();
    let _ = models(&mut stage);
    stage.look(|camera| {
        camera.exposure = Exposure::Auto(AutoExposure::default());
        camera.tonemapping = Tonemapping::AgX;
    });
    // The past goes the slower the less a new frame counts.
    let frames = if new < TemporalSettings::default().new {
        240
    } else {
        80
    };
    for _ in 0..frames {
        let _ = stage.frame();
        // Longer than the others, so that the eye gets used to it.
        stage.input = stage.input.next(0.5);
    }
    stage.picture()
}

/// What is no number, or no end, in the scene of one frame is gone a moment later, whatever follows the light.
#[test]
fn nothing_broken_stays() {
    const NONE: u16 = 0x7e00;
    const INFINITE: u16 = 0x7c00;
    const MOST: u16 = 0x7bff;
    const ONE: u16 = 0x3c00;
    let blocks = [
        [NONE; 4],
        [0x3400, 0x3400, 0x3400, NONE],
        [INFINITE; 4],
        [0xfc00, 0xfc00, 0xfc00, ONE],
        [MOST, MOST, MOST, ONE],
    ];
    let kept = [
        [f32::NAN; 2],
        [f32::INFINITY; 2],
        [f32::NEG_INFINITY; 2],
        [1.0e30, 5.0],
        [5.0, f32::NAN],
    ];
    let usual = TemporalSettings::default().new;
    for adapter in gpu::gpu_adapters() {
        let scene = |block| {
            Box::new(Broken {
                frame: Arc::default(),
                block,
                image: None,
            })
        };
        let exposure = |kept| {
            Box::new(BrokenExposure {
                frame: Arc::default(),
                kept,
                image: None,
            })
        };
        let near = |wanted: &[u8], picture: Vec<u8>, what: String| {
            let away = wanted.iter().zip(&picture).map(|(a, b)| a.abs_diff(*b));
            let most = away.max().unwrap();
            assert!(most <= 2, "{what}: {most}");
        };
        let wanted = seconds_after(&adapter, usual, scene(GRAY));
        for block in blocks {
            let picture = seconds_after(&adapter, usual, scene(block));
            near(&wanted, picture, format!("{block:x?}"));
        }
        // The less a new frame counts, the smaller are the steps back: with this every device that cuts off half floats
        // kept a part of the past for ever, and with the usual one some did (DECISIONS.md #241).
        let less = 0.05;
        let wanted = seconds_after(&adapter, less, scene(GRAY));
        for block in [[NONE; 4], [0x3400, 0x3400, 0x3400, 0]] {
            let picture = seconds_after(&adapter, less, scene(block));
            near(&wanted, picture, format!("{block:x?} with {less}"));
        }
        let wanted = seconds_after(&adapter, usual, exposure([5.0; 2]));
        for kept in kept {
            let picture = seconds_after(&adapter, usual, exposure(kept));
            near(&wanted, picture, format!("{kept:?}"));
        }
    }
}

/// Light over what the scene color can hold is as bright as can be, also where a smaller scene is brought to the size of
/// the view: an infinite one times a weight of 0 was no number, and black.
#[test]
fn light_beyond_the_scene_color_stays_light() {
    for adapter in gpu::gpu_adapters() {
        for upscale in [false, true] {
            let mut after: Vec<Box<dyn RenderFeature>> = vec![Box::new(Scene2d::new().unwrap())];
            if upscale {
                after.push(Box::new(Upscale::new()));
            }
            let (mode, half) = (AntiAliasing::Off, RenderResolution::Scale(0.5));
            let mut stage = Stage::with(&adapter, 2, mode, half, SIZE, after);
            stage.apply(|c| {
                let layer = Layer(1);
                let bright = LayerDesc {
                    luminance: 60_000.0,
                    ..LayerDesc::default()
                };
                c.set_layer(layer, bright);
                for _ in 0..4 {
                    let sprite = Sprite {
                        layer,
                        blend: SpriteBlend::Additive,
                        transform: SpriteTransform::at(FAR.x, FAR.y).with_z(FAR.z - 4.0),
                        ..Sprite::new(None, Vec2::splat(2.0))
                    };
                    let _ = c.spawn_sprite(sprite);
                }
            });
            stage.settle();
            let _ = stage.frame();
            let picture = stage.renderer.read_surface(stage.surface).unwrap();
            let middle = ((SIZE.1 / 2 * SIZE.0 + SIZE.0 / 2) * 4) as usize;
            assert_eq!(picture[middle..middle + 3], [255; 3], "{upscale}");
        }
    }
}
