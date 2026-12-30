//! The renderer's frame loop and failure model (DECISIONS.md #15) on the null backend.
// Test helpers outside `#[test]` functions may panic on a broken setup.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::arithmetic_side_effects
)]

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use pragma_renderer_core::pragma_math::{DVec3, Mat4, Quat, Vec3};
use pragma_renderer_core::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer_core::pragma_rhi::{Instance, InstanceDescriptor, Surface};
use pragma_renderer_core::{
    AntiAliasing, AssetState, BuildStage, ColorLoad, Criticality, FrameInput, FrameOutcome,
    IdSpace, ImageData, ImageFormat, InitContext, LinearRgba, MaterialDesc, MeshData,
    PrepareContext, RenderError, RenderFeature, RenderGraphBuilder, RenderTarget, RenderWarning,
    Renderer, RendererDescriptor, RingUse, SceneColor, SceneCommands, SceneDepth, SceneObjectIds,
    ShaderError, ShaderPackage, SkipReason, SurfaceDesc, SurfaceId, ViewDesc,
};

/// What the test feature does wrong, and when.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fault {
    None,
    PrepareError,
    PanicInPass,
    ConcurrentErrors,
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
            cx.shader_module("test::bad")?;
        }
        Ok(())
    }
    fn validate_settings(
        &self,
        settings: &pragma_renderer_core::RenderSettings,
    ) -> Result<(), RenderError> {
        if settings.get::<u32>() == Some(&0) {
            return Err(RenderError::invalid("probe", "zero"));
        }
        Ok(())
    }
    fn prepare(&mut self, cx: &mut PrepareContext<'_>) -> Result<(), RenderError> {
        self.prepared.fetch_add(
            cx.settings().get::<u32>().copied().unwrap_or(1),
            Ordering::SeqCst,
        );
        if self.fault == Fault::PrepareError {
            return Err(RenderError::invalid("probe", "fails on purpose"));
        }
        if let Fault::Ring(bytes) = self.fault {
            cx.ring().alloc(bytes, RingUse::Vertex)?;
        }
        Ok(())
    }
    fn build(&self, graph: &mut RenderGraphBuilder, _view: &ViewDesc) -> Result<(), RenderError> {
        if self.fault == Fault::ConcurrentErrors {
            for name in ["first", "second"] {
                let mut pass = graph.compute_pass(name);
                pass.side_effects();
                pass.record(move |ctx, _| {
                    if ctx.input().decisions() == Some(1) {
                        return Err(RenderError::invalid(name, "concurrent failure"));
                    }
                    Ok(())
                });
            }
        }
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

/// The modules of `tests/shaders`.
static SHADERS: ShaderPackage = include!("shaders/package.rs");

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

/// Has no memory at the quality that the settings name with 9, and counts how often it had to give back what it has.
struct Hungry(Arc<AtomicU32>);

impl RenderFeature for Hungry {
    fn name(&self) -> &'static str {
        "hungry"
    }
    fn criticality(&self) -> Criticality {
        Criticality::Essential
    }
    fn make_room(&mut self, _device: &mut pragma_rhi::Device) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
    fn init(&mut self, _cx: &mut InitContext<'_>) -> Result<(), RenderError> {
        Ok(())
    }
    fn prepare(&mut self, cx: &mut PrepareContext<'_>) -> Result<(), RenderError> {
        match cx.settings().get::<u32>() {
            Some(9) => Err(RenderError::out_of_memory(1)),
            _ => Ok(()),
        }
    }
    fn build(&self, _graph: &mut RenderGraphBuilder, _view: &ViewDesc) -> Result<(), RenderError> {
        Ok(())
    }
}

/// The first refusal gives everything back and costs a frame, the second one is an error, and after settings that
/// need less nothing is left of both (DECISIONS.md #213).
#[test]
fn a_refusal_counts_only_after_room_was_made() {
    let given = Arc::new(AtomicU32::new(0));
    let hungry = Hungry(Arc::clone(&given));
    let mut world = World::new(vec![Box::new(Viewer(None)), Box::new(hungry)]).unwrap();
    world.surface(16, 8);
    assert!(world.frame().unwrap().presented());
    for round in 0..2 {
        let settings = |quality: u32| {
            let mut settings = pragma_renderer_core::RenderSettings::default();
            settings.set(quality);
            settings
        };
        world.renderer.apply_settings(settings(9)).unwrap();
        let report = world.frame().unwrap();
        assert_eq!(report.outcome, FrameOutcome::Skipped(SkipReason::MakesRoom));
        assert!(report.makes_room && !report.is_out_of_memory());
        assert_eq!(given.load(Ordering::SeqCst), 2 * round);
        for _ in 0..3 {
            assert!(world.frame().unwrap_err().is_out_of_memory());
            assert_eq!(given.load(Ordering::SeqCst), 2 * round + 1);
        }
        world.renderer.apply_settings(settings(1)).unwrap();
        let report = world.frame().unwrap();
        assert!(report.presented() && !report.makes_room);
        assert_eq!(given.load(Ordering::SeqCst), 2 * round + 2);
        assert!(world.frame().unwrap().presented());
    }
}

