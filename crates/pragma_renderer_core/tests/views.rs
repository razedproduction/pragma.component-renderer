//! Views on render textures, the object-id target and asynchronous picking (editor slice R3,
//! DECISIONS.md #36, #57) on the null backend, which executes clears and copies.
// Test helpers outside `#[test]` functions may panic on a broken setup.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::arithmetic_side_effects
)]

use std::num::NonZeroU64;
use std::sync::{Arc, Mutex};

use pragma_renderer_core::pragma_math::{DVec3, Mat4, Quat, Rect, Vec2};
use pragma_renderer_core::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer_core::pragma_rhi::{Instance, InstanceDescriptor};
use pragma_renderer_core::{
    ColorLoad, Criticality, ExtractContext, FrameInput, FrameReport, InitContext, LinearRgba,
    OffscreenView, PickResult, PrepareContext, RENDER_TEXTURE_FORMAT, RenderError, RenderFeature,
    RenderGraphBuilder, RenderTarget, RenderTextureDesc, Renderer, RendererDescriptor, SceneColor,
    SceneObjectIds, Slot, SurfaceDesc, SurfaceId, TextureDesc, TextureId, ViewDesc,
};

/// Which views the viewer adds: (target, viewport, object ids).
#[derive(Debug, Clone, Copy)]
struct ViewSpec {
    target: RenderTarget,
    viewport: Option<Rect>,
    object_ids: bool,
}

/// A command setting the viewer's views.
struct SetViews(Vec<ViewSpec>);

/// What the viewer saw, for the tests.
#[derive(Debug, Default)]
struct Seen {
    /// The targets of `PrepareContext::targets`, each frame (newest last).
    targets: Vec<Vec<RenderTarget>>,
    /// Per built view: (target, whether it had an object-id target).
    built: Vec<(RenderTarget, bool)>,
}

/// A feature that adds the views it is told to, clears their scene color and fills their
/// object-id target with the index of object `OBJECT` (a clear: the null backend executes it).
struct Viewer {
    views: Vec<ViewSpec>,
    seen: Arc<Mutex<Seen>>,
    index: u32,
}

const OBJECTS: [u64; 4] = [500, 501, 502, 503];
const OBJECT: u64 = 502;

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
    fn extract(&mut self, cx: &mut ExtractContext<'_>) -> Result<(), RenderError> {
        if let Some(SetViews(views)) = cx.commands::<SetViews>().last() {
            self.views = views;
        }
        Ok(())
    }
    fn prepare(&mut self, cx: &mut PrepareContext<'_>) -> Result<(), RenderError> {
        self.seen
            .lock()
            .unwrap()
            .targets
            .push(cx.targets().collect());
        for object in OBJECTS {
            let index = cx.object_index(object);
            if object == OBJECT {
                self.index = index;
            }
        }
        assert_eq!(cx.object_index(0), 0);
        assert_eq!(cx.object_count(), OBJECTS.len());
        for spec in &self.views {
            let mut view = ViewDesc::new(
                spec.target,
                DVec3::ZERO,
                Quat::IDENTITY,
                Mat4::perspective_infinite_reverse_rh(1.0, 1.0, 0.1),
            )
            .with_object_ids(spec.object_ids);
            if let Some(viewport) = spec.viewport {
                view = view.with_viewport(viewport);
            }
            cx.add_view(view);
        }
        Ok(())
    }
    fn build(&self, graph: &mut RenderGraphBuilder, view: &ViewDesc) -> Result<(), RenderError> {
        let ids = graph.slot::<SceneObjectIds>().ok();
        self.seen
            .lock()
            .unwrap()
            .built
            .push((view.target(), ids.is_some()));
        let color = graph.slot::<SceneColor>()?;
        let mut pass = graph.raster_pass("viewer");
        let color = pass.write_color(color, ColorLoad::Clear(LinearRgba::BLACK));
        let ids = ids.map(|ids| {
            pass.write_color(
                ids,
                ColorLoad::Clear(LinearRgba::rgb(self.index as f32, 0.0, 0.0)),
            )
        });
        pass.record(|_, _| Ok(()));
        graph.set_slot::<SceneColor>(color);
        if let Some(ids) = ids {
            graph.set_slot::<SceneObjectIds>(ids);
        }
        Ok(())
    }
}

struct World {
    renderer: Renderer,
    pool: ThreadPool,
    input: FrameInput,
    window: SurfaceId,
    seen: Arc<Mutex<Seen>>,
}

