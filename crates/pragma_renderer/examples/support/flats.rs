//! Scenes of sprites for `frame_budget`, in a program without the 3D features, and what such a program
//! costs before it draws anything.
// Measurements: conversions for printing.
#![allow(clippy::cast_precision_loss)]

use std::time::Instant;

use pragma_renderer::core::{
    FrameInput, RenderFeature, RenderTarget, Renderer, RendererDescriptor, SceneCommands,
};
use pragma_renderer::d2::{
    Scene2d, Scene2dCommands, Shadow2dSettings, Tile, TileRegion, UiRenderer,
};
use pragma_renderer::d3::Scene3d;
use pragma_renderer::post::Upscale;
use pragma_renderer::pragma_math::DVec2;

use crate::budget::Budget;
use crate::{Res, Setup, kinds, lit, sprites};

/// A number of sprites, all in view, and what they do.
pub struct Flat {
    pub name: &'static str,
    count: u32,
    /// All of them move in every frame.
    moving: bool,
    /// Pushed anew in every frame, unchanged, instead of being spawned once.
    immediate: bool,
    /// Lamps with normal maps; none without.
    lamps: u32,
}

const fn flat(name: &'static str, count: u32, moving: bool) -> Flat {
    Flat {
        name,
        count,
        moving,
        immediate: false,
        lamps: 0,
    }
}

/// 10,000 sprites with relief and these lamps.
const fn lit(name: &'static str, lamps: u32) -> Flat {
    Flat {
        lamps,
        ..flat(name, 10_000, false)
    }
}

pub const FLATS: [Flat; 9] = [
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
    lit("lamps4", 4),
    lit("lamps400", 400),
];

/// Tile maps, text and shapes: what is in the picture and what happens to it.
pub struct Mix {
    pub name: &'static str,
    what: What,
}

#[derive(Clone, Copy)]
enum What {
    /// Two maps over each other of 4096 by 4096 tiles.
    Map {
        scrolls: bool,
        changes: u32,
        /// As for sprites.
        lamps: u32,
    },
    /// Letters, with an outline or without.
    Text {
        letters: u32,
        outline: bool,
    },
    Shapes(u32),
}

const fn mix(name: &'static str, what: What) -> Mix {
    Mix { name, what }
}

pub const MIXES: [Mix; 9] = [
    mix(
        "tilemap",
        What::Map {
            scrolls: false,
            changes: 0,
            lamps: 0,
        },
    ),
    mix(
        "scrolling",
        What::Map {
            scrolls: true,
            changes: 0,
            lamps: 0,
        },
    ),
    mix(
        "digging",
        What::Map {
            scrolls: true,
            changes: 100,
            lamps: 0,
        },
    ),
    mix(
        "tilelamps4",
        What::Map {
            scrolls: false,
            changes: 0,
            lamps: 4,
        },
    ),
    mix(
        "tilelamps400",
        What::Map {
            scrolls: false,
            changes: 0,
            lamps: 400,
        },
    ),
    mix(
        "text8k",
        What::Text {
            letters: 7_680,
            outline: false,
        },
    ),
    mix(
        "outlined8k",
        What::Text {
            letters: 7_680,
            outline: true,
        },
    ),
    mix("shapes1k", What::Shapes(1_000)),
    mix("shapes10k", What::Shapes(10_000)),
];

/// A yard in the light of lamps, with shadows or without: see [`lit::yard`].
pub struct Yard {
    pub name: &'static str,
    lamps: u32,
    shadows: bool,
    moves: Moves,
}

#[derive(Clone, Copy, PartialEq)]
enum Moves {
    Nothing,
    /// What stops light is another in every frame.
    Figures,
    /// What stops light and the lamps stay; where they are in the view is another in every frame.
    Camera,
}

const fn yard(name: &'static str, lamps: u32, shadows: bool, moves: Moves) -> Yard {
    Yard {
        name,
        lamps,
        shadows,
        moves,
    }
}

pub const YARDS: [Yard; 8] = [
    yard("walls8", 8, false, Moves::Nothing),
    yard("walls8shade", 8, true, Moves::Nothing),
    yard("walls8walk", 8, false, Moves::Figures),
    yard("walls8shadewalk", 8, true, Moves::Figures),
    yard("walls8pan", 8, false, Moves::Camera),
    yard("walls8shadepan", 8, true, Moves::Camera),
    yard("walls32", 32, false, Moves::Nothing),
    // As many of them have shadows as the quality lets: eight without `--quality`.
    yard("walls32shade", 32, true, Moves::Nothing),
];

/// A program with sprites alone, in the quality of `--quality`, and how many lights may have shadows.
fn start_flat(setup: &Setup, name: &'static str) -> Res<(Budget, Renderer, u32)> {
    let scene = Scene2d::new()?;
    let mut settings = setup.settings.settings();
    if let Some(quality) = setup.quality {
        scene.quality(quality, setup.adapter.limits(), &mut settings);
    }
    let shade = &setup.shade;
    let mut shadows = settings
        .get::<Shadow2dSettings>()
        .copied()
        .unwrap_or_default();
    shadows.field_size = shade.field.unwrap_or(shadows.field_size);
    shadows.rays = shade.rays.unwrap_or(shadows.rays);
    shadows.mask_pixels = shade.pixels.unwrap_or(shadows.mask_pixels);
    settings.set(shadows);
    let (mut budget, renderer) =
        Budget::start(name, &setup.adapter, settings, vec![Box::new(scene)])?;
    budget.each_pass = setup.passes;
    Ok((budget, renderer, shadows.max_lights))
}

