//! The light of the surroundings (DECISIONS.md #172), of the ground (#173) and what near things take of it
//! (#174), against integrals and formulas that are worked out here in another way than in the shaders. On
//! every GPU adapter there is; what needs no picture also on the null backend.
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

use std::f64::consts::PI;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

#[path = "../../pragma_renderer_core/tests/support/gpu.rs"]
mod gpu;

use pragma_renderer::core::{
    AlphaMode, Criticality, DeviceRequirements, FrameInput, FrameReport, ImageData, ImageFormat,
    InitContext, LargeTransform, LinearRgba, MaterialDesc, MaterialId, MaterialLayers, MeshData,
    PrepareContext, RenderError, RenderFeature, RenderGraphBuilder, RenderSettings, RenderTarget,
    RenderWarning, Renderer, RendererDescriptor, SceneCommands, ShaderPackage, SurfaceDesc,
    SurfaceId, TextureId, Tonemapping, ViewDesc, ViewIndex,
};
use pragma_renderer::d3::{
    AmbientOcclusion, AmbientOcclusionQuality, AmbientOcclusionSettings, Background, Camera,
    DepthPrepass, DirectionalLight, Environment, Exposure, Light, MaterialShading, MaterialType,
    MeshInstance, PbrSettings, PbrTier, Projection, QualityStates, Scene3d, Scene3dCommands, Sky,
    Surroundings, SurroundingsImage, SurroundingsSettings,
};
use pragma_renderer::pragma_math::{DVec3, Quat, Vec3};
use pragma_renderer::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer::pragma_rhi::pragma_core::tasks::{AsyncConfig, Executor};
use pragma_renderer::pragma_rhi::{
    self as rhi, Adapter, Backend, Instance, InstanceDescriptor, Limits, NullConfig,
};

static TOON: ShaderPackage = include!("../../../samples/toon_material/shaders/package.rs");
/// It has no variant with `SURROUNDINGS`.
static SOFT: ShaderPackage = include!("../../../samples/soft_materials/shaders/package.rs");

const SIZE: u32 = 200;
const FOV: f32 = 1.0;

fn adapters() -> Vec<Adapter> {
    let mut adapters = gpu::gpu_adapters();
    adapters.extend(Instance::new(&InstanceDescriptor::null()).adapters());
    adapters
}

/// Fails frames that everything before it was well prepared for.
struct Fails(Arc<AtomicBool>);

impl RenderFeature for Fails {
    fn name(&self) -> &'static str {
        "fails"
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

    fn build(&self, _: &mut RenderGraphBuilder, _: &ViewDesc) -> Result<(), RenderError> {
        if self.0.load(Ordering::Relaxed) {
            return Err(RenderError::invalid("frame", "the test fails it"));
        }
        Ok(())
    }
}

/// A ball of radius 1 in the middle, or what a test puts there.
struct Stage {
    renderer: Renderer,
    surface: SurfaceId,
    pool: ThreadPool,
    /// For types of one's own.
    _executor: Executor,
    input: FrameInput,
    draws: bool,
    fails: Arc<AtomicBool>,
}

impl Stage {
    fn new(adapter: &Adapter, workers: usize) -> Self {
        Self::with(adapter, workers, None, |_| {})
    }

    fn with(
        adapter: &Adapter,
        workers: usize,
        required_limits: Option<Limits>,
        change: impl FnOnce(&mut Scene3d),
    ) -> Self {
        let pool = ThreadPool::new(PoolConfig::default().with_workers(workers)).unwrap();
        let executor = Executor::new(&pool, AsyncConfig::default()).unwrap();
        let mut scene = Scene3d::new().with_executor(&executor);
        change(&mut scene);
        let fails = Arc::new(AtomicBool::new(false));
        let mut renderer = Renderer::new(
            adapter,
            &RendererDescriptor {
                required_limits,
                ..RendererDescriptor::default()
            },
            vec![
                Box::new(scene),
                Box::new(AmbientOcclusion::new()),
                Box::new(Fails(fails.clone())),
            ],
        )
        .unwrap();
        let surface = renderer
            .add_offscreen_surface(&SurfaceDesc {
                width: SIZE,
                height: SIZE,
                ..SurfaceDesc::default()
            })
            .unwrap();
        Self {
            renderer,
            surface,
            pool,
            _executor: executor,
            input: FrameInput::fixed(0, 1.0 / 60.0),
            draws: adapter.info().backend != Backend::Null,
            fails,
        }
    }

    fn apply<T>(&mut self, fill: impl FnOnce(&mut SceneCommands) -> T) -> T {
        let mut commands = self.renderer.commands();
        let out = fill(&mut commands);
        self.renderer.apply(commands).unwrap();
        out
    }

    fn frame(&mut self) -> FrameReport {
        let report = self.renderer.render(&self.pool, &self.input).unwrap();
        self.input = self.input.next(1.0 / 60.0);
        assert!(report.quarantined.is_empty(), "{:?}", report.quarantined);
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
        report
    }

    /// The light of the next frame, in nits; nothing where nothing is drawn.
    fn image(&mut self) -> Vec<DVec3> {
        self.renderer.capture(ViewIndex(0)).unwrap();
        for _ in 0..8 {
            let _ = self.frame();
            if let Some(image) = self.renderer.poll_capture() {
                let pixels = image.unwrap().pixels;
                if !self.draws {
                    return Vec::new();
                }
                let texel = |t: &[u8]| {
                    DVec3::new(half([t[0], t[1]]), half([t[2], t[3]]), half([t[4], t[5]]))
                };
                return pixels.chunks(8).map(texel).collect();
            }
        }
        panic!("no image");
    }

    fn camera(&self, position: DVec3, rotation: Quat) -> Camera {
        Camera {
            position,
            rotation,
            projection: Projection::Perspective {
                fov_y: FOV,
                near: 0.1,
            },
            exposure: Exposure::Linear(1.0),
            tonemapping: Tonemapping::None,
            background: Background::Sky,
            ..Camera::new(RenderTarget::Surface(self.surface))
        }
    }

    /// The ball, seen from `from`.
    fn ball(&mut self, material: MaterialDesc, from: DVec3) -> MaterialId {
        let camera = self.camera(from, looking(from, DVec3::ZERO));
        self.apply(|c| {
            let mesh = c.add_mesh(MeshData::sphere(1.0, 128, 96).unwrap());
            let material = c.add_material(material);
            let place = LargeTransform::from_translation(DVec3::ZERO);
            let _ = c.spawn_mesh(MeshInstance::new(mesh, material, place));
            let _ = c.spawn_camera(camera);
            material
        })
    }

