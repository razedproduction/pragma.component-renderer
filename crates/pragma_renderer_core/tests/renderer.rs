//! The renderer's frame loop and failure model (DECISIONS.md #15) on the null backend.
// Test helpers outside `#[test]` functions may panic on a broken setup.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::arithmetic_side_effects
)]

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use pragma_renderer_core::pragma_math::{DVec3, Mat4, Quat, Vec3};
use pragma_renderer_core::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer_core::pragma_rhi::{Instance, InstanceDescriptor, Surface};
use pragma_renderer_core::{
    AssetState, ColorLoad, Criticality, FrameInput, FrameOutcome, IdSpace, ImageData, ImageFormat,
    InitContext, LinearRgba, MaterialDesc, MeshData, PrepareContext, RenderError, RenderFeature,
    RenderGraphBuilder, RenderTarget, RenderWarning, Renderer, RendererDescriptor, RingUse,
    SceneColor, SceneCommands, ShaderError, SkipReason, SurfaceDesc, SurfaceId, ViewDesc,
};

/// What the test feature does wrong, and when.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fault {
    None,
    PrepareError,
    PanicInPass,
    BadShader,
    Ring(u32),
}

/// A feature that clears the scene of every view, failing as told.
struct Probe {
    criticality: Criticality,
    fault: Fault,
    prepared: Arc<AtomicU32>,
}

impl Probe {
    fn new(criticality: Criticality, fault: Fault) -> (Self, Arc<AtomicU32>) {
        let prepared = Arc::new(AtomicU32::new(0));
        (
            Self {
                criticality,
                fault,
                prepared: Arc::clone(&prepared),
            },
            prepared,
        )
    }
}

/// The viewer's target, set by the tests through a command.
struct Target(SurfaceId);

impl RenderFeature for Probe {
    fn name(&self) -> &'static str {
        "probe"
    }
    fn criticality(&self) -> Criticality {
        self.criticality
    }
    fn init(&mut self, cx: &mut InitContext<'_>) -> Result<(), RenderError> {
        if self.fault == Fault::BadShader {
            cx.shaders()
                .add_module("test::bad", "#import pragma::view\nfn broken( -> f32 {}\n")?;
            cx.shader_module("test::bad")?;
        }
        Ok(())
    }
    fn prepare(&mut self, cx: &mut PrepareContext<'_>) -> Result<(), RenderError> {
        self.prepared.fetch_add(1, Ordering::SeqCst);
        if self.fault == Fault::PrepareError {
            return Err(RenderError::invalid("probe", "fails on purpose"));
        }
        if let Fault::Ring(bytes) = self.fault {
            cx.ring().alloc(bytes, RingUse::Vertex)?;
        }
        Ok(())
    }
    fn build(&self, graph: &mut RenderGraphBuilder, _view: &ViewDesc) -> Result<(), RenderError> {
        let color = graph.slot::<SceneColor>()?;
        let mut pass = graph.raster_pass("probe");
        let color = pass.write_color(color, ColorLoad::Clear(LinearRgba::rgb(1.0, 1.0, 1.0)));
        let fault = self.fault;
        pass.record(move |_ctx, _rp| {
            if fault == Fault::PanicInPass {
                panic!("a bug in a pass");
            }
            Ok(())
        });
        graph.set_slot::<SceneColor>(color);
        Ok(())
    }
}

/// A feature that adds one view of a surface.
struct Viewer(Option<SurfaceId>);

