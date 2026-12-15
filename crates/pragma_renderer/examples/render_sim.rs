//! The vertical slice of the editor slice R1, headless: the whole frame on the null backend.
//!
//! A small scene — a ground plane, a row of cubes, one of them ten thousand kilometres from the
//! origin with its camera (large-world rendering, DECISIONS.md #29), a textured material, a sun,
//! the sky, the infinite grid and debug shapes — is rendered for a number of frames with a moving
//! cube and camera, once on one worker and once on several. Every frame's capture hash
//! (architecture §15) must be the same on both runs; the null backend validates every shader,
//! pipeline and recorded command as a GPU would, and executes the clears and copies.
//!
//! Over it, the UI path of R2 (DECISIONS.md #35, #55): a translucent panel, a glyph-atlas page
//! filled by partial updates, a list clipped by a moving scissor rectangle and a batch clipped
//! off screen.
//!
//! And the editor slice R3 (DECISIONS.md #36, #57): a **render texture** with its own camera (a
//! viewport panel), shown by the UI path; the cubes carry stable object ids, one is
//! **outlined**, and every frame **picks** the viewport's centre, answered frames later.
//!
//! A window resize in the middle checks that a skipped frame is reported and the next one
//! presents. A window example lives in pragma.engine (`sandbox`); `ui_path` renders the same on
//! a real GPU and writes images.
//!
//! `cargo run -p pragma_renderer --example render_sim` (CI runs it).

// Scene setup arithmetic on small constants; the library code follows the lints.
#![allow(clippy::arithmetic_side_effects)]

use std::error::Error;
use std::process::ExitCode;

use pragma_renderer::core::{
    FrameInput, FrameOutcome, ImageData, ImageFormat, LargeTransform, LinearRgba, MaterialDesc,
    MeshData, RenderFeature, RenderTarget, RenderTextureDesc, Renderer, RendererDescriptor,
    SkipReason, SurfaceDesc, TextureId,
};
use pragma_renderer::d2::{
    UiCommands, UiFilter, UiFrame, UiRenderer, UiTexture, UiTextureDesc, UiTextureFormat,
    UiTextureId, UiVertex, ui_color,
};
use pragma_renderer::d3::{
    Background, Camera, DebugCommands, DebugLines, DirectionalLight, Grid, Light, MeshInstance,
    Outline, OutlineCommands, Scene3d, Scene3dCommands, SelectionOutline,
};
use pragma_renderer::pragma_math::{DVec3, Quat, Rect, Vec2, Vec3, scalar};
use pragma_renderer::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer::pragma_rhi::{Instance, InstanceDescriptor};

const FRAMES: u64 = 8;
const WIDTH: u32 = 320;
const HEIGHT: u32 = 180;
const DELTA: f32 = 1.0 / 60.0;
/// Ten thousand kilometres east: where `f32` world positions would jitter by metres.
const FAR: DVec3 = DVec3::new(1.0e7, 0.0, 0.0);

/// A unit cube with per-face normals and texture coordinates.
fn cube() -> Result<MeshData, Box<dyn Error>> {
    let mut positions = Vec::new();
    let mut normals = Vec::new();
    let mut uvs = Vec::new();
    let mut indices = Vec::new();
    for (normal, up) in [
        (Vec3::X, Vec3::Y),
        (Vec3::NEG_X, Vec3::Y),
        (Vec3::Y, Vec3::Z),
        (Vec3::NEG_Y, Vec3::Z),
        (Vec3::Z, Vec3::Y),
        (Vec3::NEG_Z, Vec3::Y),
    ] {
        let right = up.cross(normal);
        let base = u32::try_from(positions.len())?;
        for (u, v) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
            positions.push((normal + right * u + up * v) * 0.5);
            normals.push(normal);
            uvs.push(Vec2::new((u + 1.0) * 0.5, (1.0 - v) * 0.5));
        }
        indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    Ok(MeshData::new(positions, indices)?
        .with_normals(normals)?
        .with_uvs(uvs)?)
}

