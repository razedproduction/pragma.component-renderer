//! Reference measurements to compare providers and versions on one machine: a scene of many
//! small batches, and the creation of renderers and pipelines. `views_pick --budget` measures its
//! own scene in the same way and prints the same lines.
//!
//! ```text
//! cargo run --release -p pragma_renderer --example frame_budget -- --adapter any
//! cargo run --release -p pragma_renderer --example frame_budget --features wgpu -- --adapter any --provider wgpu
//! ```
//!
//! The scene: 40 meshes times 50 materials, each pair a batch of its own with two objects, on a
//! 1280 by 720 offscreen surface. `--batches N` takes fewer or more materials.
// Measurements: small counts and placements.
#![allow(clippy::arithmetic_side_effects, clippy::cast_precision_loss)]

#[path = "support/adapter.rs"]
mod adapter;
#[path = "support/budget.rs"]
mod budget;
#[path = "support/pipelines.rs"]
mod pipelines;

use std::error::Error;
use std::process::ExitCode;

use adapter::Choice;
use budget::Budget;
use pragma_renderer::core::{
    FrameInput, LargeTransform, LinearRgba, MaterialDesc, MeshData, RenderTarget, SurfaceDesc,
};
use pragma_renderer::d3::{
    Camera, DirectionalLight, Light, MeshInstance, Scene3d, Scene3dCommands,
};
use pragma_renderer::pragma_math::{DVec3, Quat, Vec3};
use pragma_renderer::pragma_rhi::Adapter;
use pragma_renderer::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};

type Res<T> = Result<T, Box<dyn Error>>;

const MESHES: u32 = 40;

fn batches(adapter: &Adapter, batches: u32) -> Res<()> {
    let (mut budget, mut renderer) =
        Budget::start("batches", adapter, vec![Box::new(Scene3d::new())])?;
    let surface = renderer.add_offscreen_surface(&SurfaceDesc {
        width: 1280,
        height: 720,
        ..SurfaceDesc::default()
    })?;
    let mut commands = renderer.commands();
    let mut meshes = Vec::new();
    for i in 0..MESHES {
        let size = 0.3 + i as f32 * 0.005;
        meshes.push(commands.add_mesh(if i % 2 == 0 {
            MeshData::cuboid(Vec3::new(size, size, 0.4))?
        } else {
            MeshData::sphere(size * 0.6, 12, 8)?
        }));
    }
    let materials: Vec<_> = (0..batches.div_ceil(MESHES))
        .map(|i| {
            let part = |n: u32| (i * n % 17) as f32 / 17.0;
            commands.add_material(MaterialDesc {
                base_color: LinearRgba::rgb(part(3), part(5), part(7)),
                roughness: 0.3 + part(11) * 0.6,
                ..MaterialDesc::default()
            })
        })
        .collect();
    let mut place = 0u32;
    for _ in 0..2 {
        for material in &materials {
            for mesh in &meshes {
                // All of them in view, in layers of 80 by 25.
                let (x, y, z) = (place % 80, place / 80 % 25, place / 2000);
                let at = DVec3::new(
                    f64::from(x) * 0.55 - 21.7,
                    f64::from(y) * 0.55 - 6.6,
                    -f64::from(z),
                );
                let at = LargeTransform::from_translation(at);
                let _ = commands.spawn_mesh(MeshInstance::new(*mesh, *material, at));
                place += 1;
            }
        }
    }
    let _ = commands.spawn_light(Light::Directional(DirectionalLight::default()));
    let camera = |angle: f32| Camera {
        position: DVec3::new(0.0, 0.0, 24.0),
        rotation: Quat::from_rotation_y(angle),
        ..Camera::new(RenderTarget::Surface(surface))
    };
    let view = commands.spawn_camera(camera(0.0));
    renderer.apply(commands)?;
    let pool = ThreadPool::new(PoolConfig::default().with_workers(4))?;
    let mut input = FrameInput::fixed(0, 1.0 / 60.0);
    for frame in 0..Budget::total(adapter) {
        let mut commands = renderer.commands();
        commands.update_camera(view, camera((frame % 60) as f32 * 0.0005));
        renderer.apply(commands)?;
        let report = budget.render(&mut renderer, &pool, &input)?;
        if !report.presented() || !report.warnings.is_empty() {
            return Err(format!("{:?} {:?}", report.outcome, report.warnings).into());
        }
        input = input.next(1.0 / 60.0);
    }
    renderer.wait_idle()?;
    budget.print();
    Ok(())
}

fn run() -> Res<()> {
    let (mut gpu, mut count) = (Choice::new("null"), 2000);
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if gpu.accept(&arg, &mut args)? {
            continue;
        }
        match arg.as_str() {
            "--batches" => count = args.next().ok_or("--batches needs a number")?.parse()?,
            other => return Err(format!("unknown argument `{other}`").into()),
        }
    }
    let (_instance, adapter) = gpu.open()?;
    println!("{}", gpu.describe(&adapter));
    pipelines::measure(&adapter)?;
    batches(&adapter, count)
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("frame_budget: {error}");
            ExitCode::FAILURE
        }
    }
}