impl RenderFeature for Viewer {
    fn name(&self) -> &'static str {
        "viewer"
    }
    fn criticality(&self) -> Criticality {
        Criticality::Essential
    }
    fn init(&mut self, _cx: &mut InitContext<'_>) -> Result<(), RenderError> {
        Ok(())
    }
    fn extract(
        &mut self,
        cx: &mut pragma_renderer_core::ExtractContext<'_>,
    ) -> Result<(), RenderError> {
        if let Some(Target(surface)) = cx.commands::<Target>().last() {
            self.0 = Some(surface);
        }
        Ok(())
    }
    fn prepare(&mut self, cx: &mut PrepareContext<'_>) -> Result<(), RenderError> {
        if let Some(surface) = self.0 {
            let aspect = cx
                .target_size(RenderTarget::Surface(surface))
                .map_or(1.0, |(w, h)| w as f32 / h as f32);
            cx.add_view(ViewDesc::new(
                RenderTarget::Surface(surface),
                DVec3::new(0.0, 0.0, 5.0),
                Quat::IDENTITY,
                Mat4::perspective_infinite_reverse_rh(1.0, aspect, 0.1),
            ));
        }
        Ok(())
    }
    fn build(&self, _graph: &mut RenderGraphBuilder, _view: &ViewDesc) -> Result<(), RenderError> {
        Ok(())
    }
}

#[derive(Debug)]
struct World {
    instance: Instance,
    renderer: Renderer,
    pool: ThreadPool,
    input: FrameInput,
}

impl World {
    fn new(features: Vec<Box<dyn RenderFeature>>) -> Result<Self, RenderError> {
        let instance = Instance::new(&InstanceDescriptor::null());
        let adapter = instance.adapters().remove(0);
        let renderer = Renderer::new(&adapter, &RendererDescriptor::default(), features)?;
        Ok(Self {
            instance,
            renderer,
            pool: ThreadPool::new(PoolConfig::default().with_workers(2)).unwrap(),
            input: FrameInput::fixed(0, 1.0 / 60.0),
        })
    }

    fn surface(&mut self, width: u32, height: u32) -> SurfaceId {
        let surface = self.instance.create_null_surface(width, height).unwrap();
        let id = self
            .renderer
            .add_surface(
                surface,
                &SurfaceDesc {
                    width,
                    height,
                    ..SurfaceDesc::default()
                },
            )
            .unwrap();
        let mut commands = self.renderer.commands();
        commands.push(Target(id));
        self.renderer.apply(commands).unwrap();
        id
    }

    fn frame(&mut self) -> Result<pragma_renderer_core::FrameReport, RenderError> {
        let report = self.renderer.render(&self.pool, &self.input);
        self.input = self.input.next(1.0 / 60.0);
        report
    }
}

fn with_probe(fault: Fault, criticality: Criticality) -> (World, Arc<AtomicU32>) {
    let (probe, prepared) = Probe::new(criticality, fault);
    let world = World::new(vec![Box::new(Viewer(None)), Box::new(probe)]).unwrap();
    (world, prepared)
}

#[test]
fn a_frame_presents_the_scene_through_the_output_pass() {
    let (mut world, _) = with_probe(Fault::None, Criticality::Optional);
    let window = world.surface(16, 8);
    let report = world.frame().unwrap();
    assert_eq!(report.outcome, FrameOutcome::Presented);
    assert_eq!(report.counters.views, 1);
    // clear (surface), probe, output.
    assert_eq!(report.counters.passes, 3);
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    assert_eq!(world.renderer.surface(window).unwrap().presents(), 1);
}

#[test]
fn an_optional_feature_failing_in_prepare_is_quarantined_and_retried() {
    let (mut world, prepared) = with_probe(Fault::PrepareError, Criticality::Optional);
    world.surface(16, 8);
    let report = world.frame().unwrap();
    assert!(report.presented());
    assert_eq!(report.quarantined, ["probe"]);
    assert!(matches!(
        report.warnings[..],
        [RenderWarning::FeatureQuarantined {
            feature: "probe",
            ..
        }]
    ));
    // Quarantined: not prepared again.
    world.frame().unwrap();
    assert_eq!(prepared.load(Ordering::SeqCst), 1);
    assert!(world.renderer.retry_feature("probe").unwrap());
    world.frame().unwrap();
    assert_eq!(prepared.load(Ordering::SeqCst), 2);
}

