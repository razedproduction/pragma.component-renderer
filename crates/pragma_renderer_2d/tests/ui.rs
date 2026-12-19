//! The UI path (DECISIONS.md #35, #55) on the null backend: validation, retained layers,
//! scissor culling, scale and resize, texture pages, capture determinism.
// Test helpers outside `#[test]` functions may panic on a broken setup.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::arithmetic_side_effects
)]

use pragma_math::{Rect, Vec2};
use pragma_renderer_2d::{
    UiBatch, UiCommands, UiError, UiFilter, UiFrame, UiRenderer, UiTexture, UiTextureDesc,
    UiTextureFormat, UiVertex, ui_color,
};
use pragma_renderer_core::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer_core::pragma_rhi::{Instance, InstanceDescriptor};
use pragma_renderer_core::{
    FrameInput, FrameReport, IdSpace, ImageData, ImageFormat, LinearRgba, RenderTarget,
    RenderWarning, Renderer, RendererDescriptor, SurfaceDesc, SurfaceId,
};

const QUAD: [u32; 6] = [0, 1, 2, 0, 2, 3];

fn quad(x: f32, y: f32, size: f32) -> [UiVertex; 4] {
    let color = ui_color(LinearRgba::new(0.2, 0.4, 0.8, 0.75));
    [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)].map(|(u, v)| {
        UiVertex::new(
            Vec2::new(x + u * size, y + v * size),
            Vec2::new(u, v),
            color,
        )
    })
}

struct Fixture {
    renderer: Renderer,
    surface: SurfaceId,
    pool: ThreadPool,
    input: FrameInput,
}

impl Fixture {
    fn new(workers: usize) -> Self {
        let instance = Instance::new(&InstanceDescriptor::null());
        let adapter = instance.adapters().remove(0);
        let mut renderer = Renderer::new(
            &adapter,
            &RendererDescriptor::default(),
            vec![Box::new(UiRenderer::new())],
        )
        .unwrap();
        let surface = renderer
            .add_offscreen_surface(&SurfaceDesc {
                width: 64,
                height: 64,
                ..SurfaceDesc::default()
            })
            .unwrap();
        Self {
            renderer,
            surface,
            pool: ThreadPool::new(PoolConfig::default().with_workers(workers)).unwrap(),
            input: FrameInput::fixed(0, 1.0 / 60.0),
        }
    }

    fn target(&self) -> RenderTarget {
        RenderTarget::Surface(self.surface)
    }

    fn frame(&mut self) -> FrameReport {
        let report = self.renderer.render(&self.pool, &self.input).unwrap();
        self.input = self.input.next(1.0 / 60.0);
        assert!(report.presented(), "{report:?}");
        assert!(report.quarantined.is_empty(), "{report:?}");
        report
    }

    fn set(&mut self, frame: UiFrame) {
        let mut commands = self.renderer.commands();
        commands.set_ui(frame);
        self.renderer.apply(commands).unwrap();
    }
}

#[test]
fn frames_are_validated_when_built() {
    let target = RenderTarget::Surface(IdSpace::new().reserve());
    let mut frame = UiFrame::new(target);
    let q = quad(0.0, 0.0, 10.0);
    assert_eq!(
        frame.push_mesh(UiTexture::White, None, &q, &[0, 1]),
        Err(UiError::PartialTriangle(2))
    );
    assert_eq!(
        frame.push_mesh(UiTexture::White, None, &q, &[0, 1, 4]),
        Err(UiError::IndexOutOfRange {
            index: 4,
            vertices: 4
        })
    );
    let mut nan = q;
    nan[2].position.x = f32::NAN;
    assert_eq!(
        frame.push_mesh(UiTexture::White, None, &nan, &QUAD),
        Err(UiError::NotFinite("positions"))
    );
    let bad_clip = Rect::from_min_max(Vec2::ZERO, Vec2::new(f32::INFINITY, 1.0));
    assert_eq!(
        frame.push_mesh(UiTexture::White, Some(bad_clip), &q, &QUAD),
        Err(UiError::NotFinite("scissor"))
    );
    // Failed pushes leave the frame unchanged.
    assert!(frame.vertices().is_empty() && frame.batches().is_empty());

    // The lower level: shared lists, batches over ranges with a base vertex.
    frame.extend(&q, &QUAD).unwrap();
    frame.extend(&quad(20.0, 0.0, 10.0), &QUAD).unwrap();
    let batch = UiBatch {
        texture: UiTexture::White,
        scissor: None,
        first_index: 6,
        index_count: 6,
        base_vertex: 4,
    };
    frame.push_batch(batch).unwrap();
    assert_eq!(
        frame.push_batch(UiBatch {
            first_index: 9,
            ..batch
        }),
        Err(UiError::IndexRange {
            first: 9,
            end: 15,
            len: 12
        })
    );
    assert!(matches!(
        frame.push_batch(UiBatch {
            base_vertex: 5,
            ..batch
        }),
        Err(UiError::IndexOutOfRange { index: 8, .. })
    ));
    let rebuilt = UiFrame::from_parts(
        target,
        frame.vertices().to_vec(),
        frame.indices().to_vec(),
        vec![batch],
    )
    .unwrap();
    assert_eq!(rebuilt.batches(), frame.batches());
    assert!(
        UiFrame::from_parts(
            target,
            Vec::new(),
            vec![0, 0, 0],
            vec![UiBatch {
                first_index: 0,
                index_count: 3,
                base_vertex: 0,
                ..batch
            }]
        )
        .is_err()
    );
}