    fn environment(&mut self, environment: Environment) {
        self.apply(|c| c.set_environment(environment));
    }

    fn set(&mut self, change: impl FnOnce(&mut RenderSettings)) {
        let mut settings = RenderSettings::default();
        change(&mut settings);
        self.renderer.apply_settings(settings).unwrap();
    }
}

fn half(bits: [u8; 2]) -> f64 {
    let bits = u32::from(u16::from_le_bytes(bits));
    let (exponent, mantissa) = (bits >> 10 & 31, bits & 1023);
    assert!(exponent < 31 && bits >> 15 == 0, "not a finite light");
    match exponent {
        0 => f64::from(mantissa) / 1024.0 / 16384.0,
        _ => (1.0 + f64::from(mantissa) / 1024.0) * 2f64.powi(exponent as i32 - 15),
    }
}

/// The bits of one of the numbers that the images here are made of, 2^-10 to 65504.
fn to_half(value: f64) -> [u8; 2] {
    let exponent = value.log2().floor();
    let mantissa = ((value / exponent.exp2() - 1.0) * 1024.0) as u16;
    (((exponent as i32 + 15) as u16) << 10 | mantissa).to_le_bytes()
}

fn looking(from: DVec3, to: DVec3) -> Quat {
    let along = (to - from).normalize_or(DVec3::NEG_Z).as_vec3();
    let yaw = (-along.x).atan2(-along.z);
    Quat::from_rotation_y(yaw) * Quat::from_rotation_x(along.y.asin())
}

/// The direction through the middle of a pixel.
fn ray(rotation: Quat, x: u32, y: u32) -> DVec3 {
    let extent = f64::from(FOV * 0.5).tan();
    let at = |p: u32| (f64::from(p) + 0.5) / f64::from(SIZE) * 2.0 - 1.0;
    let d = DVec3::new(at(x) * extent, -at(y) * extent, -1.0);
    (rotation.as_dquat() * d).normalize_or_zero()
}

/// The normal of the ball in a pixel.
fn on_ball(from: DVec3, along: DVec3) -> Option<DVec3> {
    let b = from.dot(along);
    let c = from.dot(from) - 1.0;
    let root = b * b - c;
    (root > 0.0).then(|| from + along * (-b - root.sqrt()))
}

/// Every pixel of the ball that is not at its edge, with its normal, the direction to the camera and the
/// light.
fn seen(image: &[DVec3], from: DVec3) -> Vec<(DVec3, DVec3, DVec3)> {
    let rotation = looking(from, DVec3::ZERO);
    let mut out = Vec::new();
    for (y, row) in (0..).zip(image.chunks(SIZE as usize)) {
        for (x, light) in (0..).zip(row) {
            let along = ray(rotation, x, y);
            if let Some(normal) = on_ball(from, along)
                && normal.dot(-along) > 0.2
            {
                out.push((normal, -along, *light));
            }
        }
    }
    assert!(image.is_empty() || out.len() > 2000);
    out
}

/// The sum of `f` over the whole sphere, times the solid angle.
fn sphere(f: impl Fn(DVec3) -> DVec3) -> DVec3 {
    const RINGS: u32 = 180;
    let mut sum = DVec3::ZERO;
    for ring in 0..RINGS {
        let y = (f64::from(ring) + 0.5) / f64::from(RINGS) * 2.0 - 1.0;
        let out = (1.0 - y * y).sqrt();
        for at in 0..2 * RINGS {
            let angle = (f64::from(at) + 0.5) / f64::from(RINGS) * PI;
            sum += f(DVec3::new(out * angle.cos(), y, out * angle.sin()));
        }
    }
    sum * (4.0 * PI / f64::from(2 * RINGS * RINGS))
}

/// The mean of `light` around a normal, weighted by the cosine.
fn around(normal: DVec3, light: &impl Fn(DVec3) -> DVec3) -> DVec3 {
    sphere(|d| light(d) * d.dot(normal).max(0.0)) / PI
}

/// What GGX with the height-correlated visibility of Smith and the Fresnel of Schlick mirrors of light that
/// is 1 everywhere: over the light directions, not over half vectors as the table is.
fn mirrored(cosine: f64, roughness: f64, f0: f64) -> f64 {
    const STEPS: u32 = 160;
    let a2 = roughness.powi(4);
    let sine = (1.0 - cosine * cosine).sqrt();
    let v = DVec3::new(sine, cosine, 0.0);
    // Rings around the mirror direction, the closer the denser.
    let (axis, side) = (
        DVec3::new(-sine, cosine, 0.0),
        DVec3::new(cosine, sine, 0.0),
    );
    let mut sum = 0.0;
    for ring in 0..STEPS {
        let part = (f64::from(ring) + 0.5) / f64::from(STEPS);
        let from_axis = PI * part * part;
        let area = 2.0 * PI * part * from_axis.sin() * 2.0 * PI / f64::from(STEPS * STEPS);
        for at in 0..STEPS {
            let angle = (f64::from(at) + 0.5) / f64::from(STEPS) * 2.0 * PI;
            let out = side * angle.cos() + DVec3::Z * angle.sin();
            let l = axis * from_axis.cos() + out * from_axis.sin();
            if l.y <= 0.0 {
                continue;
            }
            let h = (l + v).normalize_or_zero();
            let d = a2 / (PI * (h.y * h.y * (a2 - 1.0) + 1.0).powi(2));
            let smith = |x: f64, y: f64| x * (y * y * (1.0 - a2) + a2).sqrt();
            let visibility = 0.5 / (smith(l.y, cosine) + smith(cosine, l.y));
            let fresnel = f0 + (1.0 - f0) * (1.0 - v.dot(h)).powi(5);
            sum += d * visibility * fresnel * l.y * area;
        }
    }
    sum
}

fn gray(value: f32) -> LinearRgba {
    LinearRgba::rgb(value, value, value)
}

fn even(nits: f32) -> Environment {
    Environment {
        sky: Sky {
            zenith: gray(nits),
            horizon: gray(nits),
            ground: gray(nits),
        },
        surroundings: Surroundings::Sky,
        ..Environment::default()
    }
}

