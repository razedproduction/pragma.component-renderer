//! An offscreen surface of 64 by 64 with a 2D camera, for the tests of what is drawn in 2D.
#![allow(dead_code)]

use pragma_renderer::core::{
    FrameInput, FrameReport, RenderFeature, RenderTarget, Renderer, RendererDescriptor,
    SceneCommands, SurfaceDesc, SurfaceId,
};
use pragma_renderer::d2::{Camera2d, CameraSize, Scene2d, UiRenderer};
use pragma_renderer::d3::{Scene3d, SelectionOutline};
use pragma_renderer::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer::pragma_rhi::{Adapter, Backend, Instance, InstanceDescriptor};

use crate::gpu;

pub const SIDE: u32 = 64;

pub fn adapters() -> Vec<Adapter> {
    let mut all = Instance::new(&InstanceDescriptor::null()).adapters();
    all.extend(gpu::gpu_adapters());
    all
}

/// Whether pictures say anything: the null backend draws nothing.
pub fn draws(adapter: &Adapter) -> bool {
    adapter.info().backend != Backend::Null
}

pub struct Stage {
    pub renderer: Renderer,
    pub surface: SurfaceId,
    pub pool: ThreadPool,
    pub input: FrameInput,
    pub draws: bool,
}

impl Stage {
    pub fn with(adapter: &Adapter, workers: usize, features: Vec<Box<dyn RenderFeature>>) -> Self {
        Self::described(adapter, &RendererDescriptor::default(), workers, features)
    }

    pub fn described(
        adapter: &Adapter,
        desc: &RendererDescriptor<'_>,
        workers: usize,
        features: Vec<Box<dyn RenderFeature>>,
    ) -> Self {
        let mut renderer = Renderer::new(adapter, desc, features).unwrap();
        let surface = renderer
            .add_offscreen_surface(&SurfaceDesc {
                width: SIDE,
                height: SIDE,
                ..SurfaceDesc::default()
            })
            .unwrap();
        Self {
            renderer,
            surface,
            pool: ThreadPool::new(PoolConfig::default().with_workers(workers)).unwrap(),
            input: FrameInput::fixed(0, 1.0 / 60.0),
            draws: draws(adapter),
        }
    }

    /// Without anything of 3D.
    pub fn flat(adapter: &Adapter) -> Self {
        Self::with(adapter, 2, vec![Box::new(Scene2d::new().unwrap())])
    }

    pub fn solid(adapter: &Adapter) -> Self {
        let features: Vec<Box<dyn RenderFeature>> = vec![
            Box::new(Scene3d::new()),
            Box::new(Scene2d::new().unwrap()),
            Box::new(SelectionOutline::new()),
            Box::new(UiRenderer::new()),
        ];
        Self::with(adapter, 2, features)
    }

    pub fn target(&self) -> RenderTarget {
        RenderTarget::Surface(self.surface)
    }

    /// A pixel for each unit, the origin in the middle.
    pub fn camera(&self) -> Camera2d {
        Camera2d {
            size: CameraSize::PixelsPerUnit(1.0),
            ..Camera2d::new(self.target())
        }
    }

    pub fn apply<R>(&mut self, change: impl FnOnce(&mut SceneCommands) -> R) -> R {
        let mut commands = self.renderer.commands();
        let result = change(&mut commands);
        self.renderer.apply(commands).unwrap();
        result
    }

    pub fn any_frame(&mut self) -> FrameReport {
        let report = self.renderer.render(&self.pool, &self.input).unwrap();
        self.input = self.input.next(1.0 / 60.0);
        report
    }

    pub fn frame(&mut self) -> FrameReport {
        let report = self.any_frame();
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
        assert!(report.quarantined.is_empty());
        report
    }

    /// The displayed bytes; `None` where nothing is drawn.
    pub fn picture(&mut self) -> Option<Picture> {
        let bytes = self.renderer.read_surface(self.surface).unwrap();
        self.draws.then_some(Picture(bytes))
    }

    /// The objects under these pixels.
    pub fn picks(&mut self, pixels: &[(u32, u32)]) -> Vec<u64> {
        let target = self.target();
        let wanted: Vec<_> = pixels
            .iter()
            .map(|&(x, y)| self.renderer.pick(target, x, y))
            .collect();
        let mut answers = vec![None; wanted.len()];
        for _ in 0..8 {
            for answer in self.frame().picks {
                let at = wanted.iter().position(|w| *w == answer.request).unwrap();
                assert!(answers[at].is_none(), "one answer for each");
                answers[at] = Some(answer.object.map_or(0, std::num::NonZeroU64::get));
            }
        }
        answers.into_iter().map(Option::unwrap).collect()
    }
}

pub struct Picture(pub Vec<u8>);

impl Picture {
    pub fn at(&self, x: u32, y: u32) -> [u8; 3] {
        let at = ((y * SIDE + x) * 4) as usize;
        [self.0[at], self.0[at + 1], self.0[at + 2]]
    }
}

/// The byte for a linear value.
pub fn shown(linear: f32) -> u8 {
    let v = linear.clamp(0.0, 1.0);
    let encoded = if v <= 0.003_130_8 {
        v * 12.92
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    };
    (encoded * 255.0).round() as u8
}

#[track_caller]
pub fn near(seen: [u8; 3], linear: [f32; 3]) {
    let right = linear.map(shown);
    let close = seen.iter().zip(right).all(|(a, b)| a.abs_diff(b) <= 1);
    assert!(close, "{seen:?} instead of {right:?}");
}
