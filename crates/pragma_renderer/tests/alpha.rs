//! Materials with holes and transparent ones (DECISIONS.md #169) against the formula for one thing over
//! another: in any order, near and far from the origin, in every mode, in types of one's own, and after a
//! lost device. On every GPU adapter there is; what needs no picture also on the null backend.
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
    AlphaMode, AntiAliasing, FrameInput, FrameReport, ImageData, ImageFormat, LargeTransform,
    LinearRgba, MaterialDesc, MaterialId, MeshData, MeshId, RenderFeature, RenderSettings,
    RenderTarget, Renderer, RendererDescriptor, SceneCommands, ShaderPackage, SurfaceDesc,
    SurfaceId, Tonemapping, ViewIndex,
};
use pragma_renderer::d3::{
    Background, Camera, DepthPrepass, DirectionalLight, Environment, Exposure, Light,
    MaterialProgram, MaterialShading, MaterialType, MaterialTypeStates, MeshInstance, PbrTier,
    Projection, QualityStates, Scene3d, Scene3dCommands, Sky,
};
use pragma_renderer::pragma_math::{DVec3, Vec3};
use pragma_renderer::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer::pragma_rhi::pragma_core::tasks::{AsyncConfig, Executor};
use pragma_renderer::pragma_rhi::{self as rhi, Adapter, Backend, Instance, InstanceDescriptor};

static TOON: ShaderPackage = include!("../../../samples/toon_material/shaders/package.rs");
/// It has no variant with `ALPHA`.
static SOFT: ShaderPackage = include!("../../../samples/soft_materials/shaders/package.rs");

const SIZE: u32 = 64;

fn adapters() -> Vec<Adapter> {
    let mut adapters = gpu::gpu_adapters();
    adapters.extend(Instance::new(&InstanceDescriptor::null()).adapters());
    adapters
}

struct Stage {
    renderer: Renderer,
    surface: SurfaceId,
    pool: ThreadPool,
    executor: Executor,
    input: FrameInput,
    draws: bool,
}

/// A linear image of a view.
#[derive(Clone, PartialEq)]
struct Image(Vec<[f32; 4]>);

impl Image {
    fn at(&self, x: u32, y: u32) -> [f32; 4] {
        self.0[(y * SIZE + x) as usize]
    }

    fn middle(&self) -> [f32; 4] {
        self.at(SIZE / 2, SIZE / 2)
    }
}

impl std::fmt::Debug for Image {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "an image with {:?}", self.middle())
    }
}

impl Stage {
    fn new(adapter: &Adapter, workers: usize) -> Self {
        Self::with(adapter, workers, |_| {})
    }