impl World {
    fn new() -> Self {
        let instance = Instance::new(&InstanceDescriptor::null());
        let adapter = instance.adapters().remove(0);
        let seen = Arc::new(Mutex::new(Seen::default()));
        let viewer = Viewer {
            views: Vec::new(),
            seen: Arc::clone(&seen),
            index: 0,
        };
        let mut renderer = Renderer::new(
            &adapter,
            &RendererDescriptor::default(),
            vec![Box::new(viewer)],
        )
        .unwrap();
        let window = renderer
            .add_offscreen_surface(&SurfaceDesc {
                width: 64,
                height: 32,
                ..SurfaceDesc::default()
            })
            .unwrap();
        Self {
            renderer,
            pool: ThreadPool::new(PoolConfig::default().with_workers(2)).unwrap(),
            input: FrameInput::fixed(0, 1.0 / 60.0),
            window,
            seen,
        }
    }

    fn render_texture(&mut self, width: u32, height: u32) -> TextureId {
        let mut commands = self.renderer.commands();
        let texture = commands.add_render_texture(RenderTextureDesc::new(width, height));
        self.renderer.apply(commands).unwrap();
        texture
    }

    fn views(&mut self, views: Vec<ViewSpec>) {
        let mut commands = self.renderer.commands();
        commands.push(SetViews(views));
        self.renderer.apply(commands).unwrap();
    }

    fn frame(&mut self) -> FrameReport {
        let report = self.renderer.render(&self.pool, &self.input).unwrap();
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
        self.input = self.input.next(1.0 / 60.0);
        report
    }

    /// Renders until every pick is answered (at most `limit` frames); the answers in order.
    fn answers(&mut self, limit: usize) -> Vec<PickResult> {
        let mut answers = Vec::new();
        for _ in 0..limit {
            answers.extend(self.frame().picks);
            if self.renderer.pending_picks() == 0 {
                break;
            }
        }
        assert_eq!(self.renderer.pending_picks(), 0, "picks unanswered");
        answers
    }
}

fn whole(target: RenderTarget, object_ids: bool) -> ViewSpec {
    ViewSpec {
        target,
        viewport: None,
        object_ids,
    }
}

#[test]
fn render_textures_are_targets_rendered_before_surfaces() {
    let mut world = World::new();
    let texture = world.render_texture(40, 20);
    let window = RenderTarget::Surface(world.window);
    world.views(vec![
        whole(window, false),
        whole(RenderTarget::Texture(texture), false),
    ]);
    let report = world.frame();
    assert!(report.presented());
    assert_eq!(report.counters.views, 2);
    let seen = world.seen.lock().unwrap();
    // Render textures come first among the targets and are built first.
    assert_eq!(
        seen.targets.last().unwrap(),
        &[RenderTarget::Texture(texture), window]
    );
    assert_eq!(
        seen.built.iter().map(|(t, _)| *t).collect::<Vec<_>>(),
        [RenderTarget::Texture(texture), window]
    );
    drop(seen);
    let gpu = *world.renderer.assets().render_texture(texture).unwrap();
    assert_eq!((gpu.width, gpu.height), (40, 20));
    // It is a texture asset like any other: the UI path and materials sample it.
    assert_eq!(world.renderer.assets().texture(texture), Some(&gpu));
    assert_eq!(RENDER_TEXTURE_FORMAT.block_size(), 4);
    let texels = world.renderer.read_render_texture(texture).unwrap();
    assert_eq!(texels.len(), 40 * 20 * 4);
    assert_eq!(&texels[..4], &[0, 0, 0, 255]);
}

#[test]
fn render_textures_render_without_any_surface() {
    let mut world = World::new();
    world
        .renderer
        .remove_offscreen_surface(world.window)
        .unwrap();
    let texture = world.render_texture(8, 8);
    world.views(vec![whole(RenderTarget::Texture(texture), false)]);
    let report = world.frame();
    assert_eq!(report.counters.views, 1);
    assert!(report.counters.passes > 0, "the texture's passes ran");
    assert!(world.renderer.read_render_texture(texture).is_ok());
}