fn vector(color: LinearRgba) -> DVec3 {
    DVec3::new(f64::from(color.r), f64::from(color.g), f64::from(color.b))
}

/// What the documentation of `Sky` says, with the radiance `ground` below.
fn sky_light(sky: Sky, ground: DVec3) -> impl Fn(DVec3) -> DVec3 {
    move |d| {
        let other = if d.y >= 0.0 {
            vector(sky.zenith)
        } else {
            ground
        };
        vector(sky.horizon).lerp(other, d.y.abs().sqrt())
    }
}

fn near(a: DVec3, b: DVec3, part: f64) -> bool {
    (a - b).abs().max_element() <= part * b.max_element().max(1e-3)
}

const FROM: DVec3 = DVec3::new(1.2, 0.9, 2.6);

/// In light that is the same everywhere there is nothing but the reflectance of the material.
#[test]
fn even_light() {
    for adapter in adapters() {
        for (metallic, roughness) in [(1.0, 0.3), (1.0, 0.6), (1.0, 1.0), (0.0, 0.5), (0.0, 1.0)] {
            let mut stage = Stage::new(&adapter, 1);
            stage.environment(even(100.0));
            let base = LinearRgba::rgb(0.9, 0.5, 0.2);
            let material = MaterialDesc {
                base_color: base,
                metallic,
                roughness,
                ..MaterialDesc::default()
            };
            let _ = stage.ball(material, FROM);
            let image = stage.image();
            let table: Vec<[f64; 2]> = (0..=20)
                .map(|i| {
                    let cosine = (f64::from(i) / 20.0).max(0.01);
                    let of = |f0| mirrored(cosine, f64::from(roughness), f0);
                    [of(0.0), of(1.0)]
                })
                .collect();
            for (normal, view, light) in seen(&image, FROM) {
                let at = normal.dot(view) * 20.0;
                let (low, part) = (at as usize, at.fract());
                let [none, all] = [0, 1].map(|i| {
                    let next = table[(low + 1).min(20)][i];
                    table[low][i] + (next - table[low][i]) * part
                });
                let metal = f64::from(metallic);
                let f0 = DVec3::splat(0.04).lerp(vector(base), metal);
                let mirror = f0 * (all - none) + DVec3::splat(none);
                let expected = (vector(base) * (1.0 - metal) + mirror) * 100.0;
                assert!(
                    near(light, expected, 0.03),
                    "{metallic} {roughness} {normal:?}: {light:?} for {expected:?}"
                );
            }
        }
    }
}

/// What a surface without a mirror gets is the light around its normal: what white has more than black.
fn diffuse(
    adapter: &Adapter,
    environment: Environment,
    sun: Option<DirectionalLight>,
) -> Vec<DVec3> {
    let mut stage = Stage::new(adapter, 1);
    stage.environment(environment);
    let of = |base_color| MaterialDesc {
        base_color,
        roughness: 1.0,
        ..MaterialDesc::default()
    };
    let ball = stage.ball(of(LinearRgba::WHITE), FROM);
    if let Some(sun) = sun {
        stage.apply(|c| c.spawn_light(Light::Directional(sun)));
    }
    let white = stage.image();
    stage.apply(|c| c.replace_material(ball, of(LinearRgba::BLACK)));
    let black = stage.image();
    white.iter().zip(&black).map(|(w, b)| *w - *b).collect()
}

fn colorful() -> Sky {
    Sky {
        zenith: LinearRgba::rgb(100.0, 200.0, 600.0),
        horizon: LinearRgba::rgb(500.0, 450.0, 400.0),
        ground: LinearRgba::rgb(150.0, 90.0, 40.0),
    }
}

/// The harmonics of the sky give the light around every normal.
#[test]
fn light_around_a_normal() {
    for adapter in adapters() {
        let sky = colorful();
        let environment = Environment {
            sky,
            surroundings: Surroundings::Sky,
            ..Environment::default()
        };
        let image = diffuse(&adapter, environment, None);
        let light = sky_light(sky, vector(sky.ground));
        for (normal, _, seen) in seen(&image, FROM).iter().step_by(97) {
            let expected = around(*normal, &light);
            // What nine harmonics leave of it.
            assert!(
                near(*seen, expected, 0.02),
                "{normal:?}: {seen:?} for {expected:?}"
            );
        }
    }
}

/// An image whose light is a plane over the directions: every blur around one keeps its direction.
fn plane(d: DVec3) -> DVec3 {
    let along = |x, y, z| 100.0 * (1.0 + 0.8 * d.dot(DVec3::new(x, y, z)));
    DVec3::new(
        along(1.0, 0.0, 0.0),
        along(0.0, 1.0, 0.0),
        along(0.0, 0.0, 1.0),
    )
}

fn image_of(light: impl Fn(DVec3) -> DVec3, width: u32) -> ImageData {
    let height = width / 2;
    let mut bytes = Vec::new();
    for y in 0..height {
        let down = (f64::from(y) + 0.5) / f64::from(height) * PI;
        for x in 0..width {
            // From left to right once around, with -z in the middle and +x to the right of it.
            let right = ((f64::from(x) + 0.5) / f64::from(width) - 0.5) * 2.0 * PI;
            let d = DVec3::new(
                down.sin() * right.sin(),
                down.cos(),
                -down.sin() * right.cos(),
            );
            let light = light(d);
            for value in [light.x, light.y, light.z, 1.0] {
                bytes.extend(to_half(value));
            }
        }
    }
    ImageData::new(ImageFormat::Rgba16Float, width, height, bytes).unwrap()
}

fn with_image(texture: TextureId, rotation: f32, intensity: f32) -> Environment {
    Environment {
        surroundings: Surroundings::Image(SurroundingsImage {
            texture,
            rotation,
            intensity,
        }),
        ..Environment::default()
    }
}