impl Yard {
    pub fn measure(&self, setup: &Setup) -> Res<()> {
        let (mut budget, mut renderer, most) = start_flat(setup, self.name)?;
        let surface = renderer.add_offscreen_surface(&setup.surface())?;
        let target = RenderTarget::Surface(surface);
        let mut commands = renderer.commands();
        let figures = setup.objects.unwrap_or(200);
        let (view, camera, ids) =
            lit::yard(&mut commands, target, (self.lamps, figures), self.shadows)?;
        renderer.apply(commands)?;
        let pool = setup.pool()?;
        let mut input = FrameInput::fixed(0, 1.0 / 60.0);
        for frame in 0..Budget::total(&setup.adapter) {
            let mut commands: SceneCommands = renderer.commands();
            if self.moves == Moves::Camera {
                let t = frame as f64 * 0.02;
                let mut camera = camera;
                camera.position = DVec2::new(t.sin(), t.cos()) * 8.0;
                commands.update_camera_2d(view, camera);
            }
            if self.moves == Moves::Figures {
                for (i, (id, place)) in ids.iter().enumerate() {
                    let mut place = *place;
                    let t = frame as f64 * 0.05 + i as f64;
                    place.position += DVec2::new(t.cos(), t.sin());
                    commands.set_sprite_transform(*id, place);
                }
            }
            renderer.apply(commands)?;
            let report = budget.render(&mut renderer, &pool, &input)?;
            if !report.presented() || (frame > 8 && !report.warnings.is_empty()) {
                return Err(format!("{:?} {:?}", report.outcome, report.warnings).into());
            }
            let shadows = report.counters.shadows;
            let lights = if self.shadows {
                self.lamps.min(most)
            } else {
                0
            };
            let drawn = match self.moves {
                Moves::Nothing => shadows.drawn == u32::from(self.shadows && frame == 0),
                Moves::Figures => shadows.drawn == u32::from(self.shadows),
                // A new one when the view gets to the edge of the picture.
                Moves::Camera => shadows.drawn <= u32::from(self.shadows),
            };
            let still = self.moves == Moves::Nothing && frame > 0;
            let masks = if still { 0 } else { lights };
            let right = shadows.lights == lights && shadows.masks == masks && drawn;
            if !right {
                return Err(format!("{shadows:?} in frame {frame}").into());
            }
            input = input.next(1.0 / 60.0);
        }
        renderer.wait_idle()?;
        budget.print();
        setup.save(self.name, &mut renderer, surface)
    }
}

impl Mix {
    pub fn measure(&self, setup: &Setup) -> Res<()> {
        let (mut budget, mut renderer, _) = start_flat(setup, self.name)?;
        let surface = renderer.add_offscreen_surface(&setup.surface())?;
        let target = RenderTarget::Surface(surface);
        let mut commands = renderer.commands();
        let mut map = None;
        match self.what {
            What::Map { lamps, .. } => {
                let mut relief = None;
                if lamps > 0 {
                    lit::spread(&mut commands, lamps, 67.5);
                    relief = Some(commands.add_texture(lit::tile_relief()?));
                }
                let (camera, below) = kinds::large_map(&mut commands, target, 4096, relief)?;
                map = Some((camera, commands.spawn_camera_2d(camera), below));
            }
            What::Text { letters, outline } => {
                let letters = setup.objects.unwrap_or(letters);
                kinds::pages(&mut commands, target, letters, outline)?;
            }
            What::Shapes(count) => {
                kinds::many_shapes(&mut commands, target, setup.objects.unwrap_or(count))?;
            }
        }
        renderer.apply(commands)?;
        let pool = setup.pool()?;
        let mut input = FrameInput::fixed(0, 1.0 / 60.0);
        for frame in 0..Budget::total(&setup.adapter) {
            let mut commands: SceneCommands = renderer.commands();
            if let (
                What::Map {
                    scrolls, changes, ..
                },
                Some((mut camera, view, below)),
            ) = (self.what, map)
            {
                if scrolls {
                    let t = frame as f64;
                    camera.position = DVec2::new(t * 0.4 - 900.0, (t * 0.01).sin() * 200.0);
                    commands.update_camera_2d(view, camera);
                }
                for i in 0..changes {
                    let i = u64::from(i) + frame * 100;
                    let at = |n: u64| u32::try_from(i.wrapping_mul(n) >> 7 & 4095);
                    let region = TileRegion::one(at(2_654_435_761)?, at(1_640_531_527)?);
                    let tile = Tile::new(u16::try_from(i % 7)?);
                    commands.set_tiles(below, region, vec![tile]);
                }
            }
            renderer.apply(commands)?;
            let report = budget.render(&mut renderer, &pool, &input)?;
            if !report.presented() || (frame > 8 && !report.warnings.is_empty()) {
                return Err(format!("{:?} {:?}", report.outcome, report.warnings).into());
            }
            input = input.next(1.0 / 60.0);
        }
        renderer.wait_idle()?;
        budget.print();
        setup.save(self.name, &mut renderer, surface)
    }
}

impl Flat {
    pub fn measure(&self, setup: &Setup) -> Res<()> {
        let (mut budget, mut renderer, _) = start_flat(setup, self.name)?;
        let surface = renderer.add_offscreen_surface(&setup.surface())?;
        let target = RenderTarget::Surface(surface);
        let mut commands = renderer.commands();
        let count = setup.objects.unwrap_or(self.count);
        let crowd = sprites::crowd(&mut commands, target, count)?;
        let (mut ids, mut list) = (Vec::new(), Vec::new());
        let mut relief = None;
        if self.lamps > 0 {
            relief = Some(lit::crowd_relief(&mut commands)?);
            let columns = (f64::from(count) * 16.0 / 9.0).sqrt().ceil();
            lit::spread(&mut commands, self.lamps, columns * 9.0 / 16.0);
        }
        for (mut sprite, transform) in crowd {
            sprite.normal_map = relief;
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
            crate::budget::check(&report)?;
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
