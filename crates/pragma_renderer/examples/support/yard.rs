//! Where better shadows and mirrors show (docs/speed.md): a smooth and a rough teapot, Suzanne and a smooth ball among
//! posts, sticks and stones, by the Sun or by one lamp near them. Goes away with the experiments.

use pragma_renderer::core::{
    FrameInput, LargeTransform, LinearRgba, MaterialDesc, MeshData, RenderTarget,
};
use pragma_renderer::d3::{
    Background, Camera, Environment, Light, MeshInstance, PointLight, ReflectionProbe,
    Scene3dCommands, Sky,
};
use pragma_renderer::pragma_math::{DVec3, Quat, Vec3};

use crate::budget::Budget;
use crate::{Res, Setup, models};

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Sun,
    Mirrors,
    Lamp,
}

pub fn measure(setup: &Setup, name: &'static str, kind: Kind) -> Res<()> {
    let sunny = kind != Kind::Lamp;
    let (mut budget, mut renderer) = setup.start(name)?;
    let surface = renderer.add_offscreen_surface(&setup.surface())?;
    let mut commands = renderer.commands();
    let mut material = |color: [f32; 3], metallic, roughness| {
        commands.add_material(MaterialDesc {
            base_color: LinearRgba::rgb(color[0], color[1], color[2]),
            metallic,
            roughness,
            ..MaterialDesc::default()
        })
    };
    let ground = material([0.42, 0.4, 0.36], 0.0, 0.9);
    let steel = material([0.75, 0.76, 0.78], 1.0, 0.05);
    let clay = material([0.6, 0.25, 0.15], 0.0, 0.6);
    let wood = material([0.35, 0.22, 0.12], 0.0, 0.8);
    let skin = material([0.5, 0.42, 0.2], 0.0, 0.5);
    let mut mesh = |data: MeshData| commands.add_mesh(data);
    let floor = mesh(MeshData::cuboid(Vec3::new(60.0, 0.2, 60.0))?);
    let teapot = mesh(models::teapot(16)?);
    let suzanne = mesh(models::suzanne()?);
    let ball = mesh(MeshData::sphere(0.6, 64, 32)?);
    let post = mesh(MeshData::cuboid(Vec3::new(0.16, 7.0, 0.16))?);
    let stick = mesh(MeshData::cuboid(Vec3::new(0.02, 0.3, 0.02))?);
    let stone = mesh(MeshData::sphere(0.06, 12, 8)?);
    let mut put = |mesh, material, at: [f64; 3], turn: f32, size: f32| {
        let place = LargeTransform::new(
            DVec3::new(at[0], at[1], at[2]),
            Quat::from_rotation_y(turn),
            Vec3::splat(size),
        );
        let _ = commands.spawn_mesh(setup.still(MeshInstance::new(mesh, material, place)));
    };
    put(floor, ground, [0.0, -0.1, 0.0], 0.0, 1.0);
    put(teapot, steel, [-1.7, 0.0, 0.0], 0.5, 0.6);
    put(teapot, clay, [2.6, 0.0, -2.4], 2.4, 0.5);
    put(suzanne, skin, [0.6, 0.62, 0.3], 0.3, 0.6);
    put(ball, steel, [2.3, 0.6, 0.6], 0.0, 1.0);
    for i in 0..7u8 {
        let x = f64::from(i) * 1.3 - 4.2;
        put(post, wood, [x, 3.5, -4.5 + f64::from(i % 2)], 0.2, 1.0);
        put(post, wood, [x + 2.0, 3.5, 5.0], 0.2, 1.0);
    }
    for i in 0..60u8 {
        let (row, column) = (f64::from(i / 12), f64::from(i % 12));
        let at = [column * 0.6 - 3.6 + row * 0.13, 0.0, row * 0.5 + 1.0];
        if i % 2 == 0 {
            put(stick, wood, [at[0], 0.15, at[2]], f32::from(i), 1.0);
        } else {
            put(stone, clay, [at[0], 0.05, at[2]], 0.0, 1.0);
        }
    }
    if sunny {
        let _ = commands.spawn_light(Light::Directional(setup.sun()));
    } else {
        let gray = |nits| LinearRgba::rgb(nits, nits, nits);
        commands.set_environment(Environment {
            sky: Sky {
                zenith: gray(0.6),
                horizon: gray(0.9),
                ground: gray(0.2),
            },
            ..Environment::default()
        });
        let _ = commands.spawn_light(Light::Point(PointLight {
            position: DVec3::new(0.4, 2.4, 2.2),
            color: LinearRgba::rgb(1.0, 0.85, 0.65),
            lumens: 3_000.0,
            shadows: setup.lamp_shadows(),
            ..PointLight::default()
        }));
    }
    if kind == Kind::Mirrors {
        let _ = commands.spawn_probe(ReflectionProbe {
            position: DVec3::new(0.3, 1.6, 0.3),
            half_extents: Vec3::new(5.0, 1.65, 5.0),
            parallax: false,
            ..ReflectionProbe::default()
        });
    }
    let _ = commands.spawn_camera(Camera {
        position: DVec3::new(0.0, 1.7, 5.2),
        rotation: Quat::from_rotation_x(-0.24),
        background: Background::Sky,
        exposure: setup.exposure(if sunny { 14.0 } else { 5.0 }),
        ..setup.camera(RenderTarget::Surface(surface))
    });
    renderer.apply(commands)?;
    let pool = setup.pool()?;
    let mut input = FrameInput::fixed(0, 1.0 / 60.0);
    for _ in 0..Budget::total(&setup.adapter) {
        let _ = budget.render(&mut renderer, &pool, &input)?;
        input = input.next(1.0 / 60.0);
    }
    renderer.wait_idle()?;
    budget.print();
    setup.save(name, &mut renderer, surface)
}