#[test]
fn resizing_a_render_texture_every_frame_leaks_nothing() {
    let mut world = World::new();
    let texture = world.render_texture(16, 16);
    world.views(vec![whole(RenderTarget::Texture(texture), true)]);
    world.frame();
    let mut old = Vec::new();
    for size in 0..24u32 {
        old.push(*world.renderer.assets().render_texture(texture).unwrap());
        let mut commands = world.renderer.commands();
        commands.resize_render_texture(texture, 16 + size, 9 + size);
        world.renderer.apply(commands).unwrap();
        world.frame();
        let gpu = *world.renderer.assets().render_texture(texture).unwrap();
        assert_eq!((gpu.width, gpu.height), (16 + size, 9 + size));
        assert!(gpu.revision > old.last().unwrap().revision);
    }
    // The same size again re-creates nothing.
    let current = *world.renderer.assets().render_texture(texture).unwrap();
    let mut commands = world.renderer.commands();
    commands.resize_render_texture(texture, current.width, current.height);
    world.renderer.apply(commands).unwrap();
    world.frame();
    assert_eq!(
        world.renderer.assets().render_texture(texture),
        Some(&current)
    );
    for _ in 0..12 {
        world.frame();
    }
    world.renderer.wait_idle().unwrap();
    world.frame();
    // Every replaced texture has been destroyed.
    for gpu in old {
        assert!(
            world.renderer.device().texture_info(gpu.texture).is_err(),
            "a resized-away render texture is still alive"
        );
    }
    assert!(
        world
            .renderer
            .device()
            .texture_info(current.texture)
            .is_ok()
    );
}

#[test]
fn an_empty_or_removed_render_texture_has_no_views() {
    let mut world = World::new();
    let texture = world.render_texture(0, 0);
    world.views(vec![whole(RenderTarget::Texture(texture), false)]);
    let report = world.frame();
    assert_eq!(report.counters.views, 0);
    assert!(world.renderer.assets().render_texture(texture).is_none());
    // The UI and materials see the white fallback meanwhile.
    assert_eq!(
        world.renderer.assets().texture_or_fallback(Some(texture)),
        world.renderer.assets().white()
    );
    assert!(world.renderer.read_render_texture(texture).is_err());

    let mut commands = world.renderer.commands();
    commands.resize_render_texture(texture, 4, 4);
    world.renderer.apply(commands).unwrap();
    assert_eq!(world.frame().counters.views, 1);
    let mut commands = world.renderer.commands();
    commands.remove_texture(texture);
    world.renderer.apply(commands).unwrap();
    assert_eq!(world.frame().counters.views, 0);
}

#[test]
fn object_ids_exist_only_where_asked_or_picked() {
    let mut world = World::new();
    let texture = world.render_texture(16, 16);
    let window = RenderTarget::Surface(world.window);
    world.views(vec![
        whole(window, false),
        whole(RenderTarget::Texture(texture), true),
    ]);
    world.frame();
    {
        let mut seen = world.seen.lock().unwrap();
        assert_eq!(
            seen.built,
            [(RenderTarget::Texture(texture), true), (window, false)]
        );
        seen.built.clear();
    }
    // A pick on the window gives its view an object-id target for one frame.
    let _ = world.renderer.pick(window, 1, 1);
    world.frame();
    world.frame();
    let seen = world.seen.lock().unwrap();
    assert_eq!(
        seen.built,
        [
            (RenderTarget::Texture(texture), true),
            (window, true),
            (RenderTarget::Texture(texture), true),
            (window, false),
        ]
    );
}

#[test]
fn picks_answer_the_object_under_the_pixel_a_few_frames_later() {
    let mut world = World::new();
    let texture = world.render_texture(32, 32);
    let target = RenderTarget::Texture(texture);
    world.views(vec![whole(target, false)]);
    world.frame();
    let request = world.renderer.pick(target, 5, 7);
    assert_eq!(world.renderer.pending_picks(), 1);
    let first = world.frame();
    // Never answered in the frame that reads it: the pipeline does not wait.
    assert!(first.picks.is_empty());
    let answers = world.answers(8);
    assert_eq!(answers.len(), 1);
    let answer = answers[0];
    assert_eq!(answer.request, request);
    assert_eq!(answer.target, target);
    assert_eq!(answer.position, (5, 7));
    assert_eq!(answer.object, NonZeroU64::new(OBJECT));
    assert_eq!(answer.frame, first.frame);
}

#[test]
fn picks_go_to_the_topmost_view_and_miss_outside_views() {
    let mut world = World::new();
    let window = RenderTarget::Surface(world.window);
    // The window's left half only.
    world.views(vec![ViewSpec {
        target: window,
        viewport: Some(Rect::from_min_max(Vec2::ZERO, Vec2::new(0.5, 1.0))),
        object_ids: false,
    }]);
    world.frame();
    let inside = world.renderer.pick(window, 10, 10);
    let outside = world.renderer.pick(window, 50, 10);
    let empty = world.render_texture(0, 0);
    let elsewhere = world.renderer.pick(RenderTarget::Texture(empty), 0, 0);
    let mut answers = world.answers(8);
    answers.sort_by_key(|a| a.request);
    assert_eq!(
        answers
            .iter()
            .map(|a| (a.request, a.object.map(NonZeroU64::get)))
            .collect::<Vec<_>>(),
        [(inside, Some(OBJECT)), (outside, None), (elsewhere, None)]
    );
}

