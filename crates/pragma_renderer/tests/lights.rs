//! Point and spot lights (DECISIONS.md #86, #87) in pictures: as bright as the formulas say, the same
//! with clusters as without, whatever the view, on every GPU adapter there is.
#![cfg(feature = "3d")]
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss
)]

#[path = "../../pragma_renderer_core/tests/support/gpu.rs"]
mod gpu;

use pragma_renderer::core::{
    BindingBudget, DeviceRequirements, FrameInput, FrameReport, LargeTransform, LightCounts,
    LinearRgba, MaterialDesc, MaterialId, MeshData, MeshId, RenderFeature, RenderLayers,
    RenderSettings, RenderTarget, RenderWarning, Renderer, RendererDescriptor, SceneCommands,
    SpatialFrame, SpatialFrameId, SurfaceDesc, SurfaceId, Tonemapping,
};
use pragma_renderer::d3::{
    Background, Camera, CameraId, DebugView, DepthPrepass, DirectionalLight, Environment, Exposure,
    Light, LightId, LightSettings, MeshInstance, MeshInstanceId, PointLight, Projection, Scene3d,
    Scene3dCommands, Sky, SpotLight,
};
use pragma_renderer::pragma_math::{Affine3, DQuat, DVec3, Quat, Rect, Vec2, Vec3};
use pragma_renderer::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer::pragma_rhi::{self as rhi, Adapter, Backend, Instance, InstanceDescriptor};

const SIZE: u32 = 160;

fn adapters() -> Vec<Adapter> {
    let mut adapters = gpu::gpu_adapters();
    adapters.extend(Instance::new(&InstanceDescriptor::null()).adapters());
    adapters
}

fn draws(adapter: &Adapter) -> bool {
    adapter.info().backend != Backend::Null
}

/// Numbers that look random and are the same in every run.
struct Dice(u64);

impl Dice {
    fn unit(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((z ^ (z >> 31)) >> 11) as f64 / (1u64 << 53) as f64
    }

    fn within(&mut self, reach: f64) -> f64 {
        (self.unit() * 2.0 - 1.0) * reach
    }

    fn turn(&mut self) -> Quat {
        let [y, x, z] = [3.1, 1.5, 3.1].map(|reach| self.within(reach) as f32);
        Quat::from_euler(y, x, z)
    }
}

/// A renderer with one surface, dark but for the lights that a test adds.
struct Stage {
    renderer: Renderer,
    surface: SurfaceId,
    pool: ThreadPool,
    input: FrameInput,
}

impl Stage {
    fn new(adapter: &Adapter, workers: usize, lights: LightSettings) -> Self {
        let features: Vec<Box<dyn RenderFeature>> = vec![Box::new(Scene3d::new())];
        let desc = RendererDescriptor::default();
        Self::with(
            Renderer::new(adapter, &desc, features).unwrap(),
            workers,
            lights,
        )
    }

    fn with(mut renderer: Renderer, workers: usize, lights: LightSettings) -> Self {
        let mut settings = RenderSettings::default();
        settings.set(lights);
        renderer.apply_settings(settings).unwrap();
        let surface = renderer
            .add_offscreen_surface(&SurfaceDesc {
                width: SIZE,
                height: SIZE,
                ..SurfaceDesc::default()
            })
            .unwrap();
        let mut stage = Self {
            renderer,
            surface,
            pool: ThreadPool::new(PoolConfig::default().with_workers(workers)).unwrap(),
            input: FrameInput::fixed(0, 1.0 / 60.0),
        };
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
        });
        stage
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
        assert!(report.presented());
        report
    }

    fn picture(&mut self) -> Vec<u8> {
        self.renderer.read_surface(self.surface).unwrap()
    }

    fn camera(&self) -> Camera {
        Camera {
            exposure: Exposure::Linear(1.0),
            background: Background::Color(LinearRgba::BLACK),
            tonemapping: Tonemapping::None,
            ..Camera::new(RenderTarget::Surface(self.surface))
        }
    }
}

/// What was left out, by kind.
fn skipped(report: &FrameReport) -> Vec<(&'static str, u32)> {
    let skipped = |warning: &RenderWarning| match warning {
        RenderWarning::ContentSkipped { kind, count, .. } => Some((*kind, *count)),
        _ => None,
    };
    report.warnings.iter().filter_map(skipped).collect()
}

fn encoded(linear: f32) -> u8 {
    let v = linear.clamp(0.0, 1.0);
    let v = if v <= 0.003_130_8 {
        v * 12.92
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    };
    (v * 255.0).round() as u8
}

fn pixel(picture: &[u8], x: u32, y: u32) -> [u8; 3] {
    let at = ((y * SIZE + x) * 4) as usize;
    [picture[at], picture[at + 1], picture[at + 2]]
}

/// How far two pictures are apart: the largest step of a channel, and the pixels that differ.
fn apart(a: &[u8], b: &[u8]) -> (u8, usize) {
    assert_eq!(a.len(), b.len());
    let steps = a.iter().zip(b).map(|(a, b)| a.abs_diff(*b)).max();
    let pixels = a.chunks(4).zip(b.chunks(4)).filter(|(a, b)| a != b).count();
    (steps.unwrap(), pixels)
}

