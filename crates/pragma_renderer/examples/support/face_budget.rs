//! What morph targets cost: the same faces without weights, with weights that stay, and with new ones each frame.
// Measurements: small counts and placements.
#![allow(clippy::arithmetic_side_effects, clippy::cast_precision_loss)]

use std::error::Error;

use crate::Setup;
use crate::budget::Budget;
use crate::faces::{self, Faces};
use pragma_renderer::core::{FrameInput, RenderTarget};
use pragma_renderer::d3::{Camera, Light, Scene3dCommands};

#[derive(Clone, Copy, PartialEq)]
enum Shapes {
    None,
    Still,
    Moving,
}

const ALL: [(&str, u32, Shapes); 5] = [
    ("faces18plain", 18, Shapes::None),
    ("faces18still", 18, Shapes::Still),
    ("faces18", 18, Shapes::Moving),
    ("faces180plain", 180, Shapes::None),
    ("faces180", 180, Shapes::Moving),
];

pub fn measure(setup: &Setup) -> Result<(), Box<dyn Error>> {
    for one in ALL {
        scene(setup, one)?;
    }
    Ok(())
}

fn scene(
    setup: &Setup,
    (name, count, shapes): (&'static str, u32, Shapes),
) -> Result<(), Box<dyn Error>> {
    let (mut budget, mut renderer) = setup.start(name)?;
    let surface = renderer.add_offscreen_surface(&setup.surface())?;
    let mut commands = renderer.commands();
    let faces = Faces::new(&mut commands, count)?;
    if shapes == Shapes::None {
        faces.plain(&mut commands)?;
    }
    let _ = commands.spawn_light(Light::Directional(setup.sun()));
    let place = faces::camera(RenderTarget::Surface(surface));
    let _ = commands.spawn_camera(Camera {
        position: place.position,
        rotation: place.rotation,
        background: place.background,
        ..setup.camera(place.target)
    });
    let pool = setup.pool()?;
    let mut input = FrameInput::fixed(0, 1.0 / 60.0);
    renderer.apply(commands)?;
    let mut vertices = 0;
    for frame in 0..Budget::total(&setup.adapter) {
        let mut commands = renderer.commands();
        if shapes == Shapes::Moving {
            faces.pose(&mut commands, frame as f32 / 60.0)?;
        }
        renderer.apply(commands)?;
        let report = budget.render(&mut renderer, &pool, &input)?;
        // The ring may grow in the first frames.
        if !report.presented() || (frame > 8 && !report.warnings.is_empty()) {
            return Err(format!("{:?} {:?}", report.outcome, report.warnings).into());
        }
        vertices = report.counters.morphed_vertices;
        input = input.next(1.0 / 60.0);
    }
    renderer.wait_idle()?;
    budget.print();
    println!("{name:12} {vertices} vertices are written in a frame");
    setup.save(name, &mut renderer, surface)
}
