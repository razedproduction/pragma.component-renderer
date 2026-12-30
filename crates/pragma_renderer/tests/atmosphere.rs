//! The air of a planet (DECISIONS.md #177), what it does to things far away (#178), and the light around that
//! follows a sun that moves (#179). Against formulas and light that is followed here through the same air one
//! path at a time, in 64 bits, which has nothing in common with the tables of the shaders. On every GPU
//! adapter there is; what needs no picture also on the null backend.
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

#[path = "../../pragma_renderer_core/tests/support/gpu.rs"]
mod gpu;

use pragma_renderer::core::{
    Criticality, FrameInput, FrameReport, InitContext, LargeTransform, LinearRgba, MaterialDesc,
    MeshData, PrepareContext, RenderError, RenderFeature, RenderGraphBuilder, RenderSettings,
    RenderTarget, RenderWarning, Renderer, RendererDescriptor, SceneCommands, SurfaceDesc,
    SurfaceId, Tonemapping, ViewDesc, ViewIndex,
};
use pragma_renderer::d3::{
    Atmosphere, Background, Camera, CameraId, DirectionalLight, Environment, Exposure, Light,
    LightId, MeshInstance, Projection, Scene3d, Scene3dCommands, Surroundings,
    SurroundingsSettings,
};
use pragma_renderer::pragma_math::{DVec3, Quat, Vec3};
use pragma_renderer::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer::pragma_rhi::{self as rhi, Adapter, Backend, Instance, InstanceDescriptor};

const SIZE: u32 = 128;
const FOV: f32 = 1.2;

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

/// A camera, a sun, and what a test puts there.
struct Stage {
    renderer: Renderer,
    pool: ThreadPool,
    input: FrameInput,
    draws: bool,
    fails: Arc<AtomicBool>,
    camera: (CameraId, Camera),
    sun: LightId,
}

impl Stage {
    fn new(adapter: &Adapter, workers: usize, position: DVec3, rotation: Quat) -> Self {
        let pool = ThreadPool::new(PoolConfig::default().with_workers(workers)).unwrap();
        let fails = Arc::new(AtomicBool::new(false));
        let mut renderer = Renderer::new(
            adapter,
            &RendererDescriptor::default(),
            vec![Box::new(Scene3d::new()), Box::new(Fails(fails.clone()))],
        )
        .unwrap();
        let surface: SurfaceId = renderer
            .add_offscreen_surface(&SurfaceDesc {
                width: SIZE,
                height: SIZE,
                ..SurfaceDesc::default()
            })
            .unwrap();
        let camera = Camera {
            position,
            rotation,
            projection: Projection::Perspective {
                fov_y: FOV,
                near: 0.1,
            },
            exposure: Exposure::Linear(1.0 / 1024.0),
            tonemapping: Tonemapping::None,
            background: Background::Sky,
            ..Camera::new(RenderTarget::Surface(surface))
        };
        let mut commands = renderer.commands();
        let id = commands.spawn_camera(camera);
        let sun = commands.spawn_light(Light::Directional(sun(0.8, 0.0)));
        renderer.apply(commands).unwrap();
        Self {
            renderer,
            pool,
            input: FrameInput::fixed(0, 1.0 / 60.0),
            draws: adapter.info().backend != Backend::Null,
            fails,
            camera: (id, camera),
            sun,
        }
    }

    fn apply<T>(&mut self, fill: impl FnOnce(&mut SceneCommands) -> T) -> T {
        let mut commands = self.renderer.commands();
        let out = fill(&mut commands);
        self.renderer.apply(commands).unwrap();
        out
    }

    fn air(&mut self, air: Atmosphere, surroundings: Surroundings, ground: LinearRgba) {
        self.apply(|c| {
            c.set_environment(Environment {
                atmosphere: Some(air),
                surroundings,
                ground: Some(ground),
                ..Environment::default()
            });
        });
    }

