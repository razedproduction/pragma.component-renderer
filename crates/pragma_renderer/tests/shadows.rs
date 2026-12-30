//! Shadows (DECISIONS.md #170, #171): where a ray from the surface to the light says, for the sun and for
//! lamps, near and far from the origin; the same with a cache as without; within their budget; and the
//! same again after a lost device. On every GPU adapter there is; what needs no picture also on the null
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

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

#[path = "../../pragma_renderer_core/tests/support/gpu.rs"]
mod gpu;

use pragma_renderer::core::{
    AlphaMode, Criticality, FrameInput, FrameReport, ImageData, ImageFormat, InitContext,
    LargeTransform, LinearRgba, MaterialDesc, MaterialId, MeshData, MeshId, PrepareContext,
    RenderError, RenderFeature, RenderGraphBuilder, RenderLayers, RenderSettings, RenderTarget,
    RenderWarning, Renderer, RendererDescriptor, SceneCommands, ShaderPackage, ShadowCounts,
    SpatialFrame, SurfaceDesc, SurfaceId, Tonemapping, ViewDesc, ViewIndex,
};
use pragma_renderer::d3::{
    Background, Camera, CameraId, DirectionalLight, Environment, Exposure, Light, LightId,
    MaterialShading, MaterialType, MeshInstance, MeshInstanceId, PointLight, Projection, Scene3d,
    Scene3dCommands, ShadowSettings, Sky, SpotLight, VisibleObjects,
};
use pragma_renderer::pragma_math::{Affine3, DQuat, DVec3, Quat, Vec3};
use pragma_renderer::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer::pragma_rhi::{
    self as rhi, Adapter, Backend, Instance, InstanceDescriptor, NullConfig,
};

static TOON: ShaderPackage = include!("../../../samples/toon_material/shaders/package.rs");
/// It has no variant with `SHADOWS`.
static SOFT: ShaderPackage = include!("../../../samples/soft_materials/shaders/package.rs");

const SIZE: u32 = 160;
const FOV: f32 = 1.0;

fn adapters() -> Vec<Adapter> {
    let mut adapters = gpu::gpu_adapters();
    adapters.extend(Instance::new(&InstanceDescriptor::null()).adapters());
    adapters
}

/// Enough for everything in the first frame.
fn at_once() -> ShadowSettings {
    ShadowSettings {
        max_views_per_frame: 1000,
        sun_distance: 20.0,
        ..ShadowSettings::default()
    }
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

struct Stage {
    fails: Arc<AtomicBool>,
    renderer: Renderer,
    surface: SurfaceId,
    pool: ThreadPool,
    input: FrameInput,
    draws: bool,
    cube: MeshId,
    white: MaterialId,
    /// Whether the test has more shadows than there is room for, and of how many the renderer said so.
    starves: bool,
    starved: Vec<u32>,
}

impl Stage {
    fn new(adapter: &Adapter, workers: usize, shadows: ShadowSettings) -> Self {
        Self::with(adapter, workers, shadows, |_| {})
    }

    fn with(
        adapter: &Adapter,
        workers: usize,
        shadows: ShadowSettings,
        change: impl FnOnce(&mut Scene3d),
    ) -> Self {
        let mut scene = Scene3d::new();
        change(&mut scene);
        let fails = Arc::new(AtomicBool::new(false));
        let last = Box::new(Fails(fails.clone()));
        let features: Vec<Box<dyn RenderFeature>> = vec![Box::new(scene), last];
        let desc = RendererDescriptor::default();
        let mut renderer = Renderer::new(adapter, &desc, features).unwrap();
        let surface = renderer
            .add_offscreen_surface(&SurfaceDesc {
                width: SIZE,
                height: SIZE,
                ..SurfaceDesc::default()
            })
            .unwrap();
        let mut commands = renderer.commands();
        let cube = commands.add_mesh(MeshData::cube(1.0).unwrap());
        let white = commands.add_material(MaterialDesc {
            roughness: 1.0,
            ..MaterialDesc::default()
        });
        let dark = LinearRgba::BLACK;
        commands.set_environment(Environment {
            sky: Sky {
                zenith: dark,
                horizon: dark,
                ground: dark,
            },
            fog: None,
            ..Environment::default()
        });
        renderer.apply(commands).unwrap();
        let mut stage = Self {
            fails,
            renderer,
            surface,
            pool: ThreadPool::new(PoolConfig::default().with_workers(workers)).unwrap(),
            input: FrameInput::fixed(0, 1.0 / 60.0),
            draws: adapter.info().backend != Backend::Null,
            cube,
            white,
            starves: false,
            starved: Vec::new(),
        };
        stage.set(shadows);
        stage
    }

    fn set(&mut self, shadows: ShadowSettings) {
        let mut settings = RenderSettings::default();
        settings.set(shadows);
        self.renderer.apply_settings(settings).unwrap();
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
        for warning in &report.warnings {
            match warning {
                RenderWarning::ContentSkipped {
                    kind: "shadow",
                    count,
                    ..
                } => self.starved.push(*count),
                other => panic!("{other:?}"),
            }
        }
        // Said where shadows are left out, and by no test that does not ask for it.
        assert!(
            self.starves || self.starved.is_empty(),
            "{:?}",
            report.warnings
        );
        report
    }

    fn counts(&mut self) -> ShadowCounts {
        self.frame().counters.shadows
    }

    /// The light of the next frame; nothing where nothing is drawn.
    fn image(&mut self) -> Vec<f32> {
        self.renderer.capture(ViewIndex(0)).unwrap();
        for _ in 0..8 {
            let _ = self.frame();
            if let Some(image) = self.renderer.poll_capture() {
                let pixels = image.unwrap().pixels;
                let green = |t: &[u8]| half([t[2], t[3]]);
                return pixels.chunks(8).map(green).collect();
            }
        }
        assert!(!self.draws, "no image");
        Vec::new()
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
            background: Background::Color(LinearRgba::BLACK),
            ..Camera::new(RenderTarget::Surface(self.surface))
        }
    }

    fn spawn(&mut self, of: &Block) -> MeshInstanceId {
        let instance = self.instance(of);
        self.apply(|c| c.spawn_mesh(instance))
    }

    fn instance(&self, of: &Block) -> MeshInstance {
        MeshInstance::new(self.cube, self.white, of.transform())
    }
}

