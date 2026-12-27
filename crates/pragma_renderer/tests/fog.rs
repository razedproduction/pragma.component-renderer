//! Exponential height fog (DECISIONS.md #114) against an integral over the density in steps, near and
//! far from the origin, in spatial frames, over the background, and off. On every GPU adapter there is;
//! what needs no picture also on the null backend.
// Test helpers outside `#[test]` functions may panic on a broken setup.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::cast_precision_loss
)]

#[path = "../../pragma_renderer_core/tests/support/gpu.rs"]
mod gpu;

use pragma_renderer::core::{
    FrameInput, FrameReport, LargeTransform, LinearRgba, MaterialDesc, MeshData, RenderFeature,
    RenderSettings, RenderTarget, RenderWarning, Renderer, RendererDescriptor, SceneCommands,
    SpatialFrame, SpatialFrameId, SurfaceDesc, SurfaceId, Tonemapping, ViewIndex,
};
use pragma_renderer::d3::{
    Background, Camera, CameraId, DebugView, DepthPrepass, DirectionalLight, Environment, Exposure,
    Fog, FogColor, Light, MeshInstance, MeshInstanceId, PointLight, Projection, Scene3d,
    Scene3dCommands, Sky,
};
use pragma_renderer::pragma_math::{DQuat, DVec3, Quat, Vec3};
use pragma_renderer::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer::pragma_rhi::{self as rhi, Adapter, Backend, Instance, InstanceDescriptor};

const SIZE: u32 = 64;
/// Of the light of the fog in most tests, and of nothing else: what a pixel has is how much of it is fog.
const WHITE: FogColor = FogColor::Nits(LinearRgba::rgb(1.0, 0.5, 0.25));
const DARK: Environment = Environment {
    atmosphere: None,
    sky: Sky {
        zenith: LinearRgba::BLACK,
        horizon: LinearRgba::BLACK,
        ground: LinearRgba::BLACK,
    },
    fog: None,
    ground: None,
    surroundings: pragma_renderer::d3::Surroundings::None,
    night: None,
};

fn adapters() -> Vec<Adapter> {
    let mut adapters = gpu::gpu_adapters();
    adapters.extend(Instance::new(&InstanceDescriptor::null()).adapters());
    adapters
}

fn draws(adapter: &Adapter) -> bool {
    adapter.info().backend != Backend::Null
}

struct Stage {
    renderer: Renderer,
    surface: SurfaceId,
    pool: ThreadPool,
    input: FrameInput,
}

/// A linear image of a view: red, green, blue and alpha in nits.
type Image = Vec<[f32; 4]>;

impl Stage {
    fn new(adapter: &Adapter) -> Self {
        let features: Vec<Box<dyn RenderFeature>> = vec![Box::new(Scene3d::new())];
        let mut renderer =
            Renderer::new(adapter, &RendererDescriptor::default(), features).unwrap();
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
            pool: ThreadPool::new(PoolConfig::default().with_workers(1)).unwrap(),
            input: FrameInput::fixed(0, 1.0 / 60.0),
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
        assert!(report.presented() && report.quarantined.is_empty());
        report
    }

    fn picture(&mut self) -> Vec<u8> {
        self.renderer.read_surface(self.surface).unwrap()
    }

    fn image(&mut self) -> Image {
        self.renderer.capture(ViewIndex(0)).unwrap();
        for _ in 0..8 {
            let report = self.frame();
            assert!(report.warnings.is_empty(), "{:?}", report.warnings);
            if let Some(image) = self.renderer.poll_capture() {
                let pixels = image.unwrap().pixels;
                let texel = |t: &[u8]| [0, 2, 4, 6].map(|i| half([t[i], t[i + 1]]));
                return pixels.chunks(8).map(texel).collect();
            }
        }
        panic!("no image");
    }

    fn camera(&self) -> Camera {
        Camera {
            exposure: Exposure::Linear(1.0),
            tonemapping: Tonemapping::None,
            background: Background::Color(LinearRgba::BLACK),
            ..Camera::new(RenderTarget::Surface(self.surface))
        }
    }
}