    fn with(adapter: &Adapter, workers: usize, change: impl FnOnce(&mut Scene3d)) -> Self {
        let pool = ThreadPool::new(PoolConfig::default().with_workers(workers)).unwrap();
        let executor = Executor::new(&pool, AsyncConfig::default()).unwrap();
        let mut scene = Scene3d::new().with_executor(&executor);
        change(&mut scene);
        let features: Vec<Box<dyn RenderFeature>> = vec![Box::new(scene)];
        let mut renderer =
            Renderer::new(adapter, &RendererDescriptor::default(), features).unwrap();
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
            pool,
            executor,
            input: FrameInput::fixed(0, 1.0 / 60.0),
            draws: adapter.info().backend != Backend::Null,
        };
        stage.apply(|c| {
            c.set_environment(Environment {
                sky: Sky {
                    zenith: LinearRgba::BLACK,
                    horizon: LinearRgba::BLACK,
                    ground: LinearRgba::BLACK,
                },
                fog: None,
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

    fn set(&mut self, prepass: DepthPrepass) {
        let mut settings = RenderSettings::default();
        settings.set(prepass);
        self.renderer.apply_settings(settings).unwrap();
    }

    fn frame(&mut self) -> FrameReport {
        let report = self.renderer.render(&self.pool, &self.input).unwrap();
        self.input = self.input.next(1.0 / 60.0);
        assert!(report.quarantined.is_empty(), "{:?}", report.quarantined);
        report
    }

    /// Of a frame without warnings; `None` where nothing is drawn.
    fn image(&mut self) -> Option<Image> {
        self.renderer.capture(ViewIndex(0)).unwrap();
        for _ in 0..8 {
            let report = self.frame();
            assert!(report.warnings.is_empty(), "{:?}", report.warnings);
            if let Some(image) = self.renderer.poll_capture() {
                let pixels = image.unwrap().pixels;
                let texel = |t: &[u8]| [0, 2, 4, 6].map(|i| half([t[i], t[i + 1]]));
                let image = Image(pixels.chunks(8).map(texel).collect());
                return self.draws.then_some(image);
            }
        }
        assert!(!self.draws, "no image");
        None
    }

    /// Until every camera has what it wants.
    fn settle(&mut self) {
        for _ in 0..2000 {
            let _ = self.frame();
            let states = self.renderer.frame_data::<QualityStates>().unwrap();
            if states.modes().iter().all(|state| state.waiting == 0) {
                // And what is made after the mode itself.
                for _ in 0..12 {
                    let _ = self.frame();
                }
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        panic!("the mode never came");
    }

    fn picks(&mut self, pixels: &[(u32, u32)]) -> Vec<u64> {
        let target = RenderTarget::Surface(self.surface);
        let wanted: Vec<_> = pixels
            .iter()
            .map(|&(x, y)| self.renderer.pick(target, x, y))
            .collect();
        let mut answers = vec![None; wanted.len()];
        for _ in 0..8 {
            for answer in self.frame().picks {
                let at = wanted.iter().position(|w| *w == answer.request).unwrap();
                answers[at] = Some(answer.object.map_or(0, std::num::NonZeroU64::get));
            }
        }
        answers.into_iter().map(Option::unwrap).collect()
    }

    fn camera(&self) -> Camera {
        Camera {
            exposure: Exposure::Linear(1.0),
            tonemapping: Tonemapping::None,
            background: Background::Color(LinearRgba::BLACK),
            ..Camera::new(RenderTarget::Surface(self.surface))
        }
    }

    fn wall(&mut self) -> MeshId {
        self.apply(|c| c.add_mesh(MeshData::cuboid(Vec3::new(9.0, 9.0, 0.01)).unwrap()))
    }

    fn material(&mut self, desc: MaterialDesc) -> MaterialId {
        self.apply(|c| c.add_material(desc))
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

fn close(a: [f32; 4], b: [f32; 4], what: &str) {
    for (a, b) in a.into_iter().zip(b).take(3) {
        assert!(
            (a - b).abs() <= 0.004 * b.max(0.02),
            "{what}: {a} is not {b}"
        );
    }
}

fn glow(rgb: [f32; 3], alpha: f32, mode: AlphaMode) -> MaterialDesc {
    MaterialDesc {
        base_color: LinearRgba::new(rgb[0], rgb[1], rgb[2], alpha),
        unlit: true,
        alpha: mode,
        ..MaterialDesc::default()
    }
}

const COLORS: [([f32; 3], f32); 4] = [
    ([0.9, 0.1, 0.2], 1.0),
    ([0.2, 0.8, 0.1], 0.5),
    ([0.1, 0.3, 0.9], 0.25),
    ([0.7, 0.7, 0.2], 0.625),
];

/// The four [`COLORS`], the first one opaque and the farthest, over each other.
fn stacked() -> [f32; 4] {
    let mut all = [0.0; 4];
    for (color, alpha) in COLORS {
        for (all, own) in all.iter_mut().zip(color) {
            *all = own * alpha + *all * (1.0 - alpha);
        }
    }
    all
}

/// Whatever the order of the commands, the materials and the cells, with and without a perspective.
#[test]
fn one_thing_over_another_is_the_formula() {
    let orders = [[0, 1, 2, 3], [3, 2, 1, 0], [2, 0, 3, 1]];
    for adapter in adapters() {
        for order in orders {
            for (far, flat) in [(0.0, false), (1.0e7, false), (0.0, true)] {
                let mut stage = Stage::new(&adapter, 2);
                let wall = stage.wall();
                let mut camera = stage.camera();
                camera.position = DVec3::new(far, 3.0, 40.0);
                // The walls are on both sides of the borders of cells.
                camera.rotation = pragma_renderer::pragma_math::Quat::from_rotation_y(0.4);
                if flat {
                    camera.projection = Projection::Orthographic {
                        height: 4.0,
                        near: 0.1,
                        far: 100.0,
                    };
                }
                let ahead = camera.rotation.as_dquat() * DVec3::NEG_Z;
                for at in order {
                    let (color, alpha) = COLORS[at];
                    let mode = if at == 0 {
                        AlphaMode::Opaque
                    } else {
                        AlphaMode::Blend
                    };
                    let material = stage.material(glow(color, alpha, mode));
                    let distance = 6.0 - at as f64;
                    stage.apply(|c| {
                        let place =
                            LargeTransform::from_translation(camera.position + ahead * distance);
                        let _ = c.spawn_mesh(MeshInstance::new(wall, material, place));
                    });
                }
                stage.apply(|c| {
                    let _ = c.spawn_camera(camera);
                });
                if let Some(image) = stage.image() {
                    close(
                        image.middle(),
                        stacked(),
                        &format!("{order:?} {far} {flat}"),
                    );
                }
            }
        }
    }
}

/// When the camera goes to the other side the order turns around, and an instance of the same material
/// is drawn with its neighbours only where nothing comes between.
#[test]
fn the_order_follows_the_camera() {
    for adapter in adapters() {
        let mut stage = Stage::new(&adapter, 2);
        let wall = stage.wall();
        let red = stage.material(glow([1.0, 0.0, 0.0], 0.5, AlphaMode::Blend));
        let green = stage.material(glow([0.0, 1.0, 0.0], 0.5, AlphaMode::Blend));
        let camera = stage.camera();
        let id = stage.apply(|c| {
            for (material, z) in [(red, 0.0), (red, 1.0), (green, 2.0), (red, 3.0)] {
                let place = LargeTransform::from_translation(DVec3::new(0.0, 0.0, z));
                // Seen from both sides.
                let _ = c.spawn_mesh(MeshInstance::new(wall, material, place));
            }
            c.spawn_camera(Camera {
                position: DVec3::new(0.0, 0.0, 8.0),
                ..camera
            })
        });
        let front = stage.image();
        assert_eq!(
            stage.frame().counters.draws,
            1,
            "without textures they are one batch"
        );
        stage.apply(|c| {
            c.update_camera(
                id,
                Camera {
                    position: DVec3::new(0.0, 0.0, -5.0),
                    rotation: pragma_renderer::pragma_math::Quat::from_rotation_y(
                        std::f32::consts::PI,
                    ),
                    ..camera
                },
            );
        });
        let back = stage.image();
        if let (Some(front), Some(back)) = (front, back) {
            // From the nearest: red, green, red, red; and red, red, green, red.
            close(front.middle(), [0.6875, 0.25, 0.0, 0.0], "in front");
            close(back.middle(), [0.8125, 0.125, 0.0, 0.0], "from behind");
        }
    }
}

/// A texture with a hole on the left half and a half-transparent right half.
fn halves(c: &mut SceneCommands) -> pragma_renderer::core::TextureId {
    let texels = (0..64 * 64)
        .flat_map(|i| [255, 255, 255, if i % 64 < 32 { 51 } else { 204 }])
        .collect();
    c.add_texture(ImageData::new(ImageFormat::Rgba8UnormSrgb, 64, 64, texels).unwrap())
}

/// The hole shows what is behind, with and without a prepass, in every mode; picks go through it.
#[test]
fn a_hole_shows_what_is_behind_it() {
    for adapter in adapters() {
        for (tier, samples) in [
            (PbrTier::Medium, AntiAliasing::Off),
            (PbrTier::Low, AntiAliasing::Off),
            (PbrTier::Medium, AntiAliasing::Msaa4),
            (PbrTier::Low, AntiAliasing::Msaa4),
        ] {
            for prepass in [DepthPrepass::Off, DepthPrepass::On] {
                let mut stage = Stage::new(&adapter, 2);
                stage.set(prepass);
                let wall = stage.wall();
                let texture = stage.apply(halves);
                let behind = stage.material(glow([0.1, 0.2, 0.9], 1.0, AlphaMode::Opaque));
                let mask = stage.material(MaterialDesc {
                    base_color_texture: Some(texture),
                    ..glow([0.8, 0.3, 0.1], 1.0, AlphaMode::Mask { cutoff: 0.5 })
                });
                let glass = stage.material(MaterialDesc {
                    base_color_texture: Some(texture),
                    ..glow([0.5, 0.5, 0.5], 1.0, AlphaMode::Blend)
                });
                let camera = stage.camera();
                stage.apply(|c| {
                    for (material, z, object) in [(behind, -4.0, 5), (mask, -3.0, 6)] {
                        let place = LargeTransform::from_translation(DVec3::new(0.0, 0.0, z));
                        let wall = MeshInstance::new(wall, material, place);
                        let _ = c.spawn_mesh(wall.with_object(object));
                    }
                    let _ = c.spawn_camera(Camera {
                        tier: Some(tier),
                        anti_aliasing: Some(samples),
                        ..camera
                    });
                });
                stage.settle();
                let what = format!("{tier:?} {samples:?} {prepass:?}");
                let (left, right) = (8, SIZE - 8);
                if let Some(image) = stage.image() {
                    close(image.at(left, 32), [0.1, 0.2, 0.9, 0.0], &what);
                    close(image.at(right, 32), [0.8, 0.3, 0.1, 0.0], &what);
                    assert_eq!(stage.picks(&[(left, 32), (right, 32)]), [5, 6], "{what}");
                }
                // A pane in front: of 0.2 on the left, which is not picked, and 0.8 on the right.
                stage.apply(|c| {
                    let place = LargeTransform::from_translation(DVec3::new(0.0, 0.0, -2.0));
                    let wall = MeshInstance::new(wall, glass, place);
                    let _ = c.spawn_mesh(wall.with_object(7));
                });
                if let Some(image) = stage.image() {
                    close(image.at(left, 32), [0.18, 0.26, 0.82, 0.0], &what);
                    close(image.at(right, 32), [0.56, 0.46, 0.42, 0.0], &what);
                    assert_eq!(stage.picks(&[(left, 32), (right, 32)]), [5, 7], "{what}");
                }
            }
        }
    }
}

/// A material changes its mode while it is used; a cutoff outside of 0 to 1 is taken as the nearer end.
#[test]
fn the_mode_of_a_material_can_change() {
    for adapter in adapters() {
        let mut stage = Stage::new(&adapter, 2);
        let wall = stage.wall();
        let (front, back) = ([0.6, 0.2, 0.1], [0.1, 0.2, 0.7]);
        let behind = stage.material(glow(back, 1.0, AlphaMode::Opaque));
        let material = stage.material(glow(front, 0.5, AlphaMode::Opaque));
        let camera = stage.camera();
        stage.apply(|c| {
            for (material, z) in [(behind, -4.0), (material, -3.0)] {
                let place = LargeTransform::from_translation(DVec3::new(0.0, 0.0, z));
                let _ = c.spawn_mesh(MeshInstance::new(wall, material, place));
            }
            let _ = c.spawn_camera(camera);
        });
        let over = [0.35, 0.2, 0.4];
        for (mode, seen) in [
            (AlphaMode::Opaque, front),
            (AlphaMode::Blend, over),
            (AlphaMode::Mask { cutoff: 0.6 }, back),
            (AlphaMode::Mask { cutoff: 0.4 }, front),
            (AlphaMode::Mask { cutoff: 7.0 }, back),
            (AlphaMode::Mask { cutoff: -1.0 }, front),
            (AlphaMode::Mask { cutoff: f32::NAN }, front),
            (AlphaMode::Blend, over),
            (AlphaMode::Opaque, front),
        ] {
            stage.apply(|c| c.replace_material(material, glow(front, 0.5, mode)));
            if let Some(image) = stage.image() {
                close(
                    image.middle(),
                    [seen[0], seen[1], seen[2], 0.0],
                    &format!("{mode:?}"),
                );
            }
        }
    }
}

/// A lit surface that is blended is its light times its opacity over what is behind, for the built-in
/// material and for types from a package and from a program.
#[test]
fn a_lit_surface_is_blended_by_its_opacity() {
    let solid = MaterialType::new(&TOON, "toon::solid");
    let cloth = MaterialType::new(&TOON, "toon::cloth")
        .with_two_sides()
        .with_maps();
    for adapter in adapters() {
        for (name, kind, late) in [
            ("built in", None, false),
            ("solid", Some(solid), false),
            ("cloth", Some(cloth), false),
            ("late solid", Some(solid), true),
            ("late cloth", Some(cloth), true),
        ] {
            let mut early = None;
            let mut stage = Stage::with(&adapter, 2, |scene| {
                early = kind
                    .filter(|_| !late)
                    .map(|kind| scene.add_material_type(kind));
            });
            // One side: through a two-sided box its other sides would be seen as well.
            let corners = [(-4.0, -4.0), (4.0, -4.0), (4.0, 4.0), (-4.0, 4.0)];
            let corners = corners.map(|(x, y)| Vec3::new(x, y, 0.0)).to_vec();
            let wall = MeshData::new(corners, vec![0, 1, 2, 0, 2, 3]).unwrap();
            let wall = wall.with_normals(vec![Vec3::Z; 4]).unwrap();
            let wall = stage.apply(|c| c.add_mesh(wall));
            let kind = kind.map(|kind| {
                early.unwrap_or_else(|| {
                    let program = MaterialProgram::from_package(&kind).unwrap();
                    stage.apply(|c| c.add_material_type(program))
                })
            });
            let back = [0.1, 0.2, 0.7];
            let behind = stage.material(glow(back, 1.0, AlphaMode::Opaque));
            let desc = |alpha, mode| MaterialDesc {
                base_color: LinearRgba::new(0.6, 0.3, 0.2, alpha),
                alpha: mode,
                ..MaterialDesc::default()
            };
            let material = stage.material(desc(1.0, AlphaMode::Opaque));
            let camera = stage.camera();
            stage.apply(|c| {
                if let Some(kind) = kind {
                    let mut shading = MaterialShading::new(kind);
                    shading.parameters[0] = [3.0, 0.06, 0.0, 0.0];
                    shading.parameters[1] = [0.9, 0.3, 0.2, 1.0];
                    c.set_material_shading(material, Some(shading));
                }
                for (material, z) in [(behind, -4.0), (material, -3.0)] {
                    let place = LargeTransform::from_translation(DVec3::new(0.0, 0.0, z));
                    let _ = c.spawn_mesh(MeshInstance::new(wall, material, place));
                }
                let _ = c.spawn_light(Light::Directional(DirectionalLight {
                    direction: Vec3::new(0.2, -0.3, -1.0),
                    illuminance: 2.0,
                    ..DirectionalLight::default()
                }));
                let _ = c.spawn_camera(camera);
            });
            // Until the type draws all of it: a packaged one from before says so as well.
            let wait = |stage: &mut Stage| {
                let keys: Vec<_> = stage.renderer.pipeline_keys().collect();
                stage.renderer.prewarm(&keys, &stage.executor).unwrap();
                let mut calm = 0;
                for _ in 0..5000 {
                    let counters = stage.frame().counters;
                    let states = stage.renderer.frame_data::<MaterialTypeStates>();
                    let there = states.is_none_or(|states| {
                        let mut states = states.iter();
                        states.all(|(_, state)| !state.compiling && !state.waiting)
                    });
                    let done = there && counters.pipeline_fallbacks + counters.pipeline_skips == 0;
                    calm = if done { calm + 1 } else { 0 };
                    if calm == 4 {
                        return;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                panic!("{name} never came");
            };
            wait(&mut stage);
            let whole = stage.image();
            stage.apply(|c| c.replace_material(material, desc(0.25, AlphaMode::Blend)));
            wait(&mut stage);
            let glass = stage.image();
            stage.apply(|c| {
                c.replace_material(material, desc(0.75, AlphaMode::Mask { cutoff: 0.5 }));
            });
            wait(&mut stage);
            let masked = stage.image();
            stage.apply(|c| {
                c.replace_material(material, desc(0.25, AlphaMode::Mask { cutoff: 0.5 }));
            });
            let hole = stage.image();
            if let (Some(whole), Some(glass), Some(masked), Some(hole)) =
                (whole, glass, masked, hole)
            {
                let light = whole.middle();
                assert!(light[0] > 0.05, "{name}: {light:?}");
                let mut over = [0.0; 4];
                for i in 0..3 {
                    over[i] = light[i] * 0.25 + back[i] * 0.75;
                }
                close(glass.middle(), over, name);
                close(masked.middle(), light, name);
                close(hole.middle(), [back[0], back[1], back[2], 0.0], name);
            }
        }
    }
}

/// A type whose shader has no variant for it is drawn as built in, with a warning.
#[test]
fn a_type_without_the_variant_is_drawn_as_built_in() {
    for adapter in adapters() {
        let root = SOFT.variants().next().unwrap().0;
        let mut pictures = Vec::new();
        for own in [false, true] {
            let mut stage = Stage::new(&adapter, 2);
            let wall = stage.wall();
            let material = stage.material(glow([0.6, 0.3, 0.2], 0.5, AlphaMode::Blend));
            let camera = stage.camera();
            stage.apply(|c| {
                if own {
                    let kind = MaterialType::new(&SOFT, root);
                    let program = MaterialProgram::from_package(&kind).unwrap();
                    let kind = c.add_material_type(program);
                    c.set_material_shading(material, Some(MaterialShading::new(kind)));
                }
                let place = LargeTransform::from_translation(DVec3::new(0.0, 0.0, -3.0));
                let _ = c.spawn_mesh(MeshInstance::new(wall, material, place));
                let _ = c.spawn_camera(camera);
            });
            let mut warned = false;
            for _ in 0..60 {
                let report = stage.frame();
                warned |= report
                    .warnings
                    .iter()
                    .any(|w| format!("{w:?}").contains("material type"));
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            assert_eq!(warned, own);
            pictures.push(stage.renderer.read_surface(stage.surface).unwrap());
        }
        assert!(pictures[0] == pictures[1]);
    }
}

/// The same bytes whatever the number of workers, and after a lost device.
#[test]
fn workers_and_a_lost_device_change_nothing() {
    for adapter in adapters() {
        let run = |workers: usize, lose: bool| {
            let mut stage = Stage::new(&adapter, workers);
            let texture = stage.apply(halves);
            let ball = stage.apply(|c| c.add_mesh(MeshData::sphere(0.5, 24, 12).unwrap()));
            let modes = [
                AlphaMode::Opaque,
                AlphaMode::Mask { cutoff: 0.5 },
                AlphaMode::Blend,
            ];
            let materials: Vec<_> = (0..9)
                .map(|i| {
                    stage.material(MaterialDesc {
                        base_color: LinearRgba::new(0.2 + 0.08 * i as f32, 0.5, 0.3, 0.7),
                        base_color_texture: (i % 2 == 0).then_some(texture),
                        alpha: modes[i % 3],
                        unlit: i % 4 == 3,
                        ..MaterialDesc::default()
                    })
                })
                .collect();
            let camera = stage.camera();
            stage.apply(|c| {
                for i in 0..200u32 {
                    let at = DVec3::new(
                        f64::from(i * 7 % 13) * 0.4 - 2.4,
                        f64::from(i * 5 % 11) * 0.4 - 2.0,
                        -3.0 - f64::from(i * 3 % 17) * 0.3,
                    );
                    let place = LargeTransform::from_translation(at);
                    let material = materials[i as usize % materials.len()];
                    let _ = c.spawn_mesh(MeshInstance::new(ball, material, place));
                }
                let _ = c.spawn_light(Light::Directional(DirectionalLight::default()));
                let _ = c.spawn_camera(Camera {
                    object_ids: true,
                    exposure: Exposure::Ev100(14.0),
                    ..camera
                });
            });
            for t in 0..4 {
                let _ = stage.frame();
                if lose && t == 1 {
                    stage.renderer.simulate_device_loss();
                    let lost = stage.renderer.render(&stage.pool, &stage.input);
                    assert!(lost.unwrap_err().is_device_lost());
                    stage.renderer.recover(&adapter).unwrap();
                }
            }
            stage.renderer.read_surface(stage.surface).unwrap()
        };
        let first = run(1, false);
        assert!(first == run(4, false), "four workers");
        assert!(first == run(2, true), "a lost device");
    }
}