/// A cube with so many triangles that a shadow map with it is worth keeping.
fn dense(size: f32, triangles: usize) -> MeshData {
    let cube = MeshData::cube(size).unwrap();
    let indices = cube.indices().repeat(triangles / 12 + 1);
    MeshData::new(cube.positions().to_vec(), indices).unwrap()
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

/// A box in the world.
#[derive(Clone, Copy)]
struct Block {
    centre: DVec3,
    turn: Quat,
    size: Vec3,
}

const fn block(centre: [f64; 3], size: [f32; 3]) -> Block {
    Block {
        centre: DVec3::from_array(centre),
        turn: Quat::IDENTITY,
        size: Vec3::from_array(size),
    }
}

impl Block {
    fn transform(&self) -> LargeTransform {
        LargeTransform::new(self.centre, self.turn, self.size)
    }

    fn turned(self, angle: f32) -> Self {
        let turn = Quat::from_rotation_y(angle) * Quat::from_rotation_x(angle * 0.7);
        Self { turn, ..self }
    }

    fn moved(self, by: DVec3) -> Self {
        let centre = self.centre + by;
        Self { centre, ..self }
    }

    fn holds(&self, point: DVec3) -> bool {
        let at = self.turn.as_dquat().conjugate() * (point - self.centre);
        let half = self.size.as_dvec3() * 0.5;
        at.x.abs() < half.x && at.y.abs() < half.y && at.z.abs() < half.z
    }

    /// Where a ray enters it, and the normal there.
    fn hit(&self, from: DVec3, along: DVec3) -> Option<(f64, DVec3)> {
        let back = self.turn.as_dquat().conjugate();
        let (from, along) = (back * (from - self.centre), back * along);
        let half = self.size.as_dvec3() * 0.5;
        let (mut enter, mut leave, mut normal) = (0.0, f64::INFINITY, DVec3::ZERO);
        for unit in [DVec3::X, DVec3::Y, DVec3::Z] {
            let (p, d, h) = (from.dot(unit), along.dot(unit), half.dot(unit));
            let (a, b) = ((-h - p) / d, (h - p) / d);
            if a.min(b) > enter {
                enter = a.min(b);
                normal = unit * -d.signum();
            }
            leave = a.max(b).min(leave);
        }
        (enter > 0.0 && enter < leave).then(|| (enter, self.turn.as_dquat() * normal))
    }
}

fn first(blocks: &[Block], from: DVec3, along: DVec3) -> Option<(f64, DVec3)> {
    let hits = blocks.iter().filter_map(|block| block.hit(from, along));
    hits.min_by(|a, b| a.0.total_cmp(&b.0))
}

/// A floor with things on and over it.
fn yard() -> Vec<Block> {
    vec![
        block([0.0, -0.5, 0.0], [60.0, 1.0, 60.0]),
        block([-1.6, 0.5, 0.0], [1.0, 1.0, 1.0]).turned(0.5),
        block([1.4, 1.2, -1.0], [0.8, 0.8, 0.8]).turned(1.1),
        block([0.2, 1.0, 1.4], [0.3, 2.0, 0.3]),
        block([0.0, 2.2, -2.5], [3.0, 0.2, 0.6]),
    ]
}

/// From where the light comes at a point, in the shadow maps of which this is a texel wide.
enum Source {
    Sun(DVec3),
    Lamp(DVec3),
}

impl Source {
    /// Whether it lights `point`.
    fn lights(&self, blocks: &[Block], point: DVec3) -> bool {
        let (towards, far) = match self {
            Self::Sun(direction) => (-*direction, f64::INFINITY),
            Self::Lamp(at) => (*at - point, 1.0),
        };
        // Nor is there light inside of things.
        !blocks.iter().any(|block| block.holds(point))
            && first(blocks, point, towards).is_none_or(|(at, _)| at > far)
    }

    fn spread(&self, point: DVec3) -> f64 {
        match self {
            Self::Sun(_) => 1.0,
            Self::Lamp(at) => (*at - point).length(),
        }
    }

    fn towards(&self, point: DVec3) -> DVec3 {
        match self {
            Self::Sun(direction) => -*direction,
            Self::Lamp(at) => (*at - point).normalize_or(DVec3::Y),
        }
    }
}

/// Compares what is left of the light in a picture with rays, everywhere but near where a shadow ends;
/// `texel` is what the filter reaches, for a lamp in 1 m. How many pixels were in the light and in the shadow.
fn compare(
    lit: &[f32],
    shadowed: &[f32],
    camera: &Camera,
    blocks: &[Block],
    source: &Source,
    texel: f64,
    what: &str,
) -> [usize; 2] {
    let mut seen = [0, 0];
    let turn = camera.rotation.as_dquat();
    let scale = f64::from((FOV * 0.5).tan());
    // Not all of them: rays take long in a debug build.
    for y in (0..SIZE).step_by(3) {
        for x in (y % 2..SIZE).step_by(3) {
            let at = |i: u32| (f64::from(i) + 0.5) / f64::from(SIZE) * 2.0 - 1.0;
            let along = turn * DVec3::new(at(x) * scale, -at(y) * scale, -1.0);
            let Some((t, normal)) = first(blocks, camera.position, along) else {
                continue;
            };
            let point = camera.position + along * t + normal * 1.0e-4;
            // Some texels of the map, the longer the flatter the light.
            let slant = normal.dot(source.towards(point)).max(0.2);
            let edge = 0.02 + texel / slant * source.spread(point);
            let full = lit[(y * SIZE + x) as usize];
            // Too flat, or too far for any light.
            if normal.dot(source.towards(point)) < 0.2 || full < 1.0e-4 {
                continue;
            }
            let side = if normal.y.abs() < 0.9 {
                DVec3::Y
            } else {
                DVec3::X
            };
            let side = normal.cross(side).normalize_or(DVec3::Y);
            let up = normal.cross(side);
            let near = |a: f64, b: f64| source.lights(blocks, point + side * a + up * b);
            let clear = near(0.0, 0.0);
            // Also what is thinner than the filter.
            let same = (0..48).all(|i| {
                let angle = f64::from(i % 16) * std::f64::consts::FRAC_PI_8;
                let reach = edge * f64::from(i / 16 + 1) / 3.0;
                near(reach * angle.cos(), reach * angle.sin()) == clear
            });
            if !same {
                continue;
            }
            let part = shadowed[(y * SIZE + x) as usize] / full;
            let expected = if clear { 1.0 } else { 0.0 };
            assert!(
                (part - expected).abs() < 0.02,
                "{what} at {x} {y}, {point:?} with {normal:?}: {part} of the light instead of {expected}"
            );
            seen[usize::from(!clear)] += 1;
        }
    }
    seen
}

fn sun(direction: Vec3, shadows: bool) -> Light {
    Light::Directional(DirectionalLight {
        direction,
        illuminance: 3.0,
        shadows,
        ..DirectionalLight::default()
    })
}

fn bulb(position: DVec3) -> PointLight {
    PointLight {
        position,
        lumens: 400.0,
        range: 30.0,
        shadows: Some(1.0),
        ..PointLight::default()
    }
}

fn beam(position: DVec3, to: DVec3, angle: f32) -> SpotLight {
    SpotLight {
        position,
        direction: (to - position).as_vec3(),
        lumens: 400.0,
        range: 30.0,
        inner_angle: angle,
        outer_angle: angle,
        shadows: Some(1.0),
        ..SpotLight::default()
    }
}

fn without(light: Light) -> Light {
    match light {
        Light::Directional(light) => Light::Directional(DirectionalLight {
            shadows: false,
            ..light
        }),
        Light::Point(light) => Light::Point(PointLight {
            shadows: None,
            ..light
        }),
        Light::Spot(light) => Light::Spot(SpotLight {
            shadows: None,
            ..light
        }),
        other => other,
    }
}

fn looking(from: DVec3, to: DVec3) -> Quat {
    Quat::look_to_rh((to - from).as_vec3(), Vec3::Y).conjugate()
}

/// Shadows lie where rays say, on every side of things and from every kind of light, also when the
/// scene is far from the origin.
#[test]
fn shadows_are_where_no_light_arrives() {
    let slanted = Vec3::new(-0.5, -1.0, -0.35).normalize_or(Vec3::NEG_Y);
    let low = Vec3::new(0.9, -0.45, 0.3).normalize_or(Vec3::NEG_Y);
    for adapter in adapters() {
        for place in [DVec3::ZERO, DVec3::new(3.0e6, 40.0, -1.0e6)] {
            let mut stage = Stage::new(&adapter, 2, at_once());
            let blocks: Vec<Block> = yard().iter().map(|b| b.moved(place)).collect();
            for block in &blocks {
                let _ = stage.spawn(block);
            }
            let from = place + DVec3::new(2.5, 4.5, 6.0);
            let from_behind = place + DVec3::new(-4.0, 3.0, -6.0);
            let views = [from, from_behind].map(|from| (from, looking(from, place)));
            let camera = stage.camera(views[0].0, views[0].1);
            let camera_id = stage.apply(|c| c.spawn_camera(camera));
            let lamp = place + DVec3::new(0.4, 3.5, 0.3);
            // Between things, so that each of the six sides has some.
            let among = place + DVec3::new(-0.1, 0.9, -0.6);
            let cases = [
                (sun(slanted, true), Source::Sun(slanted.as_dvec3()), 0.09),
                (sun(low, true), Source::Sun(low.as_dvec3()), 0.09),
                (sun(Vec3::NEG_Y, true), Source::Sun(DVec3::NEG_Y), 0.09),
                (Light::Point(bulb(lamp)), Source::Lamp(lamp), 0.035),
                (Light::Point(bulb(among)), Source::Lamp(among), 0.035),
                (
                    Light::Spot(beam(lamp, place, 0.8)),
                    Source::Lamp(lamp),
                    0.035,
                ),
                (
                    Light::Spot(beam(lamp, place, 1.3)),
                    Source::Lamp(lamp),
                    0.035,
                ),
            ];
            let light = stage.apply(|c| c.spawn_light(cases[0].0));
            for (i, (of, source, texel)) in cases.iter().enumerate() {
                for (position, rotation) in views {
                    let camera = Camera {
                        position,
                        rotation,
                        ..camera
                    };
                    stage.apply(|c| {
                        c.update_camera(camera_id, camera);
                        c.update_light(light, without(*of));
                    });
                    let lit = stage.image();
                    stage.apply(|c| c.update_light(light, *of));
                    let shadowed = stage.image();
                    let counts = stage.counts();
                    assert!(counts.views > 0 && counts.postponed == 0, "{counts:?}");
                    if stage.draws {
                        let seen = compare(
                            &lit,
                            &shadowed,
                            &camera,
                            &blocks,
                            source,
                            *texel,
                            &format!("case {i}"),
                        );
                        assert!(seen[0] > 100 && seen[1] > 10, "case {i}: {seen:?}");
                    }
                }
            }
        }
    }
}

/// A camera without a perspective has one cascade, with the same shadows.
#[test]
fn the_sun_in_a_flat_view() {
    for adapter in adapters() {
        let mut stage = Stage::new(&adapter, 1, at_once());
        let _ = stage.spawn(&block([0.0, -0.5, 0.0], [40.0, 1.0, 40.0]));
        let _ = stage.spawn(&block([0.0, 3.0, 0.0], [2.0, 0.1, 2.0]));
        // 45 degrees: the shadow of what is 3 m up is 3 m beside it.
        let light = sun(Vec3::new(1.0, -1.0, 0.0), true);
        let _ = stage.apply(|c| c.spawn_light(light));
        let camera = Camera {
            projection: Projection::Orthographic {
                height: 12.0,
                near: 0.1,
                far: 50.0,
            },
            ..stage.camera(
                DVec3::new(0.0, 10.0, 0.0),
                Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2),
            )
        };
        let _ = stage.apply(|c| c.spawn_camera(camera));
        let image = stage.image();
        assert_eq!(stage.counts().views, 1);
        if stage.draws {
            // In metres to the right of the middle.
            let at = |x: f32| {
                image[(SIZE / 2 * SIZE + ((x / 12.0 + 0.5) * SIZE as f32) as u32) as usize]
            };
            let open = at(-4.0);
            assert!(open > 0.1);
            for (x, part) in [(1.7, 1.0), (2.3, 0.0), (3.0, 0.0), (3.8, 0.0), (4.3, 1.0)] {
                assert!((at(x) / open - part).abs() < 0.02, "{x}: {}", at(x) / open);
            }
        }
    }
}