/// A turned image is where it should be: behind the ball, in the mirror, blurred in a rough one, and in
/// the light around a normal.
#[test]
fn a_turned_image() {
    for adapter in adapters() {
        for rotation in [0.0, 0.7, -2.0] {
            // The content turns counterclockwise from above: what is in a direction was in that one.
            let back = Quat::from_rotation_y(-rotation).as_dquat();
            let light = |d: DVec3| plane(back * d) * 2.0;
            let mut stage = Stage::new(&adapter, 1);
            let texture = stage.apply(|c| c.add_texture(image_of(plane, 128)));
            stage.environment(with_image(texture, rotation, 2.0));
            let metal = |roughness| MaterialDesc {
                base_color: LinearRgba::WHITE,
                metallic: 1.0,
                roughness,
                ..MaterialDesc::default()
            };
            let ball = stage.ball(metal(0.045), FROM);
            for _ in 0..6 {
                let _ = stage.frame();
            }
            let image = stage.image();
            let camera = looking(FROM, DVec3::ZERO);
            for (y, row) in (0..).zip(image.chunks(SIZE as usize)) {
                for (x, seen) in (0..).zip(row) {
                    let along = ray(camera, x, y);
                    if FROM.cross(along).length() > 1.01 {
                        let expected = light(along);
                        assert!(
                            near(*seen, expected, 0.03),
                            "{x} {y}: {seen:?} for {expected:?}"
                        );
                    }
                }
            }
            for (normal, view, seen) in seen(&image, FROM) {
                let mirror = normal * (2.0 * normal.dot(view)) - view;
                let expected = light(mirror);
                assert!(
                    near(seen, expected, 0.03),
                    "{normal:?}: {seen:?} for {expected:?}"
                );
            }
            // GGX seen along its normal keeps a part of the plane's slope that depends on nothing else.
            stage.apply(|c| c.replace_material(ball, metal(0.6)));
            let image = stage.image();
            let a2 = 0.6f64.powi(4);
            let up = DVec3::Y;
            let lobe = |l: DVec3| {
                let h = (l + up).normalize_or_zero();
                let d = a2 / (h.y * h.y * (a2 - 1.0) + 1.0).powi(2);
                // Weighted by the cosine, as Karis does.
                DVec3::new(d * l.y.max(0.0), d * l.y.max(0.0) * l.y, 0.0)
            };
            let lobe = sphere(lobe);
            let kept = lobe.y / lobe.x;
            for (normal, view, seen) in seen(&image, FROM).into_iter().step_by(31) {
                let mirror = normal * (2.0 * normal.dot(view)) - view;
                let middle = DVec3::splat(200.0);
                let reflectance = mirrored(normal.dot(view), 0.6, 1.0);
                let expected = (middle + (light(mirror) - middle) * kept) * reflectance;
                assert!(
                    near(seen, expected, 0.04),
                    "{normal:?}: {seen:?} for {expected:?}"
                );
            }
        }
    }
}

/// The ground sends back the light of the sun and the sky, in its color: below the horizon, and in all
/// light that comes from there; in every tier, and with nothing else around.
#[test]
fn light_from_the_ground() {
    let sky = colorful();
    let color = LinearRgba::rgb(0.5, 0.3, 0.1);
    let direction = Vec3::new(-0.6, -1.0, 0.3);
    let sun = DirectionalLight {
        direction,
        color: LinearRgba::rgb(1.0, 0.9, 0.7),
        illuminance: 2000.0,
        shadows: false,
    };
    let cosine = 1.0 / f64::from(direction.length());
    let over = |light: &dyn Fn(DVec3) -> DVec3| {
        let sky = around(DVec3::Y, &|d| {
            if d.y > 0.0 { light(d) } else { DVec3::ZERO }
        });
        vector(color) * (vector(sun.color) * (2000.0 * cosine / PI) + sky)
    };
    let expected = over(&sky_light(sky, DVec3::ZERO));
    let below = DVec3::new(0.0, 4.0, 0.0);
    for adapter in adapters() {
        for surroundings in [Surroundings::None, Surroundings::Sky] {
            for tier in [PbrTier::Low, PbrTier::Medium] {
                let mut stage = Stage::new(&adapter, 1);
                stage.set(|settings| {
                    settings.set(PbrSettings {
                        tier,
                        ..PbrSettings::default()
                    });
                });
                stage.environment(Environment {
                    sky,
                    ground: Some(color),
                    surroundings,
                    ..Environment::default()
                });
                let down = Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2);
                let camera = stage.camera(below, down);
                stage.apply(|c| {
                    let _ = c.spawn_camera(camera);
                    let _ = c.spawn_light(Light::Directional(sun));
                });
                let image = stage.image();
                if stage.draws {
                    let middle = image[(SIZE * SIZE / 2 + SIZE / 2) as usize];
                    assert!(near(middle, expected, 0.01), "{middle:?} for {expected:?}");
                }
            }
        }
        // Below an image as well, for what it lights: the middle of a mirror from below.
        let mut stage = Stage::new(&adapter, 1);
        let texture = stage.apply(|c| c.add_texture(image_of(plane, 128)));
        stage.environment(Environment {
            ground: Some(color),
            ..with_image(texture, 0.4, 1.0)
        });
        let from = DVec3::new(0.0, -3.0, 0.001);
        let mirror = MaterialDesc {
            base_color: LinearRgba::WHITE,
            metallic: 1.0,
            roughness: 0.045,
            ..MaterialDesc::default()
        };
        let _ = stage.ball(mirror, from);
        stage.apply(|c| c.spawn_light(Light::Directional(sun)));
        for _ in 0..6 {
            let _ = stage.frame();
        }
        let image = stage.image();
        if stage.draws {
            let back = Quat::from_rotation_y(-0.4).as_dquat();
            let expected = over(&|d| plane(back * d));
            let middle = image[(SIZE * SIZE / 2 + SIZE / 2) as usize];
            assert!(near(middle, expected, 0.02), "{middle:?} for {expected:?}");
        }
    }
}

/// Views whose pixels cost much draw their depth first: those with shadows or surroundings, and no others.
#[test]
fn shadows_and_surroundings_turn_the_depth_prepass_on() {
    for adapter in adapters() {
        for (shadows, surroundings, first) in [
            (false, Surroundings::None, false),
            (true, Surroundings::None, true),
            (false, Surroundings::Sky, true),
        ] {
            let mut stage = Stage::new(&adapter, 1);
            stage.environment(Environment {
                surroundings,
                ..Environment::default()
            });
            let _ = stage.ball(MaterialDesc::default(), DVec3::new(0.0, 0.0, 3.0));
            stage.apply(|c| {
                c.spawn_light(Light::Directional(DirectionalLight {
                    shadows,
                    ..DirectionalLight::default()
                }))
            });
            // The maps of the surroundings and of the shadows take passes of their own while they are made: until
            // a frame has as many passes as the same one before.
            let [auto, off, on] = loop {
                let [off, auto, on, again] = [
                    DepthPrepass::Off,
                    DepthPrepass::Auto,
                    DepthPrepass::On,
                    DepthPrepass::Off,
                ]
                .map(|prepass| {
                    stage.set(|settings| settings.set(prepass));
                    stage.frame().counters.passes
                });
                if off == again {
                    break [auto, off, on];
                }
            };
            assert_eq!(on, off + 1);
            assert_eq!(
                auto,
                if first { on } else { off },
                "{shadows} {surroundings:?}"
            );
        }
    }
}

