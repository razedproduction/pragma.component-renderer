//! Materials that get a type while a device has little room, and materials that are not there.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing
)]

use gallery::pool;
use pragma_renderer::core::{
    BindingBudget, DeviceRequirements, FrameInput, FrameReport, LargeTransform, LinearRgba,
    MaterialDesc, MaterialId, MeshData, MeshId, RenderError, RenderFeature, RenderTarget,
    RenderWarning, Renderer, RendererDescriptor, SceneCommands, SurfaceDesc, SurfaceId,
    Tonemapping,
};
use pragma_renderer::d3::{
    Camera, MaterialShading, MeshInstance, MeshInstanceId, Scene3d, Scene3dCommands,
};
use pragma_renderer::pragma_math::DVec3;
use pragma_renderer::pragma_rhi as rhi;
use pragma_renderer::pragma_rhi::pragma_core::tasks::{AsyncConfig, Executor};
use pragma_renderer::pragma_rhi::{Adapter, Backend, Instance, InstanceDescriptor};
use toon_material::{Toon, ToonTypes};

#[path = "../../../crates/pragma_renderer_core/tests/support/gpu.rs"]
mod gpu;

/// A binding of 64 KiB has room for this many objects, lights and sets of parameters.
const SLOTS: usize = 512;

fn adapters() -> Vec<Adapter> {
    let mut adapters = Instance::new(&InstanceDescriptor::null()).adapters();
    adapters.extend(gpu::gpu_adapters());
    adapters
}

/// Four cubes in a row, each with a material of its own, and more behind the camera.
struct World {
    renderer: Renderer,
    surface: SurfaceId,
    input: FrameInput,
    types: ToonTypes,
    cube: MeshId,
    materials: [MaterialId; 4],
    behind: Vec<MeshInstanceId>,
    plain: MaterialId,
}