#[test]
fn a_missing_shader_fails_its_feature_with_the_module_name() {
    let (probe, _) = Probe::new(Criticality::Essential, Fault::BadShader);
    let error = World::new(vec![Box::new(probe)]).unwrap_err();
    let RenderError::Feature { source, .. } = error else {
        panic!("{error}");
    };
    assert!(
        matches!(*source, RenderError::Shader(ShaderError::UnknownModule(ref name)) if name == "test::bad"),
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
    // Nobody told the renderer the size: it asked the window (migration L-33).
    assert!(world.frame().unwrap().presented());

    // Minimized and restored behind its back: no frame is acquired or configured in between.
    null_surface(&mut world, window)
        .set_null_size(0, 0)
        .unwrap();
    for _ in 0..3 {
        assert_eq!(
            world.frame().unwrap().outcome,
            FrameOutcome::Skipped(SkipReason::Minimized)
        );
    }
    null_surface(&mut world, window)
        .set_null_size(48, 24)
        .unwrap();
    assert_eq!(
        world.frame().unwrap().outcome,
        FrameOutcome::Skipped(SkipReason::Resized)
    );
    assert!(world.frame().unwrap().presented());
    let shown = null_surface(&mut world, window).null_presented();
    assert_eq!(shown.map(<[u8]>::len), Some(48 * 24 * 4));
    null_surface(&mut world, window)
        .set_null_size(64, 8)
        .unwrap();
    // A size told to the renderer that the window does not have yet: the window's is used.
    world.renderer.resize_surface(window, 80, 8).unwrap();
    assert!(!world.frame().unwrap().presented());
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

    // The window is gone: nothing but a new one for the same id helps.
    null_surface(&mut world, window)
        .simulate_window_loss()
        .unwrap();
    assert!(!world.frame().unwrap().presented());
    for _ in 0..2 {
        assert_eq!(
            world.frame().unwrap().outcome,
            FrameOutcome::Skipped(SkipReason::WindowGone)
        );
    }
    let new = world.instance.create_null_surface(64, 8).unwrap();
    drop(world.renderer.replace_surface(window, new).unwrap());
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
    assert!(report.counters.upload_bytes >= 60 + 12 + 16);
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

/// Records the order of `build` and `build_overlay` calls and draws an overlay pass.
struct Overlay {
    log: Arc<std::sync::Mutex<Vec<String>>>,
}

impl RenderFeature for Overlay {
    fn name(&self) -> &'static str {
        "overlay"
    }
    fn criticality(&self) -> Criticality {
        Criticality::Optional
    }
    fn init(&mut self, _cx: &mut InitContext<'_>) -> Result<(), RenderError> {
        Ok(())
    }
    fn prepare(&mut self, cx: &mut PrepareContext<'_>) -> Result<(), RenderError> {
        let targets: Vec<RenderTarget> = cx.targets().collect();
        for target in targets {
            assert!(cx.target_format(target).is_some());
            let view = ViewDesc::new(
                target,
                DVec3::ZERO,
                Quat::IDENTITY,
                Mat4::perspective_infinite_reverse_rh(1.0, 1.0, 0.1),
            );
            cx.add_view(view);
        }
        Ok(())
    }
    fn build(&self, _graph: &mut RenderGraphBuilder, view: &ViewDesc) -> Result<(), RenderError> {
        self.log
            .lock()
            .unwrap()
            .push(format!("view {}", view.index().0));
        Ok(())
    }
    fn build_overlay(
        &self,
        graph: &mut RenderGraphBuilder,
        target: &pragma_renderer_core::OverlayTarget,
    ) -> Result<(), RenderError> {
        let (w, h) = target.size();
        self.log.lock().unwrap().push(format!("overlay {w}x{h}"));
        assert!(
            graph.slot::<SceneColor>().is_err(),
            "no scene slots in the overlay stage"
        );
        let output = graph.slot::<pragma_renderer_core::Output>()?;
        let mut pass = graph.raster_pass("hud");
        let output = pass.write_color(output, ColorLoad::Load);
        pass.record(|ctx, _rp| {
            assert!(ctx.view().is_none());
            Ok(())
        });
        graph.set_slot::<pragma_renderer_core::Output>(output);
        Ok(())
    }
}

#[test]
fn the_overlay_stage_runs_once_per_surface_after_its_views() {
    let instance = Instance::new(&InstanceDescriptor::null());
    let adapter = instance.adapters().remove(0);
    let log = Arc::new(std::sync::Mutex::new(Vec::new()));
    let overlay = Overlay {
        log: Arc::clone(&log),
    };
    let mut renderer = Renderer::new(
        &adapter,
        &RendererDescriptor::default(),
        vec![Box::new(overlay)],
    )
    .unwrap();
    for (w, h) in [(32, 16), (8, 8)] {
        renderer
            .add_offscreen_surface(&SurfaceDesc {
                width: w,
                height: h,
                ..SurfaceDesc::default()
            })
            .unwrap();
    }
    let pool = ThreadPool::new(PoolConfig::default().with_workers(1)).unwrap();
    let report = renderer
        .render(&pool, &FrameInput::fixed(0, 1.0 / 60.0))
        .unwrap();
    assert!(
        report.presented() && report.quarantined.is_empty(),
        "{report:?}"
    );
    assert_eq!(
        *log.lock().unwrap(),
        ["view 0", "overlay 32x16", "view 1", "overlay 8x8"]
    );
    // Per surface: clear and hud; the views drew nothing, so no output pass.
    assert_eq!(report.counters.passes, 4);
}

#[test]
fn offscreen_surfaces_render_resize_and_read_back() {
    let instance = Instance::new(&InstanceDescriptor::null());
    let adapter = instance.adapters().remove(0);
    let mut renderer = Renderer::new(&adapter, &RendererDescriptor::default(), Vec::new()).unwrap();
    let target = renderer
        .add_offscreen_surface(&SurfaceDesc {
            width: 4,
            height: 4,
            ..SurfaceDesc::default()
        })
        .unwrap();
    // Not rendered yet.
    assert!(matches!(
        renderer.read_surface(target),
        Err(RenderError::Invalid { .. })
    ));
    assert!(renderer.surface(target).is_none());
    assert_eq!(
        renderer.surface_configuration(target).map(|c| c.format),
        Some(pragma_renderer_core::OFFSCREEN_FORMAT)
    );
    let pool = ThreadPool::new(PoolConfig::default().with_workers(1)).unwrap();
    let mut input = FrameInput::fixed(0, 1.0 / 60.0);
    assert!(renderer.render(&pool, &input).unwrap().presented());
    assert_eq!(
        renderer.read_surface(target).unwrap(),
        [0, 0, 0, 255].repeat(16)
    );

    // Resized: unreadable until rendered at the new size.
    renderer.resize_surface(target, 3, 2).unwrap();
    assert!(renderer.read_surface(target).is_err());
    input = input.next(1.0 / 60.0);
    assert!(renderer.render(&pool, &input).unwrap().presented());
    assert_eq!(renderer.read_surface(target).unwrap().len(), 3 * 2 * 4);

    // Minimized: skipped like a window.
    renderer.resize_surface(target, 0, 0).unwrap();
    input = input.next(1.0 / 60.0);
    let report = renderer.render(&pool, &input).unwrap();
    assert_eq!(report.outcome, FrameOutcome::Skipped(SkipReason::Minimized));

    // Offscreen and window surfaces are removed by their own calls.
    assert!(matches!(
        renderer.remove_surface(target),
        Err(RenderError::Invalid { .. })
    ));
    assert!(
        renderer
            .replace_surface(target, instance.create_null_surface(1, 1).unwrap())
            .is_err()
    );
    renderer.remove_offscreen_surface(target).unwrap();
    assert!(matches!(
        renderer.read_surface(target),
        Err(RenderError::UnknownSurface(_))
    ));
    let window = renderer
        .add_surface(
            instance.create_null_surface(2, 2).unwrap(),
            &SurfaceDesc {
                width: 2,
                height: 2,
                ..SurfaceDesc::default()
            },
        )
        .unwrap();
    assert!(renderer.remove_offscreen_surface(window).is_err());
    assert!(renderer.read_surface(window).is_err());
    renderer.remove_surface(window).unwrap();
}

#[test]
fn scene_commands_are_send_and_sync() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<SceneCommands>();
    // Shared by reference between threads (behind a lock to record).
    let ids = IdSpace::new();
    let commands = std::sync::Mutex::new(SceneCommands::new(&ids));
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                let mesh = MeshData::cube(1.0).unwrap();
                let _ = commands.lock().unwrap().add_mesh(mesh);
            });
        }
    });
    let commands = commands.into_inner().unwrap();
    assert_eq!(commands.len(), 4);
    let shared = &commands;
    std::thread::scope(|scope| {
        scope.spawn(move || assert_eq!(shared.len(), 4));
    });
}

