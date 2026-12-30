//! Material types that come, change and go while the program runs (DECISIONS.md #122 to #125): on every
//! GPU adapter there is, and on the null backend. The programs are those of the sample `toon_material`.
//! Tests that need the pinned `slangc` are ignored and named `slangc_…`.
// Test helpers outside `#[test]` functions may panic on a broken setup.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

#[path = "../../pragma_renderer_core/tests/support/gpu.rs"]
mod gpu;

use std::time::{Duration, Instant};

use pragma_renderer::core::{
    DeviceRequirements, FrameInput, FrameRecorder, FrameReport, LargeTransform, LinearRgba,
    MaterialDesc, MaterialId, MeshData, MeshId, RenderError, RenderFeature, RenderTarget,
    RenderWarning, Renderer, RendererDescriptor, ReplayEvent, SceneCommands, ShaderError,
    ShaderLibrary, ShaderPackage, SurfaceDesc, SurfaceId, Tonemapping,
};
use pragma_renderer::d3::{
    Camera, DebugView, DirectionalLight, Environment, Light, MaterialProgram, MaterialShading,
    MaterialType, MaterialTypeId, MaterialTypeState, MaterialTypeStates, MaterialVariant,
    MeshInstance, PointLight, SCENE_DATA_VERSION, Scene3d, Scene3dCommands,
};
use pragma_renderer::pragma_math::DVec3;
use pragma_renderer::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer::pragma_rhi::pragma_core::tasks::{AsyncConfig, Executor};
use pragma_renderer::pragma_rhi::{
    self as rhi, Adapter, Backend, Instance, InstanceDescriptor, Limits, ResourceKind,
    SimulatedFailure,
};

static TOON: ShaderPackage = include!("../../../samples/toon_material/shaders/package.rs");

const SOLID: MaterialType = MaterialType::new(&TOON, "toon::solid");
const SHEET: MaterialType = MaterialType::new(&TOON, "toon::sheet").with_two_sides();
const CLOTH: MaterialType = MaterialType::new(&TOON, "toon::cloth")
    .with_two_sides()
    .with_maps();

fn null() -> Adapter {
    let mut adapters = Instance::new(&InstanceDescriptor::null()).adapters();
    adapters.remove(0)
}

fn adapters() -> Vec<Adapter> {
    let mut adapters = gpu::gpu_adapters();
    adapters.push(null());
    adapters
}

fn draws(adapter: &Adapter) -> bool {
    adapter.info().backend != Backend::Null
}

fn program(kind: MaterialType) -> MaterialProgram {
    MaterialProgram::from_package(&kind).unwrap()
}

fn shading(kind: MaterialTypeId) -> MaterialShading {
    let mut shading = MaterialShading::new(kind);
    shading.parameters[0] = [3.0, 0.06, 0.0, 0.0];
    shading.parameters[1] = [0.9, 0.3, 0.2, 1.0];
    shading.parameters[2] = [0.2, 0.9, 0.3, 0.7];
    shading
}

/// The bytes of a picture; a failed comparison does not print them all.
#[derive(Clone, PartialEq)]
struct Picture(Vec<u8>);

impl std::fmt::Debug for Picture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let middle = self.0.len() / 2 + 96;
        write!(f, "a picture with {:?}", self.0.get(middle..middle + 4))
    }
}

struct Stage {
    renderer: Renderer,
    surface: SurfaceId,
    pool: ThreadPool,
    executor: Executor,
    input: FrameInput,
    cube: MeshId,
    material: MaterialId,
}

impl Stage {
    fn new(adapter: &Adapter) -> Self {
        Self::with(adapter, 2, None, |scene| scene)
    }