fn half(bits: [u8; 2]) -> f32 {
    let bits = u32::from(u16::from_le_bytes(bits));
    let (exponent, mantissa) = (bits >> 10 & 31, bits & 1023);
    assert!(exponent < 31 && bits >> 15 == 0, "not a finite light");
    match exponent {
        0 => mantissa as f32 / 1024.0 / 16384.0,
        _ => (1.0 + mantissa as f32 / 1024.0) * 2f32.powi(exponent as i32 - 15),
    }
}

/// Where the ray of a pixel starts and where it goes, in the space the camera is in.
fn ray(camera: &Camera, x: u32, y: u32) -> (DVec3, DVec3) {
    let ndc = |i: u32| (f64::from(i) + 0.5) / f64::from(SIZE) * 2.0 - 1.0;
    let (x, y) = (ndc(x), -ndc(y));
    let turn = camera.rotation.as_dquat();
    match camera.projection {
        Projection::Perspective { fov_y, .. } => {
            let t = f64::from(fov_y * 0.5).tan();
            (camera.position, turn * DVec3::new(x * t, y * t, -1.0))
        }
        Projection::Orthographic { height, .. } => {
            let h = f64::from(height) * 0.5;
            let from = camera.position + turn * DVec3::new(x * h, y * h, 0.0);
            (from, turn * DVec3::NEG_Z)
        }
        other => panic!("{other:?}"),
    }
}

/// How much of the light of a ray is that of the fog after `distance` metres: the density summed up over
/// it, by Simpson's rule in steps that are short for its falloff.
fn amount(fog: &Fog, from: DVec3, direction: DVec3, distance: f64) -> f64 {
    let direction = direction.normalize_or(DVec3::Y);
    let start = f64::from(fog.start);
    if distance <= start {
        return 0.0;
    }
    let density = |t: f64| {
        let y = from.y + direction.y * t - fog.height;
        f64::from(fog.density) * (-f64::from(fog.falloff) * y).exp()
    };
    let steps = 4000;
    let width = (distance - start) / f64::from(steps);
    let sum: f64 = (0..steps)
        .map(|i| {
            let t = start + f64::from(i) * width;
            density(t) + 4.0 * density(t + width * 0.5) + density(t + width)
        })
        .sum();
    1.0 - (-sum * width / 6.0).exp()
}

/// A wall that fills the view, so many metres in front of the camera and square to it.
fn wall(camera: &Camera, distance: f64) -> LargeTransform {
    let turn = camera.rotation.as_dquat();
    let mut at = LargeTransform::from_translation(
        camera.position + turn * DVec3::new(0.0, 0.0, -distance - 0.5),
    );
    at.rotation = camera.rotation;
    at.scale = Vec3::new(
        distance as f32 * 8.0 + 200.0,
        distance as f32 * 8.0 + 200.0,
        1.0,
    );
    at
}

/// A stage with a black wall and a camera, which the tests move.
fn walled(adapter: &Adapter, frame: Option<SpatialFrame>) -> (Stage, Walled) {
    let mut stage = Stage::new(adapter);
    let look = stage.camera();
    let ids = stage.apply(|c| {
        let frame = frame.map(|frame| c.add_spatial_frame(frame));
        let mesh = c.add_mesh(MeshData::cube(1.0).unwrap());
        let material = c.add_material(MaterialDesc {
            base_color: LinearRgba::BLACK,
            unlit: true,
            ..MaterialDesc::default()
        });
        let mut instance = MeshInstance::new(mesh, material, wall(&look, 5.0));
        instance.frame = frame;
        Walled {
            wall: c.spawn_mesh(instance),
            camera: c.spawn_camera(look),
            frame,
        }
    });
    (stage, ids)
}

struct Walled {
    wall: MeshInstanceId,
    camera: CameraId,
    frame: Option<SpatialFrameId>,
}