impl World {
    fn new(adapter: &Adapter, small: bool) -> Self {
        let desc = RendererDescriptor::default();
        let budget = BindingBudget::default();
        let needs = DeviceRequirements::renderer(adapter, &desc, budget).unwrap();
        let mut limits = needs.limits;
        if small {
            limits.max_storage_buffer_binding_size = SLOTS as u64 * 128;
        }
        let device = DeviceRequirements::new(limits, needs.features)
            .request(adapter, &desc)
            .unwrap();
        let mut scene = Scene3d::new();
        let types = ToonTypes::add_to(&mut scene);
        let features: Vec<Box<dyn RenderFeature>> = vec![Box::new(scene)];
        let mut renderer = Renderer::from_device(device, &desc, features, budget).unwrap();
        let size = SurfaceDesc {
            width: 128,
            height: 64,
            ..SurfaceDesc::default()
        };
        let surface = renderer.add_offscreen_surface(&size).unwrap();
        let mut commands = renderer.commands();
        let cube = commands.add_mesh(MeshData::cube(1.0).unwrap());
        let gray = MaterialDesc {
            base_color: LinearRgba::rgb(0.5, 0.5, 0.5),
            ..MaterialDesc::default()
        };
        let materials = [0, 1, 2, 3].map(|_| commands.add_material(gray));
        let plain = commands.add_material(gray);
        for (x, material) in (0u32..).zip(materials) {
            let at = DVec3::new(f64::from(x) * 1.5 - 2.25, 0.0, -5.0);
            let at = LargeTransform::from_translation(at);
            let _ = commands.spawn_mesh(MeshInstance::new(cube, material, at));
        }
        let _ = commands.spawn_camera(Camera {
            tonemapping: Tonemapping::None,
            ..Camera::new(RenderTarget::Surface(surface))
        });
        renderer.apply(commands).unwrap();
        let mut world = Self {
            renderer,
            surface,
            input: FrameInput::fixed(0, 1.0 / 60.0),
            types,
            cube,
            materials,
            behind: Vec::new(),
            plain,
        };
        let keys: Vec<_> = world.renderer.pipeline_keys().collect();
        let pool = pool(2).unwrap();
        let executor = Executor::new(&pool, AsyncConfig::default()).unwrap();
        world.renderer.prewarm(&keys, &executor).unwrap();
        while world.renderer.prewarm_progress(&keys).pending > 0 {
            world.frame();
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        world
    }

    fn apply(&mut self, fill: impl FnOnce(&mut SceneCommands, &Self)) {
        let mut commands = self.renderer.commands();
        fill(&mut commands, self);
        self.renderer.apply(commands).unwrap();
    }

    /// Adds `count` cubes that no view sees.
    fn fill(&mut self, count: usize) {
        let mut commands = self.renderer.commands();
        let at = LargeTransform::from_translation(DVec3::new(0.0, 0.0, 50.0));
        for _ in 0..count {
            let id = commands.spawn_mesh(MeshInstance::new(self.cube, self.plain, at));
            self.behind.push(id);
        }
        self.renderer.apply(commands).unwrap();
    }

    fn frame(&mut self) -> FrameReport {
        let report = self
            .renderer
            .render(&pool(1).unwrap(), &self.input)
            .unwrap();
        self.input = self.input.next(1.0 / 60.0);
        assert!(report.presented() && report.quarantined.is_empty());
        report
    }

    fn picture(&mut self) -> Vec<u8> {
        self.renderer.read_surface(self.surface).unwrap()
    }

    fn look(&self, bands: f32, sheet: bool) -> Option<MaterialShading> {
        let look = Toon {
            bands,
            shade: LinearRgba::rgb(1.0 / bands, 0.5, bands / 8.0),
            ..Toon::default()
        };
        let kind = if sheet {
            self.types.sheet
        } else {
            self.types.solid
        };
        Some(look.shading(kind))
    }
}

/// What the report says was left out; other warnings are not expected.
fn skipped(report: &FrameReport) -> Vec<(&'static str, u32)> {
    let known = |warning: &RenderWarning| match warning {
        RenderWarning::ContentSkipped { kind, count, error } => {
            let full = matches!(error, RenderError::LimitExceeded { .. });
            assert!(full, "{error}");
            Some((*kind, *count))
        }
        RenderWarning::LimitsReduced { .. } => None,
        other => panic!("{other:?}"),
    };
    report.warnings.iter().filter_map(known).collect()
}

/// Only what finds no room keeps its old look, and it changes as soon as there is room. Draws tell the
/// types apart: all cubes have one mesh and no texture.
#[test]
fn a_shading_without_room_waits_alone() {
    for adapter in adapters() {
        let mut world = World::new(&adapter, true);
        let [a, b, c, d] = world.materials;
        // Room for two sets of parameters.
        world.fill(SLOTS - 4 - 2);
        assert_eq!(
            (skipped(&world.frame()), world.frame().counters.draws),
            (vec![], 1)
        );
        world.apply(|commands, w| {
            for material in [a, b, c, d] {
                commands.set_material_shading(material, w.look(3.0, material == c));
            }
        });
        for _ in 0..3 {
            let report = world.frame();
            assert_eq!(skipped(&report), [("material shading", 2)]);
            assert_eq!(report.counters.draws, 2, "a and b, and the rest");
        }
        // The first command finds no room before the last one makes some. In between is one that needs none.
        world.apply(|commands, w| {
            commands.set_material_shading(c, w.look(4.0, true));
            commands.set_material_shading(a, w.look(5.0, false));
            commands.set_material_shading(b, None);
        });
        let report = world.frame();
        assert_eq!(skipped(&report), [("material shading", 1)]);
        assert_eq!(report.counters.draws, 3, "a, c, and the rest");
        // Again and again, and it waits once.
        for _ in 0..3 {
            world.apply(|commands, w| commands.set_material_shading(d, w.look(6.0, false)));
            assert_eq!(skipped(&world.frame()), [("material shading", 1)]);
        }
        let gone = world.behind.pop().unwrap();
        world.apply(|commands, _| commands.despawn_mesh(gone));
        let report = world.frame();
        assert_eq!((skipped(&report), report.counters.draws), (vec![], 3));
        assert_eq!(skipped(&world.frame()), []);
        if adapter.info().backend != Backend::Null {
            let mut roomy = World::new(&adapter, false);
            roomy.apply(|commands, w| {
                let [a, _, c, d] = w.materials;
                commands.set_material_shading(a, w.look(5.0, false));
                commands.set_material_shading(c, w.look(4.0, true));
                commands.set_material_shading(d, w.look(6.0, false));
            });
            roomy.frame();
            assert!(world.picture() == roomy.picture());
        }
        // The other way round: a type that is taken away makes room for an object.
        world.fill(1);
        assert_eq!(skipped(&world.frame()), [("mesh instance", 1)]);
        world.apply(|commands, _| commands.set_material_shading(a, None));
        assert_eq!(skipped(&world.frame()), []);
    }
}

/// A type for a material that is not there is reported and forgotten; one that comes in the same frame
/// gets it, whichever command is first.
#[test]
fn a_shading_needs_its_material() {
    let stale = |report: &FrameReport| {
        let found = report.warnings.iter().map(|warning| match warning {
            RenderWarning::StaleId { count, .. } => *count,
            other => panic!("{other:?}"),
        });
        found.collect::<Vec<_>>()
    };
    let show = |commands: &mut SceneCommands, world: &World, material| {
        let at = LargeTransform::from_translation(DVec3::new(0.0, 1.5, -5.0));
        let _ = commands.spawn_mesh(MeshInstance::new(world.cube, material, at));
    };
    for adapter in adapters() {
        let mut world = World::new(&adapter, false);
        let gone = world.materials[3];
        world.apply(|commands, w| {
            for id in &w.behind {
                commands.despawn_mesh(*id);
            }
            commands.remove_material(gone);
            // No object of the scene needs it for this test: the cube takes another one.
            commands.set_material_shading(gone, w.look(3.0, false));
        });
        assert_eq!(stale(&world.frame()), [1]);
        world.apply(|commands, w| {
            commands.set_material_shading(gone, w.look(3.0, false));
            commands.set_material_shading(gone, None);
        });
        assert_eq!(stale(&world.frame()), [2]);
        assert_eq!(stale(&world.frame()), []);

        // The material comes with commands that are applied a frame later: the type was forgotten.
        let mut later = world.renderer.commands();
        let late = later.add_material(MaterialDesc::default());
        world.apply(|commands, w| commands.set_material_shading(late, w.look(3.0, false)));
        assert_eq!(stale(&world.frame()), [1]);
        show(&mut later, &world, late);
        world.renderer.apply(later).unwrap();
        let report = world.frame();
        assert_eq!((stale(&report), report.counters.draws), (vec![], 1));

        // And in the same frame, but later: it stays.
        let mut later = world.renderer.commands();
        let same = later.add_material(MaterialDesc::default());
        world.apply(|commands, w| commands.set_material_shading(same, w.look(3.0, false)));
        show(&mut later, &world, same);
        world.renderer.apply(later).unwrap();
        let report = world.frame();
        assert_eq!((stale(&report), report.counters.draws), (vec![], 2));
    }
}
