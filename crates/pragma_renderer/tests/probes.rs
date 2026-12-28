//! Reflection probes (DECISIONS.md #199) and the patterns of spot lights (#200), against what is worked out here
//! from the room and the picture. On every GPU adapter there is; what needs no picture also on the null backend.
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

#[path = "../../pragma_renderer_core/tests/support/gpu.rs"]
mod gpu;

use pragma_renderer::core::{
    AlphaMode, BindingBudget, DeviceRequirements, FrameInput, FrameReport, ImageData, ImageFormat,
    LargeTransform, LinearRgba, MaterialDesc, MeshData, RenderError, RenderLayers, RenderSettings,
    RenderTarget, RenderWarning, Renderer, RendererDescriptor, SceneCommands, SpatialFrame,
    SurfaceDesc, SurfaceId, TextureId, Tonemapping, ViewIndex,
};
use pragma_renderer::d3::{
    Background, Camera, Environment, Exposure, Light, LightPattern, MeshInstance, PatternSettings,
    PbrSettings, PbrTier, PointLight, ProbeId, ProbeRefresh, ProbeSettings, Projection,
    QualityStates, ReflectionProbe, Scene3d, Scene3dCommands, Sky, SpotLight, Surroundings,
};
use pragma_renderer::pragma_math::{DQuat, DVec3, Quat, Vec3};
use pragma_renderer::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer::pragma_rhi::pragma_core::tasks::{AsyncConfig, Executor};
use pragma_renderer::pragma_rhi::{
    self as rhi, Adapter, Backend, DeviceFeatures, Instance, InstanceDescriptor, NullConfig,
    RhiError,
};

const SIZE: u32 = 128;
const FOV: f32 = 0.6;
/// The ball is on a layer that no probe sees.
const BALL: RenderLayers = RenderLayers::layer(3);
const HALF: DVec3 = DVec3::new(4.0, 3.0, 5.0);
/// The light of the walls to +x, -x, +y, -y, +z and -z.
const WALLS: [[f32; 3]; 6] = [
    [90.0, 10.0, 10.0],
    [10.0, 80.0, 20.0],
    [60.0, 60.0, 90.0],
    [30.0, 20.0, 10.0],
    [10.0, 30.0, 95.0],
    [70.0, 70.0, 15.0],
];

fn adapters() -> Vec<Adapter> {
    let mut adapters = gpu::gpu_adapters();
    adapters.extend(Instance::new(&InstanceDescriptor::null()).adapters());
    adapters
}

struct Stage {
    renderer: Renderer,
    surface: SurfaceId,
    pool: ThreadPool,
    /// For the pipelines of other tiers.
    _executor: Executor,
    input: FrameInput,
    draws: bool,
}

impl Stage {
    fn new(adapter: &Adapter, workers: usize) -> Self {
        Self::with(adapter, workers, DeviceFeatures::all())
    }

    /// On a device with no other features than `allowed`.
    fn with(adapter: &Adapter, workers: usize, allowed: DeviceFeatures) -> Self {
        let pool = ThreadPool::new(PoolConfig::default().with_workers(workers)).unwrap();
        let executor = Executor::new(&pool, AsyncConfig::default()).unwrap();
        let (desc, budget) = (RendererDescriptor::default(), BindingBudget::default());
        let mut needs = DeviceRequirements::renderer(adapter, &desc, budget).unwrap();
        needs.features &= allowed;
        let device = needs.request(adapter, &desc).unwrap();
        let scene = Scene3d::new().with_executor(&executor);
        let mut renderer =
            Renderer::from_device(device, &desc, vec![Box::new(scene)], budget).unwrap();
        let surface = renderer
            .add_offscreen_surface(&SurfaceDesc {
                width: SIZE,
                height: SIZE,
                ..SurfaceDesc::default()
            })
            .unwrap();
        // Without the light of a sky.
        let mut commands = renderer.commands();
        commands.set_environment(even(0.0, Surroundings::None));
        renderer.apply(commands).unwrap();
        Self {
            renderer,
            surface,
            pool,
            _executor: executor,
            input: FrameInput::fixed(0, 1.0 / 60.0),
            draws: adapter.info().backend != Backend::Null,
        }
    }

    fn apply<T>(&mut self, fill: impl FnOnce(&mut SceneCommands) -> T) -> T {
        let mut commands = self.renderer.commands();
        let out = fill(&mut commands);
        self.renderer.apply(commands).unwrap();
        out
    }

    fn set(&mut self, change: impl FnOnce(&mut RenderSettings)) {
        let mut settings = RenderSettings::default();
        change(&mut settings);
        self.renderer.apply_settings(settings).unwrap();
    }

