//! What `Develop` allocates in a frame is what its passes need to be recorded, as any pass does. A test of its
//! own, because it counts for the whole process.
#![forbid(unsafe_code)]
#![allow(clippy::unwrap_used, clippy::arithmetic_side_effects)]

use pragma_renderer_core::pragma_math::{DVec3, Mat4, Quat};
use pragma_renderer_core::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer_core::pragma_rhi::{
    BindGroupLayout, BindGroupLayoutDescriptor, BindGroupLayoutEntry, BindingType, Instance,
    InstanceDescriptor, ShaderStages, TextureSampleType, TextureViewDimension,
};
use pragma_renderer_core::{
    AutoExposure, ColorLoad, Criticality, FrameInput, GraphBinding, InitContext, LinearRgba,
    PrepareContext, RenderError, RenderFeature, RenderGraphBuilder, RenderSettings, RenderTarget,
    Renderer, RendererDescriptor, SCENE_COLOR_FORMAT, SceneColor, SurfaceDesc, SurfaceId,
    TextureDesc, ViewDesc,
};
use pragma_renderer_post::{BloomSettings, Develop, LocalExposureSettings};

use std::sync::{Arc, OnceLock};

#[global_allocator]
static ALLOCATOR: &stats_alloc::StatsAlloc<std::alloc::System> = &stats_alloc::INSTRUMENTED_SYSTEM;

const NAMES: [&str; 9] = ["a", "b", "c", "d", "e", "f", "g", "h", "i"];

/// Passes that read one after the other what the one before wrote, and do nothing with it: as many as it is told.
struct Clears(Arc<OnceLock<SurfaceId>>, usize, Option<BindGroupLayout>);

impl RenderFeature for Clears {
    fn name(&self) -> &'static str {
        "clears"
    }

    fn criticality(&self) -> Criticality {
        Criticality::Essential
    }

    fn init(&mut self, cx: &mut InitContext<'_>) -> Result<(), RenderError> {
        let ty = BindingType::Texture {
            sample_type: TextureSampleType::Float { filterable: true },
            view_dimension: TextureViewDimension::D2,
            multisampled: false,
        };
        let entries = [0, 1, 2].map(|binding| BindGroupLayoutEntry {
            binding,
            visibility: ShaderStages::FRAGMENT,
            ty,
        });
        let layout = cx
            .device()
            .create_bind_group_layout(&BindGroupLayoutDescriptor {
                label: None,
                entries: &entries,
            })?;
        self.2 = Some(layout);
        Ok(())
    }

    fn prepare(&mut self, cx: &mut PrepareContext<'_>) -> Result<(), RenderError> {
        let target = RenderTarget::Surface(*self.0.get().unwrap());
        let view = ViewDesc::new(target, DVec3::ZERO, Quat::IDENTITY, Mat4::IDENTITY)
            .with_auto_exposure(Some(AutoExposure::default()))
            .with_identity(7, 0);
        cx.add_view(view);
        Ok(())
    }

    fn build(&self, graph: &mut RenderGraphBuilder, view: &ViewDesc) -> Result<(), RenderError> {
        let (width, height) = view.extent();
        let desc = TextureDesc::new(width, height, SCENE_COLOR_FORMAT);
        let mut before = None;
        for name in NAMES.into_iter().take(self.1) {
            let to = graph.create_texture(name, desc);
            let mut pass = graph.raster_pass(name);
            let group = before.zip(self.2).map(|(before, layout)| {
                let from = GraphBinding::Texture(before);
                pass.bind_group(layout, &[(0, from), (1, from), (2, from)])
            });
            let clear = ColorLoad::Clear(LinearRgba::rgb(1.0, 2.0, 3.0));
            before = Some(pass.write_color(to, clear));
            pass.record(move |cx, pass| {
                if let Some(group) = group {
                    pass.set_bind_group(0, cx.bind_group(group)?, &[]);
                }
                Ok(())
            });
        }
        let color = before.unwrap();
        graph.set_slot::<SceneColor>(color);
        Ok(())
    }
}

/// The passes and the allocations of 32 frames after the first ones.
fn frames(develops: bool, clears: usize, workers: usize) -> (usize, usize) {
    let adapter = Instance::new(&InstanceDescriptor::null())
        .adapters()
        .remove(0);
    let target = Arc::new(OnceLock::new());
    let mut features: Vec<Box<dyn RenderFeature>> =
        vec![Box::new(Clears(target.clone(), clears, None))];
    if develops {
        features.push(Box::new(Develop::new()));
    }
    let mut renderer = Renderer::new(&adapter, &RendererDescriptor::default(), features).unwrap();
    let surface = renderer
        .add_offscreen_surface(&SurfaceDesc {
            width: 256,
            height: 128,
            ..SurfaceDesc::default()
        })
        .unwrap();
    target.set(surface).unwrap();
    let mut settings = RenderSettings::default();
    settings.set(BloomSettings {
        enabled: develops,
        ..BloomSettings::default()
    });
    settings.set(LocalExposureSettings {
        enabled: develops,
        ..LocalExposureSettings::default()
    });
    renderer.apply_settings(settings).unwrap();
    let pool = ThreadPool::new(
        PoolConfig::default()
            .with_workers(workers)
            .with_watchdog(None),
    )
    .unwrap();
    let mut input = FrameInput::fixed(0, 1.0 / 60.0);
    let mut report = renderer.render(&pool, &input).unwrap();
    let mut passes = 0;
    let mut region = stats_alloc::Region::new(ALLOCATOR);
    for frame in 0..80 {
        if frame == 48 {
            passes = 0;
            region = stats_alloc::Region::new(ALLOCATOR);
        }
        input = input.next(1.0 / 60.0);
        renderer.render_into(&pool, &input, &mut report).unwrap();
        assert!(report.presented());
        passes += report.counters.passes as usize;
    }
    let change = region.change();
    (passes / 32, change.allocations + change.reallocations)
}

#[test]
fn a_frame_allocates_what_its_passes_do() {
    for workers in [1, 4] {
        let [one, many, all] = [(false, 1), (false, 9), (true, 1)]
            .map(|(develops, clears)| frames(develops, clears, workers));
        println!("{one:?} {many:?} {all:?}");
        let each = (many.1 - one.1) as f64 / (many.0 - one.0) as f64;
        let own = (all.1 - one.1) as f64 / (all.0 - one.0) as f64;
        assert!(all.0 > 12, "{all:?}");
        println!(
            "{workers} workers: {} for a pass in a frame, {} for one of `Develop`",
            each / 32.0,
            own / 32.0
        );
        // Its passes have more to read and more to say, for which the lists of a pass double once more.
        assert!(own <= each + 4.0 * 32.0, "{own} {each}");
    }
}