/// Picks far from each other need a readback each: only so many are under way, the others wait.
#[test]
fn more_picks_than_reads_at_a_time_wait_for_later_frames() {
    let mut world = World::new();
    let target = RenderTarget::Texture(world.render_texture(2560, 2560));
    world.views(vec![whole(target, false)]);
    world.frame();
    let asked: Vec<_> = (0..400)
        .map(|i| {
            world
                .renderer
                .pick(target, i % 20 * 128 + 5, i / 20 * 128 + 9)
        })
        .collect();
    let first = world.frame();
    assert!(first.picks.is_empty());
    let mut answers = world.answers(8);
    assert!(answers.iter().any(|a| a.frame > first.frame), "none waited");
    assert!(answers.iter().filter(|a| a.frame == first.frame).count() >= 256);
    answers.sort_by_key(|a| a.request);
    assert!(answers.iter().map(|a| a.request).eq(asked));
    assert!(answers.iter().all(|a| a.object == NonZeroU64::new(OBJECT)));
}

#[test]
fn picks_without_anything_to_render_answer_none() {
    let mut world = World::new();
    let request = world
        .renderer
        .pick(RenderTarget::Surface(world.window), 0, 0);
    let report = world.frame();
    assert_eq!(report.picks.len(), 1);
    assert_eq!(report.picks[0].request, request);
    assert_eq!(report.picks[0].object, None);
    assert_eq!(world.renderer.pending_picks(), 0);
}

#[test]
fn picking_keeps_capture_hashes_equal_across_workers() {
    let run = |workers: usize| {
        let mut world = World::new();
        world.pool = ThreadPool::new(PoolConfig::default().with_workers(workers)).unwrap();
        let texture = world.render_texture(24, 24);
        world.views(vec![
            whole(RenderTarget::Texture(texture), true),
            whole(RenderTarget::Surface(world.window), false),
        ]);
        let mut hashes = Vec::new();
        let mut objects = Vec::new();
        for frame in 0..10u32 {
            let _ = world
                .renderer
                .pick(RenderTarget::Texture(texture), frame, frame);
            let report = world.frame();
            hashes.push(report.capture_hash);
            objects.extend(report.picks.iter().map(|p| p.object));
        }
        (hashes, objects)
    };
    assert_eq!(run(1), run(4));
}

#[test]
fn capture_recovers_from_missing_views_and_preserves_the_submitted_extent() {
    use pragma_renderer_core::ViewIndex;
    let mut world = World::new();
    let texture = world.render_texture(17, 9);
    world.views(vec![whole(RenderTarget::Texture(texture), false)]);
    world.renderer.capture(ViewIndex(7)).unwrap();
    assert!(world.renderer.capture(ViewIndex(0)).is_err());
    let ordinary = world.frame().counters.passes;
    assert!(world.renderer.poll_capture().unwrap().is_err());
    world.renderer.capture(ViewIndex(0)).unwrap();
    assert!(world.renderer.poll_capture().is_none());
    assert_eq!(world.frame().counters.passes, ordinary + 1);
    let next = world.render_texture(4, 4);
    world.views(vec![whole(RenderTarget::Texture(next), true)]);
    let image = (0..10)
        .find_map(|_| {
            world.frame();
            world.renderer.poll_capture()
        })
        .unwrap()
        .unwrap();
    assert_eq!(
        (image.width, image.height, image.pixels.len()),
        (17, 9, 17 * 9 * 8)
    );
    assert!(world.renderer.poll_capture().is_none());
    world.renderer.capture(ViewIndex(0)).unwrap();
}

/// What passes without a view write is there in every view, once per frame.
struct Shared {
    seen: Arc<Mutex<SharedSeen>>,
    targets: Vec<RenderTarget>,
    own: Option<OffscreenView>,
}

#[derive(Debug, Default)]
struct SharedSeen {
    fail: bool,
    submitted: Vec<u64>,
    /// One for each frame that was built, then the views that found the slot.
    order: Vec<&'static str>,
    passes: Vec<&'static str>,
}

struct Common;

impl Slot for Common {
    const NAME: &'static str = "common";
}