/// The radiance of a rough white surface that a light of 1 cd at the distance `d` lights straight on,
/// seen along the light: as `direct_light` of `pragma.lights`.
fn straight_on(d: f32, reach: f32) -> f32 {
    let window = (1.0 - (d / reach).powi(4)).max(0.0).powi(2);
    // Roughness 1: the distribution is 1 / pi, the visibility 1 / 4, the reflectance 0.04.
    let reflected = (1.0 + 0.04 * 0.25) / std::f32::consts::PI;
    reflected * window / (d * d)
}

/// Lamps at the camera, which looks at a white wall: the pixel in the middle has what the formula
/// gives.
#[test]
fn a_lamp_is_as_bright_as_its_lumens() {
    for adapter in adapters() {
        let mut stage = Stage::new(&adapter, 1, LightSettings::default());
        let (wall, _camera, light) = {
            let camera = stage.camera();
            stage.apply(|c| {
                let mesh = c.add_mesh(MeshData::cube(1.0).unwrap());
                let material = c.add_material(MaterialDesc {
                    base_color: LinearRgba::WHITE,
                    roughness: 1.0,
                    metallic: 0.0,
                    ..MaterialDesc::default()
                });
                let mut at = LargeTransform::from_translation(DVec3::ZERO);
                at.scale = Vec3::new(400.0, 400.0, 1.0);
                let instance = MeshInstance::new(mesh, material, at);
                let light = c.spawn_light(Light::Point(PointLight::default()));
                (
                    (c.spawn_mesh(instance), instance),
                    c.spawn_camera(camera),
                    light,
                )
            })
        };
        let four_pi = 4.0 * std::f32::consts::PI;
        let sun = Light::Directional(DirectionalLight {
            direction: Vec3::NEG_Z,
            illuminance: 0.0,
            ..DirectionalLight::default()
        });
        let point = |candela: f32, range: f32| {
            Light::Point(PointLight {
                lumens: candela * four_pi,
                color: LinearRgba::rgb(1.0, 0.5, 0.0),
                range,
                ..PointLight::default()
            })
        };
        let spot = |candela: f32, direction: Vec3| {
            Light::Spot(SpotLight {
                lumens: candela * four_pi,
                color: LinearRgba::rgb(1.0, 0.5, 0.0),
                direction,
                inner_angle: 0.2,
                outer_angle: 0.6,
                ..SpotLight::default()
            })
        };
        // At an angle from the axis of a spot light.
        let aside = |angle: f32| Vec3::new(angle.sin(), 0.0, -angle.cos());
        let part = |angle: f32| {
            let (inner, outer) = (0.2f32.cos(), 0.6f32.cos());
            ((angle.cos() - outer) / (inner - outer))
                .clamp(0.0, 1.0)
                .powi(2)
        };
        // Where the default cutoff of 0.1 lux ends a light.
        let end = |candela: f32| (candela / 0.1).sqrt();
        let cases = [
            (
                2.0,
                point(5.0, f32::INFINITY),
                5.0 * straight_on(2.0, end(5.0)),
            ),
            (
                4.0,
                point(5.0, f32::INFINITY),
                5.0 * straight_on(4.0, end(5.0)),
            ),
            (4.0, point(9.0, 5.0), 9.0 * straight_on(4.0, 5.0)),
            (4.0, point(900.0, 4.0), 0.0),
            (7.2, point(5.0, f32::INFINITY), 0.0),
            (3.0, spot(9.0, aside(0.1)), 9.0 * straight_on(3.0, end(9.0))),
            (
                3.0,
                spot(20.0, aside(0.4)),
                // The pixel's middle is half a pixel beside the axis of the camera.
                20.0 * part(0.4 - 0.0034) * straight_on(3.0, end(20.0)),
            ),
            (3.0, spot(9.0, aside(0.61)), 0.0),
            (3.0, spot(9.0, Vec3::Z), 0.0),
            (3.0, sun, 0.0),
        ];
        for (i, (distance, lamp, expected)) in cases.into_iter().enumerate() {
            stage.apply(|c| {
                let mut at = wall.1.transform;
                at.translation.z = -distance - 0.5;
                c.set_mesh_transform(wall.0, at);
                c.update_light(light, lamp);
            });
            let report = stage.frame();
            assert_eq!(skipped(&report), [], "case {i}");
            let lit = pixel(&stage.picture(), SIZE / 2, SIZE / 2);
            if draws(&adapter) {
                let right = [encoded(expected), encoded(expected * 0.5), 0];
                let near = lit.iter().zip(right).all(|(a, b)| a.abs_diff(b) <= 1);
                assert!(near, "case {i}: {lit:?} instead of {right:?}");
            }
        }
    }
}

/// 500 objects and 150 lights around four cameras, all at a place of the world.
struct Town {
    stage: Stage,
    cameras: [CameraId; 4],
    objects: Vec<MeshInstanceId>,
    lights: Vec<LightId>,
    /// The first one is the place; the others are in it.
    frames: [SpatialFrameId; 4],
    meshes: [MeshId; 3],
    materials: [MaterialId; 3],
}