/// Things that say so cast none, or have none fall on them; and what lets light through casts none.
#[test]
fn who_casts_and_who_receives() {
    for adapter in adapters() {
        let mut stage = Stage::new(&adapter, 1, at_once());
        let floor = block([0.0, -0.5, 0.0], [20.0, 1.0, 20.0]);
        let lid = block([0.0, 1.0, 0.0], [2.0, 0.1, 2.0]);
        let floor_id = stage.spawn(&floor);
        let lid_id = stage.spawn(&lid);
        let (floor, lid) = (stage.instance(&floor), stage.instance(&lid));
        let _ = stage.apply(|c| c.spawn_light(sun(Vec3::new(1.0, -1.0, 0.0), true)));
        // At the middle of the shadow, past the lid.
        let from = DVec3::new(3.0, 2.0, 0.0);
        let camera = stage.camera(from, looking(from, DVec3::X));
        let camera_id = stage.apply(|c| c.spawn_camera(camera));
        let glass = stage.apply(|c| {
            c.add_material(MaterialDesc {
                alpha: AlphaMode::Blend,
                ..MaterialDesc::default()
            })
        });
        let middle = (SIZE / 2 * SIZE + SIZE / 2) as usize;
        let check = |stage: &mut Stage, floor, lid, dark: bool, casts: bool| {
            stage.apply(|c| {
                c.update_mesh(floor_id, floor);
                c.update_mesh(lid_id, lid);
            });
            let image = stage.image();
            let visible = stage.renderer.frame_data::<VisibleObjects>().unwrap();
            assert_eq!(visible.casts(lid_id), casts);
            if stage.draws {
                assert_eq!(image[middle] < 0.01, dark, "{}", image[middle]);
            }
        };
        check(&mut stage, floor, lid, true, true);
        let no_cast = MeshInstance {
            cast_shadows: false,
            ..lid
        };
        check(&mut stage, floor, no_cast, false, false);
        let no_receive = MeshInstance {
            receive_shadows: false,
            ..floor
        };
        check(&mut stage, no_receive, lid, false, true);
        let clear = MeshInstance {
            material: glass,
            ..lid
        };
        check(&mut stage, floor, clear, false, false);
        let other = MeshInstance {
            layers: RenderLayers::layer(3),
            ..lid
        };
        stage.apply(|c| {
            let layers = RenderLayers::layer(0);
            c.update_camera(camera_id, Camera { layers, ..camera });
        });
        check(&mut stage, floor, other, false, false);
        let hidden = MeshInstance {
            visible: false,
            ..lid
        };
        check(&mut stage, floor, hidden, false, false);
        check(&mut stage, floor, lid, true, true);
    }
}

/// Shadows fall on every kind of material, also on types of one's own that have a shader for it, and what
/// is cut out casts none.
#[test]
fn every_material_has_shadows() {
    let solid = MaterialType::new(&TOON, "toon::solid");
    let cloth = MaterialType::new(&TOON, "toon::cloth")
        .with_two_sides()
        .with_maps();
    let soft = MaterialType::new(&SOFT, SOFT.variants().next().unwrap().0);
    let plain = MaterialDesc {
        roughness: 1.0,
        ..MaterialDesc::default()
    };
    let cut = |alpha: f32| MaterialDesc {
        base_color: LinearRgba::new(1.0, 1.0, 1.0, alpha),
        alpha: AlphaMode::Mask { cutoff: 0.5 },
        ..plain
    };
    let clear = MaterialDesc {
        alpha: AlphaMode::Blend,
        ..plain
    };
    for adapter in adapters() {
        for (name, kind, floor, maps, lid, dark) in [
            ("maps", None, plain, true, plain, true),
            ("cut floor", None, cut(0.9), false, plain, true),
            ("cut maps", None, cut(0.9), true, plain, true),
            ("clear floor", None, clear, false, plain, true),
            ("solid", Some(solid), plain, false, plain, true),
            ("cut solid", Some(solid), cut(0.9), false, plain, true),
            ("clear solid", Some(solid), clear, false, plain, true),
            ("cloth", Some(cloth), plain, true, plain, true),
            ("soft", Some(soft), plain, false, plain, false),
            ("under a hole", None, plain, false, cut(0.4), false),
            ("under the rest", None, plain, false, cut(0.6), true),
        ] {
            let mut of = None;
            let mut stage = Stage::with(&adapter, 1, at_once(), |scene| {
                of = kind.map(|kind| scene.add_material_type(kind));
            });
            let at = [
                block([0.0, -0.5, 0.0], [20.0, 1.0, 20.0]),
                block([0.0, 1.0, 0.0], [2.0, 0.1, 2.0]),
            ];
            let [floor_at, lid_at] = at.map(|block| stage.instance(&block));
            let from = DVec3::new(3.0, 2.0, 0.0);
            let camera = stage.camera(from, looking(from, DVec3::X));
            let lid_id = stage.apply(|c| {
                let white = ImageData::new(ImageFormat::Rgba8Unorm, 1, 1, vec![255; 4]).unwrap();
                let white = c.add_texture(white);
                let floor = c.add_material(MaterialDesc {
                    occlusion_texture: maps.then_some(white),
                    ..floor
                });
                if let Some(of) = of {
                    let mut shading = MaterialShading::new(of);
                    shading.parameters[0] = [3.0, 0.06, 0.0, 0.0];
                    shading.parameters[1] = [1.0; 4];
                    shading.parameters[2] = [1.0, 1.0, 1.0, 2.0];
                    c.set_material_shading(floor, Some(shading));
                }
                let lid = c.add_material(lid);
                let _ = c.spawn_mesh(MeshInstance {
                    material: floor,
                    ..floor_at
                });
                let _ = c.spawn_light(sun(Vec3::new(1.0, -1.0, 0.0), true));
                let _ = c.spawn_camera(camera);
                c.spawn_mesh(MeshInstance {
                    material: lid,
                    ..lid_at
                })
            });
            let with = stage.image();
            stage.apply(|c| c.despawn_mesh(lid_id));
            let without = stage.image();
            if stage.draws {
                let middle = (SIZE / 2 * SIZE + SIZE / 2) as usize;
                assert!(without[middle] > 0.05, "{name}: {}", without[middle]);
                let part = with[middle] / without[middle];
                let expected = if dark { 0.0 } else { 1.0 };
                assert!((part - expected).abs() < 0.02, "{name}: {part}");
            }
        }
    }
}

/// A scene with something that moves around among things that do not.
struct Fair {
    stage: Stage,
    rider: MeshInstanceId,
    lights: Vec<LightId>,
    camera: CameraId,
}

impl Fair {
    fn new(adapter: &Adapter, workers: usize, settings: ShadowSettings, is_static: bool) -> Self {
        Self::on(adapter, workers, settings, is_static, true)
    }

    /// `floor`: that casts a shadow as well, so that there is something everywhere in its maps.
    fn on(
        adapter: &Adapter,
        workers: usize,
        settings: ShadowSettings,
        is_static: bool,
        floor: bool,
    ) -> Self {
        let mut stage = Stage::new(adapter, workers, settings);
        for (at, block) in yard().iter().enumerate() {
            let instance = MeshInstance {
                is_static,
                cast_shadows: at > 0 || floor,
                ..stage.instance(block)
            };
            let _ = stage.apply(|c| c.spawn_mesh(instance));
        }
        let rider = stage.spawn(&ride(0));
        let from = DVec3::new(2.5, 4.5, 6.0);
        let camera = stage.camera(from, looking(from, DVec3::ZERO));
        let camera = stage.apply(|c| c.spawn_camera(camera));
        let lights = stage.apply(|c| {
            vec![
                c.spawn_light(sun(Vec3::new(-0.5, -1.0, -0.35), true)),
                c.spawn_light(Light::Point(bulb(DVec3::new(0.4, 3.5, 0.3)))),
                c.spawn_light(Light::Spot(beam(
                    DVec3::new(-3.0, 4.0, 2.0),
                    DVec3::ZERO,
                    0.5,
                ))),
            ]
        });
        Self {
            stage,
            rider,
            lights,
            camera,
        }
    }

    fn step(&mut self, t: u32) {
        let rider = self.rider;
        self.stage
            .apply(|c| c.set_mesh_transform(rider, ride(t).transform()));
    }
}

fn ride(t: u32) -> Block {
    let angle = f64::from(t) * 0.35;
    let at = [angle.cos() * 1.3, 1.6, angle.sin() * 1.3];
    block(at, [0.4, 0.4, 0.4]).turned(angle as f32)
}

/// What does not move is drawn once and then taken from the cache; the pictures are the same.
#[test]
fn the_cache_of_what_does_not_move_changes_no_picture() {
    for adapter in adapters() {
        let mut plain = Fair::new(&adapter, 1, at_once(), false);
        let mut cached = Fair::new(&adapter, 1, at_once(), true);
        let mut from_cache = 0;
        for t in 1..8 {
            plain.step(t);
            cached.step(t);
            let (a, b) = (plain.stage.image(), cached.stage.image());
            assert!(a == b, "step {t}");
            plain.step(t + 100);
            cached.step(t + 100);
            let (a, b) = (plain.stage.counts(), cached.stage.counts());
            assert_eq!((a.cached, a.cache_draws, a.drawn), (0, 0, b.drawn));
            assert!(b.drawn > 0 && b.cached <= b.drawn);
            if t > 2 {
                assert!(b.instances < a.instances || a.drawn == 0, "{a:?} {b:?}");
            }
            from_cache += b.cached;
        }
        assert!(from_cache > 10, "{from_cache}");
        // Nothing moves, nothing is drawn; the picture stays.
        let still = cached.stage.image();
        let counts = cached.stage.counts();
        assert_eq!((counts.drawn, counts.draws, counts.postponed), (0, 0, 0));
        assert!(counts.views > 3 && counts.lights == 2, "{counts:?}");
        assert!(still == cached.stage.image());
        // One of those that said they would not moves after all.
        let moved = block([0.0, 1.0, 3.0], [0.5, 2.0, 0.5]);
        for fair in [&mut plain, &mut cached] {
            let instance = MeshInstance {
                is_static: true,
                ..fair.stage.instance(&moved)
            };
            let id = fair.stage.apply(|c| c.spawn_mesh(instance));
            let _ = fair.stage.frame();
            let there = moved.moved(DVec3::X).transform();
            fair.stage.apply(|c| c.set_mesh_transform(id, there));
        }
        plain.step(20);
        cached.step(20);
        assert!(plain.stage.image() == cached.stage.image());
    }
}