#[test]
fn colors_are_srgb_premultiplied() {
    assert_eq!(ui_color(LinearRgba::WHITE), [255, 255, 255, 255]);
    assert_eq!(ui_color(LinearRgba::TRANSPARENT), [0, 0, 0, 0]);
    assert_eq!(
        ui_color(LinearRgba::new(1.0, 1.0, 1.0, 0.5)),
        [128, 128, 128, 128]
    );
    // Out-of-range and NaN values clamp.
    assert_eq!(
        ui_color(LinearRgba::new(2.0, -1.0, f32::NAN, 1.0)),
        [255, 0, 0, 255]
    );
}

#[test]
fn layers_are_retained_drawn_in_the_overlay_stage_and_cleared() {
    let mut fx = Fixture::new(1);
    let mut frame = UiFrame::new(fx.target());
    frame
        .push_mesh(UiTexture::White, None, &quad(4.0, 4.0, 20.0), &QUAD)
        .unwrap();
    fx.set(frame.clone());
    fx.set(frame.clone().with_layer(3));
    let report = fx.frame();
    assert!(report.warnings.is_empty(), "{report:?}");
    assert_eq!(report.counters.ui_batches, 2);
    assert_eq!(report.counters.triangles, 4);
    assert_eq!(report.counters.passes, 2, "clear, ui");

    // Nothing sent: the layers stay.
    let report = fx.frame();
    assert_eq!(report.counters.ui_batches, 2);

    // Setting a layer again replaces it.
    let mut two = frame.clone();
    two.push_mesh(UiTexture::White, None, &quad(30.0, 4.0, 20.0), &QUAD)
        .unwrap();
    fx.set(two);
    assert_eq!(fx.frame().counters.ui_batches, 3);

    let mut commands = fx.renderer.commands();
    commands.clear_ui_layer(fx.target(), 3);
    fx.renderer.apply(commands).unwrap();
    assert_eq!(fx.frame().counters.ui_batches, 2);

    let mut commands = fx.renderer.commands();
    commands.clear_ui(fx.target());
    fx.renderer.apply(commands).unwrap();
    let report = fx.frame();
    assert_eq!((report.counters.ui_batches, report.counters.passes), (0, 1));
}

#[test]
fn empty_scissors_are_culled_after_scale_and_resize() {
    let mut fx = Fixture::new(1);
    let clip = |x: f32, y: f32| Some(Rect::from_min_size(Vec2::new(x, y), Vec2::splat(10.0)));
    let build = |target, scale: f32| {
        let mut frame = UiFrame::new(target).with_scale(scale);
        let q = quad(0.0, 0.0, 64.0);
        for scissor in [None, clip(10.0, 10.0), clip(40.0, 40.0), clip(-30.0, 5.0)] {
            frame
                .push_mesh(UiTexture::White, scissor, &q, &QUAD)
                .unwrap();
        }
        // A zero-sized scissor.
        let point = Rect::from_min_size(Vec2::new(5.0, 5.0), Vec2::ZERO);
        frame
            .push_mesh(UiTexture::White, Some(point), &q, &QUAD)
            .unwrap();
        frame
    };
    fx.set(build(fx.target(), 1.0));
    let c = fx.frame().counters;
    assert_eq!((c.ui_batches, c.ui_culled_batches), (3, 2));

    // Logical points at a scale factor of 2: the clip at (40, 40) lands at (80, 80), outside.
    fx.set(build(fx.target(), 2.0));
    let c = fx.frame().counters;
    assert_eq!((c.ui_batches, c.ui_culled_batches), (2, 3));

    // Laid out for 64×64; the surface shrinks to 32×32: stretched, the same batches survive.
    fx.set(build(fx.target(), 1.0).with_layout_size(64, 64));
    fx.renderer.resize_surface(fx.surface, 32, 32).unwrap();
    let c = fx.frame().counters;
    assert_eq!((c.ui_batches, c.ui_culled_batches), (3, 2));
    // Laid out at the default (the surface's size) the clip at (40, 40) is outside 32×32.
    fx.set(build(fx.target(), 1.0));
    let c = fx.frame().counters;
    assert_eq!((c.ui_batches, c.ui_culled_batches), (2, 3));
}