impl Town {
    fn new(mut stage: Stage, place: DVec3) -> Self {
        let mut dice = Dice(11);
        let surface = stage.surface;
        let mut commands = stage.renderer.commands();
        let c = &mut commands;
        let turn = dice.turn().as_dquat();
        let home = c.add_spatial_frame(SpatialFrame::new(place, turn));
        let inside = [0, 1, 2].map(|_| c.add_spatial_frame(pose(&mut dice).in_frame(home)));
        let frames = [home, inside[0], inside[1], inside[2]];
        // A strip of two joints.
        let points = vec![Vec3::ZERO, Vec3::X * 3.0, Vec3::Y * 3.0, Vec3::splat(3.0)];
        let weights = [[1.0, 0.0], [0.5, 0.5], [0.5, 0.5], [0.0, 1.0]];
        let strip = MeshData::new(points, vec![0, 1, 2, 2, 1, 3])
            .unwrap()
            .with_skin(
                vec![[0, 1, 0, 0]; 4],
                weights.map(|[a, b]| [a, b, 0.0, 0.0]).to_vec(),
            )
            .unwrap();
        let meshes = [
            c.add_mesh(MeshData::cube(1.0).unwrap().with_tolerances(0.0, 1.0)),
            c.add_mesh(MeshData::sphere(0.7, 16, 12).unwrap()),
            c.add_mesh(strip),
        ];
        let materials = [0.2, 0.5, 1.0].map(|roughness| {
            c.add_material(MaterialDesc {
                base_color: LinearRgba::rgb(0.9, 0.8, roughness),
                roughness,
                metallic: if roughness == 0.5 { 1.0 } else { 0.0 },
                ..MaterialDesc::default()
            })
        });
        let objects = (0..500)
            .map(|i| {
                let id = c.spawn_mesh(object(&mut dice, i, &meshes, &materials, &frames));
                let up = Affine3::from_translation(Vec3::Y * (i % 5) as f32);
                c.set_joint_palette(id, &[Affine3::IDENTITY, up]).unwrap();
                id
            })
            .collect();
        let lights = (0..150)
            .map(|i| c.spawn_light(lamp(&mut dice, i, &frames)))
            .collect();
        let cameras = [0, 1, 2, 3].map(|i| c.spawn_camera(look(surface, home, i, 0)));
        stage.renderer.apply(commands).unwrap();
        Self {
            stage,
            cameras,
            objects,
            lights,
            frames,
            meshes,
            materials,
        }
    }

    /// What happens in frame `t`: lights, objects, frames and cameras move, come and go.
    fn step(&mut self, t: u32) {
        let mut dice = Dice(u64::from(t) + 5);
        let surface = self.stage.surface;
        let mut commands = self.stage.renderer.commands();
        let c = &mut commands;
        for (i, id) in (0u32..).zip(self.cameras) {
            c.update_camera(id, look(surface, self.frames[0], i, t));
        }
        for n in 0..15 {
            let i = (dice.unit() * 150.0) as usize;
            let new = lamp(&mut dice, i as u32, &self.frames);
            if n % 2 == 0 {
                c.update_light(self.lights[i], new);
            } else {
                // Its slot may go to another light while earlier frames read it.
                c.despawn_light(self.lights[i]);
                self.lights[i] = c.spawn_light(new);
            }
            let i = (dice.unit() * 500.0) as usize;
            let new = object(
                &mut dice,
                i as u32,
                &self.meshes,
                &self.materials,
                &self.frames,
            );
            c.despawn_mesh(self.objects[i]);
            self.objects[i] = c.spawn_mesh(new);
            c.set_joint_palette(self.objects[i], &[Affine3::IDENTITY; 2])
                .unwrap();
        }
        c.update_spatial_frame(self.frames[1], pose(&mut dice).in_frame(self.frames[0]));
        self.stage.renderer.apply(commands).unwrap();
    }
}

fn pose(dice: &mut Dice) -> SpatialFrame {
    let at = DVec3::new(dice.within(25.0), dice.within(8.0), dice.within(25.0));
    SpatialFrame::new(at, dice.turn().as_dquat())
}

fn object(
    dice: &mut Dice,
    i: u32,
    meshes: &[MeshId; 3],
    materials: &[MaterialId; 3],
    frames: &[SpatialFrameId; 4],
) -> MeshInstance {
    let at = DVec3::new(dice.within(40.0), dice.within(12.0), dice.within(40.0));
    let mut transform = LargeTransform::from_translation(at);
    transform.rotation = dice.turn();
    let mut size = || (0.3 + dice.unit() * 5.0) as f32;
    transform.scale = Vec3::new(size(), size(), size());
    let (mesh, material) = (meshes[(i % 3) as usize], materials[(i / 3 % 3) as usize]);
    MeshInstance::new(mesh, material, transform)
        .in_frame(frames[(i % 7).min(3) as usize])
        .with_object(u64::from(i) + 1)
}

/// Small lamps and huge ones, spot lights of every width, some that not every camera sees.
fn lamp(dice: &mut Dice, i: u32, frames: &[SpatialFrameId; 4]) -> Light {
    let position = DVec3::new(dice.within(40.0), dice.within(12.0), dice.within(40.0));
    let frame = Some(frames[(i % 5).min(3) as usize]);
    let mut part = || dice.unit() as f32;
    let color = LinearRgba::rgb(part(), part(), part());
    let huge = i.is_multiple_of(40);
    let lumens = if huge { 3.0e4 } else { 40.0 + part() * 1_500.0 };
    let range = if i.is_multiple_of(3) {
        1.0 + part() * 20.0
    } else {
        f32::INFINITY
    };
    let layers = if i.is_multiple_of(10) {
        RenderLayers::layer(1)
    } else {
        RenderLayers::ALL
    };
    if i.is_multiple_of(2) {
        return Light::Point(PointLight {
            position,
            frame,
            color,
            lumens,
            range,
            layers,
            shadows: None,
        });
    }
    let outer_angle = 0.05 + part() * 1.52;
    let inner_angle = outer_angle * part();
    Light::Spot(SpotLight {
        position,
        direction: dice.turn().mul_vec3(Vec3::X),
        frame,
        color,
        lumens,
        range,
        inner_angle,
        outer_angle,
        layers,
        shadows: None,
        pattern: None,
    })
}