/// What rests has its part of the maps kept without having said that it never moves: the pictures are those of a scene
/// where nothing had the time for that, also after something that rested moves, comes or goes.
#[test]
fn what_rests_is_kept_and_changes_no_picture() {
    for adapter in adapters() {
        let mut fair = Fair::new(&adapter, 1, at_once(), false);
        let mut t = 0;
        // Until the cache is used, whenever that is, and then what is drawn once more from the start.
        let rests = |fair: &mut Fair, t: &mut u32| {
            let found = (0..2000).find(|_| {
                *t += 1;
                fair.step(*t);
                let counts = fair.stage.counts();
                counts.cached > 0 && counts.cache_draws == 0
            });
            assert!(found.is_some(), "nothing comes from the cache");
        };
        let same = |fair: &mut Fair, others: &[Block], t: u32, what: &str| {
            fair.step(t);
            let mut fresh = Fair::new(&adapter, 1, at_once(), false);
            for other in others {
                let _ = fresh.stage.spawn(other);
            }
            fresh.step(t);
            assert!(fair.stage.image() == fresh.stage.image(), "{what}");
        };
        let one = block([0.0, 1.0, 3.0], [0.5, 2.0, 0.5]);
        let id = fair.stage.spawn(&one);
        rests(&mut fair, &mut t);
        same(&mut fair, &[one], t, "resting");
        same(&mut fair, &[one], t + 5, "the place where the rider was");
        // It rested, and is somewhere else now.
        let there = one.moved(DVec3::X);
        fair.stage
            .apply(|c| c.set_mesh_transform(id, there.transform()));
        for i in 0..4 {
            t += 1;
            same(&mut fair, &[there], t, &format!("moved {i}"));
        }
        rests(&mut fair, &mut t);
        same(&mut fair, &[there], t, "resting again");
        fair.stage.apply(|c| c.despawn_mesh(id));
        for i in 0..4 {
            t += 1;
            same(&mut fair, &[], t, &format!("gone {i}"));
        }
        // The one that moves leaves, and nothing of it stays in the maps.
        rests(&mut fair, &mut t);
        let away = LargeTransform::new(DVec3::new(0.0, -500.0, 0.0), Quat::IDENTITY, Vec3::ONE);
        let mut fresh = Fair::new(&adapter, 1, at_once(), false);
        for fair in [&mut fair, &mut fresh] {
            let rider = fair.rider;
            fair.stage.apply(|c| c.set_mesh_transform(rider, away));
        }
        assert!(
            fair.stage.image() == fresh.stage.image(),
            "the rider is gone"
        );
    }
}

/// A pixel of `a` that is another light than in `b`, and not just that of a pixel up to two farther on: so it is not at
/// the edge of a shadow.
fn off_edges(a: &[f32], b: &[f32]) -> Option<usize> {
    let side = SIZE as usize;
    (0..a.len()).find(|&at| {
        let (x, y) = (at % side, at / side);
        let rows = y.saturating_sub(2)..(y + 3).min(side);
        let around = rows.flat_map(|y| &b[y * side..][x.saturating_sub(2)..(x + 3).min(side)]);
        let (least, most) = around.fold((f32::MAX, 0.0f32), |(least, most), n| {
            (least.min(*n), most.max(*n))
        });
        a[at] < least - 0.002 || a[at] > most + 0.002
    })
}

/// A cascade that moves on takes along what it has. After hundreds of steps, there and back, the map is as one that is
/// drawn anew but for rounding: with something that moves over what is new in it, with tiles of other sizes at other places meanwhile, and
/// when something that rested comes, moves or goes in the same frame.
#[test]
fn cascades_that_move_on_are_as_drawn_anew() {
    for adapter in adapters() {
        // In the floor, where nobody sees them.
        let specks = |fair: &mut Fair| {
            let (white, mesh) = (fair.stage.white, dense(0.1, 4_000));
            fair.stage.apply(|c| {
                let mesh = c.add_mesh(mesh);
                for at in 0..12 {
                    let (x, z) = (f64::from(at % 4) * 3.0 - 4.0, f64::from(at / 4) * 3.0 - 4.0);
                    let place = LargeTransform::from_translation(DVec3::new(x, -0.5, z));
                    let _ = c.spawn_mesh(MeshInstance::new(mesh, white, place));
                }
            });
        };
        let sizes = [256, 512, 128].map(|cascade_size| ShadowSettings {
            cascade_size,
            ..at_once()
        });
        let mut size = sizes[0];
        let mut fair = Fair::on(&adapter, 1, size, false, false);
        let place = |t: u32| {
            // There and back, across and along, up and down: near cascades take a step in most frames.
            let part = f64::from(t.abs_diff(240)) / 240.0;
            DVec3::new(6.0 - 7.0 * part, 4.5 - part, 2.0 + 5.0 * part)
        };
        let look = |fair: &mut Fair, t: u32| {
            let camera = fair.camera;
            let from = place(t);
            let desc = fair
                .stage
                .camera(from, looking(DVec3::new(2.5, 4.5, 6.0), DVec3::ZERO));
            fair.stage.apply(|c| c.update_camera(camera, desc));
            fair.step(t);
        };
        specks(&mut fair);
        let one = block([0.0, 1.0, 3.0], [0.5, 2.0, 0.5]);
        let mut others = vec![(fair.stage.spawn(&one), one)];
        for _ in 0..80 {
            fair.stage.input = fair.stage.input.next(1.0 / 60.0);
            look(&mut fair, 0);
            let _ = fair.stage.frame();
            fair.step(1);
            let _ = fair.stage.frame();
        }
        let (mut moved_on, mut whole) = (0, 0);
        for t in 0..=480 {
            look(&mut fair, t);
            if t % 60 == 30 {
                // What rested goes, moves or comes while the cascades move on.
                let next = one.moved(DVec3::X * f64::from(t % 7) * 0.4 - DVec3::Z * 2.0);
                match t / 60 % 3 {
                    0 => {
                        let (id, block) = &mut others[0];
                        *block = next;
                        fair.stage
                            .apply(|c| c.set_mesh_transform(*id, next.transform()));
                    }
                    1 => others.push((fair.stage.spawn(&next), next)),
                    _ => {
                        let (id, _) = others.pop().unwrap();
                        fair.stage.apply(|c| c.despawn_mesh(id));
                    }
                }
            }
            if t % 100 == 99 {
                size = sizes[(t / 100 % 3) as usize];
                fair.stage.set(size);
            }
            let compared = t % 60 == 30 || t % 48 == 0;
            if !compared {
                let counts = fair.stage.counts();
                moved_on += counts.moved_on;
                whole += counts.cache_draws - counts.moved_on;
                continue;
            }
            let mut fresh = Fair::on(&adapter, 1, size, false, false);
            specks(&mut fresh);
            for (_, block) in &others {
                let _ = fresh.stage.spawn(block);
            }
            look(&mut fresh, t);
            let (a, b) = (fair.stage.image(), fresh.stage.image());
            let apart = a.iter().zip(&b).filter(|(a, b)| a != b).count();
            // At the edges of shadows a texel that was drawn from a step farther on may be rounded the other way; how
            // many are is up to the device. It does not add up: nothing is drawn from what was drawn before.
            assert!(apart * 200 <= a.len(), "step {t}: {apart} pixels");
            if let Some(at) = off_edges(&a, &b) {
                panic!("step {t}: pixel {at} is {} and not {}", a[at], b[at]);
            }
        }
        assert!(moved_on > 60 && moved_on > whole, "{moved_on} {whole}");
    }
}

/// Where next to nothing stands, a cascade that moves on copies next to nothing; what was in the maps before does not
/// stay there as a ghost.
#[test]
fn cascades_that_move_on_leave_no_ghosts() {
    for adapter in adapters() {
        let settings = ShadowSettings {
            cascades: 1,
            cascade_size: 256,
            ..at_once()
        };
        let scene = |t: u32| {
            let mut stage = Stage::new(&adapter, 1, settings);
            let ground = MeshInstance {
                cast_shadows: false,
                ..stage.instance(&yard()[0])
            };
            let _ = stage.apply(|c| c.spawn_mesh(ground));
            stage.cube = stage.apply(|c| c.add_mesh(dense(1.0, 9_000)));
            let _ = stage.spawn(&block([0.0, 0.5, 0.0], [0.4, 1.0, 0.4]));
            let mover = stage.spawn(&ride(t).moved(DVec3::X * 3.0));
            let desc = stage.camera(DVec3::ZERO, Quat::IDENTITY);
            let camera = stage.apply(|c| {
                let _ = c.spawn_light(sun(Vec3::new(-0.5, -1.0, -0.35), true));
                c.spawn_camera(desc)
            });
            (stage, mover, camera)
        };
        let step = |(stage, mover, camera): &mut (Stage, MeshInstanceId, CameraId), t: u32| {
            let way = DVec3::new(f64::from(t.abs_diff(100)) * 0.05, 0.0, 0.0);
            let from = DVec3::new(0.0, 7.0, 9.0);
            let desc = stage.camera(from + way, looking(from, DVec3::ZERO));
            let place = ride(t).moved(DVec3::X * 3.0).transform();
            stage.apply(|c| {
                c.update_camera(*camera, desc);
                c.set_mesh_transform(*mover, place);
            });
        };
        let mut walks = scene(0);
        for _ in 0..80 {
            step(&mut walks, 0);
            let _ = walks.0.frame();
            step(&mut walks, 1);
            let _ = walks.0.frame();
        }
        let mut moved_on = 0;
        for t in 0..200 {
            step(&mut walks, t);
            let steps = walks.0.counts().moved_on;
            moved_on += steps;
            if steps > 0 {
                let mut fresh = scene(t);
                step(&mut fresh, t);
                let (a, b) = (walks.0.image(), fresh.0.image());
                if let Some(at) = off_edges(&a, &b) {
                    panic!("step {t}: pixel {at} is {} and not {}", a[at], b[at]);
                }
            }
        }
        assert!(moved_on > 3, "{moved_on}");
    }
}

