//! The night sky (DECISIONS.md #192 to #196): stars, a Milky Way and a moon in their places and with their light, and the
//! Moon that takes over from the Sun. On every GPU adapter there is; what needs no picture also on the null
//! backend.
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

#[path = "../../pragma_renderer_core/tests/support/gpu.rs"]
mod gpu;

use pragma_renderer::core::{
    AntiAliasing, FrameInput, FrameRecorder, FrameReport, ImageData, ImageFormat, LargeTransform,
    LinearRgba, MaterialDesc, MeshData, RenderTarget, RenderWarning, Renderer, RendererDescriptor,
    ReplayEvent, SceneCommands, SurfaceDesc, SurfaceId, TextureId, Tonemapping, ViewIndex,
};
use pragma_renderer::d3::{
    Atmosphere, Background, Camera, CameraId, DirectionalLight, Environment, Exposure, Heavens,
    Light, LightId, MeshInstance, MilkyWay, Moon, NightSky, Projection, Scene3d, Scene3dCommands,
    SkyPlace, SkyTime, Star, StarCatalogue, Stars, Surroundings, SurroundingsImage,
};
use pragma_renderer::pragma_math::{DVec3, Quat, Vec2, Vec3};
use pragma_renderer::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer::pragma_rhi::{self as rhi, Adapter, Backend, Instance, InstanceDescriptor};

const SIZE: u32 = 128;

fn adapters() -> Vec<Adapter> {
    let mut adapters = gpu::gpu_adapters();
    adapters.extend(Instance::new(&InstanceDescriptor::null()).adapters());
    adapters
}

/// A camera, a sun, and what a test puts there.
struct Stage {
    renderer: Renderer,
    pool: ThreadPool,
    input: FrameInput,
    draws: bool,
    fov: f32,
    surface: SurfaceId,
    camera: (CameraId, Camera),
    sun: LightId,
}