/// Along the foot of a wall the part of the sky is missing that the wall covers. Between the places that are
/// looked at the top of the wall is missed, so a little less is missing, the less the more there are.
#[test]
fn a_wall_takes_light_from_the_floor() {
    const HEIGHT: f64 = 0.5;
    for adapter in adapters() {
        for (quality, most) in [
            (AmbientOcclusionQuality::Low, 0.065),
            (AmbientOcclusionQuality::Medium, 0.055),
            (AmbientOcclusionQuality::High, 0.045),
        ] {
            let from = DVec3::new(0.0, 3.0, 2.5);
            let to = DVec3::new(0.0, 0.0, 0.3);
            let mut images = Vec::new();
            for (quality, base_color) in [
                (AmbientOcclusionQuality::Off, LinearRgba::WHITE),
                (AmbientOcclusionQuality::Off, LinearRgba::BLACK),
                (quality, LinearRgba::WHITE),
                (quality, LinearRgba::BLACK),
            ] {
                let mut stage = Stage::new(&adapter, 1);
                stage.set(|settings| {
                    settings.set(AmbientOcclusionSettings {
                        quality,
                        radius: 50.0,
                        power: 1.0,
                    });
                });
                stage.environment(even(100.0));
                let camera = stage.camera(from, looking(from, to));
                stage.apply(|c| {
                    let mesh = c.add_mesh(MeshData::cube(1.0).unwrap());
                    let material = c.add_material(MaterialDesc {
                        base_color,
                        roughness: 1.0,
                        ..MaterialDesc::default()
                    });
                    for (at, size) in [
                        (DVec3::new(0.0, -0.5, 0.0), Vec3::new(60.0, 1.0, 60.0)),
                        (
                            DVec3::new(0.0, HEIGHT / 2.0, -0.5),
                            Vec3::new(60.0, 0.5, 1.0),
                        ),
                    ] {
                        let place = LargeTransform::new(at, Quat::IDENTITY, size);
                        let _ = c.spawn_mesh(MeshInstance::new(mesh, material, place));
                    }
                    let _ = c.spawn_camera(camera);
                });
                images.push(stage.image());
            }
            let part = |at: usize| {
                let [white, black] = [2, 3].map(|i: usize| images[i][at].y);
                (white - black) / (images[0][at].y - images[1][at].y)
            };
            let rotation = looking(from, to);
            let (mut worst, mut sum, mut count) = (0.0f64, 0.0, 0.0);
            for y in 0..if images[0].is_empty() { 0 } else { SIZE } {
                for x in 60..140 {
                    let along = ray(rotation, x, y);
                    let floor = from + along * (from.y / -along.y);
                    // Farther away the wall is outside of the quarter of the view that is searched.
                    if !(0.04..0.8).contains(&floor.z) {
                        continue;
                    }
                    let angle = (HEIGHT / floor.z).atan();
                    let expected = (1.0 + angle.cos()) / 2.0;
                    let off = part((y * SIZE + x) as usize) - expected;
                    worst = worst.max(off.abs());
                    sum += off;
                    count += 1.0;
                }
            }
            if count > 0.0 {
                println!("{quality:?}: {worst} {}", sum / count);
                assert!(worst < 0.1, "{quality:?}: off by {worst}");
                assert!((sum / count).abs() < most, "{quality:?}: {}", sum / count);
            }
        }
    }
}

/// They are made when something changed, once, and again after a frame that came to nothing or a lost
/// device; whatever the number of workers.
#[test]
fn made_when_needed() {
    for adapter in adapters() {
        let metal = MaterialDesc {
            metallic: 1.0,
            roughness: 0.2,
            ..MaterialDesc::default()
        };
        let mut pictures = Vec::new();
        for (workers, trouble) in [(1, 0), (3, 0), (1, 1), (1, 2)] {
            let mut stage = Stage::new(&adapter, workers);
            // Surroundings would turn it on.
            stage.set(|settings| settings.set(DepthPrepass::Off));
            let _ = stage.ball(metal, FROM);
            let without = stage.frame().counters.passes;
            let sky = Environment {
                surroundings: Surroundings::Sky,
                ..Environment::default()
            };
            if trouble == 1 {
                stage.environment(sky);
                stage.fails.store(true, Ordering::Relaxed);
                assert!(stage.renderer.render(&stage.pool, &stage.input).is_err());
                stage.fails.store(false, Ordering::Relaxed);
            }
            stage.environment(sky);
            assert_eq!(stage.frame().counters.passes, without + 1);
            for _ in 0..3 {
                assert_eq!(stage.frame().counters.passes, without);
            }
            if trouble == 2 {
                stage.renderer.simulate_device_loss();
                let lost = stage.renderer.render(&stage.pool, &stage.input);
                assert!(lost.unwrap_err().is_device_lost());
                stage.renderer.recover(&adapter).unwrap();
                assert_eq!(stage.frame().counters.passes, without + 1);
            }
            pictures.push(stage.image());
            stage.environment(Environment {
                sky: colorful(),
                ..sky
            });
            assert_eq!(stage.frame().counters.passes, without + 1);
            // Turned off it is as if nobody had asked.
            stage.set(|settings| {
                settings.set(DepthPrepass::Off);
                settings.set(SurroundingsSettings {
                    enabled: false,
                    ..SurroundingsSettings::default()
                });
            });
            assert_eq!(stage.frame().counters.passes, without);
            let off = stage.image();
            stage.environment(Environment {
                sky: colorful(),
                ..Environment::default()
            });
            assert!(off == stage.image());
        }
        assert!(pictures.windows(2).all(|pair| pair[0] == pair[1]));
    }
}