/// Of a field of things that stand still, a cascade that moves on draws those at its new edge, and not the ones that it
/// leaves behind.
#[test]
fn a_cascade_that_moves_on_draws_its_edge() {
    let adapter = Instance::new(&InstanceDescriptor::null())
        .adapters()
        .remove(0);
    let settings = ShadowSettings {
        cascades: 1,
        ..at_once()
    };
    let mut stage = Stage::new(&adapter, 1, settings);
    let mesh = dense(1.0, 1200);
    stage.cube = stage.apply(|c| c.add_mesh(mesh));
    for i in 0..900 {
        let place = [f64::from(i % 30) - 15.0, 0.0, f64::from(i / 30) - 15.0];
        let _ = stage.spawn(&block(place.map(|n| n * 2.0), [1.8; 3]));
    }
    let look = |x: f64| {
        let from = DVec3::new(x, 4.0, 6.0);
        (from, looking(from, from - DVec3::new(0.0, 4.0, 6.0)))
    };
    let (from, turn) = look(0.0);
    let desc = stage.camera(from, turn);
    let camera = stage.apply(|c| {
        let _ = c.spawn_light(sun(Vec3::new(0.0, -1.0, 0.0), true));
        c.spawn_camera(desc)
    });
    let whole = stage.counts().instances;
    let (mut moved_on, mut most) = (0, 0);
    for t in 0..400 {
        // First in a small circle, until what stands still is known to.
        let x = if t < 100 {
            f64::from(t % 2) * 8.0
        } else {
            f64::from(t - 100) * 0.1
        };
        let (from, turn) = look(x);
        let desc = stage.camera(from, turn);
        stage.apply(|c| c.update_camera(camera, desc));
        let counts = stage.counts();
        if t > 100 && counts.moved_on > 0 {
            moved_on += counts.moved_on;
            most = most.max(counts.instances);
        }
    }
    assert!(whole > 100 && moved_on > 3, "{whole} {moved_on}");
    assert!(most * 7 < whole, "{most} of {whole}");
}

/// A lamp that turns has the same shadows: a point light in every way, a spot light about its own axis.
#[test]
fn lamps_that_turn_draw_nothing_anew() {
    for adapter in adapters() {
        let mut stage = Stage::new(&adapter, 1, at_once());
        for block in yard() {
            let _ = stage.spawn(&block);
        }
        let from = DVec3::new(2.5, 4.5, 6.0);
        let camera = stage.camera(from, looking(from, DVec3::ZERO));
        let wheel = stage.apply(|c| {
            let _ = c.spawn_camera(camera);
            let place = DVec3::new(0.4, 3.5, 0.3);
            let wheel = c.add_spatial_frame(SpatialFrame::new(place, DQuat::IDENTITY));
            let _ = c.spawn_light(Light::Point(PointLight {
                frame: Some(wheel),
                ..bulb(DVec3::ZERO)
            }));
            let axis = DVec3::new(0.3, -0.9, 0.1);
            for angle in [0.5, 1.4] {
                let _ = c.spawn_light(Light::Spot(SpotLight {
                    frame: Some(wheel),
                    ..beam(DVec3::ZERO, axis, angle)
                }));
            }
            wheel
        });
        let before = stage.image();
        let _ = stage.frame();
        assert_eq!(stage.counts().lights, 3);
        let axis = DVec3::new(0.3, -0.9, 0.1).normalize_or(DVec3::NEG_Y);
        for i in 1..200 {
            let turn = DQuat::from_axis_angle(axis, f64::from(i) * 0.37);
            let place = DVec3::new(0.4, 3.5, 0.3);
            stage.apply(|c| c.update_spatial_frame(wheel, SpatialFrame::new(place, turn)));
            let counts = stage.counts();
            assert_eq!((counts.drawn, counts.postponed), (0, 0), "turn {i}");
        }
        let after = stage.image();
        let apart = before.iter().zip(&after);
        let apart = apart.filter(|(a, b)| (*a - *b).abs() > 0.002).count();
        assert_eq!(apart, 0);
    }
}

/// One that moves now and then has to rest longer each time, so that the cache is not filled again and again for it.
#[test]
fn what_moves_now_and_then_does_not_fill_the_cache_each_time() {
    let adapter = Instance::new(&InstanceDescriptor::null())
        .adapters()
        .remove(0);
    let mut fair = Fair::new(&adapter, 1, at_once(), false);
    let one = block([0.0, 1.0, 3.0], [0.5, 2.0, 0.5]);
    let id = fair.stage.spawn(&one);
    let mut fills = Vec::new();
    for t in 0..2400u32 {
        fair.step(t);
        if t % 40 == 0 {
            let there = one.moved(DVec3::X * f64::from(t / 40 % 2));
            fair.stage
                .apply(|c| c.set_mesh_transform(id, there.transform()));
        }
        fills.push(fair.stage.counts().cache_draws);
    }
    let of = |from: usize| fills[from..from + 800].iter().sum::<u32>();
    assert!(of(0) > 0, "the cache is never filled");
    // It never rests for the 60 frames that it needs now.
    assert_eq!(of(1600), 0, "{fills:?}");
    fair.step(2400);
    assert!(fair.stage.counts().cached > 0);
}

/// The cache for what rests takes memory that can be spared, says nothing where there is none, goes when others need it
/// and comes again.
#[test]
fn the_cache_of_what_rests_leaves_memory_to_others() {
    let with = |memory_budget| {
        let null = NullConfig {
            memory_budget,
            ..NullConfig::default()
        };
        let desc = InstanceDescriptor {
            null,
            ..InstanceDescriptor::null()
        };
        Instance::new(&desc).adapters().remove(0)
    };
    let settings = ShadowSettings {
        atlas_size: 4096,
        ..at_once()
    };
    // `Stage::frame` fails at any warning.
    let mut poor = Fair::new(&with(110 << 20), 1, settings, false);
    for t in 0..200 {
        poor.step(t);
        let counts = poor.stage.counts();
        assert_eq!((counts.cached, counts.cache_draws), (0, 0), "step {t}");
        assert!(counts.lights == 2 && counts.drawn > 0);
    }
    let mut rich = Fair::new(&with(320 << 20), 1, settings, false);
    let mut t = 0;
    let until_cached = |fair: &mut Fair, t: &mut u32| {
        let found = (0..2000).find(|_| {
            *t += 1;
            fair.step(*t);
            fair.stage.counts().cached > 0
        });
        assert!(found.is_some(), "nothing comes from the cache");
    };
    until_cached(&mut rich, &mut t);
    // Of use more than once, so that the shadow maps fill it at once where something else comes into view.
    for _ in 0..4 {
        t += 1;
        rich.step(t);
        assert!(rich.stage.counts().cached > 0);
    }
    // More and more comes, 5 MiB each time, until the cache makes room for it: nothing is refused. Nothing moves
    // meanwhile, so that what the shadow maps show was found out while there was room.
    let used = |fair: &Fair| fair.stage.renderer.device().memory_budget().unwrap().used;
    let bytes = vec![0u8; 1024 * 1024 * 4];
    let mut ballast = Vec::new();
    loop {
        let before = used(&rich);
        let image = ImageData::new(ImageFormat::Rgba8Unorm, 1024, 1024, bytes.clone()).unwrap();
        ballast.push(rich.stage.apply(|c| c.add_texture(image)));
        assert!(ballast.len() < 64, "the cache never goes");
        for _ in 0..61 {
            let _ = rich.stage.frame();
        }
        if used(&rich) + (32 << 20) < before {
            break;
        }
    }
    // Nothing changes, and the cascades of the sun move on with the camera: what was known to rest asks for no cache.
    for i in 0..200 {
        let camera = rich.camera;
        let from = DVec3::new(2.5 + f64::from(i) * 0.1, 4.5, 6.0);
        let moved = rich.stage.camera(from, looking(from, DVec3::ZERO));
        rich.stage.apply(|c| c.update_camera(camera, moved));
        let counts = rich.stage.counts();
        assert_eq!((counts.cached, counts.cache_draws), (0, 0), "camera {i}");
    }
    rich.stage.apply(|c| {
        for texture in ballast {
            c.remove_texture(texture);
        }
    });
    until_cached(&mut rich, &mut t);
}

/// Without memory for the cache everything is drawn anew, in every frame and not only in the first: what
/// stands still keeps its shadow. A smaller atlas, for which there is room, has a cache again.
#[test]
fn no_room_for_the_cache_takes_no_shadow_away() {
    let adapter = |memory_budget| {
        let null = NullConfig {
            memory_budget,
            ..NullConfig::default()
        };
        let desc = InstanceDescriptor {
            null,
            ..InstanceDescriptor::null()
        };
        Instance::new(&desc).adapters().remove(0)
    };
    let sized = |atlas_size| ShadowSettings {
        atlas_size,
        cascade_size: 512,
        lamp_size: 512,
        ..at_once()
    };
    let render = |fair: &mut Fair| {
        let stage = &mut fair.stage;
        let report = stage.renderer.render(&stage.pool, &stage.input).unwrap();
        stage.input = stage.input.next(1.0 / 60.0);
        assert!(report.quarantined.is_empty(), "{:?}", report.quarantined);
        let makes_room = report.makes_room;
        (report.counters.shadows, report.warnings.len(), makes_room)
    };
    // An atlas of 4096 has 64 MiB.
    let mut plain = Fair::new(&adapter(1 << 30), 1, sized(4096), false);
    let mut poor = Fair::new(&adapter(110 << 20), 1, sized(4096), true);
    let mut refused = 0;
    let mut anew = false;
    for t in 0..8 {
        plain.step(t);
        poor.step(t);
        let ((a, ..), (b, warnings, makes_room)) = (render(&mut plain), render(&mut poor));
        assert!(a.drawn > 0 && b.lights == 2, "step {t}: {b:?}");
        assert_eq!((b.cached, b.cache_draws), (0, 0), "step {t}");
        // The first refusal gives back the atlas too, and the frame after it draws it anew.
        if !anew {
            assert_eq!((a.drawn, a.instances), (b.drawn, b.instances), "step {t}");
        }
        assert!(!makes_room || t < 3, "step {t}");
        anew = makes_room;
        refused += usize::from(warnings != 0);
    }
    assert!(refused > 4, "warned in {refused} frames");
    poor.stage.set(sized(1024));
    let mut from_cache = 0;
    for t in 8..14 {
        poor.step(t);
        let (counts, warnings, _) = render(&mut poor);
        assert_eq!(warnings, 0, "step {t}");
        from_cache += counts.cached;
    }
    assert!(from_cache > 0);
    // Turned off and on again it is tried once more, and refused once more.
    poor.stage.set(ShadowSettings {
        enabled: false,
        ..sized(4096)
    });
    assert_eq!(render(&mut poor).1, 0);
    poor.stage.set(sized(4096));
    // What was replaced has its memory for some more frames, so that not even the atlas has room. That is
    // no answer for good.
    let back = (0..400).find(|_| render(&mut poor).0.lights == 2);
    assert!(back.is_some());
    let _ = render(&mut plain);
    for t in 14..20 {
        plain.step(t);
        poor.step(t);
        let ((a, ..), (b, warnings, makes_room)) = (render(&mut plain), render(&mut poor));
        assert_eq!((b.cached, b.cache_draws), (0, 0));
        assert!(t == 14 || anew || a.instances == b.instances, "{a:?} {b:?}");
        anew = makes_room;
        assert!(t < 17 || warnings != 0);
    }
}

