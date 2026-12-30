//! Instance groups against as many single objects, and with impostors against levels of detail.
// Measurements: small counts and placements.
#![allow(clippy::arithmetic_side_effects, clippy::cast_precision_loss)]

use std::error::Error;
use std::time::Instant;

use crate::Setup;
use crate::budget::{self, Budget};
use crate::field::{self, Field, Made};
use pragma_renderer::core::{FrameInput, RenderTarget};
use pragma_renderer::d3::{Background, Camera, Light, Scene3dCommands};
use pragma_renderer::pragma_math::{DVec3, Quat};

/// What is measured, with how much of it moves: one of so many parts.
type One = (&'static str, u32, Made, Option<usize>);

/// Fields whose far things are meshes with 64 triangles, or pictures; and those pictures taken again all the time.
const FAR: [(&str, u32, Far); 5] = [
    ("levels10k", 10_000, Far::Meshes),
    ("pictures10k", 10_000, Far::Pictures),
    ("levels100k", 100_000, Far::Meshes),
    ("pictures100k", 100_000, Far::Pictures),
    ("taking10k", 10_000, Far::Taking),
];

#[derive(Clone, Copy, PartialEq)]
enum Far {
    Meshes,
    Pictures,
    /// The material changes every 32 frames.
    Taking,
}

const ALL: [One; 12] = [
    ("group1k", 1_000, Made::Groups, None),
    ("single1k", 1_000, Made::Singles, None),
    ("group10k", 10_000, Made::Groups, None),
    ("single10k", 10_000, Made::Singles, None),
    ("group100k", 100_000, Made::Groups, None),
    ("single100k", 100_000, Made::Singles, None),
    ("hopgroup1k", 1_000, Made::Groups, Some(10)),
    ("hopsingle1k", 1_000, Made::Singles, Some(10)),
    ("hopgroup10k", 10_000, Made::Groups, Some(10)),
    ("hopsingle10k", 10_000, Made::Singles, Some(10)),
    ("hopgroup100", 100_000, Made::Groups, Some(10)),
    ("hopsingle100", 100_000, Made::Singles, Some(10)),
];

pub fn measure(setup: &Setup) -> Result<(), Box<dyn Error>> {
    for one in ALL {
        scene(setup, one, Far::Meshes)?;
    }
    Ok(())
}

pub fn measure_far(setup: &Setup) -> Result<(), Box<dyn Error>> {
    for (name, count, far) in FAR {
        scene(setup, (name, count, Made::Groups, None), far)?;
    }
    Ok(())
}

fn scene(setup: &Setup, (name, count, made, moving): One, far: Far) -> Result<(), Box<dyn Error>> {
    let (mut measured, mut renderer) = setup.start(name)?;
    let surface = renderer.add_offscreen_surface(&setup.surface())?;
    let mut commands = renderer.commands();
    let mut field = Field::plant(&mut commands, count, made, false, far != Far::Meshes)?;
    let _ = commands.spawn_light(Light::Directional(setup.sun()));
    // Out of the middle of the field over the heads, and around.
    let camera = |frame: u64| Camera {
        position: DVec3::new(
            0.0,
            6.0,
            -0.5 * f64::from(field::width(count)) - frame as f64 * 0.05,
        ),
        rotation: Quat::from_rotation_y(frame as f32 * 0.02) * Quat::from_rotation_x(-0.15),
        background: Background::Sky,
        draw_distance: Some(field::width(100_000)),
        ..setup.camera(RenderTarget::Surface(surface))
    };
    let view = commands.spawn_camera(camera(0));
    let pool = setup.pool()?;
    let mut input = FrameInput::fixed(0, 1.0 / 60.0);
    let start = Instant::now();
    renderer.apply(commands)?;
    budget::check(&renderer.render(&pool, &input)?)?;
    println!(
        "{name:12} the first frame took {:.1} ms",
        start.elapsed().as_secs_f64() * 1e3
    );
    // Until the pictures are there and the meshes have faded out.
    let mut still = 0;
    while far != Far::Meshes && still < 24 {
        input = input.next(1.0 / 60.0);
        let report = renderer.render(&pool, &input)?;
        budget::check(&report)?;
        still += u32::from(report.counters.impostors.waiting == 0);
    }
    let mut taken = (0u32, 0);
    for frame in 0..Budget::total(&setup.adapter) {
        input = input.next(1.0 / 60.0);
        let mut commands = renderer.commands();
        commands.update_camera(view, camera(frame));
        if let Some(parts) = moving {
            field.hop(&mut commands, parts, frame as f32 / 60.0)?;
        }
        if far == Far::Taking && frame % 32 == 0 {
            field.polish(&mut commands, 0.4 + (frame % 5) as f32 * 0.02);
        }
        renderer.apply(commands)?;
        let report = measured.render(&mut renderer, &pool, &input)?;
        let of = report.counters.impostors;
        taken = (taken.0 + of.pictures, taken.1 + u32::from(of.pictures > 0));
        // The ring may grow in the first frames.
        if !report.presented() || (frame > 8 && !report.warnings.is_empty()) {
            return Err(format!("{:?} {:?}", report.outcome, report.warnings).into());
        }
    }
    if far != Far::Meshes {
        let bytes = renderer.render(&pool, &input.next(1.0 / 60.0))?;
        println!(
            "{name:12} {} pictures were taken in {} frames; {:.1} MB",
            taken.0,
            taken.1,
            bytes.counters.impostors.bytes as f64 / 1e6
        );
    }
    renderer.wait_idle()?;
    measured.print();
    setup.save(name, &mut renderer, surface)
}