/// Camera `i` in frame `t`: a part of the picture each, all of them different.
fn look(surface: SurfaceId, home: SpatialFrameId, i: u32, t: u32) -> Camera {
    let corner = Vec2::new((i % 2) as f32 * 0.6, (i / 2) as f32 * 0.4);
    let size = Vec2::new(
        if i.is_multiple_of(2) { 0.6 } else { 0.4 },
        if i < 2 { 0.4 } else { 0.6 },
    );
    Camera {
        position: DVec3::new(f64::from(i) * 9.0, 2.0, f64::from(t) * 1.7),
        frame: Some(home),
        rotation: Quat::from_rotation_y(i as f32 * 1.6 + t as f32 * 0.21),
        projection: match i {
            1 => Projection::Orthographic {
                height: 40.0,
                near: -30.0,
                far: 90.0,
            },
            3 => Projection::Perspective {
                fov_y: 2.4,
                near: 0.01,
            },
            _ => Projection::default(),
        },
        viewport: Some(Rect::from_min_max(corner, corner + size)),
        exposure: Exposure::Linear(0.2),
        background: Background::Color(LinearRgba::rgb(0.1, 0.1, 0.1)),
        object_ids: i == 2,
        layers: if i == 0 {
            RenderLayers::layer(0)
        } else {
            RenderLayers::ALL
        },
        tonemapping: Tonemapping::None,
        ..Camera::new(RenderTarget::Surface(surface))
    }
}

/// Room for every light in every cluster.
fn roomy() -> LightSettings {
    LightSettings {
        max_lights_per_cluster: 255,
        ..LightSettings::default()
    }
}

/// Every pixel looks at every light of its view.
fn all_lights() -> LightSettings {
    LightSettings {
        clusters: [1, 1, 1],
        ..roomy()
    }
}

const PLACES: [DVec3; 2] = [DVec3::ZERO, DVec3::new(3.0e9, -7.0e8, 1.0e9)];

#[test]
fn clusters_change_no_picture() {
    for adapter in adapters() {
        for place in PLACES {
            let settings = [
                all_lights(),
                roomy(),
                LightSettings {
                    clusters: [5, 13, 40],
                    cluster_far: 20.0,
                    ..roomy()
                },
            ];
            let mut towns = settings.map(|s| Town::new(Stage::new(&adapter, 2, s), place));
            let (mut listed, mut lit) = ([0u64; 3], 0);
            for t in 0..10 {
                let mut pictures = Vec::new();
                for (town, listed) in towns.iter_mut().zip(&mut listed) {
                    town.step(t);
                    let report = town.stage.frame();
                    assert_eq!(skipped(&report), []);
                    let lights = report.counters.lights;
                    let per_cluster = if pictures.is_empty() { 1 } else { 16 * 9 * 24 };
                    *listed += u64::from(lights.listed) * 1_000 / per_cluster;
                    pictures.push(town.stage.picture());
                }
                for (i, picture) in pictures.iter().enumerate().skip(1) {
                    let (step, pixels) = apart(&pictures[0], picture);
                    assert!(step <= 1, "{step} in {pixels} pixels, frame {t}, {i}");
                }
                lit += pictures[0].chunks(4).filter(|p| p[0] > 120).count();
            }
            // The test is worth something: a cluster has a small part of the lights.
            assert!(listed[1] * 5 < listed[0], "{listed:?}");
            assert!(!draws(&adapter) || lit > 20_000, "{lit}");
        }
    }
}

/// The same commands give the same frames, whatever the workers, whether the GPU is waited for or
/// not, and after the device was lost.
#[test]
fn frames_with_lights_repeat() {
    for adapter in adapters() {
        let run = |workers: usize, wait: bool, lose: bool| {
            let mut town = Town::new(
                Stage::new(&adapter, workers, LightSettings::default()),
                PLACES[1],
            );
            let mut frames = Vec::new();
            for t in 0..12 {
                town.step(t);
                if lose && t % 5 == 3 {
                    let stage = &mut town.stage;
                    stage.renderer.simulate_device_loss();
                    let lost = stage.renderer.render(&stage.pool, &stage.input);
                    assert!(lost.unwrap_err().is_device_lost());
                    stage.renderer.recover(&adapter).unwrap();
                }
                let report = town.stage.frame();
                if wait {
                    town.stage.renderer.wait_idle().unwrap();
                }
                let seen = (report.capture_hash, report.counters.lights);
                // Reading a picture waits too.
                let picture = (wait || lose || t == 11).then(|| town.stage.picture());
                frames.push((seen, picture));
            }
            frames
        };
        let expected = run(1, true, false);
        for (workers, wait) in [(2, true), (4, true), (4, false)] {
            for (a, b) in expected.iter().zip(run(workers, wait, false)) {
                assert_eq!(a.0, b.0);
                assert!(b.1.is_none() || a.1 == b.1);
            }
        }
        // A hash also holds the uploads, which come again on a new device.
        for (a, b) in expected.iter().zip(run(2, true, true)) {
            assert_eq!(a.0.1, b.0.1);
            assert!(a.1 == b.1);
        }
    }
}