/// The device would give the memory for the cache, but then little were left for all else: it is not asked for. A
/// program hears why, and that is no reason to go to a lower level (DECISIONS.md #233).
#[test]
fn a_cache_leaves_a_quarter_of_the_memory() {
    // An atlas of 4096 has 64 MiB, and its cache as many.
    for (megabytes, room) in [(160u64, false), (256, true)] {
        let desc = InstanceDescriptor {
            null: NullConfig {
                memory_budget: megabytes << 20,
                ..NullConfig::default()
            },
            ..InstanceDescriptor::null()
        };
        let adapter = Instance::new(&desc).adapters().remove(0);
        let mut fair = Fair::new(&adapter, 1, at_once(), true);
        let mut last = None;
        for t in 0..30 {
            fair.step(t);
            let stage = &mut fair.stage;
            let report = stage.renderer.render(&stage.pool, &stage.input).unwrap();
            stage.input = stage.input.next(1.0 / 60.0);
            assert!(!report.is_out_of_memory() && !report.makes_room, "step {t}");
            last = Some((report.counters.shadows.cached, report.warnings.len()));
        }
        let (cached, warnings) = last.unwrap();
        assert_eq!((cached > 0, warnings), (room, usize::from(!room)));
        let now = fair.stage.renderer.device().memory_budget().unwrap();
        let least = now.limit.min(now.budget) / if room { 8 } else { 4 };
        assert!(now.available() >= least, "{megabytes}: {now:?}");
    }
}

/// The memory of a replaced atlas is there again after some frames. A cache that was refused until then comes
/// after all, and begins empty.
#[test]
fn a_smaller_atlas_has_its_cache_at_once() {
    for megabytes in (84..=120).step_by(4) {
        let desc = InstanceDescriptor {
            null: NullConfig {
                memory_budget: megabytes << 20,
                ..NullConfig::default()
            },
            ..InstanceDescriptor::null()
        };
        let adapter = Instance::new(&desc).adapters().remove(0);
        let sized = |atlas_size| ShadowSettings {
            atlas_size,
            cascade_size: 512,
            lamp_size: 512,
            ..at_once()
        };
        let mut fair = Fair::new(&adapter, 1, sized(4096), true);
        fair.step(0);
        let render = |fair: &mut Fair| {
            let stage = &mut fair.stage;
            let report = stage.renderer.render(&stage.pool, &stage.input).unwrap();
            stage.input = stage.input.next(1.0 / 60.0);
            let refused = report.warnings.iter().any(|warning| {
                matches!(warning, RenderWarning::ContentSkipped { kind, .. } if *kind == "shadow cache")
            });
            (report.counters.shadows, refused)
        };
        let _ = render(&mut fair);
        fair.stage.set(sized(2048));
        let mut filled = false;
        for t in 1..40 {
            fair.step(t);
            let (counts, refused) = render(&mut fair);
            assert!(!refused, "{megabytes} MiB, step {t}");
            if counts.cached != 0 && !filled {
                filled = true;
                assert_eq!(
                    counts.cached, counts.cache_draws,
                    "{megabytes} MiB, step {t}"
                );
            }
        }
        assert!(filled, "{megabytes} MiB");
    }
}

/// The shadow of a skinned mesh follows its pose, though nothing else of it changes, also if it was said
/// not to move.
#[test]
fn the_shadow_of_a_skinned_mesh_follows_its_pose() {
    for adapter in adapters() {
        for is_static in [false, true] {
            let mut stage = Stage::new(&adapter, 1, at_once());
            let _ = stage.spawn(&block([0.0, -0.5, 0.0], [20.0, 1.0, 20.0]));
            // Something that stands still beside it, for the cache.
            let post = MeshInstance {
                is_static: true,
                ..stage.instance(&block([-4.0, 1.0, 0.0], [0.3, 2.0, 0.3]))
            };
            let from = DVec3::new(0.0, 7.0, 7.0);
            let camera = stage.camera(from, looking(from, DVec3::ZERO));
            let white = stage.white;
            let id = stage.apply(|c| {
                let cube = MeshData::cube(1.0).unwrap();
                let points = cube.positions().len();
                let skinned = cube
                    .with_skin(
                        vec![[1, 0, 0, 0]; points],
                        vec![[1.0, 0.0, 0.0, 0.0]; points],
                    )
                    .unwrap();
                let mesh = c.add_mesh(skinned);
                let _ = c.spawn_mesh(post);
                let _ = c.spawn_light(sun(Vec3::NEG_Y, true));
                let _ = c.spawn_camera(camera);
                let place = LargeTransform::from_translation(DVec3::new(0.0, 2.0, 0.0));
                c.spawn_mesh(MeshInstance {
                    is_static,
                    ..MeshInstance::new(mesh, white, place)
                })
            });
            // The floor under the cube, in the light and in its shadow. The cube hides none of the two.
            let pixel = |x: f64| {
                let to = camera.rotation.as_dquat().conjugate() * (DVec3::X * x - from);
                let scale = f64::from((FOV * 0.5).tan()) * -to.z;
                let at = |n: f64| ((n / scale + 1.0) * 0.5 * f64::from(SIZE)) as usize;
                at(-to.y) * SIZE as usize + at(to.x)
            };
            for x in [0.0f32, 2.0, 2.0, -2.0, 0.0] {
                let pose = [
                    Affine3::IDENTITY,
                    Affine3::from_translation(Vec3::new(x, 0.0, 0.0)),
                ];
                stage.apply(|c| c.set_joint_palette(id, &pose).unwrap());
                let counts = stage.counts();
                let image = stage.image();
                assert!(counts.views > 0);
                if stage.draws {
                    for place in [-2.0, 0.0, 2.0] {
                        let light = image[pixel(place)];
                        let dark = f64::from(x) == place;
                        assert_eq!(light < 0.01, dark, "{is_static} {x} at {place}: {light}");
                    }
                }
            }
            // A pose alone draws the tiles again, and without a new one nothing does.
            assert_eq!(stage.counts().drawn, 0);
            let up = Affine3::from_translation(Vec3::Y * 0.5);
            stage.apply(|c| {
                c.set_joint_palette(id, &[Affine3::IDENTITY, up]).unwrap();
            });
            assert!(stage.counts().drawn > 0);
        }
    }
}

/// A material with holes draws the tiles again in which it is, when its holes may be others: its values, or
/// its texture. Other materials do not.
#[test]
fn holes_that_change_change_the_shadow() {
    let image = |alpha| ImageData::new(ImageFormat::Rgba8Unorm, 1, 1, vec![255, 255, 255, alpha]);
    let holed = |alpha| MaterialDesc {
        base_color: LinearRgba::new(1.0, 1.0, 1.0, alpha),
        alpha: AlphaMode::Mask { cutoff: 0.5 },
        ..MaterialDesc::default()
    };
    for adapter in adapters() {
        let mut stage = Stage::new(&adapter, 1, at_once());
        let _ = stage.spawn(&block([0.0, -0.5, 0.0], [20.0, 1.0, 20.0]));
        let lid = stage.instance(&block([0.0, 1.0, 0.0], [2.0, 0.1, 2.0]));
        let far = stage.instance(&block([0.0, -40.0, 0.0], [1.0, 1.0, 1.0]));
        let from = DVec3::new(3.0, 2.0, 0.0);
        let camera = stage.camera(from, looking(from, DVec3::X));
        let (texture, leaf, other, plain) = stage.apply(|c| {
            let texture = c.add_texture(image(255).unwrap());
            let leaf = c.add_material(MaterialDesc {
                base_color_texture: Some(texture),
                ..holed(1.0)
            });
            let other = c.add_material(holed(1.0));
            let plain = c.add_material(MaterialDesc::default());
            for (material, at) in [(leaf, lid), (other, far), (plain, far)] {
                let _ = c.spawn_mesh(MeshInstance { material, ..at });
            }
            let _ = c.spawn_light(sun(Vec3::new(1.0, -1.0, 0.0), true));
            let _ = c.spawn_camera(camera);
            (texture, leaf, other, plain)
        });
        let middle = (SIZE / 2 * SIZE + SIZE / 2) as usize;
        let dark = |stage: &mut Stage, expected: bool, what: &str| {
            let image = stage.image();
            if stage.draws {
                let light = image[middle];
                assert_eq!(light < 0.01, expected, "{what}: {light}");
            }
        };
        dark(&mut stage, true, "full");
        assert_eq!(stage.counts().drawn, 0);
        for step in 1..4u8 {
            stage.apply(|c| {
                let tint = f32::from(step) * 0.2;
                c.replace_material(other, holed(1.0 - tint * 0.1));
                c.replace_material(
                    plain,
                    MaterialDesc {
                        roughness: tint,
                        ..MaterialDesc::default()
                    },
                );
            });
            assert_eq!(stage.counts().drawn, 0, "another material");
        }
        stage.apply(|c| c.replace_texture(texture, image(0).unwrap()));
        assert!(stage.counts().drawn > 0, "another texture");
        dark(&mut stage, false, "an empty texture");
        stage.apply(|c| c.replace_texture(texture, image(255).unwrap()));
        dark(&mut stage, true, "a full texture");
        stage.apply(|c| {
            c.replace_material(
                leaf,
                MaterialDesc {
                    base_color_texture: Some(texture),
                    ..holed(0.4)
                },
            );
        });
        assert!(stage.counts().drawn > 0, "other values");
        dark(&mut stage, false, "faint");
    }
}

