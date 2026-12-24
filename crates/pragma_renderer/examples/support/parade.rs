//! Thousands of detailed models from near to far, for levels of detail (DECISIONS.md #31).
// Measurements: small counts and placements.
#![allow(clippy::arithmetic_side_effects, clippy::cast_precision_loss)]

use std::error::Error;

use crate::budget::Budget;
use crate::{Setup, models};
use pragma_renderer::core::{
    FrameInput, LargeTransform, LinearRgba, MaterialDesc, MeshData, RenderTarget,
};
use pragma_renderer::d3::{
    Background, Camera, DirectionalLight, Light, MeshInstance, Scene3dCommands,
};
use pragma_renderer::pragma_math::{DVec3, Quat, Vec2, Vec3};

type Res<T> = Result<T, Box<dyn Error>>;

const COLUMNS: u32 = 60;

/// The mesh of a model with its levels from fine to coarse.
fn with_levels(levels: Vec<MeshData>) -> Res<MeshData> {
    let mut levels = levels.into_iter();
    levels.next().ok_or_else(|| "no levels".into())
}

pub fn measure(setup: &Setup) -> Res<()> {
    let (mut budget, mut renderer) = setup.start("parade")?;
    let surface = renderer.add_offscreen_surface(&setup.surface())?;
    let mut commands = renderer.commands();
    // Each with its height above the ground.
    let models = [
        (
            commands.add_mesh(with_levels(models::teapot_levels()?)?),
            0.0,
        ),
        (
            commands.add_mesh(with_levels(models::suzanne_levels()?)?),
            0.98,
        ),
    ];
    let materials: Vec<_> = (0..6u8)
        .map(|i| {
            let part = |n: u8| 0.15 + f32::from(i * n % 7) * 0.12;
            commands.add_material(MaterialDesc {
                base_color: LinearRgba::rgb(part(1), part(2), part(4)),
                metallic: f32::from(i % 2),
                roughness: 0.4,
                ..MaterialDesc::default()
            })
        })
        .collect();
    let ground = commands.add_mesh(MeshData::plane(Vec2::splat(2_000.0))?);
    let earth = commands.add_material(MaterialDesc::lit(LinearRgba::rgb(0.3, 0.28, 0.22)));
    let _ = commands.spawn_mesh(MeshInstance::new(ground, earth, LargeTransform::IDENTITY));
    for i in 0..setup.objects.unwrap_or(6_000) {
        let (row, column) = (i / COLUMNS, i % COLUMNS);
        // A row is as wide as the view there, so that most of them are in it.
        let away = 3.0 + f64::from(row) * 7.0;
        let side = (f64::from(column) + 0.5) / f64::from(COLUMNS) - 0.5;
        let model = models.get((i % 7 % 2) as usize).ok_or("no model")?;
        let size = 0.5 + f64::from(i % 5) * 0.1 + away * 0.002;
        let place = LargeTransform::new(
            DVec3::new(side * (away * 1.6 + 60.0), model.1 * size, -away),
            Quat::from_rotation_y(i as f32 * 0.7),
            Vec3::splat(size as f32),
        );
        let material = materials.get(i as usize / 3 % 6).ok_or("no material")?;
        let object = MeshInstance::new(model.0, *material, place).with_object(u64::from(i) + 1);
        let _ = commands.spawn_mesh(object);
    }
    let _ = commands.spawn_light(Light::Directional(DirectionalLight::default()));
    let camera = |frame: u64| Camera {
        position: DVec3::new(0.0, 6.0, 8.0 - frame as f64 * 0.1),
        rotation: Quat::from_rotation_x(-0.12),
        background: Background::Sky,
        ..Camera::new(RenderTarget::Surface(surface))
    };
    let view = commands.spawn_camera(camera(0));
    renderer.apply(commands)?;
    let pool = setup.pool()?;
    let mut input = FrameInput::fixed(0, 1.0 / 60.0);
    for frame in 0..Budget::total(&setup.adapter) {
        let mut commands = renderer.commands();
        commands.update_camera(view, camera(frame));
        renderer.apply(commands)?;
        let report = budget.render(&mut renderer, &pool, &input)?;
        // The ring may grow in the first frames.
        if !report.presented() || (frame > 8 && !report.warnings.is_empty()) {
            return Err(format!("{:?} {:?}", report.outcome, report.warnings).into());
        }
        input = input.next(1.0 / 60.0);
    }
    renderer.wait_idle()?;
    budget.print();
    setup.save("parade", &mut renderer, surface)
}