#[test]
fn primitive_meshes_are_valid_and_reject_bad_parameters() {
    use pragma_renderer_core::AssetError;
    use pragma_renderer_core::pragma_math::Vec2;
    let cube = MeshData::cube(1.0).unwrap();
    // Per-face normals point out of the cube.
    for (p, n) in cube.positions().iter().zip(cube.normals()) {
        assert!(p.dot(*n) > 0.0);
    }
    // Counter-clockwise faces: the geometric normal agrees with the vertex normals.
    for tri in cube.indices().chunks(3) {
        let [a, b, c] = [tri[0], tri[1], tri[2]].map(|i| cube.positions()[i as usize]);
        let face = (b - a).cross(c - a);
        assert!(face.dot(cube.normals()[tri[0] as usize]) > 0.0);
    }
    let sphere = MeshData::sphere(1.0, 12, 6).unwrap();
    for tri in sphere.indices().chunks(3) {
        let [a, b, c] = [tri[0], tri[1], tri[2]].map(|i| sphere.positions()[i as usize]);
        let face = (b - a).cross(c - a);
        assert!(face.length() > 0.0, "no degenerate triangles");
        assert!(face.dot(a + b + c) > 0.0, "faces point outwards");
    }
    let plane = MeshData::plane(Vec2::new(2.0, 4.0)).unwrap();
    assert_eq!(
        plane.bounds(),
        (Vec3::new(-1.0, 0.0, -2.0), Vec3::new(1.0, 0.0, 2.0))
    );
    for tri in plane.indices().chunks(3) {
        let [a, b, c] = [tri[0], tri[1], tri[2]].map(|i| plane.positions()[i as usize]);
        assert!((b - a).cross(c - a).y > 0.0, "faces +Y");
    }
    assert!(matches!(
        MeshData::cube(0.0),
        Err(AssetError::InvalidShape { .. })
    ));
    assert!(matches!(
        MeshData::cube(f32::NAN),
        Err(AssetError::InvalidShape { .. })
    ));
    assert!(MeshData::sphere(1.0, 2, 4).is_err());
    assert!(MeshData::sphere(1.0, 8, 1).is_err());
    assert!(MeshData::sphere(-1.0, 8, 4).is_err());
    assert!(MeshData::plane(Vec2::new(1.0, f32::INFINITY)).is_err());
}

type PhysicalPair = (
    pragma_renderer_core::pragma_rhi::TextureView,
    pragma_renderer_core::pragma_rhi::Buffer,
);

#[derive(Default)]
struct PoolProbe {
    active: std::sync::atomic::AtomicBool,
    seen: std::sync::Mutex<Vec<(u8, PhysicalPair)>>,
}

struct Scratch(Arc<PoolProbe>);

impl RenderFeature for Scratch {
    fn name(&self) -> &'static str {
        "scratch"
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

    fn build(&self, graph: &mut RenderGraphBuilder, _: &ViewDesc) -> Result<(), RenderError> {
        use pragma_renderer_core::{BufferDesc, TextureDesc, pragma_rhi::TextureFormat};
        if !self.0.active.load(Ordering::Relaxed) {
            return Ok(());
        }
        let mut pair = |name| {
            (
                graph.create_texture(name, TextureDesc::new(4, 4, TextureFormat::Rgba8Unorm)),
                graph.create_buffer(name, BufferDesc { size: 64 }),
            )
        };
        // Declare in reverse order. A remains live through B, then C may reuse A.
        let c = pair("c");
        let b = pair("b");
        let a = pair("a");
        let mut pass = graph.transfer_pass("start");
        let ta = pass.copy_to_texture(a.0);
        let ba = pass.copy_to_buffer(a.1);
        let probe = self.0.clone();
        pass.record(move |ctx, _| {
            assert!(ctx.texture(a.0).is_err());
            assert!(ctx.buffer(a.1).is_err());
            probe
                .seen
                .lock()
                .unwrap()
                .push((0, (ctx.texture(ta)?, ctx.buffer(ba)?)));
            Ok(())
        });

        let mut pass = graph.transfer_pass("overlap");
        let tb = pass.copy_to_texture(b.0);
        let bb = pass.copy_to_buffer(b.1);
        let ta2 = pass.copy_to_texture(ta);
        let ba2 = pass.copy_to_buffer(ba);
        pass.side_effects();
        let probe = self.0.clone();
        pass.record(move |ctx, _| {
            assert_eq!(ctx.texture(ta)?, ctx.texture(ta2)?);
            assert_eq!(ctx.buffer(ba)?, ctx.buffer(ba2)?);
            probe
                .seen
                .lock()
                .unwrap()
                .push((1, (ctx.texture(tb)?, ctx.buffer(bb)?)));
            Ok(())
        });

        let mut pass = graph.transfer_pass("reuse");
        let tc = pass.copy_to_texture(c.0);
        let bc = pass.copy_to_buffer(c.1);
        pass.side_effects();
        let probe = self.0.clone();
        pass.record(move |ctx, _| {
            assert!(ctx.texture(ta2).is_err());
            assert!(ctx.buffer(ba2).is_err());
            probe
                .seen
                .lock()
                .unwrap()
                .push((2, (ctx.texture(tc)?, ctx.buffer(bc)?)));
            Ok(())
        });
        Ok(())
    }
}

#[test]
fn transient_intervals_reuse_only_after_last_use_and_evict_after_idle_frames() {
    let probe = Arc::new(PoolProbe::default());
    let mut world = World::new(vec![
        Box::new(Viewer(None)),
        Box::new(Scratch(probe.clone())),
    ])
    .unwrap();
    world.surface(16, 8);
    probe.active.store(true, Ordering::Relaxed);
    for hit in [false, true] {
        let report = world.frame().unwrap();
        assert!(report.presented());
        assert_eq!(report.counters.graph_cache_hit, hit);
    }
    // A small texture waits longer than a buffer, but not for ever.
    for idle in [10, 250] {
        probe.active.store(false, Ordering::Relaxed);
        for _ in 0..idle {
            assert!(world.frame().unwrap().presented());
        }
        probe.active.store(true, Ordering::Relaxed);
        assert!(world.frame().unwrap().counters.graph_cache_hit);
    }
    let mut samples = probe.seen.lock().unwrap();
    // Independent recorders may finish in either order. Compare by pass within each frame.
    for frame in samples.as_chunks_mut::<3>().0 {
        frame.sort_by_key(|sample| sample.0);
    }
    let seen: Vec<_> = samples.iter().map(|sample| sample.1).collect();
    assert_eq!(seen.len(), 12);
    for frame in seen.as_chunks::<3>().0 {
        assert_ne!(frame[0].0, frame[1].0);
        assert_ne!(frame[0].1, frame[1].1);
        assert_eq!(frame[0], frame[2]);
    }
    assert_eq!(seen[..3], seen[3..6]);
    assert_eq!(seen[0].0, seen[6].0);
    assert_ne!(seen[0].1, seen[6].1);
    assert_ne!(seen[0].0, seen[9].0);
}