/// Without memory for them there is the light of the sky and a warning, and they come when there is room.
#[test]
fn without_memory() {
    let null = NullConfig {
        // Too little for two maps of 512 texels, which have 16 MiB each.
        memory_budget: 28 << 20,
        ..NullConfig::default()
    };
    let desc = InstanceDescriptor {
        null,
        ..InstanceDescriptor::null()
    };
    let adapter = Instance::new(&desc).adapters().remove(0);
    let mut stage = Stage::new(&adapter, 1);
    // Surroundings would turn it on.
    stage.set(|settings| settings.set(DepthPrepass::Off));
    let _ = stage.ball(MaterialDesc::default(), FROM);
    let plain = stage.frame().counters.passes;
    let sized = |size| {
        move |settings: &mut RenderSettings| {
            settings.set(DepthPrepass::Off);
            settings.set(SurroundingsSettings {
                size,
                ..SurroundingsSettings::default()
            });
        }
    };
    stage.set(sized(512));
    stage.environment(even(100.0));
    let mut warned = 0;
    for _ in 0..40 {
        let report = stage.renderer.render(&stage.pool, &stage.input).unwrap();
        stage.input = stage.input.next(1.0 / 60.0);
        assert!(report.quarantined.is_empty(), "{:?}", report.quarantined);
        assert_eq!(report.counters.passes, plain);
        warned += usize::from(!report.warnings.is_empty());
    }
    assert_eq!(warned, 40);
    stage.set(sized(32));
    let mut made = 0;
    for _ in 0..40 {
        let report = stage.renderer.render(&stage.pool, &stage.input).unwrap();
        stage.input = stage.input.next(1.0 / 60.0);
        made += report.counters.passes - plain;
    }
    assert_eq!(made, 1);
    assert_eq!(stage.frame().counters.passes, plain);
    // Settings that make no sense are not taken.
    for (size, samples) in [(16, 64), (100, 64), (1024, 64), (128, 4), (128, 1000)] {
        let mut settings = RenderSettings::default();
        settings.set(SurroundingsSettings {
            size,
            samples,
            ..SurroundingsSettings::default()
        });
        assert!(stage.renderer.apply_settings(settings).is_err());
    }
}

/// Light of the surroundings falls on every kind of material, also on types of one's own that have a shader
/// for it. Those without get the light of the sky, as if nobody had asked.
#[test]
fn every_material_has_surroundings() {
    let solid = MaterialType::new(&TOON, "toon::solid");
    let cloth = MaterialType::new(&TOON, "toon::cloth")
        .with_two_sides()
        .with_maps();
    let soft = MaterialType::new(&SOFT, "soft::solid").with_maps();
    let plain = MaterialDesc::default();
    let cut = MaterialDesc {
        alpha: AlphaMode::Mask { cutoff: 0.5 },
        ..plain
    };
    let clear = MaterialDesc {
        alpha: AlphaMode::Blend,
        ..plain
    };
    for adapter in adapters() {
        for tier in [PbrTier::Low, PbrTier::Medium] {
            for (name, kind, desc, takes) in [
                ("plain", None, plain, true),
                ("cut", None, cut, true),
                ("clear", None, clear, true),
                ("solid", Some(solid), plain, true),
                ("cut solid", Some(solid), cut, true),
                ("clear solid", Some(solid), clear, true),
                ("cloth", Some(cloth), plain, true),
                ("soft", Some(soft), plain, false),
            ] {
                // The kinds differ in the same way in both tiers.
                if tier == PbrTier::Low && !["plain", "solid", "soft"].contains(&name) {
                    continue;
                }
                let mut of = None;
                let mut stage = Stage::with(&adapter, 1, None, |scene| {
                    of = kind.map(|kind| scene.add_material_type(kind));
                });
                stage.set(|settings| {
                    settings.set(PbrSettings {
                        tier,
                        ..PbrSettings::default()
                    });
                });
                let material = stage.ball(desc, FROM);
                if let Some(of) = of {
                    let mut shading = MaterialShading::new(of);
                    shading.parameters[0] = [3.0, 0.06, 0.0, 0.0];
                    shading.parameters[1] = [1.0; 4];
                    shading.parameters[2] = [1.0, 1.0, 1.0, 2.0];
                    stage.apply(|c| c.set_material_shading(material, Some(shading)));
                }
                // Three times as bright as the sky.
                let texture = stage.apply(|c| c.add_texture(image_of(|_| DVec3::splat(300.0), 64)));
                let sky = Environment {
                    surroundings: Surroundings::None,
                    ..even(100.0)
                };
                stage.environment(sky);
                for _ in 0..6 {
                    let _ = stage.frame();
                }
                let before = stage.image();
                stage.environment(Environment {
                    surroundings: Surroundings::Image(SurroundingsImage::new(texture)),
                    ..sky
                });
                let after = stage.image();
                if stage.draws {
                    let middle = (SIZE * SIZE / 2 + SIZE / 2) as usize;
                    let more = after[middle].y / before[middle].y;
                    let expected = if takes { 3.0 } else { 1.0 };
                    let off = (more / expected - 1.0).abs();
                    println!("{tier:?} {name}: {more}");
                    assert!(off < 0.1, "{tier:?} {name}: {more} times as bright");
                }
            }
        }
    }
}

/// A device that has less than the surroundings need draws the scene without them and says so.
#[test]
fn with_few_bindings() {
    let least = DeviceRequirements::minimum().limits;
    let mut shaders = least;
    shaders.max_sampled_textures_per_shader_stage = 14;
    shaders.max_samplers_per_shader_stage = 4;
    shaders.max_bindings_per_bind_group = 14;
    shaders.max_uniform_buffer_binding_size = 16_384;
    let mut buffers = shaders;
    buffers.max_uniform_buffers_per_shader_stage = 5;
    let mut enough = buffers;
    enough.max_storage_textures_per_shader_stage = 1;
    enough.max_texture_array_layers = 6;
    for adapter in adapters() {
        for (limits, works) in [
            (least, false),
            (shaders, false),
            (buffers, false),
            (enough, true),
        ] {
            let mut stage = Stage::with(&adapter, 1, Some(limits), |_| {});
            let _ = stage.ball(MaterialDesc::default(), FROM);
            stage.environment(even(100.0));
            for _ in 0..2 {
                let report = stage.renderer.render(&stage.pool, &stage.input).unwrap();
                stage.input = stage.input.next(1.0 / 60.0);
                assert!(report.quarantined.is_empty(), "{:?}", report.quarantined);
                // The reduced limits have a warning of their own.
                let said = report.warnings.iter().any(|warning| {
                    matches!(warning, RenderWarning::ContentSkipped { kind, .. } if *kind == "surroundings")
                });
                assert_eq!(said, !works, "{:?}", report.warnings);
            }
        }
    }
}