#[test]
fn a_panic_in_a_pass_skips_the_frame_and_quarantines_the_feature() {
    let (mut world, _) = with_probe(Fault::PanicInPass, Criticality::Optional);
    world.surface(16, 8);
    let report = world.frame().unwrap();
    assert_eq!(
        report.outcome,
        FrameOutcome::Skipped(SkipReason::FeatureFailed)
    );
    assert!(matches!(
        &report.warnings[..],
        [RenderWarning::FeatureQuarantined { feature: "probe", error: RenderError::Panic { message, .. } }]
            if message == "a bug in a pass"
    ));
    // The next frame renders without it.
    let report = world.frame().unwrap();
    assert!(report.presented());
    assert_eq!(report.quarantined, ["probe"]);
}

#[test]
fn an_essential_feature_failing_fails_the_frame() {
    let (mut world, _) = with_probe(Fault::PrepareError, Criticality::Essential);
    world.surface(16, 8);
    let error = world.frame().unwrap_err();
    assert!(matches!(
        error,
        RenderError::Feature {
            feature: "probe",
            ..
        }
    ));
    // The renderer stays usable: the surface's frame was discarded.
    assert!(matches!(world.frame(), Err(RenderError::Feature { .. })));
}

#[test]
fn shader_errors_name_the_original_module_and_line() {
    let (probe, _) = Probe::new(Criticality::Essential, Fault::BadShader);
    let error = World::new(vec![Box::new(probe)]).unwrap_err();
    let RenderError::Feature { source, .. } = error else {
        panic!("{error}");
    };
    assert!(
        matches!(*source, RenderError::Shader(ShaderError::Compile { ref module, line: 2, .. }) if module.as_deref() == Some("test::bad")),
        "{source}"
    );
}

#[test]
fn the_ring_grows_with_a_warning() {
    let (mut world, _) = with_probe(Fault::Ring(3 << 20), Criticality::Optional);
    world.surface(16, 8);
    let report = world.frame().unwrap();
    assert!(report.presented());
    assert!(
        report
            .warnings
            .iter()
            .any(|w| matches!(w, RenderWarning::RingGrew { .. }))
    );
    assert!(report.counters.ring_bytes >= 3 << 20);
}

fn null_surface(world: &mut World, id: SurfaceId) -> &mut Surface {
    world.renderer.surface_mut(id).unwrap()
}

#[test]
fn surface_errors_skip_frames_never_fail_them() {
    let (mut world, _) = with_probe(Fault::None, Criticality::Optional);
    let window = world.surface(16, 8);
    assert!(world.frame().unwrap().presented());

    // The window is resized behind the renderer's back: one frame skipped, then presented.
    null_surface(&mut world, window)
        .set_null_size(32, 8)
        .unwrap();
    world.renderer.resize_surface(window, 32, 8).unwrap();
    assert!(world.frame().unwrap().presented());
    null_surface(&mut world, window)
        .set_null_size(64, 8)
        .unwrap();
    assert_eq!(
        world.frame().unwrap().outcome,
        FrameOutcome::Skipped(SkipReason::Resized)
    );
    world.renderer.resize_surface(window, 64, 8).unwrap();
    assert!(world.frame().unwrap().presented());

    // Lost and recovered.
    null_surface(&mut world, window)
        .simulate_surface_loss()
        .unwrap();
    assert_eq!(
        world.frame().unwrap().outcome,
        FrameOutcome::Skipped(SkipReason::SurfaceLost)
    );
    assert!(world.frame().unwrap().presented());

    // Minimized.
    world.renderer.resize_surface(window, 0, 0).unwrap();
    assert_eq!(
        world.frame().unwrap().outcome,
        FrameOutcome::Skipped(SkipReason::Minimized)
    );
    world.renderer.resize_surface(window, 64, 8).unwrap();
    assert!(world.frame().unwrap().presented());

    world.renderer.remove_surface(window).unwrap();
    assert_eq!(
        world.frame().unwrap().outcome,
        FrameOutcome::Skipped(SkipReason::NoSurface)
    );
}