#[test]
fn settings_are_atomic_and_profiling_is_observational() {
    use pragma_renderer_core::{ProfileSink, RenderSettings};
    #[derive(Default)]
    struct Events(std::sync::Mutex<Vec<(&'static str, bool)>>);
    impl ProfileSink for Events {
        fn begin(&self, n: &'static str) {
            self.0.lock().unwrap().push((n, true));
        }
        fn end(&self, n: &'static str) {
            self.0.lock().unwrap().push((n, false));
        }
    }
    let (mut world, count) = with_probe(Fault::None, Criticality::Essential);
    world.surface(16, 8);
    let mut settings = RenderSettings::default();
    settings.set(3u32);
    world.renderer.apply_settings(settings).unwrap();
    let mut bad = RenderSettings::default();
    bad.set(0u32);
    assert!(world.renderer.apply_settings(bad).is_err());
    let input = world.input.with_decisions(42);
    assert_ne!(input.seed(1), input.seed(2));
    assert_ne!(input.seed(1), input.next(0.1).seed(1));
    assert_eq!(input.next(0.1).decisions(), None);
    let events = Arc::new(Events::default());
    world.renderer.set_profile_sink(Some(events.clone()));
    let first = world.renderer.render(&world.pool, &input).unwrap();
    world.renderer.set_profile_sink(None);
    let second = world.renderer.render(&world.pool, &input).unwrap();
    assert_eq!(count.load(Ordering::SeqCst), 6);
    assert_eq!(first.capture_hash, second.capture_hash);
    assert_ne!(first.capture_hash, world.frame().unwrap().capture_hash);
    let log = events.0.lock().unwrap();
    assert_eq!(log.first(), Some(&("frame", true)));
    assert_eq!(log.last(), Some(&("frame", false)));
    for name in [
        "frame", "wait", "acquire", "prepare", "graph", "record", "probe", "output", "submit",
        "present", "report",
    ] {
        let begins = log.iter().filter(|&&e| e == (name, true)).count();
        assert!(begins > 0);
        assert_eq!(begins, log.iter().filter(|&&e| e == (name, false)).count());
    }
}

#[derive(Default)]
struct Temporal(Option<[pragma_renderer_core::ImportedTexture; 2]>);
impl RenderFeature for Temporal {
    fn name(&self) -> &'static str {
        "temporal"
    }
    fn criticality(&self) -> Criticality {
        Criticality::Essential
    }
    fn init(&mut self, cx: &mut InitContext<'_>) -> Result<(), RenderError> {
        use pragma_renderer_core::{ImportedTexture, TextureDesc, pragma_rhi::*};
        let mut make = || -> Result<ImportedTexture, RenderError> {
            let usage = TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING;
            let format = TextureFormat::Rgba8Unorm;
            let t = cx.device().create_texture(&TextureDescriptor {
                size: Extent3d {
                    width: 4,
                    height: 4,
                    depth_or_array_layers: 1,
                },
                usage,
                format,
                ..Default::default()
            })?;
            let view = cx.device().create_texture_view(t, &Default::default())?;
            Ok(ImportedTexture {
                view,
                desc: TextureDesc::new(4, 4, format),
                usage,
            })
        };
        self.0 = Some([make()?, make()?]);
        Ok(())
    }
    fn prepare(&mut self, _: &mut PrepareContext<'_>) -> Result<(), RenderError> {
        Ok(())
    }
    fn build(&self, g: &mut RenderGraphBuilder, _: &ViewDesc) -> Result<(), RenderError> {
        struct Optional;
        impl pragma_renderer_core::Slot for Optional {
            const NAME: &'static str = "optional";
        }
        let pair = self.0.unwrap();
        assert!(g.history_texture("bad", [pair[0]; 2]).is_err());
        let (old, new) = g.history_texture("color", pair)?;
        let fallback = g.slot_or_insert_with::<Optional>(|_| new);
        assert_eq!(
            fallback,
            g.slot_or_insert_with::<Optional>(|_| panic!("duplicate fallback"))
        );
        let mut pass = g.raster_pass("accumulate");
        if let Some(old) = old {
            pass.sample(old);
        }
        let dst = pass.write_color(new, ColorLoad::Clear(Default::default()));
        pass.record(move |ctx, _| {
            // Frame 1 was skipped. The first submitted image remains the source.
            let i = usize::from(ctx.input().frame() == 2 || ctx.input().frame() == 4);
            assert_eq!(ctx.texture(dst)?, pair[i].view);
            assert_eq!(old.is_some(), ctx.input().frame() != 0);
            if let Some(old) = old {
                assert_eq!(ctx.texture(old)?, pair[1 - i].view);
            }
            Ok(())
        });
        Ok(())
    }
}

#[test]
fn history_rotates_on_submission_and_rebinds_cached_views() {
    let mut world =
        World::new(vec![Box::new(Viewer(None)), Box::new(Temporal::default())]).unwrap();
    let id = world.surface(16, 8);
    assert!(world.frame().unwrap().presented());
    null_surface(&mut world, id)
        .simulate_surface_loss()
        .unwrap();
    assert!(!world.frame().unwrap().presented());
    for hit in [false, true, true] {
        let report = world.frame().unwrap();
        assert!(report.presented());
        assert_eq!(report.counters.graph_cache_hit, hit);
    }
}

#[test]
fn cached_recording_reports_the_first_error_and_restores_frame_state() {
    for workers in [1, 4] {
        let (mut world, _) = with_probe(Fault::ConcurrentErrors, Criticality::Essential);
        world.pool = ThreadPool::new(PoolConfig::default().with_workers(workers)).unwrap();
        world.surface(16, 8);
        assert!(world.frame().unwrap().presented());
        world.input = world.input.with_decisions(1);
        assert!(
            matches!(world.frame(),Err(RenderError::Feature{pass:Some(name),..}) if name=="view0/first")
        );
        assert!(world.frame().unwrap().presented());
    }
}

#[test]
fn failed_reload_preserves_gpu_copy_and_stale_reload_cannot_displace_reused_slot() {
    let mut world = World::new(Vec::new()).unwrap();
    let image = || ImageData::new(ImageFormat::R8Unorm, 1, 1, vec![7]).unwrap();
    let mut commands = world.renderer.commands();
    let id = commands.add_texture(image());
    world.renderer.apply(commands).unwrap();
    world.frame().unwrap();
    let first = *world.renderer.assets().texture(id).unwrap();
    let width = world
        .renderer
        .device()
        .limits()
        .max_texture_dimension_2d
        .saturating_add(1);
    let mut commands = world.renderer.commands();
    commands.replace_texture(
        id,
        ImageData::new(ImageFormat::R8Unorm, width, 1, vec![0; width as usize]).unwrap(),
    );
    world.renderer.apply(commands).unwrap();
    let report = world.frame().unwrap();
    assert!(matches!(
        report.warnings[..],
        [RenderWarning::AssetFailed { .. }]
    ));
    assert_eq!(world.renderer.assets().texture(id), Some(&first));
    assert_eq!(
        world.renderer.assets().texture_state(id),
        Some(AssetState::Ready)
    );

    let mut delayed = world.renderer.commands();
    let delayed = std::thread::spawn(move || {
        delayed.replace_texture(id, image());
        delayed
    })
    .join()
    .unwrap();
    let mut commands = world.renderer.commands();
    commands.remove_texture(id);
    world.renderer.apply(commands).unwrap();
    world.frame().unwrap();
    let mut commands = world.renderer.commands();
    let next = commands.add_texture(image());
    assert_ne!(id, next);
    world.renderer.apply(commands).unwrap();
    world.renderer.apply(delayed).unwrap();
    let report = world.frame().unwrap();
    assert!(matches!(
        report.warnings[..],
        [RenderWarning::StaleId { count: 1, .. }]
    ));
    assert!(world.renderer.assets().texture(next).is_some());
    assert!(world.renderer.assets().texture(id).is_none());
}

#[test]
fn shared_mesh_pages_reuse_only_retired_ranges() {
    let mut world = World::new(Vec::new()).unwrap();
    let triangle = || MeshData::new(vec![Vec3::ZERO, Vec3::X, Vec3::Y], vec![0, 1, 2]).unwrap();
    let mut commands = world.renderer.commands();
    let a = commands.add_mesh(triangle());
    let b = commands.add_mesh(triangle());
    world.renderer.apply(commands).unwrap();
    world.frame().unwrap();
    let first = *world.renderer.assets().mesh(a).unwrap();
    let second = *world.renderer.assets().mesh(b).unwrap();
    assert_eq!(first.vertices, second.vertices);
    assert_eq!(first.indices, second.indices);
    // Next to each other without a gap, whatever the alignment of storage bindings is.
    assert_eq!((first.base_vertex, first.index_range()), (0, 0..3));
    assert_eq!((second.base_vertex, second.index_range()), (3, 3..6));
    assert_eq!(second.vertex_offset, first.vertex_bytes);
    assert_eq!(second.index_offset, first.index_bytes);
    let mut commands = world.renderer.commands();
    commands.remove_mesh(a);
    let c = commands.add_mesh(triangle());
    world.renderer.apply(commands).unwrap();
    world.frame().unwrap();
    let third = world.renderer.assets().mesh(c).unwrap();
    assert_eq!(third.vertex_offset, first.vertex_offset);
    assert_eq!(third.index_offset, first.index_offset);
    assert_eq!(world.renderer.assets().mesh(b), Some(&second));
}

#[test]
fn loss_rebuilds_surfaces_and_assets_and_preserves_queued_work() {
    use pragma_renderer_core::{ReloadAsset, RenderTextureDesc, Retention};
    let (mut world, _) = with_probe(Fault::None, Criticality::Essential);
    let adapter = world.instance.adapters().remove(0);
    let window = world.surface(32, 32);
    let offscreen = world
        .renderer
        .add_offscreen_surface(&SurfaceDesc {
            width: 4,
            height: 4,
            ..Default::default()
        })
        .unwrap();
    let mut commands = world.renderer.commands();
    let image = || ImageData::new(ImageFormat::R8Unorm, 1, 1, vec![123]).unwrap();
    let texture = commands.add_texture(image().with_retention(Retention::Reload));
    let retained = commands.add_texture(image());
    let target = commands.add_render_texture(RenderTextureDesc::new(8, 8));
    let mesh = commands.add_mesh(MeshData::cube(1.0).unwrap());
    let material = commands.add_material(MaterialDesc::default());
    world.renderer.apply(commands).unwrap();
    world.frame().unwrap();
    let old = world.renderer.assets().mesh(mesh).unwrap().vertices;
    assert!(world.renderer.recover(&adapter).is_err());
    let mut pending = world.renderer.commands();
    let queued = pending.add_texture(image());
    world.renderer.apply(pending).unwrap();
    world.renderer.simulate_device_loss();
    assert!(world.frame().unwrap_err().is_device_lost());
    world.renderer.recover(&adapter).unwrap();
    let report = world.frame().unwrap();
    assert!(report.presented());
    assert_eq!(report.reload, [ReloadAsset::Texture(texture)]);
    assert!(world.renderer.surface(window).is_some());
    assert_eq!(world.renderer.read_surface(offscreen).unwrap().len(), 64);
    let assets = world.renderer.assets();
    assert!(assets.material(material).is_some());
    assert_ne!(assets.mesh(mesh).unwrap().vertices, old);
    assert!(assets.texture(retained).is_some());
    assert!(assets.render_texture(target).is_some());
    assert!(assets.texture(queued).is_some());
    let mut commands = world.renderer.commands();
    commands.replace_texture(texture, image());
    world.renderer.apply(commands).unwrap();
    assert!(world.frame().unwrap().reload.is_empty());
    assert!(world.renderer.assets().texture(texture).is_some());
}

#[test]
fn compression_families_copy_whole_mip_blocks_and_degrade_without_support() {
    use pragma_renderer_core::{BindingBudget, ImageFormat::*, pragma_rhi::DeviceFeatures};
    let mut world = World::new(Vec::new()).unwrap();
    let mut commands = world.renderer.commands();
    let mut ids = Vec::new();
    for format in [
        Bc1RgbaUnorm,
        Bc1RgbaUnormSrgb,
        Bc2RgbaUnorm,
        Bc2RgbaUnormSrgb,
        Bc3RgbaUnorm,
        Bc3RgbaUnormSrgb,
        Bc4RUnorm,
        Bc4RSnorm,
        Bc5RgUnorm,
        Bc5RgSnorm,
        Bc6hRgbUfloat,
        Bc6hRgbFloat,
        Bc7RgbaUnorm,
        Bc7RgbaUnormSrgb,
        Astc4x4Unorm,
        Astc4x4UnormSrgb,
    ] {
        // 12×8, 6×4, 3×2, 1×1 consume 6 + 2 + 1 + 1 blocks.
        let bytes = 10 * format.texel_size() as usize;
        assert!(ImageData::with_mips(format, 12, 8, 4, vec![0; bytes - 1]).is_err());
        assert!(ImageData::new(format, 3, 4, vec![0; format.texel_size() as usize]).is_err());
        ids.push(
            commands.add_texture(ImageData::with_mips(format, 12, 8, 4, vec![0; bytes]).unwrap()),
        );
    }
    world.renderer.apply(commands).unwrap();
    assert!(world.frame().unwrap().warnings.is_empty());
    assert!(
        ids.iter()
            .all(|id| world.renderer.assets().texture(*id).is_some())
    );
    let adapter = world.instance.adapters().remove(0);
    world.renderer = Renderer::new_with_budget(
        &adapter,
        &RendererDescriptor::default(),
        vec![],
        BindingBudget {
            local_probes: u32::MAX,
            material_extensions: u32::MAX,
            compression: DeviceFeatures::empty(),
        },
    )
    .unwrap();
    let mut commands = world.renderer.commands();
    let texture = commands.add_texture(ImageData::new(Bc7RgbaUnorm, 4, 4, vec![0; 16]).unwrap());
    world.renderer.apply(commands).unwrap();
    let report = world.frame().unwrap();
    assert!(
        report
            .warnings
            .iter()
            .any(|w| matches!(w, RenderWarning::BudgetReduced { .. }))
    );
    assert!(
        report
            .warnings
            .iter()
            .any(|w| matches!(w, RenderWarning::AssetFailed { .. }))
    );
    let missing = world.renderer.assets().texture_or_fallback(Some(texture));
    assert_eq!((missing.width, missing.height), (2, 2));
    assert_eq!(
        world.renderer.assets().texture_state(texture),
        Some(AssetState::Failed)
    );
}

#[test]
fn prewarm_publishes_completed_pipelines_and_replays() {
    use pragma_renderer_core::{
        PipelineKey,
        pragma_rhi::pragma_core::tasks::{AsyncConfig, Executor},
        pragma_rhi::*,
    };
    struct Cold(Option<PipelineKey>);
    impl RenderFeature for Cold {
        fn name(&self) -> &'static str {
            "cold"
        }
        fn criticality(&self) -> Criticality {
            Criticality::Essential
        }
        fn init(&mut self, cx: &mut InitContext<'_>) -> Result<(), RenderError> {
            cx.shaders().add_package(&SHADERS)?;
            let module = cx.shader_module("test::surface")?;
            let (device, cache) = cx.pipeline_parts();
            let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
                label: None,
                bind_group_layouts: &[],
            })?;
            let targets = [Some(ColorTargetState::from(TextureFormat::Rgba8Unorm))];
            let desc = RenderPipelineDescriptor {
                label: None,
                layout,
                vertex: VertexState {
                    module,
                    entry_point: Some("vs"),
                    buffers: &[],
                },
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(FragmentState {
                    module,
                    entry_point: Some("fs"),
                    targets: &targets,
                }),
            };
            self.0 = Some(cache.register("test::surface", &[], &desc)?);
            assert_eq!(self.0, Some(cache.register("test::surface", &[], &desc)?));
            cx.release_shader_module(module)
        }
        fn prepare(&mut self, cx: &mut PrepareContext<'_>) -> Result<(), RenderError> {
            if let Some(key) = self.0 {
                let _ = cx.pipeline(key, None);
            }
            Ok(())
        }
        fn build(&self, _: &mut RenderGraphBuilder, _: &ViewDesc) -> Result<(), RenderError> {
            Ok(())
        }
    }
    let mut world = World::new(vec![Box::new(Cold(None))]).unwrap();
    let _ = world.surface(8, 8);
    let executor = Executor::new(&world.pool, AsyncConfig::default()).unwrap();
    let keys = world.renderer.pipeline_keys().collect::<Vec<_>>();
    assert_eq!(keys.len(), 1);
    world.renderer.start_recording();
    assert_eq!(world.frame().unwrap().counters.pipeline_skips, 1);
    let modules = |w: &World| w.renderer.device().live(ResourceKind::ShaderModule);
    let idle = modules(&world);
    assert_eq!(world.renderer.prewarm(&keys, &executor).unwrap().pending, 1);
    // The module of `init` waits for the prewarm, and stays until its pipelines have arrived.
    assert_eq!(modules(&world), idle);
    let ready = |w: &mut World| {
        for _ in 0..1000 {
            let report = w.frame().unwrap();
            if w.renderer.prewarm_progress(&keys).ready == 1 {
                assert_eq!(report.counters.pipeline_skips, 0);
                return;
            }
            std::thread::yield_now();
        }
        panic!("no completion");
    };
    ready(&mut world);
    assert_eq!(modules(&world), idle - 1);
    let bytes = world.renderer.finish_recording().unwrap().write().unwrap();
    let recording = pragma_renderer_core::FrameRecorder::read(&bytes).unwrap();
    assert_eq!(recording.prewarm_keys(), keys);
    let mut replay = World::new(vec![Box::new(Cold(None))]).unwrap();
    let _ = replay.surface(8, 8);
    recording
        .replay(&mut replay.renderer, &replay.pool, |r, frame| {
            if frame
                .events
                .contains(&pragma_renderer_core::ReplayEvent::Prewarm(0))
            {
                r.prewarm(&keys, &executor)?;
            }
            Ok(())
        })
        .unwrap();
}