    /// Frames until the camera is drawn in this tier.
    fn tier(&mut self, tier: PbrTier) {
        self.set(|settings| {
            settings.set(PbrSettings {
                tier,
                ..PbrSettings::default()
            });
        });
        for _ in 0..5000 {
            let _ = self.frame();
            let states = self.renderer.frame_data::<QualityStates>().unwrap();
            if states.cameras().next().unwrap().1.mode.tier == tier {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        panic!("never in {tier:?}");
    }

    fn any_frame(&mut self) -> FrameReport {
        let report = self.renderer.render(&self.pool, &self.input).unwrap();
        self.input = self.input.next(1.0 / 60.0);
        assert!(report.quarantined.is_empty(), "{:?}", report.quarantined);
        report
    }

    fn frame(&mut self) -> FrameReport {
        let report = self.any_frame();
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
        report
    }

    fn frames(&mut self, count: u32) {
        for _ in 0..count {
            let _ = self.frame();
        }
    }

    /// The light of the next frame, in nits; nothing where nothing is drawn.
    fn image(&mut self) -> Vec<DVec3> {
        self.renderer.capture(ViewIndex(0)).unwrap();
        for _ in 0..8 {
            let _ = self.any_frame();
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

    fn lose(&mut self, adapter: &Adapter) {
        self.renderer.simulate_device_loss();
        let lost = self.renderer.render(&self.pool, &self.input);
        assert!(lost.unwrap_err().is_device_lost());
        self.renderer.recover(adapter).unwrap();
    }

    fn camera(&self, position: DVec3, to: DVec3) -> Camera {
        Camera {
            position,
            rotation: looking(position, to),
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

/// The bits of a number from 2^-14 to 65504.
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

/// Light that is the same from everywhere.
fn even(nits: f32, surroundings: Surroundings) -> Environment {
    let light = LinearRgba::rgb(nits, nits, nits);
    Environment {
        sky: Sky {
            zenith: light,
            horizon: light,
            ground: light,
        },
        surroundings,
        ..Environment::default()
    }
}

fn metal(roughness: f32) -> MaterialDesc {
    MaterialDesc {
        base_color: LinearRgba::WHITE,
        metallic: 1.0,
        roughness,
        ..MaterialDesc::default()
    }
}

fn color(c: [f32; 3]) -> DVec3 {
    DVec3::new(c[0].into(), c[1].into(), c[2].into())
}

/// Where a room is in the world.
#[derive(Clone, Copy)]
struct Room {
    middle: DVec3,
    turn: DQuat,
}

const STRAIGHT: Room = Room {
    middle: DVec3::ZERO,
    turn: DQuat::IDENTITY,
};

impl Room {
    /// Six walls that shine.
    fn build(self, c: &mut SceneCommands, walls: [[f32; 3]; 6]) {
        for (side, wall) in walls.into_iter().enumerate() {
            let axis = [DVec3::X, DVec3::Y, DVec3::Z][side / 2];
            let sign = if side % 2 == 0 { 1.0 } else { -1.0 };
            let size = (HALF * 2.0 + DVec3::splat(0.4)) * (DVec3::ONE - axis) + axis * 0.2;
            let at = axis * sign * (HALF + DVec3::splat(0.1));
            let mesh = c.add_mesh(MeshData::cuboid(size.as_vec3()).unwrap());
            let material = c.add_material(MaterialDesc {
                base_color: LinearRgba::BLACK,
                emissive: LinearRgba::rgb(wall[0], wall[1], wall[2]),
                ..MaterialDesc::default()
            });
            let place = LargeTransform {
                translation: self.middle + self.turn * at,
                rotation: self.turn.as_quat(),
                ..LargeTransform::from_translation(DVec3::ZERO)
            };
            let _ = c.spawn_mesh(MeshInstance::new(mesh, material, place));
        }
    }

    /// The light that comes to `from` against `along`, and how far from an edge between walls, 0 to 1.
    fn light(self, walls: [[f32; 3]; 6], from: DVec3, along: DVec3) -> (DVec3, f64) {
        let back = self.turn.conjugate();
        let (at, d) = (back * (from - self.middle), back * along);
        let mut far = [0, 1, 2].map(|axis: usize| {
            let [at, d, half] = [at, d, HALF].map(|v| v.to_array()[axis]);
            let side = 2 * axis + usize::from(d < 0.0);
            ((half.copysign(d) - at) / d, side)
        });
        far.sort_by(|a, b| a.0.total_cmp(&b.0));
        (color(walls[far[0].1]), 1.0 - far[0].0 / far[1].0)
    }

    fn probe(self) -> ReflectionProbe {
        ReflectionProbe {
            position: self.middle,
            rotation: self.turn.as_quat(),
            half_extents: HALF.as_vec3(),
            outside: 0.0,
            layers: RenderLayers::layer(0),
            ..ReflectionProbe::default()
        }
    }
}

fn ball(stage: &mut Stage, material: MaterialDesc, from: DVec3) {
    let camera = stage.camera(from, DVec3::ZERO);
    stage.apply(|c| {
        let mesh = c.add_mesh(MeshData::sphere(1.0, 96, 64).unwrap());
        let material = c.add_material(material);
        let _ = c.spawn_mesh(MeshInstance {
            layers: BALL,
            ..MeshInstance::new(
                mesh,
                material,
                LargeTransform::from_translation(DVec3::ZERO),
            )
        });
        let _ = c.spawn_camera(camera);
    });
}

/// Pixels of the ball away from its edge: its normal, the direction to the camera, and the light.
fn seen(image: &[DVec3], from: DVec3) -> Vec<(DVec3, DVec3, DVec3)> {
    let rotation = looking(from, DVec3::ZERO);
    let mut out = Vec::new();
    for (y, row) in (0..).zip(image.chunks(SIZE as usize)) {
        for (x, light) in (0..).zip(row) {
            let along = ray(rotation, x, y);
            let b = from.dot(along);
            let root = b * b - from.dot(from) + 1.0;
            if root > 0.0 {
                let normal = from + along * (-b - root.sqrt());
                if normal.dot(-along) > 0.3 {
                    out.push((normal, -along, *light));
                }
            }
        }
    }
    assert!(image.is_empty() || out.len() > 1000);
    out
}

fn mean(image: &[DVec3]) -> DVec3 {
    image.iter().fold(DVec3::ZERO, |all, light| all + *light) / image.len().max(1) as f64
}

const FROM: DVec3 = DVec3::new(0.6, 0.9, 3.6);

/// Six sides, the clusters of the levels, and all rows of the blur.
fn finish(stage: &mut Stage) {
    stage.frames(80);
}

/// A mirror shows each wall where it is, in every place of the room, however the room is turned: with the box of
/// the probe or, far from the middle, only with it.
#[test]
fn a_mirror_shows_the_room() {
    for adapter in adapters() {
        let turned = Room {
            middle: DVec3::new(1.2, -0.5, 0.8),
            turn: (DQuat::from_rotation_y(0.7) * DQuat::from_rotation_x(0.3))
                .normalize_or(DQuat::IDENTITY),
        };
        for (room, tier) in [
            (STRAIGHT, PbrTier::Medium),
            (turned, PbrTier::Medium),
            (turned, PbrTier::High),
        ] {
            let mut stage = Stage::new(&adapter, 2);
            stage.set(|s| {
                s.set(PbrSettings {
                    tier,
                    ..PbrSettings::default()
                });
            });
            ball(&mut stage, metal(0.0), FROM);
            stage.apply(|c| {
                room.build(c, WALLS);
                let _ = c.spawn_probe(room.probe());
            });
            finish(&mut stage);
            let (mut good, mut all) = (0, 0);
            for (normal, view, light) in seen(&stage.image(), FROM) {
                let along = normal * (2.0 * normal.dot(view)) - view;
                let (wall, inside) = room.light(WALLS, normal, along);
                if inside > 0.15 {
                    all += 1;
                    let apart = (light - wall).abs().max_element();
                    good += usize::from(apart < 7.0);
                }
            }
            assert!(good * 100 >= all * 99, "{good} of {all}");
        }
    }
}

/// The sides of the maps meet without a seam, at their edges and corners, for smooth surfaces and rough ones: turned
/// maps, which have their edges elsewhere, give the same light.
#[test]
fn no_seam_shows() {
    let turns = [
        DQuat::IDENTITY,
        DQuat::from_rotation_y(std::f64::consts::FRAC_PI_4),
        DQuat::from_rotation_x(0.6) * DQuat::from_rotation_y(0.4),
    ];
    for adapter in adapters() {
        for roughness in [0.0, 0.15, 0.4, 0.7, 1.0] {
            let pictures = turns.map(|turn| {
                let mut stage = Stage::new(&adapter, 1);
                stage.apply(|c| {
                    c.set_environment(Environment {
                        sky: Sky {
                            zenith: LinearRgba::rgb(20.0, 60.0, 100.0),
                            horizon: LinearRgba::rgb(60.0, 60.0, 60.0),
                            ground: LinearRgba::rgb(100.0, 60.0, 20.0),
                        },
                        ..even(0.0, Surroundings::None)
                    });
                    let _ = c.spawn_probe(ReflectionProbe {
                        rotation: turn.normalize_or(DQuat::IDENTITY).as_quat(),
                        half_extents: Vec3::splat(50.0),
                        parallax: false,
                        ..ReflectionProbe::default()
                    });
                });
                ball(&mut stage, metal(roughness), FROM);
                finish(&mut stage);
                stage.image()
            });
            let [straight, others @ ..] = &pictures;
            for other in others {
                let both = seen(straight, FROM).into_iter().zip(seen(other, FROM));
                let mut most = 0f64;
                for ((normal, view, a), (_, _, b)) in both {
                    // The sky has an edge of its own at the horizon.
                    let up = (normal * (2.0 * normal.dot(view)) - view).y;
                    if roughness > 0.0 || up.abs() > 0.05 {
                        most = most.max((a - b).abs().max_element());
                    }
                }
                println!("{roughness}: {most}");
                assert!(most < 2.0, "roughness {roughness}: {most} apart");
            }
        }
    }
}

/// While the shader with probes is on its way, `High` stays what it is, and patterns of lights stay.
#[test]
fn the_first_probe_takes_nothing_away() {
    for adapter in adapters() {
        let mut stage = Stage::new(&adapter, 1);
        let light = floor(&mut stage);
        stage.apply(|c| {
            c.set_environment(even(20.0, Surroundings::Sky));
            let texture = c.add_texture(slide(QUARTERS));
            let _ = c.spawn_light(Light::Spot(SpotLight {
                pattern: Some(LightPattern::new(texture)),
                ..light
            }));
            // Each has a shader of its own, and only one is made in a frame.
            let mesh = c.add_mesh(MeshData::cuboid(Vec3::new(1.0, 0.1, 1.0)).unwrap());
            for (x, alpha_mode) in [
                (-1.0, AlphaMode::Mask { cutoff: 0.5 }),
                (1.0, AlphaMode::Blend),
            ] {
                for base_color_texture in [None, Some(texture)] {
                    let z = if base_color_texture.is_some() {
                        0.7
                    } else {
                        -0.7
                    };
                    let material = c.add_material(MaterialDesc {
                        alpha: alpha_mode,
                        base_color_texture,
                        ..MaterialDesc::default()
                    });
                    let place = LargeTransform::from_translation(DVec3::new(x, 0.1, z));
                    let _ = c.spawn_mesh(MeshInstance::new(mesh, material, place));
                }
            }
        });
        for tier in [PbrTier::Medium, PbrTier::High] {
            stage.tier(tier);
            stage.frames(20);
            let before = stage.image();
            let id = stage.apply(|c| {
                c.spawn_probe(ReflectionProbe {
                    // Far away: nothing changes.
                    position: DVec3::new(0.0, 500.0, 0.0),
                    ..STRAIGHT.probe()
                })
            });
            for gone in [false, true] {
                for _ in 0..12 {
                    let image = stage.image();
                    let pairs = image.iter().zip(&before);
                    let most = pairs.map(|(a, b)| (*a - *b).abs().max_element() / b.max_element());
                    let most = most.fold(0.0, f64::max);
                    assert!(most < 0.004, "{tier:?} {gone}: {most}");
                }
                if !gone {
                    stage.apply(|c| c.despawn_probe(id));
                }
            }
        }
    }
}

/// A device that was made without arrays of cube maps, as one that is shared may be: it says that there are no
/// probes, and draws everything else as if none were there, the finer tier and patterns as well.
#[test]
fn a_device_without_arrays_of_cubes() {
    let without = DeviceFeatures::all() - DeviceFeatures::CUBE_ARRAY_TEXTURES;
    for adapter in adapters() {
        for tier in [PbrTier::Low, PbrTier::Medium, PbrTier::High] {
            let mut pictures = Vec::new();
            for (features, probe) in [
                (DeviceFeatures::all(), false),
                (without, false),
                (without, true),
            ] {
                let mut stage = Stage::with(&adapter, 1, features);
                let light = floor(&mut stage);
                stage.apply(|c| {
                    c.set_environment(even(20.0, Surroundings::Sky));
                    let texture = c.add_texture(slide(QUARTERS));
                    let _ = c.spawn_light(Light::Spot(SpotLight {
                        pattern: Some(LightPattern::new(texture)),
                        ..light
                    }));
                });
                stage.tier(tier);
                if probe {
                    let _ = stage.apply(|c| c.spawn_probe(STRAIGHT.probe()));
                }
                for _ in 0..20 {
                    let warnings = stage.any_frame().warnings;
                    let named = matches!(
                        warnings[..],
                        [RenderWarning::ContentSkipped {
                            error: RenderError::Rhi(RhiError::UnsupportedFeatures(
                                DeviceFeatures::CUBE_ARRAY_TEXTURES
                            )),
                            ..
                        }]
                    );
                    assert!(
                        if probe { named } else { warnings.is_empty() },
                        "{warnings:?}"
                    );
                }
                pictures.push(stage.image());
            }
            assert!(
                pictures[0] == pictures[1] && pictures[1] == pictures[2],
                "{tier:?}"
            );
        }
    }
}

/// What is rough gets the light of the whole room around its normal; also in a frame that is turned.
#[test]
fn a_rough_ball_gets_the_light_of_the_room() {
    for adapter in adapters() {
        let mut stage = Stage::new(&adapter, 1);
        let turn = DQuat::from_rotation_y(0.9);
        let room = Room {
            middle: DVec3::ZERO,
            turn,
        };
        let of = |base_color| MaterialDesc {
            base_color,
            roughness: 1.0,
            ..MaterialDesc::default()
        };
        let mut pictures = Vec::new();
        for base in [LinearRgba::WHITE, LinearRgba::BLACK] {
            stage = Stage::new(&adapter, 1);
            ball(&mut stage, of(base), FROM);
            stage.apply(|c| {
                room.build(c, WALLS);
                let frame = c.add_spatial_frame(SpatialFrame::new(DVec3::ZERO, turn));
                let _ = c.spawn_probe(ReflectionProbe {
                    frame: Some(frame),
                    ..STRAIGHT.probe()
                });
            });
            finish(&mut stage);
            pictures.push(stage.image());
        }
        let lit: Vec<DVec3> = pictures[0]
            .iter()
            .zip(&pictures[1])
            .map(|(white, black)| *white - *black)
            .collect();
        for (normal, _, light) in seen(&lit, FROM).iter().step_by(61) {
            const RINGS: u32 = 60;
            let mut sum = DVec3::ZERO;
            for ring in 0..RINGS {
                let y = (f64::from(ring) + 0.5) / f64::from(RINGS) * 2.0 - 1.0;
                for at in 0..2 * RINGS {
                    let angle = (f64::from(at) + 0.5) / f64::from(RINGS) * PI;
                    let out = (1.0 - y * y).sqrt();
                    let d = DVec3::new(out * angle.cos(), y, out * angle.sin());
                    sum += room.light(WALLS, DVec3::ZERO, d).0 * d.dot(*normal).max(0.0);
                }
            }
            let expected = sum * (4.0 / f64::from(2 * RINGS * RINGS));
            let apart = (*light - expected).abs().max_element();
            assert!(apart < 3.0, "{normal:?}: {light:?} for {expected:?}");
        }
        let _ = stage;
    }
}

/// The light of a white metal ball while `change` takes effect: it never moves by more than a part of the whole.
fn moves_softly(stage: &mut Stage, change: impl FnOnce(&mut Stage), frames: u32, least: f64) {
    let mut before = mean(&stage.image());
    let start = before;
    change(stage);
    let (mut lights, mut most) = (vec![start], 0f64);
    let first = stage.input.frame();
    while stage.input.frame() - first < frames.into() {
        let light = mean(&stage.image());
        most = most.max((light - before).length());
        lights.push(light);
        before = light;
    }
    if stage.draws {
        let whole = lights
            .iter()
            .map(|l| (*l - start).length())
            .fold(0.0, f64::max);
        assert!(whole > least, "nothing happened: {whole}");
        // Two seconds are 120 frames, and a picture takes a few of them.
        assert!(most < whole * 0.1, "{most} of {whole}");
    }
}

/// There is no jump when a probe comes, sees something else, is moved or goes, nor when another one gets its map.
#[test]
fn nothing_jumps() {
    for adapter in adapters() {
        let mut stage = Stage::new(&adapter, 2);
        let slow = ProbeSettings {
            size: 64,
            count: 1,
            samples: 16,
            fade: 2.0,
            ..ProbeSettings::default()
        };
        stage.set(|s| {
            s.set(slow);
        });
        ball(&mut stage, metal(0.4), FROM);
        stage.apply(|c| STRAIGHT.build(c, WALLS));
        stage.frames(4);
        let mut id = None::<ProbeId>;
        let come = |stage: &mut Stage| {
            id = Some(stage.apply(|c| c.spawn_probe(STRAIGHT.probe())));
        };
        moves_softly(&mut stage, come, 160, 10.0);
        let id = id.unwrap();
        // It sees another light.
        let turned = |stage: &mut Stage| {
            stage.apply(|c| {
                let probe = ReflectionProbe {
                    rotation: Quat::from_rotation_y(PI as f32),
                    ..STRAIGHT.probe()
                };
                // The same box with another picture in it: what it caught before is turned with it at once, so
                // the light is asked for anew only.
                let _ = probe;
                c.capture_probe(id);
                let mesh = c.add_mesh(MeshData::cuboid(Vec3::new(7.0, 5.0, 0.1)).unwrap());
                let material = c.add_material(MaterialDesc {
                    base_color: LinearRgba::BLACK,
                    emissive: LinearRgba::rgb(300.0, 0.0, 0.0),
                    ..MaterialDesc::default()
                });
                let place = LargeTransform::from_translation(DVec3::new(0.0, 0.0, 4.8));
                let _ = c.spawn_mesh(MeshInstance::new(mesh, material, place));
            });
        };
        moves_softly(&mut stage, turned, 160, 5.0);
        // The camera is in the box of another one, and there is one map.
        let other = |stage: &mut Stage| {
            stage.apply(|c| {
                let _ = c.spawn_probe(ReflectionProbe {
                    position: DVec3::new(0.0, 0.0, 40.0),
                    half_extents: Vec3::splat(1.0),
                    ..STRAIGHT.probe()
                });
                c.update_probe(
                    id,
                    ReflectionProbe {
                        half_extents: HALF.as_vec3() * 0.999,
                        ..STRAIGHT.probe()
                    },
                );
                c.despawn_probe(id);
            });
        };
        moves_softly(&mut stage, other, 160, 10.0);
    }
}

/// The same frames make the same light, whatever the number of workers, and again after a lost device; the work
/// of a frame is bounded, and ends.
#[test]
fn the_same_again_and_bounded() {
    for adapter in adapters() {
        let mut pictures = Vec::new();
        for (workers, lost) in [(1, false), (4, false), (1, true)] {
            let mut stage = Stage::new(&adapter, workers);
            ball(&mut stage, metal(0.3), FROM);
            stage.apply(|c| STRAIGHT.build(c, WALLS));
            stage.frames(3);
            let plain = stage.frame().counters;
            let probes = stage.apply(|c| {
                [0.0, 0.5, 1.0].map(|x| {
                    c.spawn_probe(ReflectionProbe {
                        position: DVec3::new(x, 0.0, 0.0),
                        ..STRAIGHT.probe()
                    })
                })
            });
            if lost {
                stage.frames(10);
                stage.lose(&adapter);
            }
            let mut views = 0;
            for _ in 0..200 {
                let counters = stage.frame().counters;
                assert!(counters.views <= plain.views + 1);
                assert!(counters.passes <= plain.passes * 2 + 2, "{counters:?}");
                views += counters.views - plain.views;
            }
            // Six for each, and those that waited for a pipeline.
            assert!((18..40).contains(&views), "{views}");
            assert_eq!(stage.frame().counters.passes, plain.passes);
            pictures.push(stage.image());
            stage.apply(|c| probes.map(|id| c.despawn_probe(id)));
            stage.frames(40);
            assert_eq!(stage.frame().counters.passes, plain.passes);
        }
        assert!(pictures.windows(2).all(|pair| pair[0] == pair[1]));
    }
}

/// One that always looks again follows a light that changes.
#[test]
fn it_looks_again() {
    for adapter in adapters() {
        let mut stage = Stage::new(&adapter, 1);
        ball(&mut stage, metal(0.5), FROM);
        let wall = stage.apply(|c| {
            let _ = c.spawn_probe(ReflectionProbe {
                refresh: ProbeRefresh::Every(0.0),
                ..STRAIGHT.probe()
            });
            let mesh = c.add_mesh(MeshData::cuboid(Vec3::new(7.0, 5.0, 0.1)).unwrap());
            let material = c.add_material(MaterialDesc {
                emissive: LinearRgba::rgb(0.0, 100.0, 0.0),
                ..MaterialDesc::default()
            });
            let place = LargeTransform::from_translation(DVec3::new(0.0, 0.0, 4.8));
            let _ = c.spawn_mesh(MeshInstance::new(mesh, material, place));
            material
        });
        stage.frames(100);
        let green = mean(&stage.image());
        stage.apply(|c| {
            c.replace_material(
                wall,
                MaterialDesc {
                    emissive: LinearRgba::rgb(0.0, 0.0, 100.0),
                    ..MaterialDesc::default()
                },
            );
        });
        stage.frames(200);
        let blue = mean(&stage.image());
        assert!(!stage.draws || green.y > green.z * 2.0 && blue.z > blue.y * 2.0);
    }
}

/// Lamps and probes share the clusters: each adds its light as if the other were not there.
#[test]
fn lamps_and_probes_in_the_same_clusters() {
    for adapter in adapters() {
        let light = |lamps: bool, probe: bool| {
            let mut stage = Stage::new(&adapter, 2);
            ball(&mut stage, metal(0.7), FROM);
            stage.apply(|c| {
                STRAIGHT.build(c, WALLS);
                if probe {
                    for x in [-0.2, 0.0, 0.3] {
                        let _ = c.spawn_probe(ReflectionProbe {
                            position: DVec3::new(x, 0.0, 0.0),
                            ..STRAIGHT.probe()
                        });
                    }
                }
                for i in 0..if lamps { 40u8 } else { 0 } {
                    let i = f64::from(i);
                    let _ = c.spawn_light(Light::Point(PointLight {
                        position: DVec3::new((i * 2.4).cos(), i / 20.0 - 1.0, (i * 2.4).sin())
                            * 1.6,
                        lumens: 60.0 + 4.0 * i as f32,
                        range: 1.0 + 0.03 * i as f32,
                        // No probe sees their light.
                        layers: BALL,
                        ..PointLight::default()
                    }));
                }
            });
            stage.frames(130);
            stage.image()
        };
        let (none, lamps) = (light(false, false), light(true, false));
        let (probe, both) = (light(false, true), light(true, true));
        let mut lit = 0;
        for (at, both) in both.iter().enumerate() {
            let expected = lamps[at] + probe[at] - none[at];
            let apart = (*both - expected).abs().max_element();
            assert!(
                apart < 0.3 + 0.002 * expected.max_element(),
                "{at}: {both:?} for {expected:?}: {:?} {:?} {:?}",
                none[at],
                lamps[at],
                probe[at]
            );
            lit += usize::from((lamps[at] - none[at]).length() > 5.0);
        }
        assert!(both.is_empty() || lit > 1000, "{lit}");
    }
}

/// `Low` shows none, nor do turned off ones; closed rooms keep out the light of the sky, others do not.
#[test]
fn where_there_are_none() {
    for adapter in adapters() {
        let mut stage = Stage::new(&adapter, 1);
        ball(&mut stage, metal(0.5), FROM);
        for surroundings in [Surroundings::None, Surroundings::Sky] {
            stage.apply(|c| c.set_environment(even(100.0, surroundings)));
            stage.tier(PbrTier::Low);
            stage.frames(20);
            let low_without = stage.image();
            stage.set(|_| {});
            stage.frames(20);
            let without = stage.image();
            let id = stage.apply(|c| c.spawn_probe(STRAIGHT.probe()));
            finish(&mut stage);
            let with = stage.image();
            // It sees the sky, and is in it itself: the same light, but that of the metal is of a map now.
            for ((_, _, a), (_, _, b)) in seen(&with, FROM).iter().zip(seen(&without, FROM)) {
                let apart = (*a - b).abs().max_element();
                assert!(
                    surroundings == Surroundings::None || apart < 2.0,
                    "{a:?} {b:?}"
                );
            }
            stage.tier(PbrTier::Low);
            stage.frames(20);
            let low_with = stage.image();
            assert!(low_with == low_without);
            stage.set(|s| {
                s.set(ProbeSettings {
                    enabled: false,
                    ..ProbeSettings::default()
                });
            });
            stage.frames(20);
            assert!(stage.image() == without);
            stage.apply(|c| c.despawn_probe(id));
            stage.set(|_| {});
            stage.frames(20);
        }
    }
}

/// What makes no sense is named and drawn without; without memory there are none, and a warning.
#[test]
fn limits() {
    let null = NullConfig {
        memory_budget: 24 << 20,
        ..NullConfig::default()
    };
    let desc = InstanceDescriptor {
        null,
        ..InstanceDescriptor::null()
    };
    let adapter = Instance::new(&desc).adapters().remove(0);
    let mut stage = Stage::new(&adapter, 1);
    ball(&mut stage, metal(0.5), FROM);
    stage.frames(5);
    let plain = stage.frame().counters.passes;
    let large = |s: &mut RenderSettings| {
        s.set(ProbeSettings {
            size: 512,
            count: 5,
            ..ProbeSettings::default()
        });
    };
    stage.set(large);
    let id = stage.apply(|c| c.spawn_probe(STRAIGHT.probe()));
    let (mut warned, mut more) = (0, 0);
    for _ in 0..40 {
        let report = stage.any_frame();
        warned += u32::from(report.warnings.len() == 1);
        more += report.counters.passes - plain;
    }
    // From when the shader for it is there. Once the map for scenes without surroundings is made black.
    assert!(warned > 30, "{warned}");
    assert_eq!(more, 1);
    stage.set(|s| {
        s.set(ProbeSettings {
            size: 64,
            count: 1,
            ..ProbeSettings::default()
        });
    });
    for _ in 0..40 {
        let _ = stage.any_frame();
    }
    stage.frames(40);
    stage.apply(|c| {
        c.update_probe(
            id,
            ReflectionProbe {
                distance: f32::NAN,
                ..STRAIGHT.probe()
            },
        );
    });
    let warnings = stage.any_frame().warnings;
    assert!(
        matches!(warnings[..], [RenderWarning::ContentSkipped { .. }]),
        "{warnings:?}"
    );
    for (size, count, samples, fade) in [
        (48, 8, 64, 0.5),
        (1024, 1, 64, 0.5),
        (256, 0, 64, 0.5),
        (256, 33, 64, 0.5),
        (512, 32, 64, 0.5),
        (256, 8, 4, 0.5),
        (256, 8, 64, f32::NAN),
    ] {
        let mut settings = RenderSettings::default();
        settings.set(ProbeSettings {
            size,
            count,
            samples,
            fade,
            ..ProbeSettings::default()
        });
        assert!(stage.renderer.apply_settings(settings).is_err());
    }
    let mut settings = RenderSettings::default();
    settings.set(PatternSettings {
        size: 100,
        ..PatternSettings::default()
    });
    assert!(stage.renderer.apply_settings(settings).is_err());
}

/// The light of the quarters of a pattern: above on the left, on the right, below on the left, on the right.
const QUARTERS: [[f32; 3]; 4] = [
    [1.0, 0.25, 0.125],
    [0.125, 1.0, 0.25],
    [0.25, 0.125, 1.0],
    [2.0, 1.5, 0.5],
];

fn slide(quarters: [[f32; 3]; 4]) -> ImageData {
    const SIDE: usize = 48;
    let mut bytes = Vec::new();
    for y in 0..SIDE {
        for x in 0..SIDE {
            let quarter = quarters[usize::from(x >= SIDE / 2) + 2 * usize::from(y >= SIDE / 2)];
            for value in [quarter[0], quarter[1], quarter[2], 1.0] {
                bytes.extend(to_half(value.into()));
            }
        }
    }
    ImageData::new(ImageFormat::Rgba16Float, SIDE as u32, SIDE as u32, bytes).unwrap()
}

fn floor(stage: &mut Stage) -> SpotLight {
    let camera = stage.camera(DVec3::new(0.0, 8.0, 0.0), DVec3::ZERO);
    stage.apply(|c| {
        let mesh = c.add_mesh(MeshData::cuboid(Vec3::new(20.0, 0.2, 20.0)).unwrap());
        let material = c.add_material(MaterialDesc {
            roughness: 1.0,
            ..MaterialDesc::default()
        });
        let place = LargeTransform::from_translation(DVec3::new(0.0, -0.1, 0.0));
        let _ = c.spawn_mesh(MeshInstance::new(mesh, material, place));
        let _ = c.spawn_camera(camera);
    });
    SpotLight {
        position: DVec3::new(0.0, 4.0, 0.0),
        direction: Vec3::NEG_Y,
        lumens: 50_000.0,
        inner_angle: 0.55,
        outer_angle: 0.6,
        ..SpotLight::default()
    }
}

/// What the pattern makes of the light on the floor at x and z.
fn on_floor(quarters: [[f32; 3]; 4], x: f64, z: f64, turn: f64) -> Option<DVec3> {
    let (sin, cos) = turn.sin_cos();
    // Counterclockwise as seen from the light, with -z up.
    let (right, down) = (x * cos - z * sin, x * sin + z * cos);
    let clear = right.abs() > 0.15 && down.abs() > 0.15 && x.hypot(z) < 2.2;
    clear.then(|| color(quarters[usize::from(right > 0.0) + 2 * usize::from(down > 0.0)]))
}

/// The picture is where it should be on a floor below the light, turned as asked, and the light without it until
/// it is there; also after a lost device, and with more workers.
#[test]
fn a_pattern_on_the_floor() {
    for adapter in adapters() {
        for (workers, lost, turn) in [(1, false, 0.0), (3, true, 0.0), (1, false, 0.6)] {
            let mut stage = Stage::new(&adapter, workers);
            let light = floor(&mut stage);
            let id = stage.apply(|c| c.spawn_light(Light::Spot(light)));
            stage.frames(3);
            let plain = stage.image();
            let texture = stage.apply(|c| {
                let texture = c.add_texture(slide(QUARTERS));
                let pattern = LightPattern {
                    texture,
                    rotation: turn,
                };
                let light = SpotLight {
                    pattern: Some(pattern),
                    ..light
                };
                c.update_light(id, Light::Spot(light));
                texture
            });
            stage.frames(12);
            if lost {
                stage.lose(&adapter);
                stage.frames(12);
            }
            let check = |stage: &mut Stage, quarters| {
                let image = stage.image();
                let rotation = looking(DVec3::new(0.0, 8.0, 0.0), DVec3::ZERO);
                let mut count = 0;
                for (at, (with, without)) in (0..).zip(image.iter().zip(&plain)) {
                    let along = ray(rotation, at % SIZE, at / SIZE);
                    let floor = along * (8.0 / -along.y);
                    if let Some(part) = on_floor(quarters, floor.x, floor.z, turn.into()) {
                        let expected = *without * part;
                        let apart = (*with - expected).abs().max_element();
                        assert!(
                            apart < 0.02 * expected.max_element(),
                            "{floor:?}: {with:?} for {expected:?}"
                        );
                        count += 1;
                    }
                }
                assert!(!stage.draws || count > 1000, "{count}");
            };
            check(&mut stage, QUARTERS);
            // Another picture in the same texture.
            let mut other = QUARTERS;
            other.reverse();
            stage.apply(|c| c.replace_texture(texture, slide(other)));
            stage.frames(12);
            check(&mut stage, other);
            stage.apply(|c| c.update_light(id, Light::Spot(light)));
            stage.frames(3);
            assert!(stage.image() == plain);
        }
    }
}

/// More textures than there is room for: the first ones keep it, and the others are named.
#[test]
fn as_many_patterns_as_there_is_room_for() {
    for adapter in adapters() {
        let mut stage = Stage::new(&adapter, 1);
        let light = floor(&mut stage);
        stage.set(|s| {
            s.set(PatternSettings {
                size: 32,
                count: 2,
                ..PatternSettings::default()
            });
        });
        let with = |texture: TextureId| {
            Light::Spot(SpotLight {
                pattern: Some(LightPattern::new(texture)),
                ..light
            })
        };
        let lights = stage.apply(|c| {
            let textures = [(); 2].map(|()| c.add_texture(slide(QUARTERS)));
            // Two that share one count once.
            [textures[0], textures[1], textures[1]].map(|texture| c.spawn_light(with(texture)))
        });
        stage.frames(12);
        let two = stage.image();
        let third = stage.apply(|c| {
            let texture = c.add_texture(slide(QUARTERS));
            c.spawn_light(with(texture))
        });
        for _ in 0..4 {
            let warnings = stage.any_frame().warnings;
            assert!(
                matches!(
                    warnings[..],
                    [RenderWarning::ContentSkipped { count: 1, .. }]
                ),
                "{warnings:?}"
            );
        }
        assert!(!stage.draws || stage.image() != two);
        stage.apply(|c| c.despawn_light(lights[0]));
        let _ = stage.any_frame();
        stage.frames(4);
        stage.apply(|c| c.despawn_light(third));
        stage.frames(4);
    }
}