    fn sun(&mut self, light: DirectionalLight) {
        let id = self.sun;
        self.apply(|c| c.update_light(id, Light::Directional(light)));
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

    /// The direction through the middle of a pixel.
    fn ray(&self, x: u32, y: u32) -> DVec3 {
        let extent = f64::from(FOV * 0.5).tan();
        let at = |p: u32| (f64::from(p) + 0.5) / f64::from(SIZE) * 2.0 - 1.0;
        let d = DVec3::new(at(x) * extent, -at(y) * extent, -1.0);
        (self.camera.1.rotation.as_dquat() * d).normalize_or_zero()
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

/// The sun at a height and a turn, in radians.
fn sun(height: f32, turn: f32) -> DirectionalLight {
    let flat = height.cos();
    DirectionalLight {
        direction: -Vec3::new(flat * turn.sin(), height.sin(), -flat * turn.cos()),
        illuminance: Atmosphere::SUN,
        ..DirectionalLight::default()
    }
}

fn vector(color: LinearRgba) -> DVec3 {
    DVec3::new(f64::from(color.r), f64::from(color.g), f64::from(color.b))
}

fn exp(v: DVec3) -> DVec3 {
    DVec3::new(v.x.exp(), v.y.exp(), v.z.exp())
}

/// The same air in 64 bits, with points in space instead of heights and cosines. The middle of the planet is
/// the origin.
struct Truth(Atmosphere);

impl Truth {
    fn radius(&self) -> f64 {
        f64::from(self.0.planet_radius)
    }

    fn top(&self) -> f64 {
        self.radius() + f64::from(self.0.thickness)
    }

    /// What the molecules and the dust scatter, and all that is lost, for each metre.
    fn at(&self, point: DVec3) -> (DVec3, f64, DVec3) {
        let height = (point.length() - self.radius()).max(0.0);
        let air = &self.0;
        let molecules = vector(air.rayleigh) * (-height / f64::from(air.rayleigh_height)).exp();
        let dust = (-height / f64::from(air.mie_height)).exp();
        let ozone = vector(air.ozone) * (1.0 - (height - 25_000.0).abs() / 15_000.0).max(0.0);
        let mie = f64::from(air.mie) * dust;
        let lost = molecules + DVec3::splat(mie + f64::from(air.mie_absorption) * dust) + ozone;
        (molecules, mie, lost)
    }

    /// How far it is to a sphere from the inside, or from the outside to its near side.
    fn meets(from: DVec3, along: DVec3, radius: f64) -> Option<f64> {
        let b = from.dot(along);
        let root = b * b - from.dot(from) + radius * radius;
        if root < 0.0 {
            return None;
        }
        let near = -b - root.sqrt();
        let far = -b + root.sqrt();
        if from.length() > radius {
            (near > 0.0).then_some(near)
        } else {
            Some(far)
        }
    }

    /// What is left of the light of a far sun, a point.
    fn through(&self, from: DVec3, to_sun: DVec3, steps: u32) -> DVec3 {
        if Self::meets(from, to_sun, self.radius()).is_some() {
            return DVec3::ZERO;
        }
        let way = Self::meets(from, to_sun, self.top()).unwrap();
        let mut depth = DVec3::ZERO;
        let mut before = 0.0;
        for step in 1..=steps {
            let part = f64::from(step) / f64::from(steps);
            let to = way * part * part;
            depth += self.at(from + to_sun * ((before + to) * 0.5)).2 * (to - before);
            before = to;
        }
        exp(-depth)
    }

    fn dust(&self, cosine: f64) -> f64 {
        let g = f64::from(self.0.mie_anisotropy);
        3.0 / (8.0 * PI) * (1.0 - g * g) * (1.0 + cosine * cosine)
            / ((2.0 + g * g) * (1.0 + g * g - 2.0 * g * cosine).powf(1.5))
    }

    /// What is scattered once towards `from` on the first `far` metres, as a part of what the sun gives.
    fn once(&self, from: DVec3, along: DVec3, to_sun: DVec3, far: f64) -> DVec3 {
        const STEPS: u32 = 400;
        let cosine = along.dot(to_sun);
        let (mut depth, mut light, mut before) = (DVec3::ZERO, DVec3::ZERO, 0.0);
        for step in 1..=STEPS {
            let part = f64::from(step) / f64::from(STEPS);
            let to = far * part * part;
            let point = from + along * ((before + to) * 0.5);
            let (molecules, mie, lost) = self.at(point);
            let each = to - before;
            let scattered = molecules * (3.0 / (16.0 * PI) * (1.0 + cosine * cosine))
                + DVec3::splat(mie * self.dust(cosine));
            let left = exp(-(depth + lost * (each * 0.5)));
            light += scattered * left * self.through(point, to_sun, 40) * each;
            depth += lost * each;
            before = to;
        }
        light
    }

    /// All light from a direction, as a part of what the sun gives: paths from the camera backwards, that go on
    /// where a random number says. For one color.
    fn followed(
        &self,
        color: usize,
        (from, along, to_sun): (DVec3, DVec3, DVec3),
        ground: f64,
        paths: u32,
        random: &mut Random,
    ) -> f64 {
        let densest = self.at(DVec3::X * self.radius()).2.to_array()[color]
            + [self.0.ozone.r, self.0.ozone.g, self.0.ozone.b].map(f64::from)[color];
        let mut sum = 0.0;
        for _ in 0..paths {
            let (mut point, mut along, mut weight) = (from, along, 1.0);
            'path: for _ in 0..200 {
                let hits = Self::meets(point, along, self.radius());
                let end = hits.or_else(|| Self::meets(point, along, self.top()));
                let Some(end) = end else { break };
                let mut way = 0.0;
                loop {
                    way -= (1.0 - random.next()).ln() / densest;
                    if way >= end {
                        if hits.is_none() {
                            break 'path;
                        }
                        // The ground, and up again as from a wall.
                        point = (point + along * end).normalize_or_zero() * (self.radius() + 0.5);
                        let normal = point.normalize_or_zero();
                        weight *= ground;
                        let light = self.through(point, to_sun, 40).to_array()[color];
                        sum += weight * light * normal.dot(to_sun).max(0.0) / PI;
                        along = (normal + random.direction()).normalize_or(normal);
                        break;
                    }
                    let there = point + along * way;
                    let (molecules, mie, lost) = self.at(there);
                    let lost = lost.to_array()[color];
                    if random.next() * densest > lost {
                        continue;
                    }
                    point = there;
                    let scatters = molecules.to_array()[color] + mie;
                    weight *= scatters / lost;
                    let molecule = molecules.to_array()[color] / scatters;
                    let phase = |cosine: f64| {
                        molecule * 3.0 / (16.0 * PI) * (1.0 + cosine * cosine)
                            + (1.0 - molecule) * self.dust(cosine)
                    };
                    let light = self.through(point, to_sun, 40).to_array()[color];
                    sum += weight * light * phase(along.dot(to_sun));
                    // Forwards as often as Henyey and Greenstein say, or anywhere.
                    let g = f64::from(self.0.mie_anisotropy);
                    let forwards = |cosine: f64| {
                        (1.0 - g * g) / (4.0 * PI * (1.0 + g * g - 2.0 * g * cosine).powf(1.5))
                    };
                    let next = if random.next() < 0.5 {
                        random.direction()
                    } else {
                        let u = (1.0 - g * g) / (1.0 - g + 2.0 * g * random.next());
                        let cosine = (1.0 + g * g - u * u) / (2.0 * g);
                        let side = along.cross(random.direction()).normalize_or_zero();
                        along * cosine + side * (1.0 - cosine * cosine).max(0.0).sqrt()
                    };
                    let cosine = along.dot(next).clamp(-1.0, 1.0);
                    weight *= phase(cosine) / (0.5 / (4.0 * PI) + 0.5 * forwards(cosine));
                    along = next.normalize_or_zero();
                    break;
                }
                // The faint ones end early, the others for them too.
                if weight < 0.2 {
                    if random.next() > weight * 2.0 {
                        break;
                    }
                    weight = 0.5;
                }
            }
        }
        sum / f64::from(paths)
    }
}

/// The same numbers in every run.
struct Random(u64);

impl Random {
    fn next(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 12) as f64 / (1u64 << 52) as f64
    }

    fn direction(&mut self) -> DVec3 {
        let y = self.next() * 2.0 - 1.0;
        let angle = self.next() * 2.0 * PI;
        let out = (1.0 - y * y).sqrt();
        DVec3::new(out * angle.cos(), y, out * angle.sin())
    }
}

fn near(a: DVec3, b: DVec3, part: f64) -> bool {
    (a - b).abs().max_element() <= part * b.max_element()
}

/// Straight down the light goes through as much air as the areas under three curves say, and at a slant through
/// what the way to it is made of. Under the horizon there is none.
#[test]
fn light_of_the_sun() {
    let air = Atmosphere::default();
    let truth = Truth(air);
    // 8 km and 1.2 km of air as at the sea, and a triangle of ozone 30 km wide.
    let depth = [(5.802, 0.650), (13.558, 1.881), (33.1, 0.085)]
        .map(|(molecules, ozone)| molecules * 8.0e-3 + 4.436 * 1.2e-3 + ozone * 15.0e-3);
    let expected = DVec3::from_array(depth.map(|depth: f64| 128_000.0 * (-depth).exp()));
    let straight = DirectionalLight {
        direction: Vec3::NEG_Y,
        ..sun(0.0, 0.0)
    };
    let found = vector(air.sunlight(&straight, 0.0));
    assert!(
        near(found, expected, 0.003),
        "{found:?} is not {expected:?}"
    );
    for height in [0.0f32, 1_500.0, 12_000.0, 40_000.0] {
        for angle in [1.2f32, 0.5, 0.2, 0.05, 0.02] {
            let from = DVec3::Y * (truth.radius() + f64::from(height.max(1.0)));
            let to_sun = -sun(angle, 0.3).direction.as_dvec3();
            let expected = truth.through(from, to_sun, 4000) * 128_000.0;
            let found = vector(air.sunlight(&sun(angle, 0.3), height));
            assert!(
                near(found, expected, 0.01),
                "{height} {angle}: {found:?} is not {expected:?}"
            );
        }
    }
    assert_eq!(vector(air.sunlight(&sun(-0.02, 0.0), 0.0)), DVec3::ZERO);
    // From 10 km it has not set.
    assert!(air.sunlight(&sun(-0.02, 0.0), 10_000.0).r > 10_000.0);
}

/// In air so thin that light is scattered once, every pixel of the sky has the integral over its way.
#[test]
fn a_thin_sky() {
    let whole = Atmosphere::default();
    let air = Atmosphere {
        rayleigh: whole.rayleigh.scaled(0.02),
        ozone: whole.ozone.scaled(0.02),
        mie: whole.mie * 0.02,
        mie_absorption: whole.mie_absorption * 0.02,
        night: LinearRgba::BLACK,
        sun_size: 0.0,
        ..whole
    };
    let truth = Truth(air);
    for adapter in gpu::gpu_adapters() {
        for (height, angle, up) in [
            (200.0, 0.7f32, 0.3f32),
            (3_000.0, 0.1, 0.1),
            (200.0, 0.3, 1.2),
        ] {
            let light = sun(angle, 0.4);
            let to_sun = -light.direction.as_dvec3();
            let mut stage = Stage::new(
                &adapter,
                1,
                DVec3::new(0.0, height, 0.0),
                Quat::from_rotation_x(up),
            );
            stage.air(air, Surroundings::None, LinearRgba::BLACK);
            stage.sun(light);
            let image = stage.image();
            let from = DVec3::Y * (truth.radius() + height);
            for y in (3..SIZE).step_by(11) {
                for x in (5..SIZE).step_by(13) {
                    let along = stage.ray(x, y);
                    // Not in the texel that has both the sky and the ground.
                    if along.y < 0.01 {
                        continue;
                    }
                    let end = Truth::meets(from, along, truth.top()).unwrap();
                    let expected = truth.once(from, along, to_sun, end) * 128_000.0;
                    let found = image[(y * SIZE + x) as usize];
                    assert!(
                        near(found, expected, 0.04),
                        "{height} {angle} {along:?}: {found:?} is not {expected:?}"
                    );
                }
            }
        }
    }
}

/// The sky of the Earth, with all light that is scattered any number of times and by the ground, against paths
/// that are followed one by one. The tables take all after the first time as even: they are allowed 12%.
#[test]
fn a_sky_of_many_paths() {
    let air = Atmosphere {
        sun_size: 0.0,
        ..Atmosphere::default()
    };
    let truth = Truth(air);
    let mut random = Random(0x2545_f491_4f6c_dd1d);
    let height = 300.0;
    for adapter in gpu::gpu_adapters() {
        for (angle, turn) in [(0.9f32, 2.4f32), (0.15, 1.5)] {
            let light = sun(angle, turn);
            let to_sun = -light.direction.as_dvec3();
            let place = DVec3::new(0.0, height, 0.0);
            let mut stage = Stage::new(&adapter, 1, place, Quat::from_rotation_x(0.55));
            stage.air(air, Surroundings::None, LinearRgba::rgb(0.3, 0.3, 0.3));
            stage.sun(light);
            let image = stage.image();
            for (x, y) in [(20, 12), (64, 80)] {
                let along = stage.ray(x, y);
                let from = DVec3::Y * (truth.radius() + height);
                let ways = (from, along, to_sun);
                let found = image[(y * SIZE + x) as usize];
                for color in [1, 2] {
                    let expected = truth.followed(color, ways, 0.3, 6000, &mut random) * 128_000.0;
                    let part = found.to_array()[color] / expected;
                    println!("{angle} {along:?}, color {color}: {found:?} of {expected:?}: {part}");
                    assert!((part - 1.0).abs() < 0.12);
                }
            }
        }
    }
}

/// A black thing far away has the light that the air before it sends, and a bright one what is left of its
/// own.
#[test]
fn air_before_things() {
    let whole = Atmosphere::default();
    let air = Atmosphere {
        // Dust that is seen, and little that is scattered twice.
        rayleigh: whole.rayleigh.scaled(0.2),
        mie: whole.mie * 2.0,
        sun_size: 0.0,
        night: LinearRgba::BLACK,
        ..whole
    };
    let truth = Truth(air);
    for adapter in gpu::gpu_adapters() {
        for (height, far, nits) in [
            (100.0, 2_000.0, 0.0f32),
            (100.0, 15_000.0, 0.0),
            (1_800.0, 15_000.0, 0.0),
            (100.0, 15_000.0, 20_000.0),
        ] {
            let light = sun(0.8, 0.9);
            let to_sun = -light.direction.as_dvec3();
            let mut stage = Stage::new(&adapter, 1, DVec3::new(0.0, height, 0.0), Quat::IDENTITY);
            stage.air(air, Surroundings::None, LinearRgba::BLACK);
            stage.sun(light);
            stage.apply(|c| {
                let mesh = c.add_mesh(MeshData::cuboid(Vec3::ONE).unwrap());
                let material = c.add_material(MaterialDesc {
                    base_color: LinearRgba::BLACK,
                    emissive: LinearRgba::rgb(nits, nits, nits),
                    roughness: 1.0,
                    ..MaterialDesc::default()
                });
                let wide = 0.2 * far as f32;
                let place = LargeTransform::new(
                    DVec3::new(0.0, height, -far - 5.0),
                    Quat::IDENTITY,
                    Vec3::new(wide, wide, 10.0),
                );
                let _ = c.spawn_mesh(MeshInstance::new(mesh, material, place));
            });
            let image = stage.image();
            let (x, y) = (SIZE / 2, SIZE / 2);
            let along = stage.ray(x, y);
            let from = DVec3::Y * (truth.radius() + height);
            let way = far / -along.z;
            let sent = truth.once(from, along, to_sun, way) * 128_000.0;
            let mut depth = DVec3::ZERO;
            for step in 0..100 {
                let at = (f64::from(step) + 0.5) / 100.0 * way;
                depth += truth.at(from + along * at).2 * (way / 100.0);
            }
            let expected = sent + exp(-depth) * f64::from(nits);
            let found = image[(y * SIZE + x) as usize];
            println!("{height} {far} {nits}: {found:?} of {expected:?}");
            // What is scattered twice, the face that mirrors a little, and more only.
            let more = found - expected;
            assert!(
                more.min_element() > -0.03 * expected.max_element(),
                "{found:?} {expected:?}"
            );
            assert!(
                more.max_element() < 0.25 * sent.max_element(),
                "{found:?} {expected:?}"
            );
        }
    }
}

/// Tables are made when what they are made of changes, the light around as well, and a program without an
/// atmosphere has nothing of it. A number that makes no sense is refused, and the scene has the sky of before.
#[test]
fn made_when_needed() {
    for adapter in adapters() {
        let mut stage = Stage::new(&adapter, 1, DVec3::new(0.0, 2.0, 0.0), Quat::IDENTITY);
        let without = stage.frame().counters.passes;
        let plain = stage.image();
        let ground = LinearRgba::rgb(0.2, 0.2, 0.2);
        stage.air(Atmosphere::default(), Surroundings::None, ground);
        assert_eq!(stage.frame().counters.passes, without + 1);
        assert_eq!(stage.frame().counters.passes, without);
        let first = stage.image();
        assert!(!stage.draws || first != plain);
        stage.sun(sun(0.5, 0.0));
        assert_eq!(stage.frame().counters.passes, without + 1);
        assert_eq!(stage.frame().counters.passes, without);
        // A step to the side, and a small one up.
        let (id, mut camera) = stage.camera;
        camera.position = DVec3::new(300.0, 2.005, -40.0);
        stage.apply(|c| c.update_camera(id, camera));
        assert_eq!(stage.frame().counters.passes, without);
        // As new after a lost device.
        stage.sun(sun(0.8, 0.0));
        camera.position = DVec3::new(0.0, 2.0, 0.0);
        stage.apply(|c| c.update_camera(id, camera));
        stage.renderer.simulate_device_loss();
        let lost = stage.renderer.render(&stage.pool, &stage.input);
        assert!(lost.unwrap_err().is_device_lost());
        stage.renderer.recover(&adapter).unwrap();
        assert_eq!(stage.frame().counters.passes, without + 1);
        assert!(stage.image() == first);
        for wrong in [
            Atmosphere {
                planet_radius: f32::NAN,
                ..Atmosphere::default()
            },
            Atmosphere {
                mie: -1.0,
                ..Atmosphere::default()
            },
            Atmosphere {
                mie_anisotropy: 1.0,
                ..Atmosphere::default()
            },
        ] {
            stage.air(wrong, Surroundings::None, ground);
            let report = stage.renderer.render(&stage.pool, &stage.input).unwrap();
            stage.input = stage.input.next(1.0 / 60.0);
            assert_eq!(report.warnings.len(), 1);
            assert!(matches!(
                report.warnings[0],
                RenderWarning::ContentSkipped {
                    kind: "atmosphere",
                    ..
                }
            ));
            assert_eq!(report.counters.passes, without);
        }
        stage.apply(|c| c.set_environment(Environment::default()));
        assert!(stage.image() == plain);
    }
}

/// Metal and white balls before the sky, in the light around.
fn mirrors(adapter: &Adapter, workers: usize, frames: u32) -> Stage {
    let mut stage = Stage::new(adapter, workers, DVec3::new(0.0, 2.0, 0.0), Quat::IDENTITY);
    stage.air(
        Atmosphere::default(),
        Surroundings::Sky,
        LinearRgba::rgb(0.2, 0.2, 0.2),
    );
    let mut settings = RenderSettings::default();
    settings.set(SurroundingsSettings {
        size: 32,
        blend_frames: frames,
        ..SurroundingsSettings::default()
    });
    stage.renderer.apply_settings(settings).unwrap();
    stage.apply(|c| {
        let mesh = c.add_mesh(MeshData::sphere(1.0, 32, 24).unwrap());
        for (x, metallic, roughness) in [(-1.1, 1.0, 0.1), (1.1, 0.0, 1.0)] {
            let material = c.add_material(MaterialDesc {
                metallic,
                roughness,
                ..MaterialDesc::default()
            });
            let place = LargeTransform::from_translation(DVec3::new(x, 2.0, -4.0));
            let _ = c.spawn_mesh(MeshInstance::new(mesh, material, place));
        }
    });
    stage
}

fn distance(a: &[DVec3], b: &[DVec3]) -> f64 {
    let far = |(a, b): (&DVec3, &DVec3)| (*a - *b).abs().max_element() / b.max_element().max(1.0);
    a.iter().zip(b).map(far).fold(0.0, f64::max)
}

/// The light around follows a sun that moves a little in every frame, and has caught up soon after it stands.
/// A jump is there in the same frame, as is everything without blending.
#[test]
fn a_sun_that_moves() {
    for adapter in adapters() {
        let mut found = Vec::new();
        for (workers, trouble) in [(1, 0), (3, 0), (1, 1), (1, 2)] {
            let mut stage = mirrors(&adapter, workers, 16);
            stage.sun(sun(0.6, 0.0));
            let _ = stage.image();
            let still = stage.frame().counters.passes;
            let mut busy = 0;
            for step in 1..=40u16 {
                stage.sun(sun(0.6 - f32::from(step) * 0.001, 0.0));
                if step == 20 && trouble == 1 {
                    stage.fails.store(true, Ordering::Relaxed);
                    assert!(stage.renderer.render(&stage.pool, &stage.input).is_err());
                    stage.fails.store(false, Ordering::Relaxed);
                }
                if step == 20 && trouble == 2 {
                    stage.renderer.simulate_device_loss();
                    let lost = stage.renderer.render(&stage.pool, &stage.input);
                    assert!(lost.unwrap_err().is_device_lost());
                    stage.renderer.recover(&adapter).unwrap();
                }
                busy += stage.frame().counters.passes - still;
            }
            // The sky and a part of the light around, in one pass for each frame.
            assert_eq!(busy, 40);
            let mut late = 0;
            while stage.frame().counters.passes > still {
                late += 1;
                assert!(late < 90);
            }
            for _ in 0..60 {
                assert_eq!(stage.frame().counters.passes, still);
            }
            let end = stage.image();
            let mut anew = mirrors(&adapter, 1, 16);
            anew.sun(sun(0.56, 0.0));
            assert!(end == anew.image(), "{}", distance(&end, &anew.image()));
            // The evening at once.
            stage.sun(sun(0.1, 0.0));
            let jumped = stage.image();
            anew.sun(sun(0.1, 0.0));
            assert!(jumped == anew.image());
            assert_eq!(stage.frame().counters.passes, still);
            found.push(jumped);
        }
        assert!(found.windows(2).all(|pair| pair[0] == pair[1]));
        // Without blending every frame has its own light.
        let mut stage = mirrors(&adapter, 1, 0);
        for step in 0..3u16 {
            let light = sun(0.6 - f32::from(step) * 0.001, 0.0);
            stage.sun(light);
            let now = stage.image();
            let mut anew = mirrors(&adapter, 1, 16);
            anew.sun(light);
            assert!(now == anew.image());
        }
    }
}

/// While the light around follows the sun it goes from what was to what is without a step that is seen, and is
/// never far behind: against a scene in which it is made anew in every frame.
#[test]
fn no_steps_while_it_moves() {
    for adapter in gpu::gpu_adapters() {
        let mut stage = mirrors(&adapter, 1, 16);
        let mut exact = mirrors(&adapter, 1, 0);
        let mut before = vec![DVec3::ZERO; (SIZE * SIZE) as usize];
        let (mut most, mut step_most) = (0.0f64, 0.0f64);
        for step in 0..60u16 {
            // Behind the camera, and lower by a tenth of a degree in each frame.
            let light = sun(0.6 - f32::from(step) * 0.002, 2.6);
            stage.sun(light);
            exact.sun(light);
            let (now, right) = (stage.image(), exact.image());
            for ((now, right), before) in now.iter().zip(right).zip(&mut before) {
                let behind = (*now - right) / right.max(DVec3::splat(1.0));
                most = most.max(behind.abs().max_element());
                step_most = step_most.max((behind - *before).abs().max_element());
                *before = behind;
            }
        }
        println!("behind {most}, in one frame {step_most}");
        assert!(most < 0.08 && step_most < 0.01);
        assert!(most > 0.0);
    }
}
