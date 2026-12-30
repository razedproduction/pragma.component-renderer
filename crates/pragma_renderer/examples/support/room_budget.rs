//! What finer materials and places cost: the two rooms of [`rooms`] with nothing of it, with a picture in front of
//! a lamp, with reflection probes, and in the tier `High` with and without layers (DECISIONS.md #198 to #200).

use pragma_renderer::core::{FrameInput, RenderTarget};
use pragma_renderer::d3::{Camera, Exposure, PbrTier, ProbeRefresh, Projection, Scene3dCommands};

use crate::budget::Budget;
use crate::rooms::{self, Rooms};
use crate::{Res, Setup};

pub fn measure(setup: &Setup) -> Res<()> {
    let off = Rooms {
        shadows: setup.shadows.0,
        still: setup.shadows.1,
        ..Rooms::default()
    };
    let pattern = Rooms {
        pattern: true,
        ..off
    };
    let probes = Rooms {
        probes: Some(ProbeRefresh::Once),
        ..off
    };
    let catching = Rooms {
        probes: Some(ProbeRefresh::Every(0.0)),
        ..off
    };
    let layers = Rooms {
        layers: true,
        ..probes
    };
    // The views have the tier of `--tier`: a run is of one.
    let rounds: &[(&'static str, Rooms)] = if setup.tier == PbrTier::High {
        &[("rooms_high", probes), ("rooms_layers", layers)]
    } else {
        &[
            ("rooms_off", off),
            ("rooms_pattern", pattern),
            ("rooms_probes", probes),
            ("rooms_catching", catching),
        ]
    };
    for &(name, rooms) in rounds {
        round(setup, name, rooms)?;
    }
    Ok(())
}

fn round(setup: &Setup, name: &'static str, rooms: Rooms) -> Res<()> {
    let (mut budget, mut renderer) = setup.start(name)?;
    let surface = renderer.add_offscreen_surface(&setup.surface())?;
    let mut commands = renderer.commands();
    rooms::build(&mut commands, rooms)?;
    let (position, rotation, fov_y) = rooms::view();
    let _ = commands.spawn_camera(Camera {
        position,
        rotation,
        projection: Projection::Perspective { fov_y, near: 0.1 },
        exposure: if setup.develop.exposure {
            setup.exposure(0.0)
        } else {
            Exposure::Ev100(5.5)
        },
        ..setup.camera(RenderTarget::Surface(surface))
    });
    renderer.apply(commands)?;
    let pool = setup.pool()?;
    let mut input = FrameInput::fixed(0, 1.0 / 60.0);
    if rooms.probes == Some(ProbeRefresh::Once) {
        // What is measured are probes that are there.
        for _ in 0..400 {
            crate::budget::check(&renderer.render(&pool, &input)?)?;
            input = input.next(1.0 / 60.0);
        }
    }
    for frame in 0..Budget::total(&setup.adapter) {
        let report = budget.render(&mut renderer, &pool, &input)?;
        // The ring may grow in the first frames.
        if !report.presented() || (frame > 8 && !report.warnings.is_empty()) {
            return Err(format!("{:?} {:?}", report.outcome, report.warnings).into());
        }
        input = input.next(1.0 / 60.0);
    }
    renderer.wait_idle()?;
    budget.print();
    setup.save(name, &mut renderer, surface)
}