/// Every eighth pixel has as much fog as the integral says.
fn check(stage: &mut Stage, ids: &Walled, camera: Camera, fog: Fog, distance: f64, what: &str) {
    let (camera, fog) = (
        Camera {
            frame: ids.frame,
            ..camera
        },
        Fog {
            frame: ids.frame,
            color: WHITE,
            ..fog
        },
    );
    stage.apply(|c| {
        c.set_environment(Environment {
            fog: Some(fog),
            ..DARK
        });
        c.update_camera(ids.camera, camera);
        c.set_mesh_transform(ids.wall, wall(&camera, distance));
    });
    let image = stage.image();
    for (x, y) in (0..SIZE * SIZE).map(|i| (i % SIZE, i / SIZE)) {
        if x % 8 != 3 || y % 8 != 3 {
            continue;
        }
        let (from, direction) = ray(&camera, x, y);
        // The direction reaches the wall at `distance` times its length.
        let right = amount(&fog, from, direction, distance * direction.length()) as f32;
        let [r, g, b, a] = image[(y * SIZE + x) as usize];
        assert!(
            (r - right).abs() < 2.0e-3
                && (g - r * 0.5).abs() < 1.0e-3
                && (b - r * 0.25).abs() < 1.0e-3,
            "{what}, pixel {x} {y}: {r} {g} {b} instead of {right}"
        );
        // A capture has no alpha of its own.
        assert_eq!(a, 1.0);
    }
}

/// The cameras, fogs and distances of [`the_fog_is_the_integral_of_its_density`].
fn cases(base: Camera) -> Vec<(Camera, Fog, f64)> {
    let turns = [
        Quat::IDENTITY,
        Quat::from_rotation_x(-0.9),
        Quat::from_rotation_y(2.0) * Quat::from_rotation_x(0.7),
        Quat::from_rotation_x(-1.5),
        Quat::from_rotation_z(0.4),
    ];
    let fog = |density, falloff, height, start| Fog {
        density,
        falloff,
        height,
        start,
        ..Fog::default()
    };
    let mut cases = Vec::new();
    for rotation in turns {
        for (y, fog, distance) in [
            (0.0, fog(0.02, 0.0, 0.0, 0.0), 40.0),
            (2.0, fog(0.02, 0.05, 0.0, 0.0), 40.0),
            (30.0, fog(0.5, 0.2, 0.0, 0.0), 25.0),
            // From under the height of the fog, which is thick there.
            (-20.0, fog(0.001, 0.15, 5.0, 0.0), 30.0),
            // Nearly no falloff: where the closed form divides nothing by nothing.
            (2.0, fog(0.03, 1.0e-6, 0.0, 0.0), 40.0),
            (3.0, fog(0.05, 0.1, 1.0, 12.0), 30.0),
            // All of it is nearer than where the fog starts.
            (3.0, fog(5.0, 0.1, 1.0, 100.0), 10.0),
            // High above a dense layer.
            (900.0, fog(0.4, 0.02, 0.0, 0.0), 850.0),
        ] {
            let camera = Camera {
                position: DVec3::new(3.0, y, -8.0),
                rotation,
                ..base
            };
            cases.push((camera, fog, distance));
            let projection = Projection::Orthographic {
                height: 30.0,
                near: 1.0,
                far: 2000.0,
            };
            cases.push((
                Camera {
                    projection,
                    ..camera
                },
                fog,
                distance,
            ));
        }
    }
    cases
}

#[test]
fn the_fog_is_the_integral_of_its_density() {
    for adapter in gpu::gpu_adapters() {
        let (mut stage, ids) = walled(&adapter, None);
        for (i, (camera, fog, distance)) in cases(stage.camera()).into_iter().enumerate() {
            check(
                &mut stage,
                &ids,
                camera,
                fog,
                distance,
                &format!("case {i}"),
            );
        }
    }
}