/// A square in the XZ plane facing +Y.
fn plane(size: f32) -> Result<MeshData, Box<dyn Error>> {
    let h = size * 0.5;
    let positions = vec![
        Vec3::new(-h, 0.0, h),
        Vec3::new(h, 0.0, h),
        Vec3::new(h, 0.0, -h),
        Vec3::new(-h, 0.0, -h),
    ];
    Ok(MeshData::new(positions, vec![0, 1, 2, 0, 2, 3])?)
}

/// An 8×8 checker texture.
fn checker() -> Result<ImageData, Box<dyn Error>> {
    let texels = (0..64u32)
        .flat_map(|i| {
            let light = ((i % 8) + (i / 8)) % 2 == 0;
            if light {
                [230, 230, 230, 255]
            } else {
                [60, 60, 70, 255]
            }
        })
        .collect();
    Ok(ImageData::new(ImageFormat::Rgba8UnormSrgb, 8, 8, texels)?)
}

/// Builds the renderer and the scene; returns the renderer and the per-frame state.
fn setup(instance: &Instance) -> Result<(Renderer, Moving), Box<dyn Error>> {
    let adapter = instance
        .adapters()
        .into_iter()
        .next()
        .ok_or("no null adapter")?;
    let features: Vec<Box<dyn RenderFeature>> = vec![
        Box::new(Scene3d::new()),
        Box::new(SelectionOutline::new()),
        Box::new(DebugLines::new()),
        Box::new(UiRenderer::new()),
    ];
    let mut renderer = Renderer::new(&adapter, &RendererDescriptor::default(), features)?;
    let window = renderer.add_surface(
        instance.create_null_surface(WIDTH, HEIGHT)?,
        &SurfaceDesc {
            width: WIDTH,
            height: HEIGHT,
            ..SurfaceDesc::default()
        },
    )?;

    let mut commands = renderer.commands();
    let cube = commands.add_mesh(cube()?);
    let ground = commands.add_mesh(plane(40.0)?);
    let texture = commands.add_texture(checker()?);
    let checkered = commands.add_material(MaterialDesc {
        base_color_texture: Some(texture),
        roughness: 0.8,
        ..MaterialDesc::default()
    });
    let red = commands.add_material(MaterialDesc::lit(LinearRgba::rgb(0.8, 0.1, 0.1)));
    let gold = commands.add_material(MaterialDesc {
        base_color: LinearRgba::rgb(1.0, 0.78, 0.34),
        metallic: 1.0,
        roughness: 0.3,
        ..MaterialDesc::default()
    });
    let _ = commands.spawn_mesh(MeshInstance::new(
        ground,
        checkered,
        LargeTransform::IDENTITY,
    ));
    for i in 0..5 {
        let x = f64::from(i) * 2.0 - 4.0;
        let material = if i % 2 == 0 { red } else { gold };
        let _ = commands.spawn_mesh(
            MeshInstance::new(
                cube,
                material,
                LargeTransform::from_translation(DVec3::new(x, 0.5, 0.0)),
            )
            .with_object(100 + u64::try_from(i)?),
        );
    }
    // A viewport panel: a render texture with its own camera looking down, with object ids,
    // and one cube outlined.
    let viewport = commands.add_render_texture(RenderTextureDesc::new(96, 64));
    let _ = commands.spawn_camera(Camera {
        position: DVec3::new(0.0, 12.0, 0.1),
        rotation: Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2),
        object_ids: true,
        ..Camera::new(RenderTarget::Texture(viewport))
    });
    commands.set_outline(0, Outline::new(vec![102], LinearRgba::rgb(1.0, 0.5, 0.0)));
    let spinner = commands.spawn_mesh(MeshInstance::new(
        cube,
        gold,
        LargeTransform::from_translation(DVec3::new(0.0, 2.0, 0.0)),
    ));
    // Far from the origin, seen by its own camera in a picture-in-picture viewport.
    let _ = commands.spawn_mesh(MeshInstance::new(
        cube,
        red,
        LargeTransform::from_translation(FAR),
    ));
    let _ = commands.spawn_light(Light::Directional(DirectionalLight::default()));
    let camera = commands.spawn_camera(Camera {
        position: DVec3::new(0.0, 4.0, 10.0),
        rotation: Quat::from_rotation_x(-0.35),
        ..Camera::new(RenderTarget::Surface(window))
    });
    let _picture_in_picture = commands.spawn_camera(Camera {
        position: FAR + DVec3::new(0.0, 0.0, 3.0),
        viewport: Some(pragma_renderer::pragma_math::Rect::from_min_size(
            Vec2::new(0.7, 0.05),
            Vec2::new(0.25, 0.25),
        )),
        background: Background::Color(LinearRgba::rgb(0.1, 0.1, 0.12)),
        order: 1,
        ..Camera::new(RenderTarget::Surface(window))
    });
    // The UI's glyph atlas: created empty, filled by partial updates (a 4×4 "glyph" per cell).
    let atlas = commands.create_ui_texture(
        UiTextureDesc::new(UiTextureFormat::Coverage, 64, 16).with_filter(UiFilter::Nearest),
        None,
    );
    for cell in 0..8 {
        commands.update_ui_texture(
            atlas,
            cell * 8,
            0,
            ImageData::new(ImageFormat::R8Unorm, 4, 4, vec![255; 16])?,
        );
    }
    renderer.apply(commands)?;
    Ok((
        renderer,
        Moving {
            window,
            spinner,
            camera,
            atlas,
            viewport,
        },
    ))
}