impl Stage {
    fn new(adapter: &Adapter, workers: usize, rotation: Quat, fov: f32) -> Self {
        let pool = ThreadPool::new(PoolConfig::default().with_workers(workers)).unwrap();
        let mut renderer = Renderer::new(
            adapter,
            &RendererDescriptor::default(),
            vec![
                Box::new(Scene3d::new()),
                Box::new(pragma_renderer::post::Smooth::new()),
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
        let camera = Camera {
            position: DVec3::new(0.0, 2.0, 0.0),
            rotation,
            projection: Projection::Perspective {
                fov_y: fov,
                near: 0.1,
            },
            exposure: Exposure::Linear(256.0),
            tonemapping: Tonemapping::None,
            background: Background::Sky,
            anti_aliasing: Some(AntiAliasing::Off),
            ..Camera::new(RenderTarget::Surface(surface))
        };
        let mut commands = renderer.commands();
        let id = commands.spawn_camera(camera);
        let sun = commands.spawn_light(Light::Directional(sun(Vec3::NEG_Y)));
        renderer.apply(commands).unwrap();
        Self {
            renderer,
            pool,
            input: FrameInput::fixed(0, 1.0 / 60.0),
            draws: adapter.info().backend != Backend::Null,
            fov,
            surface,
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

    fn environment(&mut self, environment: Environment) {
        self.apply(|c| c.set_environment(environment));
    }

    fn change(&mut self, change: impl FnOnce(&mut Camera)) {
        let (id, mut camera) = self.camera;
        change(&mut camera);
        self.camera.1 = camera;
        self.apply(|c| c.update_camera(id, camera));
    }

    fn sun_at(&mut self, direction: Vec3) {
        let id = self.sun;
        self.apply(|c| c.update_light(id, Light::Directional(sun(direction))));
    }

    fn frame(&mut self) -> FrameReport {
        let report = self.renderer.render(&self.pool, &self.input).unwrap();
        self.input = self.input.next(1.0 / 60.0);
        assert!(report.quarantined.is_empty(), "{:?}", report.quarantined);
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
        report
    }

    /// Those of a scene that stands still, for the second frame at least.
    fn passes(&mut self) -> u32 {
        let _ = (self.frame(), self.frame());
        self.frame().counters.passes
    }

    /// The light of the next frame, in nits; black where nothing is drawn.
    fn image(&mut self) -> Vec<DVec3> {
        self.renderer.capture(ViewIndex(0)).unwrap();
        for _ in 0..8 {
            let _ = self.frame();
            // Else it takes more frames on a busy machine, and the stars twinkle by the time of the frame.
            self.renderer.wait_idle().unwrap();
            if let Some(image) = self.renderer.poll_capture() {
                let pixels = image.unwrap().pixels;
                if !self.draws {
                    return vec![DVec3::ZERO; (SIZE * SIZE) as usize];
                }
                let texel = |t: &[u8]| {
                    DVec3::new(half([t[0], t[1]]), half([t[2], t[3]]), half([t[4], t[5]]))
                };
                return pixels.chunks(8).map(texel).collect();
            }
        }
        panic!("no image");
    }

    fn lose(&mut self, adapter: &Adapter) {
        self.renderer.simulate_device_loss();
        let lost = self.renderer.render(&self.pool, &self.input);
        assert!(lost.unwrap_err().is_device_lost());
        self.renderer.recover(adapter).unwrap();
    }

    /// Where a direction is in the picture, in pixels from its corner, and how much of the sky a pixel has there.
    fn place(&self, d: DVec3) -> (f64, f64, f64) {
        let v = self.camera.1.rotation.as_dquat().conjugate() * d;
        let extent = f64::from(self.fov * 0.5).tan();
        let half = f64::from(SIZE) * 0.5;
        let at = |c: f64| (c / -v.z / extent + 1.0) * half;
        let pixel = extent / half;
        let solid = pixel * pixel * (-v.z).powi(3);
        (at(v.x), f64::from(SIZE) - at(v.y), solid)
    }

    /// The direction through the middle of a pixel.
    fn ray(&self, x: u32, y: u32) -> DVec3 {
        let extent = f64::from(self.fov * 0.5).tan();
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

/// The Sun in a direction.
fn sun(to_sun: Vec3) -> DirectionalLight {
    DirectionalLight {
        direction: -to_sun,
        illuminance: Atmosphere::SUN,
        ..DirectionalLight::default()
    }
}

/// So high above the horizon, and so far to the right of -z, in radians.
fn up(height: f32, turn: f32) -> Vec3 {
    let flat = height.cos();
    Vec3::new(flat * turn.sin(), height.sin(), -flat * turn.cos())
}

fn luminance(c: DVec3) -> f64 {
    c.dot(DVec3::new(0.2126, 0.7152, 0.0722))
}

/// A sky without any light of its own.
fn space(night: NightSky) -> Environment {
    Environment {
        sky: pragma_renderer::d3::Sky {
            zenith: LinearRgba::BLACK,
            horizon: LinearRgba::BLACK,
            ground: LinearRgba::BLACK,
        },
        night: Some(night),
        ..Environment::default()
    }
}

/// The sum of the light around a place, and its middle in pixels.
fn spot(image: &[DVec3], (x, y): (f64, f64), reach: i32) -> (DVec3, f64, f64) {
    let (mut sum, mut cx, mut cy) = (DVec3::ZERO, 0.0, 0.0);
    for row in y as i32 - reach..=y as i32 + reach {
        for column in x as i32 - reach..=x as i32 + reach {
            let light = image[(row * SIZE as i32 + column) as usize];
            sum += light;
            cx += luminance(light) * (f64::from(column) + 0.5);
            cy += luminance(light) * (f64::from(row) + 0.5);
        }
    }
    let all = luminance(sum);
    (sum, cx / all, cy / all)
}

const ONE: Star = Star {
    right_ascension: 0.0,
    declination: 0.0,
    magnitude: 0.0,
    color_index: 0.0,
};

/// Stars of the Plough and the Pole Star over Greenwich, from a catalogue by hand, are where the angles that an
/// almanac gives put them: with the light of their magnitude, in their color, and no other light is there.
#[test]
fn stars_in_their_places() {
    // Dubhe, Merak, Phecda, Alioth, Mizar, Alkaid and Polaris at J2000.0.
    let stars = [
        (165.932, 61.751, 1.79, 1.07),
        (165.460, 56.382, 2.37, -0.02),
        (178.458, 53.695, 2.44, 0.0),
        (193.507, 55.960, 1.77, -0.02),
        (200.981, 54.925, 2.27, 0.02),
        (206.885, 49.313, 1.86, -0.19),
        (37.955, 89.264, 2.02, 0.60),
    ];
    let stars = stars.map(
        |(right_ascension, declination, magnitude, color_index)| Star {
            right_ascension,
            declination,
            magnitude,
            color_index,
        },
    );
    let time = SkyTime::utc(2025, 1, 15, 23.0);
    let heavens = Heavens::at(SkyPlace::new(51.4779, 0.0), time);
    for adapter in gpu::gpu_adapters() {
        // To the north, half up.
        let mut stage = Stage::new(&adapter, 1, Quat::from_rotation_x(0.85), 1.5);
        stage.environment(space(NightSky {
            moon: None,
            ..heavens.night()
        }));
        let catalogue = StarCatalogue::new(stars.to_vec()).unwrap();
        stage.apply(|c| c.set_stars(Some(Arc::new(catalogue))));
        let image = stage.image();
        let mut rest = image.iter().copied().fold(DVec3::ZERO, |a, b| a + b);
        for star in stars {
            let d = (heavens.turn * star.direction()).as_dvec3();
            // By the hour angle, in formulas that the crate does not use: sidereal time of Greenwich.
            let hours = (18.697_374_558 + 24.065_709_824_419_08 * time.days()) % 24.0;
            let (ra, dec) = (
                star.right_ascension.to_radians(),
                star.declination.to_radians(),
            );
            let hour = hours / 12.0 * PI - ra;
            let lat = 51.4779f64.to_radians();
            let high = lat.sin() * dec.sin() + lat.cos() * dec.cos() * hour.cos();
            // A quarter of a century of precession is a third of a degree.
            assert!((d.y - high).abs() < 0.007, "{star:?}: {} {high}", d.y);
            let (x, y, solid) = stage.place(d);
            let (light, cx, cy) = spot(&image, (x, y), 2);
            assert!(
                (cx - x).abs() < 0.03 && (cy - y).abs() < 0.03,
                "{x} {y}: {cx} {cy}"
            );
            let lux = luminance(light) * solid;
            let right = f64::from(star.illuminance());
            assert!((lux / right - 1.0).abs() < 0.03, "{star:?}: {lux} {right}");
            assert_eq!(
                light.x > light.z,
                star.color_index > 0.5,
                "{star:?} {light:?}"
            );
            rest -= light;
        }
        assert!(rest.length() < 1.0e-6, "{rest:?}");
        // Below the horizon there are none.
        stage.change(|camera| camera.rotation = Quat::from_rotation_x(-1.4));
        assert!(stage.image().iter().all(|light| *light == DVec3::ZERO));
        // With parallel rays neither.
        stage.change(|camera| {
            camera.rotation = Quat::from_rotation_x(0.85);
            camera.projection = Projection::Orthographic {
                height: 10.0,
                near: 0.1,
                far: 100.0,
            };
        });
        assert!(stage.image().iter().all(|light| *light == DVec3::ZERO));
    }
}

/// A star keeps its light wherever in a pixel it is, with several samples as well, and what stands before
/// it hides it.
#[test]
fn stars_are_calm() {
    for adapter in gpu::gpu_adapters() {
        for mode in [
            AntiAliasing::Off,
            AntiAliasing::Msaa4,
            AntiAliasing::Temporal,
        ] {
            let mut stage = Stage::new(&adapter, 1, Quat::IDENTITY, 0.8);
            stage.change(|camera| {
                camera.anti_aliasing = Some(mode);
                camera.exposure = Exposure::Linear(8.0);
            });
            stage.apply(|c| c.set_stars(Some(Arc::new(StarCatalogue::new(vec![ONE]).unwrap()))));
            let night = |turn: f32| NightSky {
                // x, where it is, to -z and a little up.
                turn: Quat::from_rotation_x(0.1)
                    * Quat::from_rotation_y(std::f32::consts::FRAC_PI_2 + turn),
                ..NightSky::default()
            };
            stage.environment(space(night(0.0)));
            for _ in 0..12 {
                let _ = stage.frame();
            }
            let pixel = 2.0 * (0.4f32).tan() / SIZE as f32;
            let temporal = mode == AntiAliasing::Temporal;
            // In pixels for each frame. A star needs some hundred frames for one; half of one is a night in a minute.
            let ways = [(0.004, 0.0), (0.1, 0.0), (0.5, 0.0), (0.0, 0.3)];
            for (sky, camera) in ways {
                let (mut least, mut most) = (f64::MAX, 0.0f64);
                for step in 0..24u16 {
                    let turn = night(f32::from(step) * pixel * sky).turn;
                    stage.environment(space(night(f32::from(step) * pixel * sky)));
                    let look = Quat::from_rotation_y(f32::from(step) * pixel * camera);
                    stage.change(|camera| camera.rotation = look);
                    let image = stage.image();
                    let (x, y, solid) = stage.place((turn * Vec3::X).as_dvec3());
                    let (light, ..) = spot(&image, (x, y), 5);
                    let lux = luminance(light) * solid / f64::from(ONE.illuminance());
                    (least, most) = (least.min(lux), most.max(lux));
                }
                println!("{mode:?}, sky {sky}, camera {camera}: {least} to {most}");
                if temporal {
                    // Blending holds back what is much brighter than all around it.
                    assert!(least > 0.75 && most < 1.05, "{least} {most}");
                    let slow = camera + sky < 0.01;
                    let wide = if slow { 1.02 } else { 1.2 };
                    assert!(most / least < wide, "{least} {most}");
                } else {
                    assert!(least > 0.99 && most < 1.01, "{least} {most}");
                }
            }
            stage.environment(space(night(0.0)));
            stage.change(|camera| camera.rotation = Quat::IDENTITY);
            stage.apply(|c| {
                let mesh = c.add_mesh(MeshData::cube(1.0).unwrap());
                let material = c.add_material(MaterialDesc::default());
                let place = LargeTransform::from_translation(DVec3::new(0.0, 2.5, -5.0));
                let _ = c.spawn_mesh(MeshInstance::new(mesh, material, place));
            });
            for _ in 0..40 {
                let _ = stage.frame();
            }
            let hidden = stage.image();
            let bright = hidden.iter().map(|c| luminance(*c)).fold(0.0, f64::max);
            assert!(bright < 1.0e-3, "{mode:?}: {bright}");
        }
    }
}

/// The disc of the Moon has the light that it gives, on the side where the Sun is, and hides the stars and the Milky Way.
#[test]
fn a_moon_with_phases() {
    for adapter in gpu::gpu_adapters() {
        let mut stage = Stage::new(&adapter, 1, Quat::from_rotation_x(0.5), 0.05);
        stage.change(|camera| camera.exposure = Exposure::Linear(1.0 / 64.0));
        let to_moon = up(0.5, 0.0);
        let moon = Moon {
            direction: to_moon,
            size: 0.03,
            color: LinearRgba::WHITE,
            ..Moon::default()
        };
        let map = stage.apply(|c| {
            let texel = [half_of(1.0), half_of(1.0), half_of(1.0), half_of(1.0)];
            let bytes = texel.iter().flat_map(|h| h.to_le_bytes()).collect();
            c.add_texture(ImageData::new(ImageFormat::Rgba16Float, 1, 1, bytes).unwrap())
        });
        let mut before = 0.0;
        for degrees in [20.0f32, 60.0, 90.0, 135.0, 180.0] {
            // The Sun so far to the right of the Moon.
            let to_sun = Quat::from_axis_angle(up(0.5, 0.0).cross(Vec3::X), degrees.to_radians());
            let to_sun = to_sun * to_moon;
            stage.sun_at(to_sun);
            let mut night = NightSky {
                moon: Some(moon),
                stars: None,
                ..NightSky::default()
            };
            stage.environment(space(night));
            let image = stage.image();
            let solid = stage.place(to_moon.as_dvec3()).2;
            let lux = image.iter().map(|c| luminance(*c)).sum::<f64>() * solid;
            let phase = f64::from(180.0 - degrees);
            let magnitudes = 0.026 * phase + 4.0e-9 * phase.powi(4);
            let right = 0.32 * 10f64.powf(-0.4 * magnitudes);
            // And what the Earth sends to its dark part.
            let earth = 0.32e-4;
            // A crescent two pixels wide is rounder than it is.
            let wide = if degrees < 30.0 { 0.25 } else { 0.03 };
            assert!(
                (lux - right).abs() < right * wide + earth,
                "{degrees}: {lux} {right}"
            );
            assert!(lux > before);
            before = lux;
            if degrees < 170.0 {
                let side = |right: bool| {
                    let columns = image.iter().enumerate();
                    let half = columns.filter(|(i, _)| (i % SIZE as usize >= 64) == right);
                    half.map(|(_, c)| luminance(*c)).sum::<f64>()
                };
                let towards = stage.camera.1.rotation.conjugate() * to_sun;
                assert!(side(towards.x > 0.0) > side(towards.x < 0.0), "{degrees}");
            }
            // Something bright behind it.
            night.milky_way = Some(MilkyWay {
                texture: map,
                nits: 5.0,
            });
            stage.environment(space(night));
            let _ = stage.frame();
            let with = stage.image();
            let middle = (SIZE / 2 * SIZE + SIZE / 2) as usize;
            assert_eq!(with[middle], image[middle]);
            assert!((luminance(with[3]) - 5.0).abs() < 0.01);
        }
    }
}

fn half_of(value: f32) -> u16 {
    let exponent = value.log2().floor();
    let mantissa = (value / exponent.exp2() - 1.0) * 1024.0;
    ((exponent as i32 + 15) as u16) << 10 | mantissa.round() as u16
}

/// A map is in the axes of the stars: right ascension 0 in its middle and growing to the left, north up.
#[test]
fn a_milky_way_in_its_place() {
    for adapter in gpu::gpu_adapters() {
        let mut stage = Stage::new(&adapter, 1, Quat::IDENTITY, 1.4);
        // Red grows with the right ascension, green to the north; blue is 1.
        let (width, height) = (64u32, 32u32);
        let mut bytes = Vec::new();
        for y in 0..height {
            for x in 0..width {
                let rgb = [x as f32 + 1.0, y as f32 + 1.0, 1.0, 1.0];
                bytes.extend(rgb.iter().flat_map(|v| half_of(v / 64.0).to_le_bytes()));
            }
        }
        let map: TextureId = stage.apply(|c| {
            c.add_texture(ImageData::new(ImageFormat::Rgba16Float, width, height, bytes).unwrap())
        });
        let turn = Quat::from_rotation_y(0.7) * Quat::from_rotation_x(-0.9);
        stage.environment(space(NightSky {
            turn,
            stars: None,
            milky_way: Some(MilkyWay {
                texture: map,
                nits: 64.0,
            }),
            ..NightSky::default()
        }));
        stage.change(|camera| camera.exposure = Exposure::Linear(0.25));
        let _ = stage.frame();
        let image = stage.image();
        for (x, y) in [(10, 10), (64, 20), (100, 50), (20, 60), (64, 60)] {
            let d = turn.as_dquat().conjugate() * stage.ray(x, y);
            let ra = d.y.atan2(d.x);
            let column = (0.5 - ra / (2.0 * PI)) * f64::from(width) - 0.5;
            let row = (0.5 - d.z.asin() / PI) * f64::from(height) - 0.5;
            let light = image[(y * SIZE + x) as usize];
            // Away from the seam and the poles.
            if (1.0..f64::from(width) - 2.0).contains(&column) {
                assert!((light.x - column - 1.0).abs() < 0.3, "{light:?} {column}");
            }
            assert!((light.y - row - 1.0).abs() < 0.3, "{light:?} {row}");
            assert!((light.z - 1.0).abs() < 0.01);
        }
    }
}

fn evening(night: Option<NightSky>, surroundings: Surroundings) -> Environment {
    Environment {
        atmosphere: Some(Atmosphere::default()),
        surroundings,
        ground: Some(LinearRgba::rgb(0.2, 0.2, 0.2)),
        night,
        ..Environment::default()
    }
}

/// A white wall and a floor before the sky.
fn things(stage: &mut Stage) {
    stage.apply(|c| {
        let floor = c.add_mesh(MeshData::plane(Vec2::splat(40.0)).unwrap());
        let ball = c.add_mesh(MeshData::sphere(1.0, 32, 24).unwrap());
        let material = c.add_material(MaterialDesc::default());
        for (mesh, place) in [(floor, DVec3::ZERO), (ball, DVec3::new(0.0, 1.0, -6.0))] {
            let place = LargeTransform::from_translation(place);
            let _ = c.spawn_mesh(MeshInstance::new(mesh, material, place));
        }
    });
}

/// While the last light of the Sun goes and the Moon becomes the light that casts shadows, nothing is seen of it: the
/// picture is the one without a moon. Later it is the moonlight that is there.
#[test]
fn the_moon_takes_over() {
    for adapter in gpu::gpu_adapters() {
        for around in [Surroundings::None, Surroundings::Sky] {
            let of = |moon: Option<Moon>| {
                let mut stage = Stage::new(&adapter, 1, Quat::from_rotation_x(-0.1), 1.2);
                things(&mut stage);
                let night = NightSky {
                    moon,
                    stars: None,
                    ..NightSky::default()
                };
                stage.environment(evening(Some(night), around));
                stage.change(|camera| camera.exposure = Exposure::Linear(1.0 / 16.0));
                stage.sun_at(up(-0.0035, -2.0));
                for _ in 0..40 {
                    let _ = stage.frame();
                }
                stage
            };
            let mut with = of(Some(Moon {
                direction: up(0.6, 2.0),
                ..Moon::default()
            }));
            let mut without = of(None);
            for step in 0..20i16 {
                let height = f32::from(-35 - step) * 1.0e-4;
                let [a, b] = [&mut with, &mut without].map(|stage| {
                    stage.sun_at(up(height, -2.0));
                    stage.image()
                });
                let far = |(a, b): (&DVec3, &DVec3)| {
                    (*a - *b).abs().max_element() / b.max_element().max(1.0e-9)
                };
                let far = a.iter().zip(&b).map(far).fold(0.0, f64::max);
                assert!(far < 0.01, "{around:?} {step}: {far}");
            }
            // Deep in the night the floor has the light of the Moon, and a shadow of the ball.
            let floor = |stage: &mut Stage| {
                stage.sun_at(up(-0.6, -2.0));
                stage.change(|camera| camera.exposure = Exposure::Linear(64.0));
                for _ in 0..60 {
                    let _ = stage.frame();
                }
                let image = stage.image();
                let row = &image[(80 * SIZE) as usize..(81 * SIZE) as usize];
                let row: Vec<_> = row.iter().map(|c| luminance(*c)).collect();
                let least = row.iter().copied().fold(f64::MAX, f64::min);
                (least, luminance(image[(110 * SIZE + 64) as usize]))
            };
            let ((shadow, lit), (_, dark)) = (floor(&mut with), floor(&mut without));
            println!("{around:?}: {shadow} {lit} {dark}");
            // A quarter of a lux on a floor that sends back most of it.
            assert!((0.01..0.1).contains(&lit), "{lit}");
            assert!(
                lit > 20.0 * dark && lit > 3.0 * shadow,
                "{lit} {shadow} {dark}"
            );
        }
    }
}

/// By a full moon the sky is that of the day, a four hundred thousandth as bright, in a scene in the light of its surroundings too.
#[test]
fn moonlight_in_the_air() {
    for adapter in gpu::gpu_adapters() {
        for around in [Surroundings::None, Surroundings::Sky] {
            let picture = |day: bool| {
                let mut stage = Stage::new(&adapter, 1, Quat::from_rotation_x(0.1), 1.2);
                things(&mut stage);
                let light = up(0.6, 1.5);
                let moon = Moon {
                    direction: light,
                    color: LinearRgba::WHITE,
                    illuminance: 0.32,
                    ..Moon::default()
                };
                let night = NightSky {
                    moon: Some(moon),
                    stars: None,
                    ..NightSky::default()
                };
                let mut world = evening((!day).then_some(night), around);
                world.atmosphere = Some(Atmosphere {
                    night: LinearRgba::BLACK,
                    ..Atmosphere::default()
                });
                stage.environment(world);
                stage.sun_at(if day { light } else { -light });
                let scale = if day { 0.32 / Atmosphere::SUN } else { 1.0 };
                // The same numbers in the picture.
                stage.change(|camera| camera.exposure = Exposure::Linear(64.0 * scale));
                for _ in 0..4 {
                    let _ = stage.frame();
                }
                let image = stage.image();
                image
                    .into_iter()
                    .map(|c| c * f64::from(scale))
                    .collect::<Vec<_>>()
            };
            let (day, night) = (picture(true), picture(false));
            let far = |(a, b): (&DVec3, &DVec3)| (*a - *b).abs().max_element() / a.max_element();
            let mut all: Vec<_> = day.iter().zip(&night).map(far).collect();
            all.sort_by(f64::total_cmp);
            let (middle, most) = (all[all.len() / 2], all[all.len() - 1]);
            println!("{around:?}: {middle} {most}");
            assert!(middle < 0.01 && most < 0.08, "{around:?}: {middle} {most}");
        }
    }
}

/// In a night that passes in a minute the light of the Moon in the air is not made anew in each frame. Nobody sees it:
/// each picture is that of a sky that stands still, and as soon as it does the picture is the same to the last bit.
#[test]
fn a_night_that_passes() {
    for adapter in gpu::gpu_adapters() {
        let new = || {
            let stage = Stage::new(&adapter, 1, Quat::from_rotation_x(0.2), 1.2);
            let mut stage = stage;
            things(&mut stage);
            stage.change(|camera| camera.exposure = Exposure::Linear(64.0));
            stage
        };
        let show = |stage: &mut Stage, step: u16| {
            let angle = f32::from(step) * 6.5e-4;
            let night = NightSky {
                moon: Some(Moon {
                    direction: up(0.6 + 0.3 * angle, 1.5 + angle),
                    ..Moon::default()
                }),
                stars: None,
                ..NightSky::default()
            };
            stage.environment(evening(Some(night), Surroundings::None));
            stage.sun_at(up(-0.4 + 0.3 * angle, -1.5 + angle));
        };
        let mut moving = new();
        let (mut most, mut made) = (0.0f64, 0);
        for step in 0..24u16 {
            show(&mut moving, step);
            let image = moving.image();
            let mut still = new();
            show(&mut still, step);
            let _ = still.frame();
            let right = still.image();
            let far = |(a, b): (&DVec3, &DVec3)| {
                (*a - *b).abs().max_element() / b.max_element().max(1.0e-6)
            };
            most = image.iter().zip(&right).map(far).fold(most, f64::max);
            made += u32::from(image != right);
            if step == 23 {
                let _ = moving.frame();
                assert!(moving.image() == right);
            }
        }
        println!("at most {most} off, in {made} of 24");
        assert!(most < 0.02 && made > 8, "{most} {made}");
    }
}

/// Without a night, and where none can be seen, there is no pass of it and the picture is the same to the last bit.
/// Numbers that make no sense are refused. By day no star is drawn.
#[test]
fn it_costs_nothing_when_off() {
    for adapter in adapters() {
        let mut stage = Stage::new(&adapter, 1, Quat::from_rotation_x(0.3), 1.2);
        things(&mut stage);
        let night = NightSky {
            // Twinkling, the pictures of two frames are not the same.
            stars: Some(Stars {
                twinkle: 0.0,
                ..Stars::default()
            }),
            moon: Some(Moon {
                direction: up(0.7, 0.2),
                ..Moon::default()
            }),
            ..NightSky::default()
        };
        stage.sun_at(up(-0.4, 0.0));
        stage.environment(evening(None, Surroundings::None));
        let without = stage.passes();
        let plain = stage.image();
        stage.environment(evening(Some(night), Surroundings::None));
        assert_eq!(stage.passes(), without + 1, "the stars");
        let first = stage.image();
        assert!(!stage.draws || first != plain);
        // By day the Moon is there, and no star.
        stage.sun_at(up(0.8, 0.0));
        assert_eq!(stage.passes(), without);
        stage.sun_at(up(-0.4, 0.0));
        stage.lose(&adapter);
        assert_eq!(stage.passes(), without + 1);
        assert!(stage.image() == first);
        for wrong in [
            NightSky {
                stars: Some(Stars {
                    brightness: f32::NAN,
                    twinkle: 1.0,
                }),
                ..night
            },
            NightSky {
                moon: Some(Moon {
                    size: -1.0,
                    ..Moon::default()
                }),
                ..night
            },
        ] {
            stage.environment(evening(Some(wrong), Surroundings::None));
            let report = stage.renderer.render(&stage.pool, &stage.input).unwrap();
            stage.input = stage.input.next(1.0 / 60.0);
            let refused = |w: &RenderWarning| matches!(w, RenderWarning::ContentSkipped { kind, .. } if *kind == "night sky");
            assert!(report.warnings.iter().any(refused), "{:?}", report.warnings);
            // The sky has to be made once more, without the light of the Moon.
            assert_eq!(stage.passes(), without);
        }
        stage.environment(evening(None, Surroundings::None));
        assert!(stage.image() == plain);
        // A camera with a color behind it, and one that sees an image.
        stage.change(|camera| camera.background = Background::Color(LinearRgba::BLACK));
        let without = stage.passes();
        stage.environment(evening(Some(night), Surroundings::None));
        assert_eq!(stage.passes(), without);
        stage.change(|camera| camera.background = Background::Sky);
        let texel = [half_of(1.0); 4].map(u16::to_le_bytes).concat();
        let image = ImageData::new(ImageFormat::Rgba16Float, 1, 1, texel).unwrap();
        let image = stage.apply(|c| c.add_texture(image));
        let around = Surroundings::Image(SurroundingsImage::new(image));
        let mut world = evening(None, around);
        world.atmosphere = None;
        stage.environment(world);
        for _ in 0..4 {
            let _ = stage.frame();
        }
        let (without, plain) = (stage.passes(), stage.image());
        world.night = Some(night);
        stage.environment(world);
        assert_eq!(stage.passes(), without);
        assert!(stage.image() == plain);
    }
}

/// A night that passes in some frames, with everything on.
fn night(stage: &mut Stage, map: TextureId, step: u32) {
    let time = SkyTime::utc(2024, 6, 21, 18.0).after(f64::from(step) * 1_200.0);
    let heavens = Heavens::at(SkyPlace::new(47.0, 8.0), time);
    let sun = stage.sun;
    stage.apply(|c| {
        c.update_light(sun, Light::Directional(heavens.sun()));
        c.set_environment(evening(
            Some(NightSky {
                milky_way: Some(MilkyWay::new(map)),
                ..heavens.night()
            }),
            Surroundings::Sky,
        ));
        if step == 9 {
            c.set_stars(Some(Arc::new(StarCatalogue::generated(5))));
        }
    });
}

/// The same pictures on any number of workers, after a lost device, in a second run and in a replay.
#[test]
fn runs_are_the_same() {
    for adapter in adapters() {
        let start = |workers| {
            let mut stage = Stage::new(&adapter, workers, Quat::from_rotation_x(0.3), 1.2);
            things(&mut stage);
            let map = pragma_renderer::d3::generated_milky_way(1).unwrap();
            let map = stage.apply(|c| c.add_texture(map));
            (stage, map)
        };
        let play = |workers, loses: bool| {
            let (mut stage, map) = start(workers);
            let mut all = Vec::new();
            for step in 0..24 {
                night(&mut stage, map, step);
                if loses && step == 12 {
                    stage.lose(&adapter);
                }
                all.push(stage.image());
            }
            all
        };
        let first = play(1, false);
        assert!(play(4, false) == first);
        assert!(play(1, false) == first);
        // What was blended in is made anew after a loss, so the frames around it may differ.
        let lost = play(2, true);
        assert!(lost[..12] == first[..12]);

        let (mut live, map) = start(2);
        live.renderer.start_recording();
        for step in 0..20u32 {
            live.renderer.record_input(&step.to_le_bytes()).unwrap();
            night(&mut live, map, step);
            let _ = live.frame();
        }
        let bytes = live.renderer.finish_recording().unwrap().write().unwrap();
        let recording = FrameRecorder::read(&bytes).unwrap();
        for workers in [1, 4] {
            let (mut other, map) = start(workers);
            let sun = other.sun;
            recording
                .replay(&mut other.renderer, &other.pool, |renderer, frame| {
                    for event in &frame.events {
                        if let ReplayEvent::Payload(step) = event {
                            let step = u32::from_le_bytes(step[..4].try_into().unwrap());
                            let time =
                                SkyTime::utc(2024, 6, 21, 18.0).after(f64::from(step) * 1_200.0);
                            let heavens = Heavens::at(SkyPlace::new(47.0, 8.0), time);
                            let mut c = renderer.commands();
                            c.update_light(sun, Light::Directional(heavens.sun()));
                            c.set_environment(evening(
                                Some(NightSky {
                                    milky_way: Some(MilkyWay::new(map)),
                                    ..heavens.night()
                                }),
                                Surroundings::Sky,
                            ));
                            if step == 9 {
                                c.set_stars(Some(Arc::new(StarCatalogue::generated(5))));
                            }
                            renderer.apply(c)?;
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