impl RenderFeature for Shared {
    fn name(&self) -> &'static str {
        "shared"
    }
    fn criticality(&self) -> Criticality {
        Criticality::Essential
    }
    fn init(&mut self, _cx: &mut InitContext<'_>) -> Result<(), RenderError> {
        Ok(())
    }
    fn prepare(&mut self, cx: &mut PrepareContext<'_>) -> Result<(), RenderError> {
        self.seen
            .lock()
            .unwrap()
            .submitted
            .push(cx.submitted_frames());
        let view = |target| {
            ViewDesc::new(
                target,
                DVec3::ZERO,
                Quat::IDENTITY,
                Mat4::perspective_infinite_reverse_rh(1.0, 1.0, 0.1),
            )
        };
        for target in &self.targets {
            cx.add_view(view(*target));
        }
        let target = *self.targets.first().unwrap();
        self.own = Some(cx.write_view(&view(target), &[0])?);
        Ok(())
    }
    fn build_frame(&self, graph: &mut RenderGraphBuilder) -> Result<(), RenderError> {
        self.seen.lock().unwrap().order.push("frame");
        let desc = TextureDesc::new(8, 8, RENDER_TEXTURE_FORMAT);
        let common = graph.create_texture("common", desc);
        let mut pass = graph.raster_pass("common");
        let common = pass.write_color(common, ColorLoad::Clear(LinearRgba::BLACK));
        let (seen, own) = (Arc::clone(&self.seen), self.own.unwrap());
        pass.record(move |cx, _| {
            assert!(cx.view().is_none());
            let (_, offset) = cx.view_bind_group_at(own);
            assert_eq!(offset % 16, 0);
            seen.lock().unwrap().passes.push("common");
            Ok(())
        });
        graph.set_slot::<Common>(common);
        Ok(())
    }
    fn build(&self, graph: &mut RenderGraphBuilder, _view: &ViewDesc) -> Result<(), RenderError> {
        if self.seen.lock().unwrap().fail {
            return Err(RenderError::invalid("view", "the test fails it"));
        }
        self.seen.lock().unwrap().order.push("view");
        let common = graph.slot::<Common>()?;
        let color = graph.slot::<SceneColor>()?;
        let mut pass = graph.raster_pass("reads");
        pass.sample(common);
        let color = pass.write_color(color, ColorLoad::Clear(LinearRgba::BLACK));
        let seen = Arc::clone(&self.seen);
        pass.record(move |cx, _| {
            assert!(cx.view().is_some());
            seen.lock().unwrap().passes.push("view");
            Ok(())
        });
        graph.set_slot::<SceneColor>(color);
        Ok(())
    }
}

#[test]
fn passes_of_the_frame_come_first_and_all_views_read_them() {
    let adapter = Instance::new(&InstanceDescriptor::null())
        .adapters()
        .remove(0);
    let seen = Arc::new(Mutex::new(SharedSeen::default()));
    // The targets come after the renderer; it takes the ids that they will have.
    let mut ids = World::new();
    let targets = vec![
        RenderTarget::Surface(ids.window),
        RenderTarget::Texture(ids.render_texture(16, 16)),
    ];
    let shared = Shared {
        seen: Arc::clone(&seen),
        targets: targets.clone(),
        own: None,
    };
    let desc = RendererDescriptor::default();
    let mut renderer = Renderer::new(&adapter, &desc, vec![Box::new(shared)]).unwrap();
    let window = renderer
        .add_offscreen_surface(&SurfaceDesc {
            width: 64,
            height: 32,
            ..SurfaceDesc::default()
        })
        .unwrap();
    let mut commands = renderer.commands();
    let texture = commands.add_render_texture(RenderTextureDesc::new(16, 16));
    renderer.apply(commands).unwrap();
    assert_eq!(
        targets,
        [
            RenderTarget::Surface(window),
            RenderTarget::Texture(texture)
        ]
    );

    let pool = ThreadPool::new(PoolConfig::default().with_workers(1)).unwrap();
    let mut input = FrameInput::fixed(0, 1.0 / 60.0);
    for fail in [false, false, true, true, false, false] {
        seen.lock().unwrap().fail = fail;
        assert_eq!(renderer.render(&pool, &input).is_err(), fail);
        input = input.next(1.0 / 60.0);
    }
    let seen = seen.lock().unwrap();
    // A frame that failed is not counted: the one after it sees the same number again.
    assert_eq!(seen.submitted, [0, 1, 2, 2, 2, 3]);
    let good = ["frame", "view", "view"];
    let bad = ["frame"];
    let order: Vec<&str> = [&good[..], &good, &bad, &bad, &good, &good].concat();
    assert_eq!(seen.order, order);
    assert_eq!(seen.passes, ["common", "view", "view"].repeat(4));
}