/// What a frame should have drawn into the maps is drawn by the next one when that frame came to nothing.
#[test]
fn a_frame_that_failed_leaves_no_holes() {
    for adapter in adapters() {
        for fail_at in [0, 1, 3] {
            let mut good = Fair::new(&adapter, 1, at_once(), true);
            let mut bad = Fair::new(&adapter, 1, at_once(), true);
            for t in 0..=fail_at {
                good.step(t);
                bad.step(t);
                if t == fail_at {
                    let stage = &mut bad.stage;
                    stage.fails.store(true, Ordering::Relaxed);
                    for _ in 0..2 {
                        let failed = stage.renderer.render(&stage.pool, &stage.input);
                        assert!(failed.is_err());
                    }
                    stage.fails.store(false, Ordering::Relaxed);
                }
                assert!(good.stage.image() == bad.stage.image(), "{fail_at} {t}");
            }
        }
    }
}

/// The same picture whatever the number of workers, in the same order of draws, and after a lost device.
#[test]
fn shadows_repeat() {
    for adapter in adapters() {
        let run = |workers: usize, lost: bool| {
            let settings = ShadowSettings {
                max_views_per_frame: 5,
                sun_distance: 30.0,
                ..ShadowSettings::default()
            };
            let mut fair = Fair::new(&adapter, workers, settings, true);
            let mut hashes = Vec::new();
            for t in 0..12 {
                fair.step(t);
                if lost && t == 6 {
                    let stage = &mut fair.stage;
                    stage.renderer.simulate_device_loss();
                    let lost = stage.renderer.render(&stage.pool, &stage.input);
                    assert!(lost.unwrap_err().is_device_lost());
                    stage.renderer.recover(&adapter).unwrap();
                }
                hashes.push(fair.stage.frame().capture_hash);
            }
            for _ in 0..40 {
                let _ = fair.stage.frame();
            }
            assert_eq!(fair.stage.counts().postponed, 0);
            (hashes, fair.stage.image())
        };
        let first = run(1, false);
        assert!(first == run(3, false));
        assert!(first == run(4, false));
        assert!(first.1 == run(2, true).1, "after a lost device");
    }
}

/// A frame draws no more than it may, the rest follows, and nothing is drawn when all is done.
#[test]
fn a_frame_keeps_to_its_budget() {
    for adapter in adapters() {
        let settings = ShadowSettings {
            max_views_per_frame: 6,
            sun_distance: 30.0,
            ..ShadowSettings::default()
        };
        let mut stage = Stage::new(&adapter, 1, settings);
        stage.starves = true;
        for block in yard() {
            let _ = stage.spawn(&block);
        }
        let from = DVec3::new(0.0, 6.0, 12.0);
        let camera = stage.camera(from, looking(from, DVec3::ZERO));
        // More than have a number.
        let lights: Vec<LightId> = stage.apply(|c| {
            let _ = c.spawn_camera(camera);
            let _ = c.spawn_light(sun(Vec3::new(-0.5, -1.0, -0.35), true));
            (0..80)
                .map(|i| {
                    let at = DVec3::new(f64::from(i % 10) - 4.5, 1.7, f64::from(i / 10) - 4.0);
                    c.spawn_light(Light::Point(PointLight {
                        range: 2.5,
                        ..bulb(at)
                    }))
                })
                .collect()
        });
        let mut frames = 0;
        loop {
            let counts = stage.counts();
            assert!(counts.drawn <= 6, "{counts:?}");
            assert!(counts.lights <= 64);
            frames += 1;
            assert!(frames < 300, "never done: {counts:?}");
            if counts.drawn == 0 && counts.postponed == 0 {
                // Those without a number.
                assert_eq!((counts.lights, counts.starved), (64, 16), "{counts:?}");
                break;
            }
        }
        for _ in 0..30 {
            let counts = stage.counts();
            assert_eq!((counts.drawn, counts.lights), (0, 64), "{counts:?}");
        }
        // Those that go make room for those that wait.
        stage.apply(|c| {
            for light in &lights[..40] {
                c.despawn_light(*light);
            }
        });
        for _ in 0..100 {
            let _ = stage.frame();
        }
        let counts = stage.counts();
        assert_eq!((counts.lights, counts.starved, counts.drawn), (40, 0, 0));
        // Once, not in every frame.
        assert_eq!(stage.starved, [16]);
    }
}

/// Where the atlas has too little room the lights that matter get it, and their shadows come and go
/// slowly.
#[test]
fn shadows_fade_when_lights_change_places() {
    for adapter in adapters() {
        // Room for one point light beside the smallest cascades.
        let settings = ShadowSettings {
            atlas_size: 1024,
            cascades: 1,
            cascade_size: 512,
            lamp_size: 512,
            fade: 0.5,
            ..at_once()
        };
        let mut stage = Stage::new(&adapter, 1, settings);
        stage.starves = true;
        let _ = stage.spawn(&block([0.0, -0.5, 0.0], [30.0, 1.0, 30.0]));
        for x in [-3.0, 3.0] {
            let _ = stage.spawn(&block([x, 1.0, 0.0], [1.0, 0.1, 1.0]));
        }
        let from = DVec3::new(0.0, 7.0, 7.0);
        let camera = stage.camera(from, looking(from, DVec3::ZERO));
        // 9 of them: 54 tiles, and the smallest cascade leaves room for 48.
        let lamps: Vec<PointLight> = (0..9)
            .map(|i| PointLight {
                range: 8.0,
                shadows: Some(if i == 0 { 1.0 } else { 2.0 }),
                ..bulb(DVec3::new(f64::from(i) * 0.75 - 3.0, 2.0, 0.0))
            })
            .collect();
        let lights: Vec<LightId> = stage.apply(|c| {
            let _ = c.spawn_camera(camera);
            let _ = c.spawn_light(sun(Vec3::NEG_Y, true));
            lamps
                .iter()
                .map(|lamp| c.spawn_light(Light::Point(*lamp)))
                .collect()
        });
        for _ in 0..60 {
            let _ = stage.frame();
        }
        let counts = stage.counts();
        assert_eq!((counts.lights, counts.starved), (8, 1), "{counts:?}");
        let before = stage.image();
        // The first one matters the most now, and the light is the same.
        stage.apply(|c| {
            let first = PointLight {
                shadows: Some(50.0),
                ..lamps[0]
            };
            c.update_light(lights[0], Light::Point(first));
        });
        let mut last = before.clone();
        let mut largest = 0.0f32;
        for _ in 0..90 {
            let image = stage.image();
            for (a, b) in image.iter().zip(&last) {
                largest = largest.max((a - b).abs() / a.max(*b).max(0.05));
            }
            last = image;
        }
        let counts = stage.counts();
        assert_eq!((counts.lights, counts.starved), (8, 1), "{counts:?}");
        assert_eq!(stage.starved, [1]);
        if stage.draws {
            let whole = before
                .iter()
                .zip(&last)
                .map(|(a, b)| (a - b).abs() / a.max(*b).max(0.05));
            let whole = whole.fold(0.0, f32::max);
            assert!(whole > 0.15, "nothing changed: {whole}");
            assert!(largest < whole * 0.4, "a step of {largest} out of {whole}");
        }
    }
}

/// Lamps and casters in a frame that moves keep their shadows.
#[test]
fn shadows_in_a_moving_frame() {
    for adapter in adapters() {
        let mut images = Vec::new();
        for pose in [
            SpatialFrame::new(DVec3::ZERO, DQuat::IDENTITY),
            SpatialFrame::new(DVec3::new(5.0e6, -300.0, 77.0), DQuat::from_rotation_y(1.0)),
        ] {
            let mut stage = Stage::new(&adapter, 1, at_once());
            let from = DVec3::new(2.5, 4.5, 6.0);
            let camera = stage.camera(from, looking(from, DVec3::ZERO));
            let instances: Vec<_> = yard().iter().map(|b| stage.instance(b)).collect();
            let ship = stage.apply(|c| {
                let ship = c.add_spatial_frame(SpatialFrame::new(DVec3::X, DQuat::IDENTITY));
                for instance in instances {
                    let _ = c.spawn_mesh(MeshInstance {
                        frame: Some(ship),
                        ..instance
                    });
                }
                let _ = c.spawn_camera(Camera {
                    frame: Some(ship),
                    ..camera
                });
                let _ = c.spawn_light(Light::Point(PointLight {
                    frame: Some(ship),
                    ..bulb(DVec3::new(0.4, 3.5, 0.3))
                }));
                ship
            });
            let _ = stage.frame();
            stage.apply(|c| c.update_spatial_frame(ship, pose));
            images.push(stage.image());
        }
        let apart = images[0].iter().zip(&images[1]);
        let apart = apart
            .filter(|(a, b)| (*a - *b).abs() > 0.02 * a.max(0.05))
            .count();
        // At the edges of shadows, where the texels lie as before but not to the last digit.
        assert!(apart < 40, "{apart} pixels");
    }
}