/// A lamp on a ship: the ship moves without an upload for the lamp, and takes its light along.
#[test]
fn a_light_that_does_not_change_uploads_nothing() {
    for adapter in adapters() {
        let mut stage = Stage::new(&adapter, 1, LightSettings::default());
        let camera = stage.camera();
        let (ship, wall, lights) = stage.apply(|c| {
            let ship = c.add_spatial_frame(SpatialFrame::new(DVec3::ZERO, DQuat::IDENTITY));
            let mesh = c.add_mesh(MeshData::cube(1.0).unwrap());
            let material = c.add_material(MaterialDesc::default());
            let mut at = LargeTransform::from_translation(DVec3::new(0.0, 0.0, -4.0));
            at.scale = Vec3::new(3.0, 3.0, 1.0);
            let wall = c.spawn_mesh(MeshInstance::new(mesh, material, at).in_frame(ship));
            let lights: Vec<_> = (0..200)
                .map(|i| {
                    c.spawn_light(Light::Point(PointLight {
                        position: DVec3::new(f64::from(i) * 0.01, 0.0, -2.0),
                        frame: Some(ship),
                        lumens: 5.0,
                        ..PointLight::default()
                    }))
                })
                .collect();
            let camera = Camera {
                exposure: Exposure::Linear(0.2),
                frame: Some(ship),
                ..camera
            };
            let _ = c.spawn_camera(camera);
            (ship, wall, lights)
        });
        // Every frame in flight has its own copy of the ring.
        for _ in 0..4 {
            stage.frame();
        }
        let (still, picture) = (stage.frame(), stage.picture());
        assert_eq!(still.counters.lights.visible, 200);
        // The uniforms of the view, with where each light is from the camera.
        let lamps = 200 * 48;
        let bytes = still.counters.upload_bytes;
        assert!(bytes < lamps + 1_024, "{:?}", still.counters);
        for t in 1..6 {
            stage.apply(|c| {
                let at = DVec3::new(f64::from(t) * 1.0e6, 5.0, 0.0);
                let pose = SpatialFrame::new(at, DQuat::from_rotation_y(f64::from(t)));
                c.update_spatial_frame(ship, pose);
            });
            let moved = stage.frame();
            let bytes = moved.counters.upload_bytes;
            assert!(bytes < lamps + 1_536, "{:?}", moved.counters);
            let (step, _) = apart(&stage.picture(), &picture);
            assert!(step <= 1, "{step}");
        }
        if draws(&adapter) {
            assert!(pixel(&picture, SIZE / 2, SIZE / 2)[0] > 30);
        }
        // One light changes: its slot goes up, and in this frame the lists that it changes.
        for _ in 0..4 {
            stage.frame();
        }
        let before = stage.frame().counters.upload_bytes;
        stage.apply(|c| {
            c.update_light(
                lights[7],
                Light::Point(PointLight {
                    position: DVec3::new(0.07, 0.0, -2.0),
                    frame: Some(ship),
                    lumens: 5.0,
                    color: LinearRgba::RED,
                    ..PointLight::default()
                }),
            );
        });
        assert_eq!(stage.frame().counters.upload_bytes, before + 128);
        // Without the lights it is dark.
        stage.apply(|c| {
            lights.iter().for_each(|&id| c.despawn_light(id));
            let _ = wall;
        });
        let report = stage.frame();
        assert_eq!(report.counters.lights, LightCounts::default());
        assert!(stage.picture().chunks(4).all(|p| p[..3] == [0; 3]));
    }
}

#[test]
fn lights_that_cannot_shine_are_left_out_alone() {
    for adapter in adapters() {
        let mut stage = Stage::new(&adapter, 1, LightSettings::default());
        let camera = stage.camera();
        let lamp = |x: f64| PointLight {
            position: DVec3::new(x, 0.0, -5.0),
            ..PointLight::default()
        };
        let (ship, bad) = stage.apply(|c| {
            let _ = c.spawn_camera(camera);
            let ship = c.add_spatial_frame(SpatialFrame::new(DVec3::ZERO, DQuat::IDENTITY));
            let _ = c.spawn_light(Light::Point(lamp(0.0)));
            let _ = c.spawn_light(Light::Point(PointLight {
                frame: Some(ship),
                ..lamp(1.0)
            }));
            let bad = [
                Light::Point(lamp(f64::NAN)),
                Light::Point(PointLight {
                    lumens: f32::INFINITY,
                    ..lamp(0.0)
                }),
                Light::Point(PointLight {
                    range: f32::NAN,
                    ..lamp(0.0)
                }),
                Light::Spot(SpotLight {
                    outer_angle: f32::NAN,
                    ..SpotLight::default()
                }),
                // These are dark, which is no mistake.
                Light::Point(PointLight {
                    lumens: 0.0,
                    ..lamp(0.0)
                }),
                Light::Point(PointLight {
                    range: -1.0,
                    ..lamp(0.0)
                }),
                Light::Point(PointLight {
                    layers: RenderLayers::NONE,
                    ..lamp(0.0)
                }),
            ];
            (ship, bad.map(|light| c.spawn_light(light)))
        });
        let report = stage.frame();
        assert_eq!(skipped(&report), [("light", 4)]);
        assert_eq!(report.counters.lights.visible, 2);
        stage.apply(|c| c.remove_spatial_frame(ship));
        let report = stage.frame();
        assert_eq!(skipped(&report), [("light", 5)]);
        assert_eq!(report.counters.lights.visible, 1);
        stage.apply(|c| {
            c.update_light(bad[0], Light::Point(lamp(0.0)));
            c.despawn_light(bad[1]);
            c.update_light(bad[2], Light::Directional(DirectionalLight::default()));
            c.despawn_light(bad[3]);
        });
        let report = stage.frame();
        assert_eq!(skipped(&report), [("light", 1)]);
        assert_eq!(report.counters.lights.visible, 2);
    }
}

