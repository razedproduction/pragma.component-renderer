//! What the maps of materials cost where they fill the picture: teapots and Suzannes close by, a wall
//! behind them and the ground.

use pragma_renderer::core::{
    FrameInput, LargeTransform, LinearRgba, MaterialDesc, MeshData, RenderTarget, TextureSampler,
};
use pragma_renderer::d3::{
    Background, Camera, DirectionalLight, Light, MeshInstance, PointLight, Scene3dCommands,
};
use pragma_renderer::pragma_math::{DVec3, Quat, Vec2, Vec3};

use crate::budget::Budget;
use crate::{Res, Setup, models, surfaces};

/// Which maps the materials have. The base color is a texture in all cases.
#[derive(Clone, Copy, PartialEq)]
pub enum Maps {
    None,
    Normal,
    All,
}

impl Maps {
    pub fn named(name: &str) -> Option<Self> {
        Some(match name {
            "none" => Self::None,
            "normal" => Self::Normal,
            "all" => Self::All,
            _ => return None,
        })
    }
}

fn square(size: f32, repeat: f32) -> Res<MeshData> {
    let corners = [(-0.5, -0.5), (0.5, -0.5), (0.5, 0.5), (-0.5, 0.5)];
    Ok(MeshData::new(
        corners
            .map(|(x, y)| Vec3::new(x * size, y * size, 0.0))
            .into(),
        vec![0, 1, 2, 0, 2, 3],
    )?
    .with_normals(vec![Vec3::Z; 4])?
    .with_uvs(
        corners
            .map(|(x, y)| Vec2::new(x * repeat, -y * repeat))
            .into(),
    )?)
}

pub fn measure(setup: &Setup) -> Res<()> {
    let (mut budget, mut renderer) = setup.start("relief")?;
    let surface = renderer.add_offscreen_surface(&setup.surface())?;
    let mut commands = renderer.commands();
    let materials = [
        surfaces::bricks(&mut commands)?,
        surfaces::brushed(&mut commands)?,
        surfaces::cloth(&mut commands)?,
    ]
    .map(|surface| {
        let all = MaterialDesc {
            sampler: TextureSampler {
                anisotropy: 8,
                ..TextureSampler::default()
            },
            ..surface.material()
        };
        commands.add_material(match setup.maps {
            Maps::All => all,
            Maps::Normal => MaterialDesc {
                metallic_roughness_texture: None,
                occlusion_texture: None,
                metallic: 0.0,
                roughness: 0.6,
                ..all
            },
            Maps::None => MaterialDesc {
                normal_texture: None,
                metallic_roughness_texture: None,
                occlusion_texture: None,
                metallic: 0.0,
                roughness: 0.6,
                ..all
            },
        })
    });
    let [wall, teapot, suzanne] = [square(40.0, 10.0)?, models::teapot(12)?, models::suzanne()?]
        .map(|mesh| {
            if setup.tangents {
                surfaces::with_tangents(mesh)
            } else {
                Ok(mesh)
            }
        });
    let [wall, teapot, suzanne] = [wall?, teapot?, suzanne?].map(|mesh| commands.add_mesh(mesh));
    let [bricks, brushed, cloth] = materials;
    let turns = [
        (Quat::IDENTITY, DVec3::new(0.0, 0.0, -4.0)),
        (
            Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2),
            DVec3::ZERO,
        ),
    ];
    for (turn, at) in turns {
        let place = LargeTransform::new(at, turn, Vec3::ONE);
        let _ = commands.spawn_mesh(setup.still(MeshInstance::new(wall, bricks, place)));
    }
    for i in 0..15u8 {
        let (row, column) = (f64::from(i / 5), f64::from(i % 5) - 2.0);
        let (mesh, lift) = if i % 2 == 0 {
            (teapot, 0.0)
        } else {
            (suzanne, 0.6)
        };
        let at = DVec3::new(column * 2.8, lift + row * 1.9, -1.5 - row * 0.7);
        let place = LargeTransform::new(
            at,
            Quat::from_rotation_y(f32::from(i) * 0.9),
            Vec3::splat(0.6),
        );
        let material = match i % 3 {
            0 => brushed,
            1 => cloth,
            _ => bricks,
        };
        let _ = commands.spawn_mesh(setup.still(MeshInstance::new(mesh, material, place)));
    }
    let sun = DirectionalLight {
        illuminance: 800.0,
        ..setup.sun()
    };
    let sun_id = commands.spawn_light(Light::Directional(sun));
    for i in 0..if setup.lights { 8u8 } else { 0 } {
        let (row, column) = (f64::from(i / 4), f64::from(i % 4) - 1.5);
        let _ = commands.spawn_light(Light::Point(PointLight {
            position: DVec3::new(column * 3.4, 1.0 + row * 3.0, 0.6),
            color: LinearRgba::rgb(1.0, 0.8 - f32::from(i) * 0.05, 0.6),
            lumens: 4_000.0,
            shadows: setup.lamp_shadows(),
            ..PointLight::default()
        }));
    }
    let _ = commands.spawn_camera(Camera {
        position: DVec3::new(0.0, 2.6, 5.5),
        background: Background::Sky,
        exposure: setup.exposure(7.0),
        ..setup.camera(RenderTarget::Surface(surface))
    });
    renderer.apply(commands)?;
    let pool = setup.pool()?;
    let mut input = FrameInput::fixed(0, 1.0 / 60.0);
    for frame in 0..Budget::total(&setup.adapter) {
        if setup.air.1 {
            // As fast as over a day of 24 minutes.
            let turn = Quat::from_rotation_z(frame as f32 * 7.3e-5);
            let mut commands = renderer.commands();
            commands.update_light(
                sun_id,
                Light::Directional(DirectionalLight {
                    direction: turn * sun.direction,
                    ..sun
                }),
            );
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
    setup.save("relief", &mut renderer, surface)
}
