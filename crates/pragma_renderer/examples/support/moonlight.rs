//! What a night sky costs: teapots by moonlight under a sky that fills half of the picture, with the air alone,
//! with stars, a Milky Way and the Moon, and with all of them moving in every frame.

use pragma_renderer::core::{
    FrameInput, LargeTransform, LinearRgba, MaterialDesc, MeshData, RenderTarget,
};
use pragma_renderer::d3::{
    Atmosphere, Background, Camera, DirectionalLight, Environment, Exposure, Heavens, Light,
    MeshInstance, MilkyWay, NightSky, Scene3dCommands, SkyPlace, SkyTime, generated_milky_way,
};
use pragma_renderer::pragma_math::{DVec3, Quat, Vec2};

use crate::budget::Budget;
use crate::{Res, Setup, models};

#[derive(Clone, Copy, PartialEq)]
enum Night {
    Off,
    Still,
    Moving,
}

pub fn measure(setup: &Setup) -> Res<()> {
    for (name, night) in [
        ("moonlight_off", Night::Off),
        ("moonlight_still", Night::Still),
        ("moonlight_moving", Night::Moving),
    ] {
        round(setup, name, night)?;
    }
    Ok(())
}

fn round(setup: &Setup, name: &'static str, night: Night) -> Res<()> {
    let (mut budget, mut renderer) = setup.start(name)?;
    let surface = renderer.add_offscreen_surface(&setup.surface())?;
    let mut commands = renderer.commands();
    let floor = commands.add_mesh(MeshData::plane(Vec2::splat(200.0))?);
    let teapot = commands.add_mesh(models::teapot(12)?);
    let grey = commands.add_material(MaterialDesc {
        base_color: LinearRgba::rgb(0.4, 0.4, 0.4),
        ..MaterialDesc::default()
    });
    let place = LargeTransform::from_translation(DVec3::ZERO);
    let _ = commands.spawn_mesh(setup.still(MeshInstance::new(floor, grey, place)));
    for i in 0..5u8 {
        let at = DVec3::new((f64::from(i) - 2.0) * 3.0, 0.0, -6.0);
        let place = LargeTransform::from_translation(at);
        let _ = commands.spawn_mesh(setup.still(MeshInstance::new(teapot, grey, place)));
    }
    let map = match night {
        Night::Off => None,
        _ => Some(MilkyWay::new(commands.add_texture(generated_milky_way(1)?))),
    };
    let sun = commands.spawn_light(Light::Directional(setup.sun()));
    let _ = commands.spawn_camera(Camera {
        position: DVec3::new(0.0, 1.7, 3.0),
        // The horizon in the middle.
        rotation: Quat::IDENTITY,
        background: Background::Sky,
        exposure: if setup.develop.exposure {
            setup.exposure(0.0)
        } else {
            Exposure::Ev100(-3.0)
        },
        ..setup.camera(RenderTarget::Surface(surface))
    });
    renderer.apply(commands)?;
    let pool = setup.pool()?;
    let mut input = FrameInput::fixed(0, 1.0 / 60.0);
    // The Moon is full and south, where the camera looks.
    let time = SkyTime::utc(2024, 6, 21, 23.5);
    let place = SkyPlace {
        north: std::f64::consts::PI,
        ..SkyPlace::new(47.0, 8.0)
    };
    for frame in 0..Budget::total(&setup.adapter) {
        if frame == 0 || night == Night::Moving {
            // As fast as over a night of a minute.
            let heavens = Heavens::at(place, time.after(frame as f64 * 9.0));
            let mut commands = renderer.commands();
            commands.update_light(
                sun,
                Light::Directional(DirectionalLight {
                    shadows: setup.sun().shadows,
                    ..heavens.sun()
                }),
            );
            commands.set_environment(Environment {
                atmosphere: Some(Atmosphere::default()),
                surroundings: setup.surroundings(),
                night: map.map(|map| NightSky {
                    milky_way: Some(map),
                    ..heavens.night()
                }),
                ..Environment::default()
            });
            renderer.apply(commands)?;
        }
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