#[test]
fn more_lights_than_there_is_room_for() {
    for adapter in adapters() {
        let mut stage = Stage::new(&adapter, 2, LightSettings::default());
        let camera = stage.camera();
        let lights = stage.apply(|c| {
            let _ = c.spawn_camera(camera);
            let at = |i: u32| DVec3::new(f64::from(i % 70) * 0.01, 0.0, -5.0);
            (0..5_000)
                .map(|i| {
                    c.spawn_light(Light::Point(PointLight {
                        position: at(i),
                        range: 0.5,
                        ..PointLight::default()
                    }))
                })
                .collect::<Vec<_>>()
        });
        let report = stage.frame();
        let counts = report.counters.lights;
        assert_eq!(counts.visible, 4_096);
        assert_eq!(counts.most, 4_096);
        assert!(counts.overflow > 0);
        let kinds = skipped(&report);
        assert_eq!(kinds[0], ("light", 904));
        assert_eq!(kinds[1], ("light in a full cluster", counts.overflow));
        stage.apply(|c| lights[60..].iter().for_each(|&id| c.despawn_light(id)));
        let report = stage.frame();
        assert_eq!(skipped(&report), []);
        assert_eq!(
            (report.counters.lights.visible, counts.overflow > 0),
            (60, true)
        );

        for bad in [
            LightSettings {
                light_cutoff: f32::NAN,
                ..LightSettings::default()
            },
            LightSettings {
                max_lights_per_cluster: 256,
                ..LightSettings::default()
            },
            LightSettings {
                clusters: [64, 64, 17],
                ..LightSettings::default()
            },
            LightSettings {
                clusters: [16, 0, 24],
                ..LightSettings::default()
            },
            LightSettings {
                cluster_far: 0.0,
                ..LightSettings::default()
            },
        ] {
            let mut settings = RenderSettings::default();
            settings.set(bad);
            assert!(stage.renderer.apply_settings(settings).is_err(), "{bad:?}");
        }
    }
}

/// A light that stops to shine, in whatever way, makes room for one that waits, in the same frame.
#[test]
fn a_light_that_goes_lets_a_waiting_one_in() {
    let desc = RendererDescriptor::default();
    for adapter in adapters() {
        let needs =
            DeviceRequirements::renderer(&adapter, &desc, BindingBudget::default()).unwrap();
        let mut limits = needs.limits;
        limits.max_storage_buffer_binding_size = 64 << 10;
        let device = DeviceRequirements::new(limits, needs.features)
            .request(&adapter, &desc)
            .unwrap();
        let features: Vec<Box<dyn RenderFeature>> = vec![Box::new(Scene3d::new())];
        let renderer =
            Renderer::from_device(device, &desc, features, BindingBudget::default()).unwrap();
        let mut stage = Stage::with(renderer, 1, LightSettings::default());
        let camera = stage.camera();
        // Few reach a cluster, so that the lists fit.
        let lamp = |i: usize, lumens: f32| {
            Light::Point(PointLight {
                position: DVec3::new((i % 24) as f64 - 11.5, (i / 24) as f64 - 11.0, -30.0),
                range: 0.1,
                lumens,
                ..PointLight::default()
            })
        };
        // Room for 512: the last three wait.
        let ids: Vec<_> = stage.apply(|c| {
            let _ = c.spawn_camera(camera);
            (0..515).map(|i| c.spawn_light(lamp(i, 800.0))).collect()
        });
        let seen = |report: &FrameReport| {
            let waiting: u32 = skipped(report).iter().map(|(_, count)| count).sum();
            (report.counters.lights.visible, waiting)
        };
        let set = |stage: &mut Stage, i: usize, lumens: f32| {
            stage.apply(|c| c.update_light(ids[i], lamp(i, lumens)));
        };
        assert_eq!(seen(&stage.frame()), (512, 3));
        for _ in 0..4 {
            stage.frame();
        }
        let full = stage.frame().counters.upload_bytes;

        set(&mut stage, 7, 0.0);
        assert_eq!(seen(&stage.frame()), (512, 2));
        // It shines again, and waits.
        set(&mut stage, 7, 800.0);
        assert_eq!(seen(&stage.frame()), (512, 3));
        // Those that wait are written before and after the one that goes.
        set(&mut stage, 400, 0.0);
        assert_eq!(seen(&stage.frame()), (512, 2));
        // Refused where it stood: it counts with those that wait.
        set(&mut stage, 401, f32::NAN);
        assert_eq!(seen(&stage.frame()), (512, 2));
        stage.apply(|c| c.despawn_light(ids[402]));
        assert_eq!(seen(&stage.frame()), (512, 1));

        // Nothing changed: nothing is written again. Every frame slot has its own ring.
        for _ in 0..4 {
            stage.frame();
        }
        let still = stage.frame();
        assert_eq!(seen(&still), (512, 1));
        assert!(still.counters.upload_bytes <= full);
    }
}