#[test]
fn two_surfaces_present_independently() {
    let (mut world, _) = with_probe(Fault::None, Criticality::Optional);
    let a = world.surface(16, 8);
    let b = world.surface(8, 8);
    let report = world.frame().unwrap();
    assert_eq!(report.surfaces.len(), 2);
    assert!(report.presented());
    assert_eq!(world.renderer.surface(a).unwrap().presents(), 1);
    assert_eq!(world.renderer.surface(b).unwrap().presents(), 1);
}

#[test]
fn assets_are_uploaded_replaced_and_removed_by_commands() {
    let mut world = World::new(Vec::new()).unwrap();
    let mut commands = world.renderer.commands();
    let triangle = || MeshData::new(vec![Vec3::ZERO, Vec3::X, Vec3::Y], vec![0, 1, 2]).unwrap();
    let mesh = commands.add_mesh(triangle());
    let texture = commands
        .add_texture(ImageData::new(ImageFormat::Rgba8UnormSrgb, 2, 2, vec![9; 16]).unwrap());
    let material = commands.add_material(MaterialDesc {
        base_color_texture: Some(texture),
        ..MaterialDesc::default()
    });
    world.renderer.apply(commands).unwrap();
    let report = world.frame().unwrap();
    assert!(report.counters.upload_bytes >= 96 + 12 + 16);
    let assets = world.renderer.assets();
    assert_eq!(assets.mesh_state(mesh), Some(AssetState::Ready));
    let first = assets.texture(texture).unwrap().revision;
    assert!(assets.material(material).is_some());

    // Replaced in place: same id, new revision.
    let mut commands = world.renderer.commands();
    commands.replace_texture(
        texture,
        ImageData::new(ImageFormat::Rgba8UnormSrgb, 1, 1, vec![1; 4]).unwrap(),
    );
    commands.remove_mesh(mesh);
    world.renderer.apply(commands).unwrap();
    world.frame().unwrap();
    let assets = world.renderer.assets();
    assert!(assets.texture(texture).unwrap().revision > first);
    assert_eq!(assets.mesh_state(mesh), None);

    // A command naming a removed id is reported, not an error.
    let mut commands = world.renderer.commands();
    commands.remove_mesh(mesh);
    world.renderer.apply(commands).unwrap();
    let report = world.frame().unwrap();
    assert!(matches!(
        report.warnings[..],
        [RenderWarning::StaleId {
            kind: "asset",
            count: 1
        }]
    ));
}

#[test]
fn an_upload_over_the_limits_fails_the_asset_not_the_frame() {
    let mut world = World::new(Vec::new()).unwrap();
    let max = world.renderer.device().limits().max_texture_dimension_2d;
    let width = max.saturating_add(1);
    let mut commands = world.renderer.commands();
    let texture = commands.add_texture(
        ImageData::new(ImageFormat::R8Unorm, width, 1, vec![0; width as usize]).unwrap(),
    );
    world.renderer.apply(commands).unwrap();
    let report = world.frame().unwrap();
    assert!(matches!(
        report.warnings[..],
        [RenderWarning::AssetFailed {
            kind: "texture",
            ..
        }]
    ));
    let assets = world.renderer.assets();
    assert_eq!(assets.texture_state(texture), Some(AssetState::Failed));
    assert_ne!(assets.texture_or_fallback(Some(texture)), assets.white());
}

#[test]
fn commands_of_another_renderer_are_rejected() {
    let mut world = World::new(Vec::new()).unwrap();
    let foreign = SceneCommands::new(&IdSpace::new());
    assert_eq!(
        world.renderer.apply(foreign),
        Err(RenderError::ForeignCommands)
    );
}

#[test]
fn capture_hashes_are_equal_on_one_and_many_workers() {
    let hashes = |workers: usize| {
        let (mut world, _) = with_probe(Fault::None, Criticality::Optional);
        world.pool = ThreadPool::new(PoolConfig::default().with_workers(workers)).unwrap();
        world.surface(16, 8);
        (0..4)
            .map(|_| world.frame().unwrap().capture_hash)
            .collect::<Vec<_>>()
    };
    let one = hashes(1);
    assert_eq!(one, hashes(4));
    // Frames differ by their inputs.
    assert_ne!(one[0], one[1]);
}