#[test]
fn texture_pages_are_created_updated_and_freed_by_commands() {
    let mut fx = Fixture::new(1);
    let mut commands = fx.renderer.commands();
    let atlas = commands.create_ui_texture(
        UiTextureDesc::new(UiTextureFormat::Coverage, 32, 16).with_filter(UiFilter::Nearest),
        None,
    );
    let image = commands.create_ui_texture(
        UiTextureDesc::new(UiTextureFormat::Rgba8Srgb, 4, 4),
        Some(ImageData::new(ImageFormat::Rgba8UnormSrgb, 4, 4, vec![255; 64]).unwrap()),
    );
    let glyph = ImageData::new(ImageFormat::R8Unorm, 5, 7, vec![255; 35]).unwrap();
    commands.update_ui_texture(atlas, 6, 0, glyph.clone());
    let mut frame = UiFrame::new(fx.target());
    for texture in [
        UiTexture::Page(atlas),
        UiTexture::Page(image),
        UiTexture::White,
    ] {
        frame
            .push_mesh(texture, None, &quad(0.0, 0.0, 16.0), &QUAD)
            .unwrap();
    }
    commands.set_ui(frame);
    fx.renderer.apply(commands).unwrap();
    let report = fx.frame();
    assert!(report.warnings.is_empty(), "{report:?}");
    assert_eq!(report.counters.ui_batches, 3);
    assert!(report.counters.upload_bytes >= 64 + 35);

    // A region outside the page and one of another format: dropped with warnings.
    let mut commands = fx.renderer.commands();
    commands.update_ui_texture(atlas, 30, 0, glyph);
    commands.update_ui_texture(
        atlas,
        0,
        0,
        ImageData::new(ImageFormat::Rgba8Unorm, 1, 1, vec![0; 4]).unwrap(),
    );
    fx.renderer.apply(commands).unwrap();
    let report = fx.frame();
    let feature_warnings = report
        .warnings
        .iter()
        .filter(|w| matches!(w, RenderWarning::Feature { feature: "ui", .. }))
        .count();
    assert_eq!(feature_warnings, 2, "{report:?}");

    // A freed page: batches naming it draw the missing-texture fallback, no failure.
    let mut commands = fx.renderer.commands();
    commands.free_ui_texture(atlas);
    fx.renderer.apply(commands).unwrap();
    let report = fx.frame();
    assert!(report.warnings.is_empty(), "{report:?}");
    assert_eq!(report.counters.ui_batches, 3);
}

/// The capture hashes of a few animated UI frames.
fn captures(workers: usize) -> Vec<u64> {
    let mut fx = Fixture::new(workers);
    let mut commands = fx.renderer.commands();
    let page = commands.create_ui_texture(
        UiTextureDesc::new(UiTextureFormat::Rgba8Linear, 2, 2),
        Some(ImageData::new(ImageFormat::Rgba8Unorm, 2, 2, vec![200; 16]).unwrap()),
    );
    fx.renderer.apply(commands).unwrap();
    (0..6)
        .map(|i| {
            let mut frame = UiFrame::new(fx.target());
            let x = i as f32 * 3.0;
            frame
                .push_mesh(UiTexture::Page(page), None, &quad(x, 2.0, 12.0), &QUAD)
                .unwrap();
            let clip = Rect::from_min_size(Vec2::ZERO, Vec2::new(16.0 + x, 30.0));
            frame
                .push_mesh(UiTexture::White, Some(clip), &quad(1.0, 1.0, 40.0), &QUAD)
                .unwrap();
            fx.set(frame);
            fx.frame().capture_hash
        })
        .collect()
}

#[test]
fn capture_hashes_are_equal_on_one_and_many_workers() {
    let one = captures(1);
    assert_eq!(one, captures(4));
    // The UI is part of the frame's content: every frame differs.
    for pair in one.windows(2) {
        assert_ne!(pair[0], pair[1]);
    }
}

#[test]
fn ui_commands_are_send_and_sync() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<pragma_renderer_2d::UiCommand>();
    assert_send_sync::<UiFrame>();
    assert_send_sync::<pragma_renderer_core::SceneCommands>();
}

#[test]
fn recovery_keeps_partially_updated_pages_and_retained_layers() {
    let mut fixture = Fixture::new(1);
    let mut commands = fixture.renderer.commands();
    let page =
        commands.create_ui_texture(UiTextureDesc::new(UiTextureFormat::Coverage, 8, 8), None);
    commands.update_ui_texture(
        page,
        2,
        3,
        ImageData::new(ImageFormat::R8Unorm, 2, 2, vec![255; 4]).unwrap(),
    );
    let mut frame = UiFrame::new(fixture.target());
    frame
        .push_mesh(UiTexture::Page(page), None, &quad(0., 0., 16.), &QUAD)
        .unwrap();
    commands.set_ui(frame);
    fixture.renderer.apply(commands).unwrap();
    assert_eq!(fixture.frame().counters.ui_batches, 1);
    let adapter = Instance::new(&InstanceDescriptor::null())
        .adapters()
        .remove(0);
    fixture.renderer.simulate_device_loss();
    fixture.renderer.recover(&adapter).unwrap();
    let report = fixture.frame();
    assert!(report.warnings.is_empty());
    assert_eq!(report.counters.ui_batches, 1);
}