/// What changes every frame.
struct Moving {
    window: pragma_renderer::core::SurfaceId,
    spinner: pragma_renderer::d3::MeshInstanceId,
    camera: pragma_renderer::d3::CameraId,
    atlas: UiTextureId,
    viewport: TextureId,
}

/// The UI layer of a frame at time `t`: a panel, "text" from the atlas in a list clipped by a
/// scissor that moves, and a batch clipped off screen.
fn ui(moving: &Moving, t: f32) -> Result<UiFrame, Box<dyn Error>> {
    let quad = |rect: Rect, uv: Rect, color: [u8; 4]| {
        [
            (rect.min, uv.min),
            (
                Vec2::new(rect.max.x, rect.min.y),
                Vec2::new(uv.max.x, uv.min.y),
            ),
            (rect.max, uv.max),
            (
                Vec2::new(rect.min.x, rect.max.y),
                Vec2::new(uv.min.x, uv.max.y),
            ),
        ]
        .map(|(p, uv)| UiVertex::new(p, uv, color))
    };
    let indices = [0, 1, 2, 0, 2, 3];
    let full = Rect::from_min_max(Vec2::ZERO, Vec2::ONE);
    let mut frame =
        UiFrame::new(RenderTarget::Surface(moving.window)).with_layout_size(WIDTH, HEIGHT);
    let panel = Rect::from_min_size(Vec2::new(8.0 + t * 30.0, 8.0), Vec2::new(120.0, 80.0));
    let tint = ui_color(LinearRgba::new(0.05, 0.08, 0.2, 0.7));
    frame.push_mesh(UiTexture::White, None, &quad(panel, full, tint), &indices)?;
    let clip = Rect::from_min_size(
        panel.min + Vec2::splat(4.0),
        Vec2::new(112.0, 30.0 + t * 60.0),
    );
    let mut vertices = Vec::new();
    let mut list = Vec::new();
    for line in 0..8u32 {
        for glyph in 0..10u32 {
            let base = u32::try_from(vertices.len())?;
            let at = panel.min + Vec2::new(6.0 + glyph as f32 * 10.0, 6.0 + line as f32 * 10.0);
            let cell = (line + glyph) % 8;
            let uv = Rect::from_min_size(
                Vec2::new(cell as f32 / 8.0, 0.0),
                Vec2::new(4.0 / 64.0, 4.0 / 16.0),
            );
            vertices.extend(quad(
                Rect::from_min_size(at, Vec2::splat(8.0)),
                uv,
                ui_color(LinearRgba::WHITE),
            ));
            list.extend(indices.map(|i| base + i));
        }
    }
    frame.push_mesh(UiTexture::Page(moving.atlas), Some(clip), &vertices, &list)?;
    // The viewport panel's render texture, drawn as a texture asset.
    let image = Rect::from_min_size(Vec2::new(WIDTH as f32 - 104.0, 8.0), Vec2::new(96.0, 64.0));
    frame.push_mesh(
        UiTexture::Asset(moving.viewport),
        None,
        &quad(image, full, ui_color(LinearRgba::WHITE)),
        &indices,
    )?;
    let off_screen = Rect::from_min_size(Vec2::new(-40.0, 0.0), Vec2::splat(20.0));
    frame.push_mesh(
        UiTexture::White,
        Some(off_screen),
        &quad(panel, full, tint),
        &indices,
    )?;
    Ok(frame)
}