/// Far from the origin, where single precision has steps of kilometres, and in the spatial frame of a
/// planet that stands on its head, the fog is the same.
#[test]
fn fog_is_as_exact_far_away_and_in_spatial_frames() {
    for adapter in gpu::gpu_adapters() {
        let far = DVec3::new(-3.0e9, 7.0e9, 4.0e9);
        let turn = DQuat::from_rotation_z(2.6) * DQuat::from_rotation_x(0.7);
        for frame in [None, Some(SpatialFrame::new(far, turn))] {
            let (mut stage, ids) = walled(&adapter, frame);
            for (i, (camera, fog, distance)) in cases(stage.camera()).into_iter().enumerate() {
                if i % 3 != 0 {
                    continue;
                }
                let (mut camera, mut fog) = (camera, fog);
                // Whole metres: exact at any distance.
                let away = if frame.is_some() { DVec3::ZERO } else { far };
                camera.position += away;
                fog.height += away.y;
                let what = format!("case {i}, frame {}", frame.is_some());
                check(&mut stage, &ids, camera, fog, distance, &what);
            }
        }
    }
}

/// Behind everything the ray has no end: the sky and a plain color are seen through all of the fog above
/// the camera, and not at all below the horizon.
#[test]
fn the_background_is_behind_all_of_the_fog() {
    for adapter in gpu::gpu_adapters() {
        let mut stage = Stage::new(&adapter);
        let base = stage.camera();
        let camera = stage.apply(|c| c.spawn_camera(base));
        for background in [Background::Sky, base.background] {
            for (y, falloff, start) in [(2.0, 0.05, 0.0), (40.0, 0.1, 25.0), (0.0, 0.0, 0.0)] {
                for rotation in [Quat::from_rotation_x(0.2), Quat::from_rotation_y(1.0)] {
                    let projection = if y == 40.0 {
                        Projection::Orthographic {
                            height: 10.0,
                            near: 0.1,
                            far: 100.0,
                        }
                    } else {
                        Projection::default()
                    };
                    let look = Camera {
                        position: DVec3::new(0.0, y, 0.0),
                        rotation,
                        background,
                        projection,
                        ..base
                    };
                    let fog = Fog {
                        density: 0.01,
                        falloff,
                        start,
                        color: WHITE,
                        ..Fog::default()
                    };
                    stage.apply(|c| {
                        c.set_environment(Environment {
                            fog: Some(fog),
                            ..DARK
                        });
                        c.update_camera(camera, look);
                    });
                    let image = stage.image();
                    for (x, y) in (0..SIZE).flat_map(|y| [(5, y), (40, y)]) {
                        let (from, direction) = ray(&look, x, y);
                        let up = direction.normalize_or(DVec3::Y).y;
                        // What is left of the density above a place, over the slope of the ray. At the
                        // horizon a ray is as long as it can be drawn.
                        let falloff = f64::from(falloff);
                        let first = 0.01 * (-falloff * (from.y + up * f64::from(start))).exp();
                        let right = if up * falloff < 1.0e-9 {
                            1.0
                        } else {
                            1.0 - (-first / (falloff * up)).exp()
                        };
                        let got = f64::from(image[(y * SIZE + x) as usize][0]);
                        assert!(
                            (got - right).abs() < 3.0e-3,
                            "{look:?} {x} {y}: {got} {right}"
                        );
                    }
                }
            }
        }
    }
}

/// Lamps, the Sun and objects at many distances, for whole pictures.
fn scenery(c: &mut SceneCommands) {
    let mesh = c.add_mesh(MeshData::sphere(1.0, 24, 16).unwrap());
    let floor = c.add_mesh(MeshData::cube(1.0).unwrap());
    let material = c.add_material(MaterialDesc {
        base_color: LinearRgba::rgb(0.8, 0.5, 0.2),
        roughness: 0.4,
        ..MaterialDesc::default()
    });
    for i in 0..12u32 {
        let at = DVec3::new(f64::from(i % 4) * 2.5 - 3.8, 0.0, -4.0 * f64::from(i) - 5.0);
        let at = LargeTransform::from_translation(at);
        let instance = MeshInstance::new(mesh, material, at).with_object(u64::from(i) + 1);
        let _ = c.spawn_mesh(instance);
    }
    let mut at = LargeTransform::from_translation(DVec3::new(0.0, -1.5, -50.0));
    at.scale = Vec3::new(100.0, 1.0, 100.0);
    let _ = c.spawn_mesh(MeshInstance::new(floor, material, at));
    let _ = c.spawn_light(Light::Directional(DirectionalLight {
        illuminance: 3.0,
        ..DirectionalLight::default()
    }));
    let _ = c.spawn_light(Light::Point(PointLight {
        position: DVec3::new(0.0, 2.0, -9.0),
        lumens: 300.0,
        ..PointLight::default()
    }));
}