/// Whoever uses no shadows has none of it.
#[test]
fn nothing_without_a_light_that_wants_them() {
    for adapter in adapters() {
        let mut fair = Fair::new(&adapter, 1, at_once(), true);
        let with = fair.stage.image();
        let off = ShadowSettings {
            enabled: false,
            ..at_once()
        };
        fair.stage.set(off);
        let lit = fair.stage.image();
        assert_eq!(fair.stage.counts(), ShadowCounts::default());
        fair.stage.set(at_once());
        assert!(with == fair.stage.image());
        let small = ShadowSettings {
            atlas_size: 1024,
            cascade_size: 256,
            lamp_size: 256,
            ..at_once()
        };
        fair.stage.set(small);
        let _ = fair.stage.image();
        assert!(fair.stage.counts().lights == 2);
        for light in std::mem::take(&mut fair.lights) {
            fair.stage.apply(|c| c.despawn_light(light));
        }
        let report = fair.stage.frame();
        assert_eq!(report.counters.shadows, ShadowCounts::default());
        if fair.stage.draws {
            assert!(with != lit);
        }
    }
}

#[test]
fn settings_that_make_no_sense_are_refused() {
    let adapter = Instance::new(&InstanceDescriptor::null())
        .adapters()
        .remove(0);
    let mut stage = Stage::new(&adapter, 1, at_once());
    let good = ShadowSettings::default();
    for bad in [
        ShadowSettings {
            atlas_size: 3000,
            ..good
        },
        ShadowSettings {
            atlas_size: 512,
            ..good
        },
        ShadowSettings {
            atlas_size: 16_384,
            ..good
        },
        ShadowSettings {
            max_views_per_frame: 0,
            ..good
        },
        ShadowSettings {
            cascades: 0,
            ..good
        },
        ShadowSettings {
            cascades: 5,
            ..good
        },
        ShadowSettings {
            cascade_size: 4096,
            ..good
        },
        ShadowSettings {
            lamp_size: 64,
            ..good
        },
        ShadowSettings {
            sun_distance: f32::NAN,
            ..good
        },
        ShadowSettings {
            caster_distance: -1.0,
            ..good
        },
        ShadowSettings {
            fade: f32::INFINITY,
            ..good
        },
        ShadowSettings {
            normal_bias: -0.1,
            ..good
        },
        ShadowSettings {
            light_bias: 17.0,
            ..good
        },
    ] {
        let mut settings = RenderSettings::default();
        settings.set(bad);
        assert!(stage.renderer.apply_settings(settings).is_err(), "{bad:?}");
    }
    let _ = stage.frame();
}

/// Under something that lets a part of the light through there is that part, from the sun and from a lamp: exactly
/// where the filter covers the pattern, and nearly for the parts between. Who does not ask for it has no shadow.
#[test]
fn a_pattern_as_dense_as_the_surface() {
    for adapter in gpu::gpu_adapters() {
        let from = DVec3::new(0.0, 2.0, 5.0);
        let turn = looking(from, DVec3::ZERO);
        for light in [
            sun(Vec3::NEG_Y, true),
            Light::Spot(beam(DVec3::new(0.0, 7.0, 0.0), DVec3::ZERO, 0.6)),
        ] {
            let mut stage = Stage::new(&adapter, 1, at_once());
            let camera = stage.camera(from, turn);
            let floor = block([0.0, -0.5, 0.0], [60.0, 1.0, 60.0]);
            let _ = stage.spawn(&floor);
            let glass = |alpha: f32, pattern_shadow| MaterialDesc {
                base_color: LinearRgba::new(0.5, 0.5, 0.5, alpha),
                alpha: AlphaMode::Blend,
                pattern_shadow,
                ..MaterialDesc::default()
            };
            let mut plate = stage.instance(&block([0.0, 3.0, 0.0], [4.0, 0.05, 4.0]));
            let material = stage.apply(|c| {
                let _ = c.spawn_camera(camera);
                let _ = c.spawn_light(light);
                let material = c.add_material(glass(0.5, false));
                plate.material = material;
                let _ = c.spawn_mesh(plate);
                material
            });
            let mut show = |desc| {
                stage.apply(|c| c.replace_material(material, desc));
                stage.image()
            };
            let lit = show(glass(0.5, false));
            let dark = show(MaterialDesc::default());
            // Nothing of it is there, all of it hides everything.
            assert!(show(glass(0.0, true)) == lit && show(glass(1.0, true)) == dark);
            for (alpha, most) in [
                (0.25, 0.01),
                (0.5, 0.01),
                (0.75, 0.01),
                (0.1, 0.16),
                (0.4, 0.16),
                (0.65, 0.16),
            ] {
                let image = show(glass(alpha, true));
                let (mut count, mut sum, mut worst) = (0, 0.0, 0.0f32);
                for y in 0..SIZE {
                    for x in 0..SIZE {
                        let at = (y * SIZE + x) as usize;
                        let place = |i: u32| (f64::from(i) + 0.5) / f64::from(SIZE) * 2.0 - 1.0;
                        let scale = f64::from((FOV * 0.5).tan());
                        let along = DVec3::new(place(x) * scale, -place(y) * scale, -1.0);
                        let along = turn.as_dquat() * along;
                        let point = from + along * (-from.y / along.y);
                        // In the full shadow of the plate, whose edge is not all.
                        if along.y > -0.05 || point.x.abs() > 1.6 || point.z.abs() > 1.6 {
                            continue;
                        }
                        assert!(dark[at] < lit[at] * 0.02);
                        let through = image[at] / lit[at];
                        count += 1;
                        sum += through;
                        worst = worst.max((through - (1.0 - alpha)).abs());
                    }
                }
                let mean = sum / count as f32;
                println!(
                    "{alpha}: {mean:.4} of the light, at most {worst:.3} away, {count} pixels"
                );
                assert!(count > 1000 && (mean - (1.0 - alpha)).abs() < 0.012);
                assert!(worst < most, "{worst}");
            }
        }
    }
}

/// Who asks for the pattern is drawn as before, with light or without.
#[test]
fn a_pattern_leaves_the_surface_alone() {
    for adapter in gpu::gpu_adapters() {
        let mut stage = Stage::new(
            &adapter,
            1,
            ShadowSettings {
                enabled: false,
                ..at_once()
            },
        );
        let camera = stage.camera(DVec3::new(0.0, 1.0, 5.0), Quat::IDENTITY);
        let floor = block([0.0, -0.5, 0.0], [60.0, 1.0, 60.0]);
        let _ = stage.spawn(&floor);
        let mut plate = stage.instance(&block([0.0, 1.0, 0.0], [2.0, 2.0, 0.1]));
        plate.material = stage.apply(|c| {
            let _ = c.spawn_camera(camera);
            let _ = c.spawn_light(sun(Vec3::new(0.0, -0.7, -0.7), true));
            c.add_material(MaterialDesc::default())
        });
        stage.apply(|c| c.spawn_mesh(plate));
        for unlit in [false, true] {
            let mut show = |alpha, pattern_shadow| {
                let desc = MaterialDesc {
                    base_color: LinearRgba::new(0.9, 0.5, 0.5, alpha),
                    alpha: AlphaMode::Blend,
                    unlit,
                    pattern_shadow,
                    ..MaterialDesc::default()
                };
                stage.apply(|c| c.replace_material(plate.material, desc));
                stage.image()
            };
            let usual = show(0.4, false);
            assert!(usual != show(0.0, false));
            assert!(usual == show(0.4, true), "unlit: {unlit}");
        }
    }
}

/// Shadows of lamps that are too faint next to the sun are not looked up. Even of many such lamps together no
/// more light arrives by that than a 256th of the pixel's, though it would be ten times as much without shadows
/// (DECISIONS.md #238).
#[test]
fn faint_lamps_together_keep_their_shadows() {
    const LAMPS: usize = 48;
    let from = DVec3::new(0.0, 6.0, 0.01);
    let floor = block([0.0, -0.5, 0.0], [60.0, 1.0, 60.0]);
    // Between the lamps and the floor, out of the way of the sun and the camera.
    let roof = block([0.0, 9.0, 0.0], [8.0, 0.2, 8.0]);
    for adapter in adapters() {
        let look = |lamps: Option<bool>| {
            let mut stage = Stage::new(&adapter, 1, at_once());
            let _ = stage.spawn(&floor);
            let _ = stage.spawn(&roof);
            let camera = Camera {
                exposure: Exposure::Linear(0.001),
                ..stage.camera(from, looking(from, DVec3::ZERO))
            };
            stage.apply(|c| {
                let _ = c.spawn_camera(camera);
                let _ = c.spawn_light(Light::Directional(DirectionalLight {
                    direction: Vec3::NEG_Y,
                    illuminance: 3000.0,
                    ..DirectionalLight::default()
                }));
                for _ in 0..lamps.map_or(0, |_| LAMPS) {
                    let lamp = beam(DVec3::Y * 12.0, DVec3::ZERO, 0.5);
                    let lamp = Light::Spot(SpotLight {
                        // Each a little less than a thousandth of the sun.
                        lumens: 2.7 * 144.0 * 4.0 * std::f32::consts::PI,
                        ..lamp
                    });
                    let _ = c.spawn_light(if lamps == Some(true) {
                        lamp
                    } else {
                        without(lamp)
                    });
                }
            });
            loop {
                let counts = stage.counts();
                if counts.postponed == 0 && counts.drawn == 0 {
                    break;
                }
            }
            stage.image()
        };
        let alone = look(None);
        let shadowed = look(Some(true));
        let open = look(Some(false));
        let (mut most, mut without) = (0.0f32, 0.0f32);
        for ((alone, shadowed), open) in alone.iter().zip(&shadowed).zip(&open) {
            most = most.max((shadowed - alone) / alone);
            without = without.max((open - alone) / alone);
        }
        println!("{most} {without}");
        if adapter.info().backend != Backend::Null {
            assert!(without > 0.03, "{without}");
            // The colors of the picture are half floats.
            assert!(most <= 1.0 / 256.0 + 1.0 / 1024.0, "{most}");
        }
    }
}