#[test]
fn producers_install_only_on_the_selected_frame_and_preserve_good_revisions() {
    use pragma_renderer_core::pragma_rhi::pragma_core::tasks::{AsyncConfig, Executor};
    let mut world = World::new(Vec::new()).unwrap();
    let executor = Executor::new(&world.pool, AsyncConfig::default()).unwrap();
    let mut commands = world.renderer.commands();
    let texture = commands.add_texture_async(&executor, || {
        Ok(ImageData::new(ImageFormat::R8Unorm, 7, 3, vec![255; 21])?)
    });
    let mesh = commands.add_mesh_async(&executor, || Ok(MeshData::cube(1.0)?));
    world.renderer.apply(commands).unwrap();
    assert!(world.frame().unwrap().reload.is_empty());
    assert_eq!(
        world.renderer.assets().mesh_state(mesh),
        Some(AssetState::Pending)
    );
    let await_mask = |world: &World, mask| {
        for _ in 0..5000 {
            if world.renderer.ready_assets() == mask {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        panic!("no producers completed");
    };
    await_mask(&world, 3);
    world.frame().unwrap();
    assert_eq!(
        world.renderer.assets().texture_state(texture),
        Some(AssetState::Pending)
    );
    world.input = world.input.with_ready_assets(3);
    let report = world.frame().unwrap();
    assert!(report.warnings.is_empty(), "{report:?}");
    assert!(world.renderer.assets().mesh(mesh).is_some());
    let first = *world.renderer.assets().texture(texture).unwrap();
    assert_eq!(
        world
            .renderer
            .device()
            .texture_info(first.texture)
            .unwrap()
            .mip_level_count,
        3
    );
    let mut commands = world.renderer.commands();
    commands.replace_texture_async(texture, &executor, || {
        Err(RenderError::invalid("decode", "bad data"))
    });
    world.renderer.apply(commands).unwrap();
    world.frame().unwrap();
    await_mask(&world, 1);
    world.input = world.input.with_ready_assets(1);
    assert!(matches!(
        world.frame().unwrap().warnings.as_slice(),
        [RenderWarning::AssetFailed { .. }]
    ));
    assert_eq!(world.renderer.assets().texture(texture), Some(&first));
}

#[test]
fn binary_replay_roundtrips_resolved_commands_sizes_and_skips_and_stops_at_divergence() {
    use pragma_renderer_core::{FrameRecorder, ReplayEvent};
    let (mut live, _) = with_probe(Fault::None, Criticality::Essential);
    let id = live.surface(16, 16);
    live.renderer.start_recording();
    live.renderer.record_input(b"cube").unwrap();
    let mut commands = live.renderer.commands();
    let _ = commands.add_mesh(MeshData::cube(1.0).unwrap());
    live.renderer.apply(commands).unwrap();
    live.input = live.input.with_decisions(11);
    live.frame().unwrap();
    live.renderer.resize_surface(id, 0, 0).unwrap();
    live.frame().unwrap();
    live.renderer.resize_surface(id, 16, 16).unwrap();
    live.frame().unwrap();
    let recording = live.renderer.finish_recording().unwrap();
    let bytes = recording.write().unwrap();
    let recording = FrameRecorder::read(&bytes).unwrap();
    assert_eq!(recording.cut(1..3).unwrap().frames().len(), 2);
    assert_eq!(recording.frames()[0].input.decisions(), Some(11));
    assert_eq!(
        recording.frames()[1].outcome,
        FrameOutcome::Skipped(SkipReason::Minimized)
    );
    for n in 0..bytes.len() {
        assert!(FrameRecorder::read(&bytes[..n]).is_err());
    }
    let mut damaged = bytes.clone();
    damaged[4] = 99;
    assert!(FrameRecorder::read(&damaged).is_err());
    let mut trailing = bytes;
    trailing.push(0);
    assert!(FrameRecorder::read(&trailing).is_err());
    for workers in [1, 4] {
        let (mut other, _) = with_probe(Fault::None, Criticality::Essential);
        other.surface(16, 16);
        let pool = ThreadPool::new(PoolConfig::default().with_workers(workers)).unwrap();
        recording
            .replay(&mut other.renderer, &pool, |r, f| {
                if f.events.contains(&ReplayEvent::Payload(b"cube".to_vec())) {
                    let mut c = r.commands();
                    let _ = c.add_mesh(MeshData::cube(1.0)?);
                    r.apply(c)?;
                }
                Ok(())
            })
            .unwrap();
    }
    let (mut other, _) = with_probe(Fault::None, Criticality::Essential);
    other.surface(16, 16);
    assert!(matches!(
        recording.replay(&mut other.renderer, &other.pool, |_, _| Ok(())),
        Err(RenderError::ReplayDivergence { frame: 0, .. })
    ));
}

#[test]
fn replay_waits_for_selected_producers_only_at_recorded_boundaries() {
    use pragma_renderer_core::pragma_rhi::pragma_core::tasks::{AsyncConfig, Executor};
    let mut live = World::new(Vec::new()).unwrap();
    let executor = Executor::new(&live.pool, AsyncConfig::default()).unwrap();
    let issue = |r: &mut Renderer| {
        let mut c = r.commands();
        let _ = c.add_mesh_async(&executor, || Ok(MeshData::cube(1.0)?));
        r.apply(c).unwrap();
    };
    live.renderer.start_recording();
    issue(&mut live.renderer);
    live.frame().unwrap();
    for _ in 0..5000 {
        if live.renderer.ready_assets() == 1 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert_eq!(live.renderer.ready_assets(), 1);
    live.frame().unwrap();
    live.input = live.input.with_ready_assets(1);
    live.frame().unwrap();
    let recording = live.renderer.finish_recording().unwrap();
    let mut other = World::new(Vec::new()).unwrap();
    let mut first = true;
    recording
        .replay(&mut other.renderer, &other.pool, |r, _| {
            if first {
                issue(r);
                first = false;
            }
            Ok(())
        })
        .unwrap();
}

/// Who was called, for which stage (`None`: `build`), and whether depth was asked for.
type Call = (&'static str, Option<BuildStage>, bool);

/// Writes down when it is called, and asks for the depth of every view or makes it.
struct Staged {
    name: &'static str,
    asks: bool,
    calls: Arc<Mutex<Vec<Call>>>,
}

impl RenderFeature for Staged {
    fn name(&self) -> &'static str {
        self.name
    }
    fn criticality(&self) -> Criticality {
        Criticality::Optional
    }
    fn init(&mut self, _: &mut InitContext<'_>) -> Result<(), RenderError> {
        Ok(())
    }
    fn prepare(&mut self, cx: &mut PrepareContext<'_>) -> Result<(), RenderError> {
        if self.asks {
            cx.ask_all::<SceneDepth>();
        }
        Ok(())
    }
    fn build_stage(
        &self,
        stage: BuildStage,
        graph: &mut RenderGraphBuilder,
        _: &ViewDesc,
    ) -> Result<(), RenderError> {
        let call = (self.name, Some(stage), graph.asked::<SceneDepth>());
        self.calls.lock().unwrap().push(call);
        Ok(())
    }
    fn build(&self, graph: &mut RenderGraphBuilder, _: &ViewDesc) -> Result<(), RenderError> {
        let call = (self.name, None, graph.asked::<SceneDepth>());
        self.calls.lock().unwrap().push(call);
        Ok(())
    }
}

/// A stage ends for all features before the next begins, and who makes a slot hears of an ask of a
/// feature that prepares after it (DECISIONS.md #97).
#[test]
fn stages_run_one_after_the_other_and_know_what_is_asked_for() {
    for asks in [false, true] {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let staged = |name, asks| -> Box<dyn RenderFeature> {
            let calls = Arc::clone(&calls);
            Box::new(Staged { name, asks, calls })
        };
        let (probe, _) = Probe::new(Criticality::Optional, Fault::None);
        let mut world = World::new(vec![
            Box::new(Viewer(None)),
            staged("first", false),
            Box::new(probe),
            staged("second", asks),
        ])
        .unwrap();
        world.surface(16, 8);
        let report = world.frame().unwrap();
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
        let stages = [
            Some(BuildStage::Depth),
            Some(BuildStage::Lighting),
            Some(BuildStage::Opaque),
            Some(BuildStage::Transparent),
            Some(BuildStage::AfterScene),
            None,
        ];
        let expected: Vec<_> = stages
            .into_iter()
            .flat_map(|stage| ["first", "second"].map(|name| (name, stage, asks)))
            .collect();
        assert_eq!(*calls.lock().unwrap(), expected);
    }
}

/// Writes down the views that it is called for, and may add one of its own.
struct Mirror {
    name: &'static str,
    /// The pixels of its own view.
    own: Option<(u32, u32)>,
    in_captures: bool,
    calls: Arc<Mutex<Vec<MirrorCall>>>,
}

/// Who, whether for `build`, the number of the view, whether it is a capture, its pixels, and whether it has ids.
type MirrorCall = (&'static str, bool, u32, bool, (u32, u32), bool);

impl Mirror {
    fn note(&self, stage: bool, graph: &RenderGraphBuilder, view: &ViewDesc) {
        let ids = graph.slot::<SceneObjectIds>().is_ok();
        let capture = view.is_capture();
        let call = (
            self.name,
            stage,
            view.index().0,
            capture,
            view.extent(),
            ids,
        );
        self.calls.lock().unwrap().push(call);
    }
}

impl RenderFeature for Mirror {
    fn name(&self) -> &'static str {
        self.name
    }
    fn criticality(&self) -> Criticality {
        Criticality::Optional
    }
    fn in_captures(&self) -> bool {
        self.in_captures
    }
    fn init(&mut self, _: &mut InitContext<'_>) -> Result<(), RenderError> {
        Ok(())
    }
    fn prepare(&mut self, cx: &mut PrepareContext<'_>) -> Result<(), RenderError> {
        if let Some(size) = self.own {
            // It gets no ids, whatever it asks for.
            let view = cx.views()[0].with_object_ids(true);
            let index = cx.add_capture(view, size);
            assert_eq!(index.is_some(), size.0 > 0);
        }
        Ok(())
    }
    fn build_stage(
        &self,
        stage: BuildStage,
        graph: &mut RenderGraphBuilder,
        view: &ViewDesc,
    ) -> Result<(), RenderError> {
        if stage == BuildStage::Opaque {
            self.note(true, graph, view);
        }
        Ok(())
    }
    fn build(&self, graph: &mut RenderGraphBuilder, view: &ViewDesc) -> Result<(), RenderError> {
        self.note(false, graph, view);
        Ok(())
    }
}

/// A view that a feature draws for itself is built first, by that feature and by those who are part of the scene,
/// up to the last stage of the scene; those of the cameras know nothing of it (DECISIONS.md #199).
#[test]
fn captures_are_for_the_feature_and_the_scene_alone() {
    for size in [(8, 8), (0, 8)] {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let mirror = |name, own, in_captures| -> Box<dyn RenderFeature> {
            let calls = Arc::clone(&calls);
            Box::new(Mirror {
                name,
                own,
                in_captures,
                calls,
            })
        };
        let mut world = World::new(vec![
            Box::new(Viewer(None)),
            mirror("scene", None, true),
            mirror("owner", Some(size), false),
            mirror("other", None, false),
        ])
        .unwrap();
        world.surface(16, 4);
        let report = world.frame().unwrap();
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
        assert!(report.quarantined.is_empty(), "{:?}", report.quarantined);
        let calls = std::mem::take(&mut *calls.lock().unwrap());
        let captured = size.0 > 0;
        let (own, usual): (Vec<_>, Vec<_>) = calls.iter().copied().partition(|call| call.3);
        if captured {
            let of = |name| (name, true, 1, true, size, false);
            assert_eq!(own, [of("scene"), of("owner")]);
            assert!(calls[..2].iter().all(|call| call.3), "{calls:?}");
        } else {
            assert!(own.is_empty());
        }
        let expected: Vec<MirrorCall> = [true, false]
            .into_iter()
            .flat_map(|stage| {
                ["scene", "owner", "other"].map(|name| (name, stage, 0, false, (16, 4), false))
            })
            .collect();
        assert_eq!(usual, expected);
    }
}

#[test]
fn screenshots_of_windows_cost_one_frame_and_no_wait() {
    let picture = |world: &mut World| {
        for _ in 0..8 {
            if let Some(picture) = world.renderer.poll_screenshot() {
                return picture;
            }
            world.frame().unwrap();
        }
        panic!("no picture");
    };
    let (mut world, _) = with_probe(Fault::None, Criticality::Optional);
    let (mut twin, _) = with_probe(Fault::None, Criticality::Optional);
    let window = world.surface(16, 8);
    twin.surface(16, 8);
    assert!(world.renderer.poll_screenshot().is_none());
    let usual = world.frame().unwrap().counters.passes;
    twin.frame().unwrap();
    world.renderer.screenshot(window).unwrap();
    // One at a time.
    assert!(world.renderer.screenshot(window).is_err());
    let (with, without) = (world.frame().unwrap(), twin.frame().unwrap());
    assert!(with.presented());
    assert_eq!(with.counters.passes, usual + 2);
    // Nothing in what the frame is.
    assert_eq!(with.capture_hash, without.capture_hash);
    assert_eq!(world.frame().unwrap().counters.passes, usual);
    let shown = picture(&mut world).unwrap();
    assert_eq!((shown.width, shown.height, shown.frame), (16, 8, 1));
    assert_eq!(shown.pixels.len(), 16 * 8 * 4);
    assert!(world.renderer.poll_screenshot().is_none());

    // A minimized window keeps the request.
    world.renderer.screenshot(window).unwrap();
    world.renderer.resize_surface(window, 0, 0).unwrap();
    world.frame().unwrap();
    assert!(world.renderer.poll_screenshot().is_none());
    world.renderer.resize_surface(window, 16, 8).unwrap();
    assert_eq!(picture(&mut world).unwrap().width, 16);

    // A lost device ends it with an error, and the next one works.
    world.renderer.screenshot(window).unwrap();
    let adapter = world.instance.adapters().remove(0);
    world.renderer.simulate_device_loss();
    world.renderer.recover(&adapter).unwrap();
    assert!(picture(&mut world).unwrap_err().is_device_lost());
    world.renderer.screenshot(window).unwrap();
    assert!(picture(&mut world).is_ok());

    // So does a window that is gone.
    world.renderer.screenshot(window).unwrap();
    world.renderer.remove_surface(window).unwrap();
    assert!(matches!(
        picture(&mut world),
        Err(RenderError::UnknownSurface(id)) if id == window
    ));
    assert!(world.renderer.screenshot(window).is_err());
}

/// Adds two views that ask to be smoothed over time, with and without an identity, and notes what they got.
struct Smoothed(Option<SurfaceId>, Arc<Mutex<Vec<AntiAliasing>>>);

impl RenderFeature for Smoothed {
    fn name(&self) -> &'static str {
        "smoothed"
    }
    fn criticality(&self) -> Criticality {
        Criticality::Essential
    }
    fn smooths(&self, mode: AntiAliasing) -> bool {
        mode == AntiAliasing::Temporal
    }
    fn init(&mut self, _cx: &mut InitContext<'_>) -> Result<(), RenderError> {
        Ok(())
    }
    fn extract(
        &mut self,
        cx: &mut pragma_renderer_core::ExtractContext<'_>,
    ) -> Result<(), RenderError> {
        self.0 = cx.commands::<Target>().last().map(|t| t.0).or(self.0);
        Ok(())
    }
    fn prepare(&mut self, cx: &mut PrepareContext<'_>) -> Result<(), RenderError> {
        let Some(surface) = self.0 else {
            return Ok(());
        };
        let target = RenderTarget::Surface(surface);
        let view = ViewDesc::new(target, DVec3::ZERO, Quat::IDENTITY, Mat4::IDENTITY)
            .with_anti_aliasing(AntiAliasing::Temporal);
        for view in [view.with_identity(7, 0), view] {
            let index = cx.add_view(view).unwrap();
            let got = cx.views().get(index.0 as usize).unwrap();
            assert_eq!(got.samples(), 1);
            self.1.lock().unwrap().push(got.anti_aliasing());
        }
        Ok(())
    }
    fn build(&self, _: &mut RenderGraphBuilder, _: &ViewDesc) -> Result<(), RenderError> {
        Ok(())
    }
}

/// A view that nobody can tell from others cannot be smoothed over time. It says so, and does not take the
/// memory of four samples instead (DECISIONS.md #201).
#[test]
fn a_view_without_an_identity_has_no_smooth_edges() {
    let got = Arc::new(Mutex::new(Vec::new()));
    let mut world = World::new(vec![Box::new(Smoothed(None, Arc::clone(&got)))]).unwrap();
    world.surface(16, 8);
    assert!(world.frame().unwrap().presented());
    assert_eq!(
        *got.lock().unwrap(),
        [AntiAliasing::Temporal, AntiAliasing::Off]
    );
}
