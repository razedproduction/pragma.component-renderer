//! Scenes of sprites for `frame_budget`, in a program without the 3D features, and what such a program
//! costs before it draws anything.
// Measurements: conversions for printing.
#![allow(clippy::cast_precision_loss)]

use std::time::Instant;

use pragma_renderer::core::{
    FrameInput, RenderFeature, RenderTarget, Renderer, RendererDescriptor, SceneCommands,
};
use pragma_renderer::d2::{Scene2d, UiRenderer};
use pragma_renderer::d3::Scene3d;
use pragma_renderer::post::Upscale;

use crate::budget::Budget;
use crate::{Res, Setup, sprites};

/// A number of sprites, all in view, and what they do.
pub struct Flat {
    pub name: &'static str,
    count: u32,
    /// All of them move in every frame.
    moving: bool,
    /// Pushed anew in every frame, unchanged, instead of being spawned once.
    immediate: bool,
}

const fn flat(name: &'static str, count: u32, moving: bool) -> Flat {
    Flat {
        name,
        count,
        moving,
        immediate: false,
    }
}

pub const FLATS: [Flat; 7] = [
    flat("sprites1k", 1_000, false),
    flat("sprites10k", 10_000, false),
    flat("sprites100k", 100_000, false),
    flat("moving1k", 1_000, true),
    flat("moving10k", 10_000, true),
    flat("moving100k", 100_000, true),
    Flat {
        immediate: true,
        ..flat("instant10k", 10_000, false)
    },
];

impl Flat {
    pub fn measure(&self, setup: &Setup) -> Res<()> {
        let features: Vec<Box<dyn RenderFeature>> = vec![Box::new(Scene2d::new()?)];
        let settings = setup.settings.settings();
        let (mut budget, mut renderer) =
            Budget::start(self.name, &setup.adapter, settings, features)?;
        let surface = renderer.add_offscreen_surface(&setup.surface())?;
        let target = RenderTarget::Surface(surface);
        let mut commands = renderer.commands();
        let count = setup.objects.unwrap_or(self.count);
        let crowd = sprites::crowd(&mut commands, target, count)?;
        let (mut ids, mut list) = (Vec::new(), Vec::new());
        for (sprite, transform) in crowd {
            if self.immediate {
                list.push(sprite);
            } else {
                ids.push((sprites::spawn(&mut commands, sprite), transform));
            }
        }
        renderer.apply(commands)?;
        let pool = setup.pool()?;
        let mut input = FrameInput::fixed(0, 1.0 / 60.0);
        for frame in 0..Budget::total(&setup.adapter) {
            let mut commands: SceneCommands = renderer.commands();
            if self.moving {
                sprites::stir(&mut commands, &ids, frame);
            }
            sprites::draw(&mut commands, &list);
            renderer.apply(commands)?;
            let report = budget.render(&mut renderer, &pool, &input)?;
            // The ring may grow in the first frames.
            if !report.presented() || (frame > 8 && !report.warnings.is_empty()) {
                return Err(format!("{:?} {:?}", report.outcome, report.warnings).into());
            }
            if report.counters.sprites != count {
                return Err(format!("{} sprites drawn", report.counters.sprites).into());
            }
            input = input.next(1.0 / 60.0);
        }
        renderer.wait_idle()?;
        budget.print();
        setup.save(self.name, &mut renderer, surface)
    }
}

/// The memory of this process, in MiB, where the system says.
fn resident() -> Option<f64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find(|line| line.starts_with("VmRSS:"))?;
    let kib: f64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some(kib / 1024.0)
}

/// Of buffers and textures.
fn allocated(renderer: &Renderer) -> u64 {
    let device = renderer.device();
    let report = device.memory_report().map(|report| report.allocated);
    report.or(device.allocated_bytes()).unwrap_or(0)
}

/// How long it takes from an adapter to the first picture, and what it takes in memory: with sprites and
/// UI alone, and with everything.
pub fn start(setup: &Setup) -> Res<()> {
    let pool = setup.pool()?;
    for (name, solid) in [("2D alone", false), ("with 3D", true)] {
        let mut times = Vec::new();
        let mut line = String::new();
        // The first run also loads the driver.
        for run in 0..6 {
            let before = resident();
            let start = Instant::now();
            let mut features: Vec<Box<dyn RenderFeature>> = Vec::new();
            if solid {
                features.push(Box::new(Scene3d::new()));
                features.push(Box::new(Upscale::new()));
            }
            features.push(Box::new(Scene2d::new()?));
            features.push(Box::new(UiRenderer::new()));
            let desc = RendererDescriptor::default();
            let mut renderer = Renderer::new(&setup.adapter, &desc, features)?;
            let made = start.elapsed();
            let surface = renderer.add_offscreen_surface(&setup.surface())?;
            let mut commands = renderer.commands();
            let target = RenderTarget::Surface(surface);
            for (sprite, _) in sprites::crowd(&mut commands, target, 1_000)? {
                let _ = sprites::spawn(&mut commands, sprite);
            }
            renderer.apply(commands)?;
            let report = renderer.render(&pool, &FrameInput::fixed(0, 1.0 / 60.0))?;
            renderer.wait_idle()?;
            if run > 0 {
                times.push((
                    made.as_secs_f64() * 1e3,
                    start.elapsed().as_secs_f64() * 1e3,
                ));
            } else {
                line = format!(
                    "{} passes, {:.1} MiB on the device, {} of the process",
                    report.counters.passes,
                    allocated(&renderer) as f64 / f64::from(1 << 20),
                    match (before, resident()) {
                        (Some(before), Some(after)) => format!("{:.1} MiB", after - before),
                        _ => "unknown memory".into(),
                    }
                );
            }
        }
        times.sort_by(|a, b| a.1.total_cmp(&b.1));
        if let Some((made, shown)) = times.get(times.len() / 2) {
            println!(
                "{:12} {name}: renderer {made:.2} ms, first picture {shown:.2} ms; {line}",
                "start"
            );
        }
    }
    Ok(())
}