/// Renders `FRAMES` frames on `workers`; returns the per-frame capture hashes.
fn run(workers: usize) -> Result<Vec<u64>, Box<dyn Error>> {
    let instance = Instance::new(&InstanceDescriptor::null());
    let (mut renderer, moving) = setup(&instance)?;
    let pool = ThreadPool::new(PoolConfig::default().with_workers(workers))?;
    let mut hashes = Vec::new();
    let mut input = FrameInput::fixed(0, DELTA);
    for frame in 0..FRAMES {
        let t = input.time() as f32;
        let mut commands = renderer.commands();
        commands.set_mesh_transform(
            moving.spinner,
            LargeTransform::new(
                DVec3::new(0.0, 2.0, 0.0),
                Quat::from_rotation_y(t * 2.0),
                Vec3::ONE,
            ),
        );
        commands.update_camera(
            moving.camera,
            Camera {
                position: DVec3::new(f64::from(scalar::sin(t)) * 2.0, 4.0, 10.0),
                rotation: Quat::from_rotation_x(-0.35),
                ..Camera::new(RenderTarget::Surface(moving.window))
            },
        );
        commands.debug_grid(Grid::default());
        commands.debug_arrow(DVec3::ZERO, DVec3::new(0.0, 3.0, 0.0), LinearRgba::GREEN);
        commands.debug_sphere(DVec3::new(0.0, 2.0, 0.0), 0.9, LinearRgba::YELLOW);
        commands.debug_box(FAR, Vec3::splat(0.6), Quat::IDENTITY, LinearRgba::BLUE);
        commands.set_ui(ui(&moving, t)?);
        renderer.apply(commands)?;

        if frame == FRAMES / 2 {
            // The window is resized: the surface is configured again before the next acquire.
            renderer.resize_surface(moving.window, WIDTH * 2, HEIGHT * 2)?;
            if let Some(surface) = renderer.surface_mut(moving.window) {
                surface.set_null_size(WIDTH * 2, HEIGHT * 2)?;
            }
        }
        // The object at the viewport's centre: answered in a later frame's report.
        let _ = renderer.pick(RenderTarget::Texture(moving.viewport), 48, 32);
        let report = renderer.render(&pool, &input)?;
        match report.outcome {
            FrameOutcome::Presented => {}
            FrameOutcome::Skipped(SkipReason::Resized) => {}
            other => return Err(format!("frame {frame}: unexpected outcome {other:?}").into()),
        }
        if !report.warnings.is_empty() || !report.quarantined.is_empty() {
            return Err(format!(
                "frame {frame}: {:?} {:?}",
                report.warnings, report.quarantined
            )
            .into());
        }
        if workers == 1 {
            println!(
                "frame {frame}: {:?}, {} views, {} passes, {} draws, {} instances, {} triangles, {} debug lines, ui {}/{} batches drawn/culled, {} picks answered, capture {:016x}",
                report.outcome,
                report.counters.views,
                report.counters.passes,
                report.counters.draws,
                report.counters.instances,
                report.counters.triangles,
                report.counters.debug_lines,
                report.counters.ui_batches,
                report.counters.ui_culled_batches,
                report.picks.len(),
                report.capture_hash
            );
        }
        hashes.push(report.capture_hash);
        input = input.next(DELTA);
    }
    renderer.wait_idle()?;
    Ok(hashes)
}

fn main() -> ExitCode {
    // The editor slice's contract: identical captures on 1 and 4 workers.
    let workers = 4;
    let result = run(1).and_then(|one| Ok((one, run(workers)?)));
    match result {
        Ok((one, many)) if one == many => {
            println!("capture hashes of {FRAMES} frames: identical on 1 and {workers} workers");
            ExitCode::SUCCESS
        }
        Ok(_) => {
            eprintln!("render_sim: capture hashes DIFFER between 1 and {workers} workers");
            ExitCode::FAILURE
        }
        Err(err) => {
            eprintln!("render_sim: {err}");
            ExitCode::FAILURE
        }
    }
}