/// What is lit goes over into the fog by the same part in every channel, and to no other light; the depth
/// prepass changes nothing.
#[test]
fn lit_surfaces_go_over_into_the_fog() {
    for adapter in gpu::gpu_adapters() {
        let mut stage = Stage::new(&adapter);
        let look = Camera {
            background: Background::Sky,
            ..stage.camera()
        };
        let camera = stage.apply(|c| {
            scenery(c);
            c.spawn_camera(look)
        });
        let mut show = |color, active: bool| {
            stage.apply(|c| {
                c.set_environment(Environment {
                    fog: Some(Fog {
                        density: 0.03,
                        color: FogColor::Nits(color),
                        ..Fog::default()
                    }),
                    ..DARK
                });
                c.update_camera(
                    camera,
                    Camera {
                        fog: active,
                        ..look
                    },
                );
            });
            stage.image()
        };
        let (blue, gray) = (
            LinearRgba::rgb(0.1, 0.2, 0.9),
            LinearRgba::rgb(0.5, 0.5, 0.5),
        );
        let (plain, blue_fog, gray_fog) = (show(blue, false), show(blue, true), show(gray, true));
        let mut parts = Vec::new();
        for ((plain, b), g) in plain.iter().zip(&blue_fog).zip(&gray_fog) {
            // Both have `plain * (1 - part)`; the difference is the part times that of the colors.
            let part = (b[2] - g[2]) / (blue.b - gray.b);
            for ((plain, b), light) in plain.iter().zip(b).zip([blue.r, blue.g, blue.b]) {
                let right = plain * (1.0 - part) + light * part;
                assert!((b - right).abs() < 4.0e-3 * right.max(1.0), "{b} {right}");
            }
            parts.push(part);
        }
        assert!(parts.iter().any(|p| *p < 0.2) && parts.iter().any(|p| *p > 0.8));
        let before = {
            stage.frame();
            stage.picture()
        };
        for prepass in [DepthPrepass::On, DepthPrepass::Off] {
            let mut settings = RenderSettings::default();
            settings.set(prepass);
            stage.renderer.apply_settings(settings).unwrap();
            stage.frame();
            assert!(stage.picture() == before, "{prepass:?}");
        }
    }
}

/// Without fog, with fog that a camera does not want, with a density of 0 and in debug views there is no
/// difference, in pixels, draws or passes.
#[test]
fn fog_that_is_off_is_not_there() {
    for adapter in adapters() {
        let mut stage = Stage::new(&adapter);
        let look = stage.camera();
        let camera = stage.apply(|c| {
            scenery(c);
            c.spawn_camera(look)
        });
        let thick = Fog {
            density: 0.1,
            color: WHITE,
            ..Fog::default()
        };
        let none = Fog {
            density: 0.0,
            ..thick
        };
        let mut show = |fog, look: Camera| {
            stage.apply(|c| {
                c.set_environment(Environment { fog, ..DARK });
                c.update_camera(camera, look);
            });
            for _ in 0..3 {
                stage.frame();
            }
            let report = stage.frame();
            assert!(report.warnings.is_empty(), "{:?}", report.warnings);
            let c = report.counters;
            (stage.picture(), c.passes, c.draws, c.upload_bytes)
        };
        let plain = show(None, look);
        assert!(show(Some(thick), Camera { fog: false, ..look }) == plain);
        assert!(show(Some(none), look) == plain);
        let fogged = show(Some(thick), look);
        // A triangle over the plain background, which counts as little as the sky does, and no pass.
        assert_eq!((fogged.1, fogged.2), (plain.1, plain.2));
        assert_eq!(fogged.3, plain.3);
        assert!(!draws(&adapter) || fogged.0 != plain.0);
        for debug_view in [
            DebugView::Normals,
            DebugView::ObjectIds,
            DebugView::Overdraw,
            DebugView::Wireframe,
            DebugView::LightsPerCluster,
            DebugView::LodLevels,
        ] {
            let look = Camera { debug_view, ..look };
            assert!(
                show(Some(thick), look).0 == show(None, look).0,
                "{debug_view:?}"
            );
        }
    }
}