/// A device with the least of everything: views whose lists of lights do not fit stay dark, the rest
/// of the frame is complete.
#[test]
fn lists_of_lights_over_the_limit_fail_alone() {
    for adapter in adapters() {
        let desc = RendererDescriptor::default();
        let needs =
            DeviceRequirements::renderer(&adapter, &desc, BindingBudget::default()).unwrap();
        let mut limits = needs.limits;
        limits.max_storage_buffer_binding_size = 64 << 10;
        let device = DeviceRequirements::new(limits, needs.features)
            .request(&adapter, &desc)
            .unwrap();
        let features: Vec<Box<dyn RenderFeature>> = vec![Box::new(Scene3d::new())];
        let renderer =
            Renderer::from_device(device, &desc, features, BindingBudget::default()).unwrap();
        let mut stage = Stage::with(renderer, 1, LightSettings::default());
        let camera = stage.camera();
        let cameras = stage.apply(|c| {
            let _ = c.spawn_light(Light::Point(PointLight {
                position: DVec3::new(0.0, 0.0, -5.0),
                range: 1.0,
                ..PointLight::default()
            }));
            [0, 1, 2, 3].map(|order| c.spawn_camera(Camera { order, ..camera }))
        });
        let report = stage.frame();
        let kinds = skipped(&report);
        assert!(!kinds.is_empty() && kinds.len() < 4, "{kinds:?}");
        assert!(kinds.iter().all(|kind| *kind == ("lights of a view", 1)));
        assert_eq!(report.counters.views, 4);
        stage.apply(|c| cameras[1..].iter().for_each(|&id| c.despawn_camera(id)));
        assert_eq!(skipped(&stage.frame()), []);
    }
}

#[test]
fn the_debug_view_counts_the_lights_of_clusters() {
    for adapter in adapters() {
        let settings = LightSettings {
            max_lights_per_cluster: 40,
            ..LightSettings::default()
        };
        let mut stage = Stage::new(&adapter, 1, settings);
        let camera = Camera {
            debug_view: DebugView::LightsPerCluster,
            ..stage.camera()
        };
        stage.apply(|c| {
            let mesh = c.add_mesh(MeshData::cube(1.0).unwrap());
            let material = c.add_material(MaterialDesc::default());
            let mut at = LargeTransform::from_translation(DVec3::new(0.0, 0.0, -5.5));
            at.scale = Vec3::new(20.0, 20.0, 1.0);
            let _ = c.spawn_mesh(MeshInstance::new(mesh, material, at));
            let _ = c.spawn_camera(camera);
        });
        let mut seen = Vec::new();
        for more in [0, 1, 30, 20] {
            stage.apply(|c| {
                for _ in 0..more {
                    let _ = c.spawn_light(Light::Point(PointLight {
                        position: DVec3::new(0.0, 0.0, -4.5),
                        range: 1.0,
                        ..PointLight::default()
                    }));
                }
            });
            stage.frame();
            let picture = stage.picture();
            seen.push(pixel(&picture, SIZE / 2 + 1, SIZE / 2 + 1));
            assert_eq!(pixel(&picture, 2, 2), [0; 3]);
        }
        if draws(&adapter) {
            let [none, one, many, full] = seen[..] else {
                panic!("{seen:?}");
            };
            assert_eq!(none, [0; 3]);
            assert!(one[2] > one[0] && one[2] > one[1], "{one:?}");
            assert!(many[0] > 200 && many[2] == 0, "{many:?}");
            assert_eq!(full, [255; 3]);
        }
    }
}

