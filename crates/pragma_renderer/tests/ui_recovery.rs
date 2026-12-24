//! A device that is lost while the UI path applies its page commands: after the recovery every page
//! has the content it was given, in the order it was given. Null tells whether a page is there and of
//! which kind, a GPU what is in it.
#![cfg(feature = "2d")]
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss
)]

#[path = "../../pragma_renderer_core/tests/support/gpu.rs"]
mod gpu;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use pragma_renderer::core::{
    Criticality, FrameInput, ImageData, ImageFormat, InitContext, PrepareContext, RenderError,
    RenderFeature, RenderGraphBuilder, RenderTarget, RenderWarning, Renderer, RendererDescriptor,
    SceneCommands, SurfaceDesc, SurfaceId, ViewDesc,
};
use pragma_renderer::d2::{
    UiCommands, UiFilter, UiFrame, UiRenderer, UiTexture, UiTextureDesc, UiTextureFormat,
    UiTextureId, UiVertex,
};
use pragma_renderer::pragma_math::Vec2;
use pragma_renderer::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer::pragma_rhi::{self as rhi, Adapter, Instance, InstanceDescriptor};

/// Loses the device just before the UI path prepares, when it is told to.
#[derive(Debug)]
struct Loss(Arc<AtomicBool>);

impl RenderFeature for Loss {
    fn name(&self) -> &'static str {
        "loss"
    }
    fn criticality(&self) -> Criticality {
        Criticality::Optional
    }
    fn init(&mut self, _cx: &mut InitContext<'_>) -> Result<(), RenderError> {
        Ok(())
    }
    fn prepare(&mut self, cx: &mut PrepareContext<'_>) -> Result<(), RenderError> {
        if self.0.swap(false, Ordering::Relaxed) {
            cx.device().simulate_device_loss();
        }
        Ok(())
    }
    fn build(&self, _graph: &mut RenderGraphBuilder, _view: &ViewDesc) -> Result<(), RenderError> {
        Ok(())
    }
}

struct World {
    renderer: Renderer,
    surface: SurfaceId,
    pool: ThreadPool,
    input: FrameInput,
    lose: Arc<AtomicBool>,
}

impl World {
    fn new(adapter: &Adapter) -> Self {
        let lose = Arc::new(AtomicBool::new(false));
        let features: Vec<Box<dyn RenderFeature>> =
            vec![Box::new(Loss(lose.clone())), Box::new(UiRenderer::new())];
        let mut renderer =
            Renderer::new(adapter, &RendererDescriptor::default(), features).unwrap();
        let surface = renderer
            .add_offscreen_surface(&SurfaceDesc {
                width: 64,
                height: 16,
                ..SurfaceDesc::default()
            })
            .unwrap();
        Self {
            renderer,
            surface,
            pool: ThreadPool::new(PoolConfig::default().with_workers(1)).unwrap(),
            input: FrameInput::fixed(0, 1.0 / 60.0),
            lose,
        }
    }

    fn apply<T>(&mut self, fill: impl FnOnce(&mut SceneCommands) -> T) -> T {
        let mut commands = self.renderer.commands();
        let result = fill(&mut commands);
        self.renderer.apply(commands).unwrap();
        result
    }

    /// Renders one frame, on a device that is lost in it if `lost`, and recovers.
    fn frame(&mut self, adapter: &Adapter, lost: bool) {
        self.lose.store(lost, Ordering::Relaxed);
        let result = self.renderer.render(&self.pool, &self.input);
        assert_eq!(result.is_err_and(|error| error.is_device_lost()), lost);
        if lost {
            self.renderer.recover(adapter).unwrap();
        }
        self.input = self.input.next(1.0 / 60.0);
    }