/// Fog that cannot be drawn is left out with a warning, and comes back.
#[test]
fn fog_that_cannot_be_is_left_out_alone() {
    for adapter in adapters() {
        let mut stage = Stage::new(&adapter);
        let look = stage.camera();
        let frame = stage.apply(|c| {
            scenery(c);
            c.set_environment(DARK);
            let _ = c.spawn_camera(look);
            c.add_spatial_frame(SpatialFrame::new(DVec3::Y, DQuat::IDENTITY))
        });
        stage.frame();
        let plain = stage.picture();
        let good = Fog {
            color: WHITE,
            frame: Some(frame),
            ..Fog::default()
        };
        let set = |stage: &mut Stage, fog| {
            stage.apply(|c| {
                c.set_environment(Environment {
                    fog: Some(fog),
                    ..DARK
                });
            });
            stage.frame()
        };
        let told = |report: &FrameReport| {
            let fog = |w: &&RenderWarning| matches!(w, RenderWarning::ContentSkipped { kind, .. } if *kind == "fog");
            report.warnings.iter().filter(fog).count()
        };
        assert_eq!(told(&set(&mut stage, good)), 0);
        let fogged = stage.picture();
        for bad in [
            Fog {
                density: f32::NAN,
                ..good
            },
            Fog {
                density: -1.0,
                ..good
            },
            Fog {
                falloff: f32::INFINITY,
                ..good
            },
            Fog {
                height: f64::NAN,
                ..good
            },
            Fog {
                start: -0.5,
                ..good
            },
            Fog {
                color: FogColor::Nits(LinearRgba::rgb(f32::INFINITY, 0.0, 0.0)),
                ..good
            },
        ] {
            assert_eq!(told(&set(&mut stage, bad)), 1, "{bad:?}");
            assert!(stage.picture() == plain, "{bad:?}");
        }
        assert_eq!(told(&set(&mut stage, good)), 0);
        assert!(stage.picture() == fogged);
        stage.apply(|c| c.remove_spatial_frame(frame));
        assert_eq!(told(&stage.frame()), 1);
        assert!(stage.picture() == plain);
    }
}

/// Heights, densities and falloffs at the ends of what they can be give a finite picture: no light
/// that is not a number.
#[test]
fn extremes_stay_finite() {
    for adapter in gpu::gpu_adapters() {
        let (mut stage, ids) = walled(&adapter, None);
        let base = stage.camera();
        for (y, density, falloff, start) in [
            (1.0e12, 1.0, 1.0, 0.0),
            (-1.0e12, 1.0, 1.0, 0.0),
            (0.0, f32::MAX, 0.0, 0.0),
            (0.0, 1.0e-30, 1.0e6, 0.0),
            (-500.0, 1.0e30, 100.0, 3.0),
            (0.0, 1.0, f32::MAX, 0.0),
            (5.0, 0.01, 0.1, f32::MAX),
        ] {
            for x in [-1.5f32, 0.0, 1.5] {
                let look = Camera {
                    position: DVec3::Y * y,
                    rotation: Quat::from_rotation_x(x),
                    ..base
                };
                stage.apply(|c| {
                    c.set_environment(Environment {
                        fog: Some(Fog {
                            density,
                            falloff,
                            start,
                            color: WHITE,
                            ..Fog::default()
                        }),
                        ..DARK
                    });
                    c.update_camera(ids.camera, look);
                    c.set_mesh_transform(ids.wall, wall(&look, 3.0));
                });
                // `half` refuses what is not finite, and what is less than none.
                for [r, ..] in stage.image() {
                    assert!((0.0..=1.0).contains(&r), "{y} {density} {falloff} {x}: {r}");
                }
            }
        }
    }
}