fn tier(tier: PbrTier) -> impl FnOnce(&mut RenderSettings) {
    move |settings| {
        settings.set(PbrSettings {
            tier,
            ..PbrSettings::default()
        });
    }
}

impl Stage {
    fn drawn(&self) -> PbrTier {
        let states = self.renderer.frame_data::<QualityStates>().unwrap();
        states.cameras().next().unwrap().1.mode.tier
    }

    /// Draws until the view has the tier `of`, and some frames more. How many frames a pipeline takes depends on the
    /// device: a fast one draws many before its driver has made it.
    fn finish(&mut self, of: PbrTier) {
        let start = Instant::now();
        let _ = self.frame();
        while self.drawn() != of {
            assert!(start.elapsed() < Duration::from_secs(30), "never in {of:?}");
            let _ = self.frame();
        }
        for _ in 0..8 {
            let _ = self.frame();
        }
        assert_eq!(self.drawn(), of);
    }

    /// Frames until everything of the tier `High` is there.
    fn finish_high(&mut self) -> u32 {
        for frames in 1..12 {
            let _ = self.frame();
            if self.drawn() == PbrTier::High {
                return frames;
            }
        }
        panic!("never in high");
    }
}

fn metal(base_color: LinearRgba, roughness: f32) -> MaterialDesc {
    MaterialDesc {
        base_color,
        metallic: 1.0,
        roughness,
        ..MaterialDesc::default()
    }
}

/// White metal sends back all the light there is, however rough; colored metal gets more color from light that
/// goes from bump to bump, never more light than white.
#[test]
fn high_loses_no_light() {
    for adapter in adapters() {
        for roughness in [0.1, 0.4, 0.7, 1.0] {
            let mut stage = Stage::new(&adapter, 1);
            stage.environment(even(100.0));
            stage.set(tier(PbrTier::High));
            let ball = stage.ball(metal(LinearRgba::WHITE, roughness), FROM);
            let _ = stage.finish_high();
            for (normal, _, light) in seen(&stage.image(), FROM) {
                assert!(
                    near(light, DVec3::splat(100.0), 0.01),
                    "{roughness} {normal:?}: {light:?}"
                );
            }
            let gold = LinearRgba::rgb(0.9, 0.5, 0.2);
            stage.apply(|c| c.replace_material(ball, metal(gold, roughness)));
            let image = stage.image();
            for (normal, view, light) in seen(&image, FROM).iter().step_by(53) {
                let cosine = normal.dot(*view);
                let [none, all] = [0.0, 1.0].map(|f0| mirrored(cosine, f64::from(roughness), f0));
                let f0 = vector(gold);
                let once = f0 * (all - none) + DVec3::splat(none);
                let more = DVec3::ONE + f0 * (1.0 / all - 1.0);
                let expected = once * more * 100.0;
                assert!(
                    near(*light, expected, 0.03),
                    "{roughness} {normal:?}: {light:?} for {expected:?}"
                );
            }
        }
    }
}

const COAT: MaterialLayers = MaterialLayers {
    clearcoat: 1.0,
    clearcoat_roughness: 0.1,
    anisotropy: 0.0,
    anisotropy_rotation: 0.0,
    sheen_color: LinearRgba::BLACK,
    sheen_roughness: 0.5,
};
const GROOVES: MaterialLayers = MaterialLayers {
    clearcoat: 0.0,
    anisotropy: 0.8,
    ..COAT
};
const SHEEN: MaterialLayers = MaterialLayers {
    clearcoat: 0.0,
    sheen_color: LinearRgba::WHITE,
    ..COAT
};

/// Layers send back a part of the light and leave the rest to what is below: together never more than there is.
/// Lamps and the surroundings alike.
#[test]
fn layers_make_no_light() {
    for adapter in adapters() {
        for (name, layers) in [("coat", COAT), ("grooves", GROOVES), ("sheen", SHEEN)] {
            for base in [LinearRgba::WHITE, LinearRgba::BLACK] {
                let mut stage = Stage::new(&adapter, 1);
                stage.environment(even(100.0));
                stage.set(tier(PbrTier::High));
                let desc = |layers| MaterialDesc {
                    layers,
                    ..metal(base, 0.6)
                };
                let ball = stage.ball(desc(layers), FROM);
                let _ = stage.finish_high();
                let with = stage.image();
                stage.apply(|c| c.replace_material(ball, desc(MaterialLayers::default())));
                let _ = stage.finish_high();
                let without = stage.image();
                let (with, without) = (seen(&with, FROM), seen(&without, FROM));
                let mut most = 0.0f64;
                for ((normal, view, a), (_, _, b)) in with.iter().zip(&without) {
                    assert!(
                        a.max_element() <= 101.0,
                        "{name} {normal:?}: {a:?}, {b:?} without"
                    );
                    most = most.max((*a - *b).x);
                    if name == "coat" && base == LinearRgba::BLACK {
                        // Black metal still mirrors at its rim.
                        let coat = mirrored(normal.dot(*view), 0.1, 0.04);
                        let expected = DVec3::splat(coat * 100.0) + *b * (1.0 - coat);
                        assert!(near(*a, expected, 0.05), "{normal:?}: {a:?}, {expected:?}");
                    }
                }
                if stage.draws && base == LinearRgba::BLACK && name != "grooves" {
                    assert!(most > 3.0, "{name}: {most}");
                }
            }
        }
    }
}