    /// Each page as a square of 8 pixels: the picture and the hash of what was drawn.
    fn show(&mut self, pages: &[UiTextureId]) -> (Vec<u8>, u64) {
        let mut frame = UiFrame::new(RenderTarget::Surface(self.surface));
        for (i, &page) in pages.iter().enumerate() {
            let quad = [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)].map(|(x, y)| {
                let at = Vec2::new((i as f32 + x) * 8.0, y * 8.0);
                UiVertex::new(at, Vec2::new(x, y), [255; 4])
            });
            frame
                .push_mesh(UiTexture::Page(page), None, &quad, &[0, 1, 2, 0, 2, 3])
                .unwrap();
        }
        self.apply(|c| c.set_ui(frame));
        let report = self.renderer.render(&self.pool, &self.input).unwrap();
        let grew = |w: &RenderWarning| matches!(w, RenderWarning::RingGrew { .. });
        assert!(report.warnings.iter().all(grew), "{:?}", report.warnings);
        assert!(report.quarantined.is_empty());
        (
            self.renderer.read_surface(self.surface).unwrap(),
            report.capture_hash,
        )
    }
}

fn image(format: ImageFormat, width: u32, height: u32, seed: u8) -> ImageData {
    let texel = if format == ImageFormat::R8Unorm { 1 } else { 4 };
    let bytes = (0..width * height * texel)
        .map(|i| (i as u8).wrapping_mul(37).wrapping_add(seed) | 0x0f)
        .collect();
    ImageData::new(format, width, height, bytes).unwrap()
}

fn desc(format: UiTextureFormat, size: u32) -> UiTextureDesc {
    UiTextureDesc::new(format, size, size).with_filter(UiFilter::Nearest)
}

/// Every kind of page command in the frame that loses the device, and more while it is gone.
fn run(adapter: &Adapter, lost: bool) -> (Vec<u8>, u64) {
    let (glyphs, color) = (ImageFormat::R8Unorm, ImageFormat::Rgba8UnormSrgb);
    let mut world = World::new(adapter);
    let [updated, replaced, freed] = world.apply(|c| {
        [1, 2, 3].map(|seed| {
            let first = image(glyphs, 8, 8, seed);
            c.create_ui_texture(desc(UiTextureFormat::Coverage, 8), Some(first))
        })
    });
    world.frame(adapter, false);
    let [filled, empty] = world.apply(|c| {
        // The first command already meets a device that is gone.
        c.update_ui_texture(updated, 2, 3, image(glyphs, 4, 2, 90));
        c.update_ui_texture(updated, 3, 3, image(glyphs, 2, 5, 140));
        let _ = c.create_ui_texture(desc(UiTextureFormat::Coverage, 1 << 20), None);
        c.update_ui_texture(updated, 7, 7, image(glyphs, 4, 4, 1));
        let filled = c.create_ui_texture(
            desc(UiTextureFormat::Rgba8Srgb, 4),
            Some(image(color, 4, 4, 60)),
        );
        c.update_ui_texture(filled, 1, 1, image(color, 2, 2, 200));
        c.recreate_ui_texture(
            replaced,
            desc(UiTextureFormat::Rgba8Srgb, 2),
            Some(image(color, 2, 2, 20)),
        );
        c.free_ui_texture(freed);
        let empty = c.create_ui_texture(desc(UiTextureFormat::Coverage, 8), None);
        c.update_ui_texture(empty, 0, 4, image(glyphs, 8, 1, 7));
        [filled, empty]
    });
    world.frame(adapter, lost);
    // The next commands go to the pages as they are now.
    world.apply(|c| c.update_ui_texture(empty, 4, 4, image(glyphs, 1, 4, 210)));
    world.show(&[updated, replaced, filled, empty, freed])
}

#[test]
fn pages_survive_a_device_lost_while_they_are_uploaded() {
    let mut adapters = gpu::gpu_adapters();
    adapters.extend(Instance::new(&InstanceDescriptor::null()).adapters());
    for adapter in adapters {
        let ((want, want_hash), (found, hash)) = (run(&adapter, false), run(&adapter, true));
        assert!(
            want == found && want_hash == hash,
            "{}: the pages differ after the recovery",
            adapter.info().name
        );
    }
}