/// Every pixel, object ids and picks included, with the depth prepass as without: all vertex layouts,
/// skinned meshes, debug views, and surfaces in one place.
#[test]
fn a_depth_prepass_changes_no_picture() {
    let modes = [
        DebugView::None,
        DebugView::Normals,
        DebugView::Wireframe,
        DebugView::ObjectIds,
        DebugView::Overdraw,
        DebugView::LightsPerCluster,
    ];
    for adapter in adapters() {
        for place in PLACES {
            let run = |prepass: DepthPrepass| {
                let mut town = Town::new(Stage::new(&adapter, 2, LightSettings::default()), place);
                let mut settings = RenderSettings::default();
                settings.set(prepass);
                town.stage.renderer.apply_settings(settings).unwrap();
                let mut seen = Vec::new();
                for t in 0..12u32 {
                    town.step(t);
                    let (home, surface) = (town.frames[0], town.stage.surface);
                    let (cameras, ids) = (town.cameras, town.objects.clone());
                    let twin = object(
                        &mut Dice(u64::from(t)),
                        t,
                        &town.meshes,
                        &town.materials,
                        &town.frames,
                    );
                    town.stage.apply(|c| {
                        for (i, id) in (0u32..).zip(cameras) {
                            c.update_camera(
                                id,
                                Camera {
                                    debug_view: modes[((i + t) % 6) as usize],
                                    object_ids: i % 2 == 0,
                                    ..look(surface, home, i, t)
                                },
                            );
                        }
                        // Two objects in one place, in different colors.
                        for (i, id) in ids.iter().take(2).enumerate() {
                            let mut twin = twin;
                            twin.material = town.materials[i];
                            c.update_mesh(*id, twin);
                        }
                    });
                    let target = RenderTarget::Surface(surface);
                    for n in 0..4 {
                        let _ = town.stage.renderer.pick(
                            target,
                            (n * 37 + t * 11) % (SIZE / 2),
                            SIZE - 1 - (n * 23 + t * 5) % (SIZE / 2),
                        );
                    }
                    let report = town.stage.frame();
                    assert_eq!(skipped(&report), []);
                    let mut picks = report.picks.clone();
                    picks.sort_by_key(|pick| pick.request.0);
                    seen.push((town.stage.picture(), picks, report.counters.passes));
                }
                seen
            };
            let (without, with) = (run(DepthPrepass::Off), run(DepthPrepass::On));
            let chosen = run(DepthPrepass::Auto);
            for (t, ((a, b), c)) in without.iter().zip(&with).zip(&chosen).enumerate() {
                let (step, pixels) = apart(&a.0, &b.0);
                assert_eq!((step, pixels), (0, 0), "frame {t}");
                assert_eq!(a.1, b.1);
                // One more pass for each view.
                assert_eq!(b.2, a.2 + 4);
                assert_eq!(apart(&a.0, &c.0), (0, 0), "frame {t}");
                assert_eq!(a.1, c.1);
                assert!((a.2..=b.2).contains(&c.2));
            }
        }
    }
}

/// By default a view draws its depth first while a lamp reaches it.
#[test]
fn a_lamp_in_view_turns_the_depth_prepass_on() {
    for adapter in adapters() {
        let mut stage = Stage::new(&adapter, 1, LightSettings::default());
        let camera = stage.camera();
        let lamp = |z| {
            Light::Point(PointLight {
                position: DVec3::new(0.0, 0.0, z),
                range: 2.0,
                ..PointLight::default()
            })
        };
        let id = stage.apply(|c| {
            let _ = c.spawn_camera(camera);
            c.spawn_light(lamp(5.0))
        });
        let behind = stage.frame().counters.passes;
        stage.apply(|c| c.update_light(id, lamp(-5.0)));
        assert_eq!(stage.frame().counters.passes, behind + 1);
        stage.apply(|c| c.despawn_light(id));
        assert_eq!(stage.frame().counters.passes, behind);
    }
}

/// The first lights of a view are read from another place than those after them: a lamp looks the same as the
/// first one and as the last of 300, also in a spatial frame of its own that is turned.
#[test]
fn a_lamp_looks_the_same_whatever_its_number() {
    for adapter in adapters() {
        let pictures = [0u32, 255, 256, 299].map(|others| {
            let mut stage = Stage::new(&adapter, 1, LightSettings::default());
            let camera = stage.camera();
            stage.apply(|c| {
                let mesh = c.add_mesh(MeshData::cube(1.0).unwrap());
                let material = c.add_material(MaterialDesc {
                    base_color: LinearRgba::WHITE,
                    roughness: 0.4,
                    ..MaterialDesc::default()
                });
                let mut at = LargeTransform::from_translation(DVec3::Z * -6.0);
                at.scale = Vec3::new(40.0, 40.0, 1.0);
                let _ = c.spawn_mesh(MeshInstance::new(mesh, material, at));
                let _ = c.spawn_camera(camera);
                for i in 0..others {
                    // In front of the camera, and too weak to reach the wall.
                    let _ = c.spawn_light(Light::Point(PointLight {
                        position: DVec3::new(f64::from(i % 20) * 0.01, 0.0, -2.0),
                        lumens: 10.0,
                        range: 0.5,
                        ..PointLight::default()
                    }));
                }
                let turn = DQuat::from_rotation_y(0.7);
                let place = DVec3::new(0.5, 0.2, -3.0);
                let frame = c.add_spatial_frame(SpatialFrame::new(place, turn));
                let _ = c.spawn_light(Light::Spot(SpotLight {
                    frame: Some(frame),
                    position: DVec3::new(0.1, 0.2, 0.3),
                    direction: Vec3::new(0.5, -0.2, -1.0),
                    lumens: 60.0,
                    color: LinearRgba::rgb(1.0, 0.6, 0.3),
                    inner_angle: 0.2,
                    outer_angle: 0.8,
                    ..SpotLight::default()
                }));
            });
            let mut report = stage.frame();
            for _ in 0..3 {
                report = stage.frame();
            }
            assert_eq!(report.counters.lights.visible, others + 1);
            stage.picture()
        });
        let [first, rest @ ..] = &pictures;
        if draws(&adapter) {
            assert!(first.chunks(4).any(|texel| texel[0] > 60));
        }
        for picture in rest {
            // The place is rounded in the space of the cell or of the view.
            let (steps, pixels) = apart(first, picture);
            println!("{steps} in {pixels}");
            assert!(steps <= 1, "{steps} in {pixels}");
        }
    }
}