/// The tiers below know nothing of layers, and `High` without surroundings is `Medium`.
#[test]
fn layers_need_the_high_tier() {
    for adapter in adapters() {
        let mut pictures = Vec::new();
        for of in [PbrTier::Low, PbrTier::Medium, PbrTier::High] {
            let mut stage = Stage::new(&adapter, 1);
            stage.set(tier(of));
            stage.environment(Environment {
                surroundings: Surroundings::None,
                ..even(100.0)
            });
            let plain = metal(gray(0.5), 0.4);
            let ball = stage.ball(plain, FROM);
            stage.finish(of.min(PbrTier::Medium));
            let without = stage.image();
            let layers = SHEEN;
            stage.apply(|c| c.replace_material(ball, MaterialDesc { layers, ..plain }));
            stage.finish(of.min(PbrTier::Medium));
            let with = stage.image();
            // The shader with maps makes a surface rougher where its normals turn fast, at the rim.
            let (a, b) = (seen(&with, FROM), seen(&without, FROM));
            for ((normal, view, a), (_, _, b)) in a.iter().zip(&b) {
                let rim = normal.dot(*view) < 0.6;
                assert!(rim || near(*a, *b, 0.01), "{of:?}: {a:?}, {b:?}");
            }
            pictures.push(without);
        }
        assert!(pictures[1] == pictures[2]);
    }
}

/// `High` is drawn as `Medium` until its pipelines are there, one in a frame, and is the same for every number of
/// workers and after a lost device. Layers go in and out of a material while it is drawn.
#[test]
fn high_comes_without_a_stop() {
    for adapter in adapters() {
        let mut pictures = Vec::new();
        for (workers, lost) in [(1, false), (4, false), (1, true)] {
            let mut stage = Stage::new(&adapter, workers);
            stage.environment(colorful_surroundings());
            let plain = metal(gray(0.7), 0.5);
            let ball = stage.ball(plain, FROM);
            let cut = MaterialDesc {
                alpha: AlphaMode::Mask { cutoff: 0.5 },
                ..plain
            };
            stage.apply(|c| {
                let mesh = c.add_mesh(MeshData::sphere(0.3, 24, 16).unwrap());
                let of = c.add_material(cut);
                let place = LargeTransform::from_translation(DVec3::new(0.0, 0.9, 1.0));
                let _ = c.spawn_mesh(MeshInstance::new(mesh, of, place));
            });
            let medium = stage.image();
            stage.set(tier(PbrTier::High));
            // The ball and the one with holes: a frame for each.
            assert_eq!(stage.finish_high(), 2);
            assert!(!stage.draws || stage.image() != medium);
            let layers = MaterialLayers {
                anisotropy_rotation: 0.7,
                anisotropy: 0.7,
                ..COAT
            };
            stage.apply(|c| c.replace_material(ball, MaterialDesc { layers, ..plain }));
            let _ = stage.finish_high();
            if lost {
                stage.renderer.simulate_device_loss();
                let lost = stage.renderer.render(&stage.pool, &stage.input);
                assert!(lost.unwrap_err().is_device_lost());
                stage.renderer.recover(&adapter).unwrap();
                let _ = stage.finish_high();
            }
            let layered = stage.image();
            pictures.push(layered.clone());
            // Other numbers of the same layers need no pipeline.
            let coat = MaterialLayers {
                anisotropy: f32::NAN,
                ..layers
            };
            stage.apply(|c| {
                c.replace_material(
                    ball,
                    MaterialDesc {
                        layers: coat,
                        ..plain
                    },
                )
            });
            let _ = stage.frame();
            assert_eq!(stage.drawn(), PbrTier::High);
            assert!(!stage.draws || stage.image() != layered);
            stage.set(tier(PbrTier::Medium));
            stage.apply(|c| c.replace_material(ball, plain));
            assert!(stage.image() == medium);
        }
        assert!(pictures.windows(2).all(|pair| pair[0] == pair[1]));
    }
}

fn colorful_surroundings() -> Environment {
    Environment {
        sky: colorful(),
        surroundings: Surroundings::Sky,
        ..Environment::default()
    }
}

/// Nothing hides the sky from a flat floor, however far one sees and whatever the projection: its depths are as
/// exact in the passes of the occlusion as these need them.
#[test]
fn a_flat_floor_hides_nothing_from_itself() {
    let perspective = |near| Projection::Perspective { fov_y: 0.8, near };
    let parallel = Projection::Orthographic {
        height: 40.0,
        near: 0.1,
        far: 10_000.0,
    };
    for adapter in adapters() {
        for (projection, height, down) in [
            (perspective(0.1), 2.0, 0.3),
            (perspective(0.01), 40.0, 0.2),
            (perspective(0.1), 1000.0, 0.2),
            (parallel, 100.0, 0.5),
        ] {
            let images =
                [AmbientOcclusionQuality::Off, AmbientOcclusionQuality::High].map(|quality| {
                    let mut stage = Stage::new(&adapter, 1);
                    stage.set(|settings| {
                        settings.set(AmbientOcclusionSettings {
                            quality,
                            // Some pixels wide everywhere.
                            radius: (height as f32 * 0.25).min(100.0),
                            ..AmbientOcclusionSettings::default()
                        });
                    });
                    stage.environment(even(100.0));
                    let camera = Camera {
                        projection,
                        ..stage.camera(DVec3::Y * height, Quat::from_rotation_x(-down))
                    };
                    stage.apply(|c| {
                        let mesh = c.add_mesh(MeshData::cube(1.0).unwrap());
                        let material = c.add_material(MaterialDesc {
                            roughness: 1.0,
                            ..MaterialDesc::default()
                        });
                        let size = Vec3::new(1e6, 1.0, 1e6);
                        let place = LargeTransform::new(DVec3::Y * -0.5, Quat::IDENTITY, size);
                        let _ = c.spawn_mesh(MeshInstance::new(mesh, material, place));
                        let _ = c.spawn_camera(camera);
                    });
                    stage.image()
                });
            let [without, with] = &images;
            let (mut least, mut seen) = (1.0f64, 0);
            for y in 0..if with.is_empty() { 0 } else { SIZE } {
                // Not the horizon, where a pixel is wider than what is looked at.
                let below = f64::from(y) / f64::from(SIZE) - 0.5;
                if matches!(projection, Projection::Perspective { .. })
                    && below * 0.8 < 0.05 - f64::from(down)
                {
                    continue;
                }
                for x in 0..SIZE {
                    let at = (y * SIZE + x) as usize;
                    least = least.min(with[at].y / without[at].y);
                    seen += 1;
                }
            }
            if !with.is_empty() {
                println!("{projection:?}: {least} of {seen}");
                assert!(
                    seen > SIZE * SIZE / 2 && least > 0.94,
                    "{projection:?}: {least}"
                );
            }
        }
    }
}