    fn with(
        adapter: &Adapter,
        workers: usize,
        limits: Option<Limits>,
        change: impl FnOnce(Scene3d) -> Scene3d,
    ) -> Self {
        let pool = ThreadPool::new(PoolConfig::default().with_workers(workers)).unwrap();
        let executor = Executor::new(&pool, AsyncConfig::default()).unwrap();
        let scene = change(Scene3d::new().with_executor(&executor));
        let features: Vec<Box<dyn RenderFeature>> = vec![Box::new(scene)];
        let desc = RendererDescriptor {
            required_limits: limits,
            ..RendererDescriptor::default()
        };
        let mut renderer = Renderer::new(adapter, &desc, features).unwrap();
        let surface = renderer
            .add_offscreen_surface(&SurfaceDesc {
                width: 48,
                height: 48,
                ..SurfaceDesc::default()
            })
            .unwrap();
        let mut c = renderer.commands();
        let cube = c.add_mesh(MeshData::cube(1.0).unwrap());
        let material = c.add_material(MaterialDesc {
            base_color: LinearRgba::rgb(0.6, 0.5, 0.4),
            ..MaterialDesc::default()
        });
        let turned = LargeTransform::new(
            DVec3::new(0.0, 0.0, -2.5),
            pragma_renderer::pragma_math::Quat::from_rotation_y(0.6),
            pragma_renderer::pragma_math::Vec3::ONE,
        );
        let _ = c.spawn_mesh(MeshInstance::new(cube, material, turned));
        let _ = c.spawn_camera(Camera {
            tonemapping: Tonemapping::None,
            ..Camera::new(RenderTarget::Surface(surface))
        });
        let _ = c.spawn_light(Light::Directional(DirectionalLight::default()));
        c.set_environment(Environment::default());
        renderer.apply(c).unwrap();
        let mut stage = Self {
            renderer,
            surface,
            pool,
            executor,
            input: FrameInput::fixed(0, 1.0 / 60.0),
            cube,
            material,
        };
        let keys: Vec<_> = stage.renderer.pipeline_keys().collect();
        stage.renderer.prewarm(&keys, &stage.executor).unwrap();
        stage.until("prewarmed", |s| {
            s.renderer.prewarm_progress(&keys).pending == 0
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
        assert!(report.presented() && report.quarantined.is_empty());
        report
    }

    /// Frames until `done`; the errors of types on the way.
    fn until(&mut self, what: &str, done: impl Fn(&Self) -> bool) -> Vec<RenderError> {
        let start = Instant::now();
        let mut errors = Vec::new();
        loop {
            errors.extend(skipped(&self.frame()));
            if done(self) {
                return errors;
            }
            assert!(start.elapsed() < Duration::from_secs(60), "never {what}");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn state(&self, id: MaterialTypeId) -> Option<MaterialTypeState> {
        let states = self.renderer.frame_data::<MaterialTypeStates>()?;
        states.get(id).cloned()
    }

    /// Frames until the newest program of `id` draws everything, or failed.
    fn settle(&mut self, id: MaterialTypeId) -> Vec<RenderError> {
        self.until("settled", |s| {
            s.state(id).is_some_and(|s| !s.compiling && !s.waiting)
        })
    }

    fn picture(&mut self) -> Picture {
        self.frame();
        self.shown()
    }

    fn shown(&mut self) -> Picture {
        Picture(self.renderer.read_surface(self.surface).unwrap())
    }

    fn live(&self) -> [usize; 5] {
        let device = self.renderer.device();
        [
            device.live(ResourceKind::ShaderModule),
            device.live(ResourceKind::RenderPipeline),
            device.live(ResourceKind::PipelineLayout),
            device.live(ResourceKind::BindGroupLayout),
            device.pipeline_cache_stats().entries,
        ]
    }

    fn lose(&mut self, adapter: &Adapter) {
        self.renderer.simulate_device_loss();
        let lost = self.renderer.render(&self.pool, &self.input);
        assert!(lost.unwrap_err().is_device_lost());
        self.renderer.recover(adapter).unwrap();
        let keys: Vec<_> = self.renderer.pipeline_keys().collect();
        self.renderer.prewarm(&keys, &self.executor).unwrap();
        self.until("prewarmed", |s| {
            s.renderer.prewarm_progress(&keys).pending == 0
        });
    }
}

fn skipped(report: &FrameReport) -> Vec<RenderError> {
    let of = |w: &RenderWarning| match w {
        RenderWarning::ContentSkipped { kind, error, .. } if *kind == "material type" => {
            Some(error.clone())
        }
        _ => None,
    };
    report.warnings.iter().filter_map(of).collect()
}

/// What the material looks like with a type that was there before the renderer.
fn packaged(adapter: &Adapter, kind: MaterialType) -> Picture {
    let mut id = None;
    let mut stage = Stage::with(adapter, 2, None, |mut scene| {
        id = Some(scene.add_material_type(kind));
        scene
    });
    let material = stage.material;
    stage.apply(|c| c.set_material_shading(material, Some(shading(id.unwrap()))));
    stage.frame();
    stage.picture()
}

/// Added, replaced and removed: every version looks as the same type from before the renderer, no frame
/// shows anything but the old or the new one, and a removed id stays stale.
#[test]
fn types_come_change_and_go() {
    for adapter in adapters() {
        let expected = [SOLID, CLOTH, SHEET].map(|kind| packaged(&adapter, kind));
        let mut stage = Stage::new(&adapter);
        let built_in = stage.picture();
        if draws(&adapter) {
            assert!(!expected.contains(&built_in));
        }
        let material = stage.material;
        let id = stage.apply(|c| {
            let id = c.add_material_type(program(SOLID));
            c.set_material_shading(material, Some(shading(id)));
            id
        });
        // The first frame does not wait: it is drawn as built in.
        assert_eq!(stage.picture(), built_in);
        assert_eq!(stage.state(id).unwrap().drawn, None);
        assert_eq!(stage.settle(id), []);
        assert_eq!(stage.picture(), expected[0]);
        let state = stage.state(id).unwrap();
        assert_eq!((state.drawn, state.newest), (Some(0), 0));
        assert_eq!(state.pipelines, 1, "only what is used");

        for (n, kind) in (1..).zip([CLOTH, SHEET]) {
            let before = stage.picture();
            stage.apply(|c| c.replace_material_type(id, program(kind)));
            let start = Instant::now();
            loop {
                let shown = stage.picture();
                let drawn = stage.state(id).unwrap().drawn;
                if drawn == Some(n) {
                    assert_eq!(shown, expected[n as usize]);
                    break;
                }
                assert_eq!(drawn, Some(n - 1));
                assert_eq!(shown, before);
                assert!(start.elapsed() < Duration::from_secs(60));
            }
        }

        stage.apply(|c| c.remove_material_type(id));
        let report = stage.frame();
        assert!(!report.warnings.is_empty());
        assert_eq!(stage.shown(), built_in);
        assert_eq!(stage.state(id), None);
        // Another type gets the place, the old id does not get the type.
        let next = stage.apply(|c| c.add_material_type(program(SOLID)));
        assert_ne!(id, next);
        stage.settle(next);
        stage.apply(|c| {
            c.set_material_shading(material, Some(shading(id)));
            c.replace_material_type(id, program(SHEET));
            c.remove_material_type(id);
        });
        let stale = stage.frame();
        assert!(!stale.warnings.is_empty());
        assert_eq!(stage.picture(), built_in);
        let state = stage.state(next).unwrap();
        assert_eq!((state.newest, state.drawn), (0, Some(0)));
        stage.apply(|c| c.set_material_shading(material, Some(shading(next))));
        stage.frame();
        stage.settle(next);
        assert_eq!(stage.picture(), expected[0]);
    }
}

/// Types from before the renderer change and go as well.
#[test]
fn packaged_types_can_be_replaced_and_removed() {
    for adapter in adapters() {
        let expected = [SOLID, SHEET].map(|kind| packaged(&adapter, kind));
        let (mut one, mut two) = (None, None);
        let mut stage = Stage::with(&adapter, 2, None, |mut scene| {
            one = Some(scene.add_material_type(SOLID));
            two = Some(scene.add_material_type(SOLID));
            scene
        });
        let (one, two) = (one.unwrap(), two.unwrap());
        let material = stage.material;
        let built_in = stage.picture();
        stage.apply(|c| c.set_material_shading(material, Some(shading(one))));
        stage.frame();
        assert_eq!(stage.picture(), expected[0]);
        stage.apply(|c| c.replace_material_type(one, program(SHEET)));
        assert_eq!(stage.settle(one), []);
        assert_eq!(stage.picture(), expected[1]);
        // The other has the same pipelines, and keeps them.
        stage.apply(|c| c.set_material_shading(material, Some(shading(two))));
        stage.frame();
        assert_eq!(stage.picture(), expected[0]);
        let before = stage.live();
        stage.apply(|c| c.remove_material_type(two));
        for _ in 0..8 {
            stage.frame();
        }
        assert_eq!(stage.picture(), built_in);
        assert!(stage.live()[1] < before[1], "its pipelines are released");
        // Its id is of no use any more.
        stage.apply(|c| {
            c.set_material_shading(material, Some(shading(two)));
            c.replace_material_type(two, program(SHEET));
        });
        let warnings = stage.frame().warnings;
        // The material and the replacement.
        let stale = |w: &RenderWarning| format!("{w:?}").contains("material type");
        assert_eq!(
            warnings.iter().filter(|w| stale(w)).count(),
            2,
            "{warnings:?}"
        );
        assert_eq!(stage.picture(), built_in);
        // A new device brings back what is left, and nothing else.
        stage.lose(&adapter);
        stage.apply(|c| c.set_material_shading(material, Some(shading(one))));
        stage.settle(one);
        stage.frame();
        stage.settle(one);
        assert_eq!(stage.picture(), expected[1]);
        assert_eq!(stage.state(two), None);
    }
}

/// The plain variant of a root of the sample.
fn words(root: &str) -> Vec<u32> {
    let mut library = ShaderLibrary::new();
    library.add_package(&pragma_renderer::d3::SHADERS).unwrap();
    library.add_package(&TOON).unwrap();
    library.code(root, &[]).unwrap().words().to_vec()
}

/// Broken SPIR-V, another interface and another version of the scene data are errors with the name of
/// the type; the version before goes on.
#[test]
fn a_bad_program_is_an_error_and_the_old_one_stays() {
    let plain = words("toon::solid");
    let header = &plain[..5];
    let from = |words: &[u32]| {
        let variants = [
            (MaterialVariant::Plain, words),
            (MaterialVariant::Fade, words),
        ];
        MaterialProgram::from_spirv("game::bad", SCENE_DATA_VERSION, &variants)
    };
    assert!(matches!(from(&[]), Err(ShaderError::Rejected { .. })));
    assert!(matches!(from(&[7; 64]), Err(ShaderError::Rejected { .. })));
    let one = [(MaterialVariant::Plain, &plain[..])];
    let missing = MaterialProgram::from_spirv("a", SCENE_DATA_VERSION, &one);
    assert!(matches!(missing, Err(ShaderError::UnknownVariant { .. })));
    let old = MaterialProgram::from_spirv("a", SCENE_DATA_VERSION - 1, &one);
    assert!(matches!(old, Err(ShaderError::Rejected { .. })));
    for name in ["", "a b", "../a", "a::", "1a"] {
        let bad = MaterialProgram::from_spirv(name, SCENE_DATA_VERSION, &one);
        assert!(matches!(bad, Err(ShaderError::InvalidName(_))), "{name}");
    }

    let mut library = ShaderLibrary::new();
    library.add_package(&pragma_renderer::d3::SHADERS).unwrap();
    let outline = library.code("pragma::outline", &[]).unwrap();
    for adapter in adapters() {
        let mut stage = Stage::new(&adapter);
        let material = stage.material;
        let id = stage.apply(|c| {
            let id = c.add_material_type(program(SOLID));
            c.set_material_shading(material, Some(shading(id)));
            id
        });
        assert_eq!(stage.settle(id), []);
        let good = stage.picture();
        // Nothing but a header, cut off, and a shader of something else.
        for (n, bad) in (1..).zip([header, &plain[..plain.len() / 2], outline.words()]) {
            stage.apply(|c| c.replace_material_type(id, from(bad).unwrap()));
            let errors = stage.settle(id);
            assert_eq!(
                errors.len(),
                1,
                "program {n}, once: {errors:?} {:?}",
                stage.state(id)
            );
            let state = stage.state(id).unwrap();
            assert_eq!((state.drawn, state.newest), (Some(0), n));
            let error = state.error.unwrap();
            assert_eq!((&*error.name, error.revision), ("game::bad", n));
            assert!(error.to_string().contains("game::bad"), "{error}");
            assert_eq!(stage.picture(), good);
        }
        // The next good one takes the error away.
        stage.apply(|c| c.replace_material_type(id, program(SOLID)));
        assert_eq!(stage.settle(id), []);
        let state = stage.state(id).unwrap();
        assert_eq!((state.drawn, state.error), (Some(4), None));
        assert_eq!(stage.picture(), good);
        // One that never worked is drawn as built in, and says why.
        let bad = stage.apply(|c| {
            let id = c.add_material_type(from(header).unwrap());
            c.set_material_shading(material, Some(shading(id)));
            id
        });
        assert_eq!(stage.settle(bad).len(), 1);
        let state = stage.state(bad).unwrap();
        assert!(state.drawn.is_none() && state.error.is_some());
    }
}

/// A driver that cannot compile a good program: it is told once, the version before goes on, and the same program again
/// is a new try.
#[test]
fn a_driver_that_fails_is_an_error_and_the_old_one_stays() {
    for adapter in adapters() {
        let mut stage = Stage::new(&adapter);
        let material = stage.material;
        let id = stage.apply(|c| {
            let id = c.add_material_type(program(SOLID));
            c.set_material_shading(material, Some(shading(id)));
            id
        });
        assert_eq!(stage.settle(id), []);
        let good = stage.picture();
        let device = stage.renderer.device_mut();
        device.simulate_failure(SimulatedFailure::Pipeline);
        stage.apply(|c| c.replace_material_type(id, program(SHEET)));
        assert_eq!(stage.settle(id).len(), 1);
        let state = stage.state(id).unwrap();
        assert_eq!((state.drawn, state.newest), (Some(0), 1));
        assert!(state.error.is_some());
        assert_eq!(stage.picture(), good);
        stage.apply(|c| c.replace_material_type(id, program(SHEET)));
        assert_eq!(stage.settle(id), []);
        assert_eq!(stage.state(id).unwrap().drawn, Some(2));
        assert_eq!(stage.picture(), packaged(&adapter, SHEET));
    }
}

/// Damaged words never panic. On the null backend: it validates as the others do, and no driver gets
/// what passes.
#[test]
fn damaged_spirv_never_panics() {
    let plain = words("toon::solid");
    let mut stage = Stage::with(&null(), 2, None, |scene| scene);
    let material = stage.material;
    let id = stage.apply(|c| {
        let id = c.add_material_type(program(SOLID));
        c.set_material_shading(material, Some(shading(id)));
        id
    });
    stage.settle(id);
    let mut seed = 7u32;
    let mut refused = 0;
    for _ in 0..60 {
        let mut bad = plain.clone();
        for _ in 0..3 {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let at = 1 + (seed >> 8) as usize % (bad.len() - 1);
            bad[at] ^= 1 << (seed & 31);
        }
        let variants = [
            (MaterialVariant::Plain, &bad[..]),
            (MaterialVariant::Fade, &bad),
        ];
        let program = MaterialProgram::from_spirv("bad", SCENE_DATA_VERSION, &variants).unwrap();
        stage.apply(|c| c.replace_material_type(id, program));
        refused += stage.settle(id).len();
    }
    println!("{refused} of 60 refused");
    assert!(refused > 10);
}

/// Only pipelines for what is in use, and more as more is used. Parameters and textures need none.
#[test]
fn only_what_is_used_is_compiled() {
    let mut stage = Stage::new(&null());
    let (material, cube) = (stage.material, stage.cube);
    let id = stage.apply(|c| c.add_material_type(program(SHEET)));
    stage.settle(id);
    assert_eq!(stage.state(id).unwrap().pipelines, 1, "a probe");
    stage.apply(|c| c.set_material_shading(material, Some(shading(id))));
    for _ in 0..20 {
        stage.frame();
    }
    let compiles = |stage: &mut Stage| {
        let mut count = 0;
        for _ in 0..50 {
            count += stage.frame().counters.pipeline_compiles;
            std::thread::sleep(Duration::from_millis(1));
        }
        count
    };
    let used = stage.state(id).unwrap().pipelines;
    assert!(used <= 2, "{used}");
    stage.apply(|c| {
        let mut other = shading(id);
        other.parameters[0][0] = 5.0;
        c.set_material_shading(material, Some(other));
        c.replace_material(material, MaterialDesc::default());
    });
    assert_eq!(compiles(&mut stage), 0);
    // A lamp and a wide layout add a few, not all 92.
    stage.apply(|c| {
        let _ = c.spawn_light(Light::Point(PointLight {
            position: DVec3::new(0.0, 1.0, -1.0),
            lumens: 500.0,
            ..PointLight::default()
        }));
        let wide = c.add_mesh(MeshData::cube(1.0).unwrap().with_tolerances(0.0, 0.0));
        let _ = c.spawn_mesh(MeshInstance::new(wide, material, LargeTransform::IDENTITY));
        let _ = cube;
    });
    assert!(compiles(&mut stage) > 0);
    let more = stage.state(id).unwrap().pipelines;
    assert!(more > used && more <= 10, "{more}");
}

/// Debug views of two-sided types get their pipelines when they are asked for.
#[test]
fn debug_views_and_lamps_of_a_new_type_look_as_those_of_a_packaged_one() {
    for adapter in adapters().iter().filter(|a| draws(a)) {
        let shot = |packaged: bool, view: DebugView| {
            let mut id = None;
            let mut stage = Stage::with(adapter, 2, None, |mut scene| {
                if packaged {
                    id = Some(scene.add_material_type(SHEET));
                }
                scene
            });
            let (material, surface) = (stage.material, stage.surface);
            let id = stage.apply(|c| {
                let id = id.unwrap_or_else(|| c.add_material_type(program(SHEET)));
                c.set_material_shading(material, Some(shading(id)));
                let _ = c.spawn_camera(Camera {
                    debug_view: view,
                    tonemapping: Tonemapping::None,
                    ..Camera::new(RenderTarget::Surface(surface))
                });
                let _ = c.spawn_light(Light::Point(PointLight {
                    position: DVec3::new(1.0, 1.0, -1.0),
                    lumens: 9000.0,
                    ..PointLight::default()
                }));
                id
            });
            if packaged {
                stage.frame();
            } else {
                // The passes of a view are known after its first frame.
                stage.frame();
                stage.frame();
                stage.settle(id);
            }
            stage.picture()
        };
        for view in [DebugView::None, DebugView::Normals, DebugView::Wireframe] {
            assert!(shot(true, view) == shot(false, view), "{view:?}");
        }
    }
}

/// A program in every frame: the last one wins, what is outdated never shows, and nothing piles up.
#[test]
fn the_newest_of_many_replacements_wins() {
    for adapter in adapters() {
        let expected = packaged(&adapter, SHEET);
        let mut stage = Stage::new(&adapter);
        let material = stage.material;
        let id = stage.apply(|c| {
            let id = c.add_material_type(program(SOLID));
            c.set_material_shading(material, Some(shading(id)));
            id
        });
        stage.settle(id);
        let before = stage.live();
        let mut drawn = Some(0);
        for n in 0..41 {
            let kind = if n % 2 == 0 { SHEET } else { SOLID };
            stage.apply(|c| {
                // Two in one frame: the first is never seen.
                c.replace_material_type(id, program(CLOTH));
                c.replace_material_type(id, program(kind));
            });
            stage.frame();
            let now = stage.state(id).unwrap();
            assert!(now.drawn >= drawn);
            drawn = now.drawn;
            let live = stage.live();
            assert!(live[1] <= before[1] + 8, "{live:?} {before:?}");
        }
        assert_eq!(stage.settle(id), []);
        assert_eq!(stage.state(id).unwrap().drawn, Some(82));
        assert_eq!(stage.picture(), expected);
    }
}

/// Handles, modules and the RHI's cache of pipelines after many replacements by programs that
/// are all different, types that come and go, and programs that fail.
#[test]
fn memory_does_not_grow() {
    let mut stage = Stage::new(&null());
    let material = stage.material;
    let id = stage.apply(|c| {
        let id = c.add_material_type(program(SOLID));
        c.set_material_shading(material, Some(shading(id)));
        id
    });
    stage.settle(id);
    let plain = words("toon::solid");
    let mut number = 0;
    // The third word is the tool that made the module: another one each time, or equal programs would share
    // their pipelines and hide what is left behind.
    let mut unique = |words: &[u32]| {
        number += 1;
        let mut words = words.to_vec();
        words[2] = number;
        let variants = [
            (MaterialVariant::Plain, &words[..]),
            (MaterialVariant::Fade, &words),
        ];
        MaterialProgram::from_spirv("game::unique", SCENE_DATA_VERSION, &variants).unwrap()
    };
    let mut round = |stage: &mut Stage, count: usize| {
        for _ in 0..count {
            let extra = stage.apply(|c| {
                c.replace_material_type(id, unique(&plain));
                c.add_material_type(unique(&plain[..5]))
            });
            stage.settle(id);
            stage.settle(extra);
            stage.apply(|c| {
                c.remove_material_type(extra);
                // One that is dropped on its way.
                c.replace_material_type(id, unique(&plain));
            });
            stage.frame();
        }
        stage.settle(id);
        for _ in 0..8 {
            stage.frame();
        }
        stage.live()
    };
    // Unoptimized, the validation of a module takes long.
    let count = if cfg!(debug_assertions) { 150 } else { 1000 };
    let before = round(&mut stage, 20);
    let after = round(&mut stage, count);
    assert_eq!(before, after);
    let states = stage.renderer.frame_data::<MaterialTypeStates>().unwrap();
    assert_eq!(states.iter().count(), 1);
}

/// More programs that fail than there may be pipelines: the next good one still finds room.
#[test]
fn failed_programs_leave_nothing_behind() {
    let mut stage = Stage::new(&null());
    let mut header = words("toon::solid")[..5].to_vec();
    // Another one each time: equal ones share what is left behind.
    let mut bad = || {
        header[2] += 1;
        let words = &header[..];
        let variants = [
            (MaterialVariant::Plain, words),
            (MaterialVariant::Fade, words),
        ];
        MaterialProgram::from_spirv("bad", SCENE_DATA_VERSION, &variants).unwrap()
    };
    let id = stage.apply(|c| c.add_material_type(bad()));
    for _ in 0..2100 {
        stage.apply(|c| c.replace_material_type(id, bad()));
        stage.settle(id);
    }
    stage.apply(|c| c.replace_material_type(id, program(SOLID)));
    assert_eq!(stage.settle(id), []);
}

/// There is room for 256 types; the next is refused with an error, and its id is stale.
#[test]
fn types_beyond_the_limit_are_refused() {
    let mut stage = Stage::new(&null());
    let program = program(SOLID);
    let ids: Vec<_> = stage.apply(|c| {
        let ids = (0..257).map(|_| c.add_material_type(program.clone()));
        ids.collect()
    });
    let errors = skipped(&stage.frame());
    assert!(matches!(errors[..], [RenderError::LimitExceeded { .. }]));
    assert!(stage.state(ids[255]).is_some() && stage.state(ids[256]).is_none());
    stage.apply(|c| c.remove_material_type(ids[3]));
    let next = stage.apply(|c| c.add_material_type(program));
    assert_eq!(skipped(&stage.frame()), []);
    assert!(stage.state(next).is_some());
}

/// A scene without threads refuses programs instead of stalling a frame.
#[test]
fn without_an_executor_a_program_is_an_error() {
    let features: Vec<Box<dyn RenderFeature>> = vec![Box::new(Scene3d::new())];
    let mut renderer = Renderer::new(&null(), &RendererDescriptor::default(), features).unwrap();
    let mut c = renderer.commands();
    let id = c.add_material_type(program(SOLID));
    renderer.apply(c).unwrap();
    let pool = ThreadPool::new(PoolConfig::default().with_workers(1)).unwrap();
    let report = renderer
        .render(&pool, &FrameInput::fixed(0, 1.0 / 60.0))
        .unwrap();
    assert!(matches!(
        skipped(&report)[..],
        [RenderError::Invalid { .. }]
    ));
    let states = renderer.frame_data::<MaterialTypeStates>().unwrap();
    assert!(states.get(id).unwrap().error.is_some());
}

/// A device that is lost between a replacement and its arrival, and long after it.
#[test]
fn a_lost_device_brings_types_back() {
    for adapter in adapters() {
        let expected = [SOLID, SHEET].map(|kind| packaged(&adapter, kind));
        for frames in 0..4 {
            let mut stage = Stage::new(&adapter);
            let material = stage.material;
            let id = stage.apply(|c| {
                let id = c.add_material_type(program(SOLID));
                c.set_material_shading(material, Some(shading(id)));
                id
            });
            stage.settle(id);
            stage.apply(|c| c.replace_material_type(id, program(SHEET)));
            for _ in 0..frames {
                stage.frame();
            }
            stage.lose(&adapter);
            assert_eq!(stage.settle(id), []);
            assert_eq!(stage.state(id).unwrap().drawn, Some(1));
            assert_eq!(stage.picture(), expected[1], "after {frames} frames");
            stage.lose(&adapter);
            stage.frame();
            stage.settle(id);
            assert_eq!(stage.picture(), expected[1]);
        }
    }
}

/// The same pictures on any number of workers and with the least limits, and a replay in which every
/// pipeline arrives in the recorded frame.
#[test]
fn runs_are_the_same() {
    fn step(c: &mut SceneCommands, material: MaterialId, id: &mut Option<MaterialTypeId>, at: u8) {
        match at {
            0 => {
                let new = c.add_material_type(program(SOLID));
                c.set_material_shading(material, Some(shading(new)));
                *id = Some(new);
            }
            1 => c.replace_material_type(id.unwrap(), program(CLOTH)),
            2 => c.replace_material_type(id.unwrap(), program(SHEET)),
            3 => c.remove_material_type(id.unwrap()),
            _ => {}
        }
    }
    for adapter in adapters() {
        let play = |workers, limits: Option<Limits>| {
            let mut stage = Stage::with(&adapter, workers, limits, |scene| scene);
            let (material, mut id) = (stage.material, None);
            let frame = |at: u8| {
                stage.apply(|c| step(c, material, &mut id, at));
                if at < 3 {
                    stage.settle(id.unwrap());
                }
                stage.picture()
            };
            (0..4).map(frame).collect::<Vec<_>>()
        };
        let first = play(1, None);
        let least = DeviceRequirements::minimum().limits;
        for (workers, limits) in [(2, None), (4, None), (1, Some(least))] {
            assert!(play(workers, limits) == first, "{workers} workers");
        }

        let mut live = Stage::with(&adapter, 1, None, |scene| scene);
        let (material, mut id) = (live.material, None);
        live.renderer.start_recording();
        for at in 0..40u8 {
            let at = if at % 10 == 0 { at / 10 } else { 9 };
            live.renderer.record_input(&[at]).unwrap();
            live.apply(|c| step(c, material, &mut id, at));
            live.frame();
            std::thread::sleep(Duration::from_millis(2));
        }
        let bytes = live.renderer.finish_recording().unwrap().write().unwrap();
        let recording = FrameRecorder::read(&bytes).unwrap();
        for workers in [1, 4] {
            let mut other = Stage::with(&adapter, workers, None, |scene| scene);
            let (material, mut id) = (other.material, None);
            recording
                .replay(&mut other.renderer, &other.pool, |renderer, frame| {
                    for event in &frame.events {
                        if let ReplayEvent::Payload(at) = event {
                            let mut commands = renderer.commands();
                            step(&mut commands, material, &mut id, at[0]);
                            renderer.apply(commands)?;
                        }
                    }
                    Ok(())
                })
                .unwrap();
            assert_eq!(other.picture(), live.picture());
        }
    }
}

#[cfg(feature = "hot-reload")]
mod slang {
    use super::*;
    use pragma_renderer::core::{ShaderSeverity, SlangCompiler};

    /// A type of one color, `VALUE`, in the units of the scene.
    fn flat(value: &str) -> String {
        format!(
            "import pragma.material;
struct Flat : IMaterialShader
{{
    static float3 shade<let LIGHTS : bool>(ShadingPoint p)
    {{
        return float3({value}) * view.pre_exposure;
    }}
}};
#define MATERIAL Flat
#include \"pragma/material_entries.slang\"
"
        )
    }

    fn text(value: &str) -> MaterialProgram {
        MaterialProgram::from_slang("flat", &flat(value)).unwrap()
    }

    fn stage(adapter: &Adapter, compiler: &SlangCompiler) -> Stage {
        Stage::with(adapter, 2, None, |scene| {
            scene.with_shader_compiler(compiler)
        })
    }

    fn add(stage: &mut Stage, program: MaterialProgram) -> MaterialTypeId {
        let material = stage.material;
        stage.apply(|c| {
            let id = c.add_material_type(program);
            c.set_material_shading(material, Some(shading(id)));
            id
        })
    }

    #[test]
    fn text_is_checked_and_needs_a_compiler() {
        let long = " ".repeat(MaterialProgram::MAX_SOURCE + 1);
        assert!(matches!(
            MaterialProgram::from_slang("a", &long),
            Err(ShaderError::Rejected { .. })
        ));
        assert!(matches!(
            MaterialProgram::from_slang("a b", ""),
            Err(ShaderError::InvalidName(_))
        ));
        let mut stage = Stage::new(&null());
        let id = add(&mut stage, text("1.0"));
        assert_eq!(stage.settle(id).len(), 1);
        assert!(stage.state(id).unwrap().error.is_some());
    }

    /// A file that stands in for the compiler. It takes a minute, unless the source has `quick`: then it
    /// gives the SPIR-V of the sample, or an error.
    #[cfg(unix)]
    #[test]
    fn outdated_compilations_are_stopped() {
        use std::os::unix::fs::PermissionsExt;
        let directory = std::env::temp_dir().join(format!("pragma-types-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let bytes: Vec<u8> = words("toon::solid")
            .iter()
            .flat_map(|word| word.to_le_bytes())
            .collect();
        std::fs::write(directory.join("good.spv"), bytes).unwrap();
        let path = directory.join("slangc");
        let here = directory.display();
        let script = format!(
            "#!/bin/sh
if [ \"$1\" = -v ]; then echo {}; exit 0; fi
echo $$ >> {here}/started
if grep -q quick material/flat.slang; then
  while [ $# -gt 1 ]; do
    if [ \"$1\" = -o ]; then cp {here}/good.spv \"$2\"; fi
    if [ \"$1\" = -depfile ]; then echo \"out: $PWD/material/flat.slang\" > \"$2\"; fi
    shift
  done
  exit 0
fi
exec sleep 60
",
            pragma_renderer::core::SLANG_VERSION
        );
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        let compiler = SlangCompiler::new(&path).unwrap();
        for adapter in adapters() {
            let expected = packaged(&adapter, SOLID);
            let _ = std::fs::remove_file(directory.join("started"));
            let mut stage = stage(&adapter, &compiler);
            let id = add(&mut stage, text("1.0"));
            let start = Instant::now();
            for n in 0..10 {
                stage.apply(|c| c.replace_material_type(id, text(&format!("{n}.0"))));
                for _ in 0..10 {
                    stage.frame();
                    std::thread::sleep(Duration::from_millis(2));
                }
            }
            stage.apply(|c| c.replace_material_type(id, text("/* quick */ 1.0")));
            assert_eq!(stage.settle(id), []);
            // Not one of them was waited for.
            assert!(start.elapsed() < Duration::from_secs(30));
            assert_eq!(stage.state(id).unwrap().drawn, Some(11));
            assert_eq!(stage.picture(), expected);
            // A type that is removed while it is compiled, and a scene that goes.
            let other = add(&mut stage, text("2.0"));
            for _ in 0..20 {
                stage.frame();
                std::thread::sleep(Duration::from_millis(2));
            }
            stage.apply(|c| c.remove_material_type(other));
            stage.frame();
            drop(stage);
            let started = std::fs::read_to_string(directory.join("started")).unwrap();
            assert!(started.lines().count() > 3, "{started}");
            let running = |pid: &str| {
                let state = std::fs::read_to_string(format!("/proc/{pid}/stat"));
                state.is_ok_and(|state| state.contains("(sleep)") && !state.contains(") Z"))
            };
            while started.lines().any(running) {
                assert!(start.elapsed() < Duration::from_secs(30), "still running");
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        std::fs::remove_dir_all(&directory).unwrap();
    }

    fn slangc() -> SlangCompiler {
        SlangCompiler::new(std::env::var_os("PRAGMA_SLANGC").expect("PRAGMA_SLANGC")).unwrap()
    }

    #[test]
    #[ignore = "needs the pinned slangc in PRAGMA_SLANGC"]
    fn slangc_types_from_text_change_and_name_their_errors() {
        let compiler = slangc();
        for adapter in adapters() {
            let mut stage = stage(&adapter, &compiler);
            let id = add(&mut stage, text("0.0, 9.0, 0.0"));
            assert_eq!(stage.settle(id), []);
            let green = stage.picture();
            // The middle of the cube is the color of the text: nothing but green.
            let middle = (24 * 48 + 24) * 4;
            if draws(&adapter) {
                let [r, g, b] = [0, 1, 2].map(|at| green.0[middle + at]);
                assert!(r == 0 && g > 0 && b == 0, "{:?}", (r, g, b));
            }
            // An error at its line, and at the node that an editor names.
            let bad = [
                (text("nothing"), "material/flat.slang", 6),
                (
                    MaterialProgram::from_slang("flat", &flat("\n#line 3 \"node:12\"\n nothing"))
                        .unwrap(),
                    "node:12",
                    3,
                ),
            ];
            for (program, file, line) in bad {
                stage.apply(|c| c.replace_material_type(id, program));
                assert_eq!(stage.settle(id).len(), 1);
                let error = stage.state(id).unwrap().error.unwrap();
                let message = &error.messages()[0];
                assert_eq!((&*message.file, message.line), (file, line), "{error}");
                assert_eq!(message.severity, ShaderSeverity::Error);
                assert!(message.detail.contains("nothing"), "{error}");
                assert_eq!(error.name, "flat");
                assert_eq!(stage.picture(), green);
            }
            stage.apply(|c| c.replace_material_type(id, text("9.0, 0.0, 0.0")));
            // Lost while the compiler works on it.
            stage.frame();
            stage.lose(&adapter);
            assert_eq!(stage.settle(id), []);
            assert_eq!(stage.state(id).unwrap().drawn, Some(3));
            let red = stage.picture();
            assert_eq!(draws(&adapter), red != green);
        }
    }

    #[test]
    #[ignore = "needs the pinned slangc in PRAGMA_SLANGC"]
    fn slangc_a_type_from_text_replays() {
        let compiler = slangc();
        let mut live = stage(&null(), &compiler);
        live.renderer.start_recording();
        let id = add(&mut live, text("0.0, 9.0, 0.0"));
        live.settle(id);
        live.frame();
        let recording = live.renderer.finish_recording().unwrap();
        let mut other = stage(&null(), &compiler);
        let mut first = true;
        recording
            .replay(&mut other.renderer, &other.pool, |renderer, _| {
                if std::mem::take(&mut first) {
                    let mut c = renderer.commands();
                    let id = c.add_material_type(text("0.0, 9.0, 0.0"));
                    c.set_material_shading(other.material, Some(shading(id)));
                    renderer.apply(c)?;
                }
                Ok(())
            })
            .unwrap();
        assert_eq!(other.state(id).unwrap().drawn, Some(0));
    }
}
