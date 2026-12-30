//! Every pass of the renderer on its own, as raw images for a comparison between two builds,
//! two adapters, or a build and the expected pictures (roadmap S8a).
//!
//! Each scene isolates one pass or shader variant: the lit pass over the four vertex layouts with
//! and without object ids and lamps, the clusters of the lamps, the sky, the diagnostic views, the object-id view, outlines, debug
//! lines, the grid, the output pass over split viewports, the eight UI fragment entries on an
//! sRGB and a plain target. The `models` scenes show well-known models: the Utah teapot and
//! Suzanne in several materials on a textured floor that runs into the distance, by day and among
//! lamps at night, and these again with every tone curve and with fog; the `quality` scenes in every quality tier, with
//! several samples and at other resolutions; the `lod` scenes show them at every level of detail, the finest on the left; the `maps` scenes
//! show them in bricks, brushed metal and cloth, near and far and in every diagnostic view; the `reference` scenes a color
//! chart and four places with the light of `docs/light-reference.md`; the `sprites` scenes order, blending, turned and scaled
//! sprites, the edges of an atlas, several cameras and pixel-perfect pictures with 2D alone, and sprites in and over a
//! scene with the models. For a 3D scene
//! both the HDR scene color (before exposure) and the displayed surface are written; object ids are
//! read back through [`Renderer::pick`].
//!
//! ```text
//! cargo run --release -p pragma_renderer --example pass_images -- --adapter lavapipe --out target/passes/new
//! python tools/compare_passes.py target/passes/reference target/passes/new
//! ```
//!
//! `--adapter any` takes the first GPU. `--minimum-limits` creates the devices with the least that the
//! renderer accepts: the pictures have to be the same. `--size WIDTHxHEIGHT` is for the scenes with
//! models; `--only TEXT` draws the scenes whose names contain it, `--skip TEXT` the others. Files are raw texels named
//! `<scene>.<width>x<height>.<format>`; `picks.txt` holds the pick answers,
//! `sprite_picks.txt` those of the sprite scenes, `kind_picks.txt` those of tile maps, 9-slices, text and shapes,
//! `lit_picks.txt` those of the scenes with light on them.
// An example: small integer arithmetic, fixed arrays and pixel loops.
#![allow(
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    clippy::cast_possible_truncation,
    clippy::too_many_lines
)]

#[path = "support/adapter.rs"]
mod adapter;
#[path = "support/faces.rs"]
mod faces;
#[path = "support/field.rs"]
mod field;
#[path = "support/kinds.rs"]
mod kinds;
#[path = "support/lit.rs"]
mod lit;
#[path = "support/models/mod.rs"]
mod models;
#[path = "support/reference.rs"]
mod reference;
#[path = "support/rooms.rs"]
mod rooms;
#[path = "support/sprites.rs"]
mod sprites;
#[path = "support/surfaces.rs"]
mod surfaces;
#[path = "support/surround.rs"]
mod surround;

use std::collections::BTreeSet;
use std::error::Error;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, Mutex};

use adapter::Choice;
use faces::Faces;
use field::{Field, Made};
use pragma_renderer::core::FrameInput;
use pragma_renderer::core::{
    AlphaMode, AntiAliasing, AutoExposure, Criticality, DeviceRequirements, ImageData, ImageFormat,
    InitContext, LargeTransform, LinearRgba, MaterialDesc, MaterialLayers, MeshData, MeshLod,
    PrepareContext, QualityLevel, RenderError, RenderFeature, RenderGraphBuilder, RenderResolution,
    RenderSettings, RenderTarget, RenderWarning, Renderer, RendererDescriptor, SceneCommands,
    Screenshot, SpatialFrame, SurfaceDesc, SurfaceId, Tonemapping, ViewDesc, ViewIndex,
};
use pragma_renderer::d2::{
    PixelFit, Scene2d, UiCommands, UiFilter, UiFrame, UiRenderer, UiTexture, UiTextureDesc,
    UiTextureFormat, UiVertex,
};
use pragma_renderer::d3::{
    AmbientOcclusion, AmbientOcclusionSettings, Atmosphere, Background, Camera, DebugCommands,
    DebugDraw, DebugLines, DebugShape, DebugView, DirectionalLight, Environment, Exposure, Fog,
    Grid, Light, LodSettings, MeshInstance, MeshInstanceId, MilkyWay, Moon, NightSky, Outline,
    OutlineCommands, PbrSettings, PbrTier, PhysicalCamera, PointLight, ProbeRefresh, Projection,
    QualityMode, QualityStates, Scene3d, Scene3dCommands, SelectionOutline, ShadowSettings, Sky,
    SpotLight, Surroundings, SurroundingsImage, generated_milky_way,
};
use pragma_renderer::post::{BloomSettings, Develop, LocalExposureSettings, Smooth, Upscale};
use pragma_renderer::pragma_math::{Affine3, DQuat, DVec3, Quat, Rect, Vec2, Vec3};
use pragma_renderer::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer::pragma_rhi::pragma_core::tasks::{AsyncConfig, Executor};
use pragma_renderer::pragma_rhi::{
    Adapter, BindGroupDescriptor, BindGroupEntry, BindGroupLayoutDescriptor, BindGroupLayoutEntry,
    BindingResource, BindingType, BufferBinding, BufferBindingType, BufferDescriptor, BufferUsages,
    Color, ColorTargetState, CommandEncoder, Extent3d, FilterMode, FragmentState, IndexFormat,
    Limits, MultisampleState, PipelineLayoutDescriptor, PrimitiveState, RenderPassColorAttachment,
    RenderPassDescriptor, RenderPipelineDescriptor, SamplerBindingType, SamplerDescriptor,
    ShaderStages, TexelCopyBufferLayout, TexelCopyTextureInfo, TextureDescriptor, TextureFormat,
    TextureSampleType, TextureUsages, TextureViewDescriptor, TextureViewDimension,
    VertexBufferLayout, VertexState, VertexStepMode,
};
use reference::Place;

type Res<T> = Result<T, Box<dyn Error>>;

const SIZE: (u32, u32) = (320, 240);
/// The tone curves with the names their pictures have.
const CURVES: [(&str, Tonemapping); 4] = [
    ("none", Tonemapping::None),
    ("reinhard", Tonemapping::Reinhard),
    ("aces", Tonemapping::Aces),
    ("agx", Tonemapping::AgX),
];
/// The models: large enough to look at. `--size` sets another one.
const LARGE: (u32, u32) = (960, 540);

/// Which vertex layouts a scene draws with.
#[derive(Clone, Copy, PartialEq)]
struct Layout {
    wide: bool,
    skinned: bool,
}

const LAYOUTS: [(&str, Layout); 4] = [
    (
        "compact",
        Layout {
            wide: false,
            skinned: false,
        },
    ),
    (
        "wide",
        Layout {
            wide: true,
            skinned: false,
        },
    ),
    (
        "skin",
        Layout {
            wide: false,
            skinned: true,
        },
    ),
    (
        "skin_wide",
        Layout {
            wide: true,
            skinned: true,
        },
    ),
];

/// A pseudo-random byte sequence (an LCG): the same on every build.
fn noise(count: usize, seed: u32) -> Vec<u8> {
    let mut state = seed;
    (0..count)
        .map(|_| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 24) as u8
        })
        .collect()
}

fn features() -> Vec<Box<dyn RenderFeature>> {
    vec![
        Box::new(Scene3d::new()),
        Box::new(SelectionOutline::new()),
        Box::new(DebugLines::new()),
        Box::new(UiRenderer::new()),
    ]
}

/// The mesh with the vertex layout of the scene: two joints blended along y.
fn mesh(data: MeshData, layout: Layout) -> Res<MeshData> {
    let data = if layout.wide {
        data.with_tolerances(0.0, 0.0)
    } else {
        data
    };
    if !layout.skinned {
        return Ok(data);
    }
    let (min, max) = data.bounds();
    let weights = data
        .positions()
        .iter()
        .map(|p| {
            let t = ((p.y - min.y) / (max.y - min.y).max(1e-3)).clamp(0.0, 1.0);
            [1.0 - t, t, 0.0, 0.0]
        })
        .collect::<Vec<_>>();
    let joints = vec![[0u16, 1, 0, 0]; weights.len()];
    Ok(data.with_skin(joints, weights)?)
}

/// Cubes, spheres and a textured slab with different materials and object ids.
fn objects(commands: &mut SceneCommands, layout: Layout) -> Res<()> {
    let cube = commands.add_mesh(mesh(MeshData::cube(1.2)?, layout)?);
    let sphere = commands.add_mesh(mesh(MeshData::sphere(0.8, 32, 16)?, layout)?);
    let slab = commands.add_mesh(mesh(MeshData::cuboid(Vec3::new(9.0, 0.3, 7.0))?, layout)?);
    let mut texels = noise(32 * 32 * 4, 7);
    for t in texels.as_chunks_mut::<4>().0 {
        t[3] = 255;
    }
    let texture =
        commands.add_texture(ImageData::new(ImageFormat::Rgba8UnormSrgb, 32, 32, texels)?);
    let mut material = |base: LinearRgba, metallic, roughness, emissive, unlit, textured| {
        commands.add_material(MaterialDesc {
            base_color: base,
            metallic,
            roughness,
            emissive,
            unlit,
            base_color_texture: if textured { Some(texture) } else { None },
            ..MaterialDesc::default()
        })
    };
    let black = LinearRgba::BLACK;
    let materials = [
        material(
            LinearRgba::rgb(0.8, 0.1, 0.1),
            0.0,
            0.5,
            black,
            false,
            false,
        ),
        material(
            LinearRgba::rgb(0.95, 0.7, 0.2),
            1.0,
            0.25,
            black,
            false,
            false,
        ),
        material(
            LinearRgba::rgb(0.2, 0.5, 0.9),
            0.3,
            0.0,
            LinearRgba::rgb(900.0, 100.0, 4000.0),
            false,
            false,
        ),
        material(LinearRgba::rgb(0.3, 0.9, 0.4), 0.0, 1.0, black, true, true),
        material(LinearRgba::WHITE, 0.1, 0.8, black, false, true),
    ];
    let mut spawn =
        |mesh, material: usize, at: [f64; 3], angle: f32, scale: Vec3, object: u64| -> Res<()> {
            let id = commands.spawn_mesh(
                MeshInstance::new(
                    mesh,
                    materials[material],
                    LargeTransform::new(DVec3::from_array(at), Quat::from_rotation_y(angle), scale),
                )
                .with_object(object),
            );
            if layout.skinned {
                let bend = Affine3::from_rotation_translation(
                    Quat::from_rotation_z(0.35),
                    Vec3::new(0.12, 0.08, -0.1),
                );
                commands.set_joint_palette(id, &[Affine3::IDENTITY, bend])?;
            }
            Ok(())
        };
    spawn(slab, 4, [0.0, -0.9, 0.0], 0.2, Vec3::ONE, 0)?;
    spawn(cube, 0, [-2.2, 0.1, 0.4], 0.5, Vec3::ONE, 11)?;
    spawn(sphere, 1, [-0.6, 0.2, 0.9], 0.0, Vec3::ONE, 12)?;
    spawn(
        sphere,
        2,
        [1.1, 0.4, 0.2],
        1.0,
        Vec3::new(1.0, 1.5, 0.7),
        13,
    )?;
    spawn(cube, 3, [2.6, 0.2, -0.6], 0.9, Vec3::new(0.8, 1.3, 1.0), 14)?;
    // A second instance of one batch, behind the others: overlap for the overdraw view.
    spawn(cube, 0, [0.4, 0.5, -1.8], -0.4, Vec3::splat(1.4), 15)?;
    let _ = commands.spawn_light(Light::Directional(DirectionalLight::default()));
    Ok(())
}

/// Lamps as bright as daylight around the [`objects`], some on a frame that is turned.
fn lamps(commands: &mut SceneCommands) {
    let turn = DQuat::from_rotation_y(0.7);
    let frame = commands.add_spatial_frame(SpatialFrame::new(DVec3::new(0.5, 0.0, 0.3), turn));
    for i in 0..24u8 {
        let angle = f64::from(i) * 0.9;
        let away = 0.6 + f64::from(i) * 0.16;
        let position = DVec3::new(
            angle.cos() * away,
            0.2 + f64::from(i % 4) * 0.4,
            angle.sin() * away,
        );
        let part = |n: u8| 0.2 + f32::from(i / n % 3) * 0.4;
        let color = LinearRgba::rgb(part(1), part(3), part(9));
        let frame = i.is_multiple_of(3).then_some(frame);
        let _ = commands.spawn_light(if i.is_multiple_of(2) {
            Light::Point(PointLight {
                position,
                color,
                frame,
                lumens: 1.5e5,
                range: 1.5,
                ..PointLight::default()
            })
        } else {
            Light::Spot(SpotLight {
                position,
                direction: Vec3::new(0.4, -1.0, part(3) - 0.6),
                color,
                frame,
                lumens: 4.0e5,
                range: 4.0,
                inner_angle: 0.3,
                outer_angle: 0.3 + part(9) * 0.5,
                ..SpotLight::default()
            })
        });
    }
}

/// Teapots and Suzannes in rough, metal and textured materials, one behind the other, on a
/// checkered floor whose far end needs the smallest mips.
fn famous(commands: &mut SceneCommands) -> Res<()> {
    let (teapot, suzanne) = (models::teapot(12)?, models::suzanne()?);
    models::check("teapot", &teapot)?;
    models::check("suzanne", &suzanne)?;
    let teapot = commands.add_mesh(teapot);
    let suzanne = commands.add_mesh(suzanne);
    // 400 by 400 with the texture repeated every 4.
    let corners = [(-1.0, 1.0), (1.0, 1.0), (1.0, -1.0), (-1.0, -1.0)];
    let floor = MeshData::new(
        corners
            .map(|(x, z)| Vec3::new(x * 200.0, 0.0, z * 200.0))
            .into(),
        vec![0, 1, 2, 0, 2, 3],
    )?
    .with_normals(vec![Vec3::Y; 4])?
    .with_uvs(corners.map(|(x, z)| Vec2::new(x * 50.0, z * 50.0)).into())?;
    let floor = commands.add_mesh(floor);
    let mut checker = |side: usize, dark: [u8; 3], light: [u8; 3]| -> Res<_> {
        let grain = noise(256 * 256, 5);
        let texels = (0..256 * 256)
            .flat_map(|i| {
                let odd = (i % 256 / side + i / 256 / side) % 2 == 1;
                let [r, g, b] = if odd { dark } else { light };
                let grain = grain[i] / 8;
                [r - grain, g - grain, b - grain, 255]
            })
            .collect();
        let image = ImageData::new(ImageFormat::Rgba8UnormSrgb, 256, 256, texels)?;
        Ok(commands.add_texture(image))
    };
    let tiles = checker(64, [70, 80, 95], [205, 200, 190])?;
    let squares = checker(32, [170, 60, 40], [235, 225, 200])?;
    let mut material = |rgb: [f32; 3], metallic, roughness, base_color_texture| {
        commands.add_material(MaterialDesc {
            base_color: LinearRgba::rgb(rgb[0], rgb[1], rgb[2]),
            metallic,
            roughness,
            base_color_texture,
            ..MaterialDesc::default()
        })
    };
    let ground = material([1.0; 3], 0.0, 0.9, Some(tiles));
    let rough = material([0.55, 0.6, 0.5], 0.0, 0.85, None);
    let glazed = material([0.1, 0.25, 0.6], 0.0, 0.2, None);
    let metal = material([0.95, 0.65, 0.3], 1.0, 0.3, None);
    let textured = material([1.0; 3], 0.0, 0.5, Some(squares));
    let mut spawn = |mesh, material, at: [f64; 3], turn: f32, scale: f32, object| {
        let place = LargeTransform::new(
            DVec3::from_array(at),
            Quat::from_rotation_y(turn),
            Vec3::splat(scale),
        );
        let _ = commands.spawn_mesh(MeshInstance::new(mesh, material, place).with_object(object));
    };
    spawn(floor, ground, [0.0; 3], 0.0, 1.0, 0);
    spawn(teapot, metal, [-3.6, 0.0, 0.6], -0.5, 1.0, 21);
    spawn(suzanne, rough, [0.1, 1.0, 1.6], 0.25, 1.05, 22);
    spawn(teapot, textured, [3.7, 0.0, 0.2], 0.6, 1.0, 23);
    // Behind them, partly covered.
    spawn(suzanne, metal, [-1.6, 1.9, -3.4], 0.5, 2.0, 24);
    spawn(teapot, glazed, [2.0, 0.0, -4.6], 2.6, 1.2, 25);
    spawn(suzanne, textured, [7.2, 1.0, -5.0], -0.5, 1.1, 26);
    spawn(teapot, rough, [-9.0, 0.0, -9.0], 0.0, 1.0, 27);
    Ok(())
}

/// Lamps in several colors with their bulbs among the [`famous`] models, and spot lights from above.
fn famous_night(commands: &mut SceneCommands) -> Res<()> {
    lit_night(commands, None)
}

/// As [`famous_night`], with shadows from every light but for the bulbs.
fn lit_night(commands: &mut SceneCommands, shadows: Option<f32>) -> Res<()> {
    let bulb = commands.add_mesh(MeshData::sphere(0.06, 16, 12)?);
    for (at, [r, g, b], lumens) in [
        ([-1.7, 1.3, 2.4], [1.0, 0.6, 0.25], 1_500.0),
        ([1.9, 0.7, 2.2], [0.3, 0.55, 1.0], 1_200.0),
        ([0.4, 3.4, -1.6], [1.0, 0.85, 0.7], 3_000.0),
        ([5.6, 1.8, -2.6], [1.0, 0.25, 0.2], 1_500.0),
        ([-6.2, 1.2, -4.4], [0.3, 1.0, 0.4], 2_000.0),
        ([-9.5, 2.8, -6.8], [1.0, 0.6, 0.25], 2_000.0),
        ([3.6, 2.8, -9.0], [0.8, 0.4, 1.0], 3_000.0),
    ] {
        let position = DVec3::from_array(at);
        let color = LinearRgba::rgb(r, g, b);
        let _ = commands.spawn_light(Light::Point(PointLight {
            position,
            color,
            lumens,
            shadows,
            ..PointLight::default()
        }));
        let glow = commands.add_material(MaterialDesc {
            base_color: LinearRgba::rgb(0.0, 0.0, 0.0),
            emissive: LinearRgba::rgb(r * 400.0, g * 400.0, b * 400.0),
            ..MaterialDesc::default()
        });
        let place = LargeTransform::new(position, Quat::IDENTITY, Vec3::ONE);
        let _ = commands.spawn_mesh(MeshInstance {
            cast_shadows: false,
            ..MeshInstance::new(bulb, glow, place)
        });
    }
    for (at, to) in [
        ([-6.0, 5.0, 3.5], [-3.6, 0.6, 0.6]),
        ([6.0, 5.0, 3.0], [3.7, 0.6, 0.2]),
    ] {
        let _ = commands.spawn_light(Light::Spot(SpotLight {
            position: DVec3::from_array(at),
            direction: Vec3::from_array(to) - DVec3::from_array(at).as_vec3(),
            lumens: 9_000.0,
            inner_angle: 0.25,
            outer_angle: 0.35,
            shadows,
            ..SpotLight::default()
        }));
    }
    // The Moon and a dark sky.
    let _ = commands.spawn_light(Light::Directional(DirectionalLight {
        illuminance: 0.3,
        shadows: shadows.is_some(),
        ..DirectionalLight::default()
    }));
    commands.set_environment(night_sky());
    Ok(())
}

fn night_sky() -> Environment {
    let gray = |nits| LinearRgba::rgb(nits, nits, nits * 1.5);
    Environment {
        sky: Sky {
            zenith: gray(0.1),
            horizon: gray(0.3),
            ground: gray(0.1),
        },
        ..Environment::default()
    }
}

/// Every level of detail of the teapot and of Suzanne side by side, from the finest on the left.
/// With `fade`, the height of the picture, each object can change to the next level instead, when it
/// gets the place that is returned.
fn levels(
    commands: &mut SceneCommands,
    target: RenderTarget,
    fade: Option<u32>,
) -> Res<Vec<(MeshInstanceId, LargeTransform)>> {
    let clay = commands.add_material(MaterialDesc {
        base_color: LinearRgba::rgb(0.55, 0.6, 0.5),
        roughness: 0.6,
        ..MaterialDesc::default()
    });
    let brass = commands.add_material(MaterialDesc {
        base_color: LinearRgba::rgb(0.95, 0.65, 0.3),
        metallic: 1.0,
        roughness: 0.3,
        ..MaterialDesc::default()
    });
    let ground = commands.add_mesh(MeshData::plane(Vec2::splat(60.0))?);
    let _ = commands.spawn_mesh(MeshInstance::new(ground, clay, LargeTransform::IDENTITY));
    let mut places = Vec::new();
    for (row, (name, levels)) in [
        ("teapot", models::teapot_levels()?),
        ("suzanne", models::suzanne_levels()?),
    ]
    .into_iter()
    .enumerate()
    {
        let mut coarser = levels.clone().into_iter().skip(1);
        for (i, mut level) in levels.into_iter().enumerate() {
            models::check(name, &level)?;
            let (x, y, z, material) = if row == 0 {
                (i as f64 * 7.4 - 7.4, 0.0, 1.0, brass)
            } else {
                (i as f64 * 5.0 - 7.5, 4.6, -2.0, clay)
            };
            let mut place = LargeTransform::new(
                DVec3::new(x, y, z),
                Quat::from_rotation_y(-0.4 * (1 - row) as f32),
                Vec3::splat(1.0 + row as f32 * 0.6),
            );
            let object = (row * 10 + i + 31) as u64;
            if let Some(height) = fade {
                let Some(next) = coarser.next() else {
                    continue;
                };
                let (lo, hi) = level.bounds();
                let centre = place.transform_point3(((lo + hi) * 0.5).as_dvec3());
                let camera = levels_camera(target);
                let focal = camera.projection.matrix(1.0).y_axis.y * height as f32;
                let size = (hi - lo).length() * 0.5 * place.scale.x * focal
                    / centre.distance(camera.position) as f32;
                level = level.with_lods(vec![MeshLod::new(next).below(size * 1.1)])?;
            }
            let last = place;
            if fade.is_some() {
                place.scale *= 1.3;
            }
            let mesh = commands.add_mesh(level);
            let instance = MeshInstance::new(mesh, material, place).with_object(object);
            places.push((commands.spawn_mesh(instance), last));
        }
    }
    Ok(places)
}

/// Teapots and Suzannes further and further away, with their levels of detail.
fn far(commands: &mut SceneCommands) -> Res<()> {
    let mut spawn = |mesh, color, x, y: f64, first: f64, objects| {
        let mesh = commands.add_mesh(mesh);
        let material = commands.add_material(MaterialDesc::lit(color));
        for i in 0..14 {
            let away = first * 1.3f64.powi(i);
            let place = LargeTransform::new(
                DVec3::new(x * (away + 6.0), y, -away),
                Quat::from_rotation_y(0.5 * (x as f32).signum()),
                Vec3::ONE,
            );
            let object = objects + u64::from(i.unsigned_abs());
            let _ =
                commands.spawn_mesh(MeshInstance::new(mesh, material, place).with_object(object));
        }
    };
    let brown = LinearRgba::rgb(0.6, 0.35, 0.2);
    let gray = LinearRgba::rgb(0.5, 0.55, 0.6);
    let teapot = models::with_levels(models::teapot_levels()?)?;
    let suzanne = models::with_levels(models::suzanne_levels()?)?;
    spawn(teapot, brown, -0.35, 0.0, 2.0, 1);
    spawn(suzanne, gray, 0.35, 0.98, 2.0, 21);
    let ground = MeshData::plane(Vec2::splat(400.0))?;
    spawn(ground, LinearRgba::rgb(0.3, 0.32, 0.28), 0.0, 0.0, 0.0, 41);
    Ok(())
}

fn levels_camera(target: RenderTarget) -> Camera {
    Camera {
        position: DVec3::new(0.0, 4.2, 14.0),
        rotation: Quat::from_rotation_x(-0.1),
        background: Background::Sky,
        tonemapping: Tonemapping::None,
        ..Camera::new(target)
    }
}

/// The models in bricks, brushed metal and cloth on a floor of bricks that runs into the distance. With
/// `tangents` those of the vertices, else those of the pixels.
fn mapped(commands: &mut SceneCommands, tangents: bool) -> Res<()> {
    let prepare = |levels: Vec<MeshData>| {
        let with = |mesh| {
            if tangents {
                surfaces::with_tangents(mesh)
            } else {
                Ok(mesh)
            }
        };
        models::with_levels(levels.into_iter().map(with).collect::<Res<_>>()?)
    };
    let teapot = commands.add_mesh(prepare(models::teapot_levels()?)?);
    let suzanne = commands.add_mesh(prepare(models::suzanne_levels()?)?);
    let corners = [(-1.0, 1.0), (1.0, 1.0), (1.0, -1.0), (-1.0, -1.0)];
    let floor = MeshData::new(
        corners
            .map(|(x, z)| Vec3::new(x * 200.0, 0.0, z * 200.0))
            .into(),
        vec![0, 1, 2, 0, 2, 3],
    )?
    .with_normals(vec![Vec3::Y; 4])?
    .with_uvs(corners.map(|(x, z)| Vec2::new(x * 100.0, z * 100.0)).into())?;
    let floor = commands.add_mesh(prepare(vec![floor])?);
    let bricks = surfaces::bricks(commands)?.material();
    let brushed = surfaces::brushed(commands)?.material();
    let cloth = surfaces::cloth(commands)?.material();
    // One map alone, and mortar that glows.
    let bumps = MaterialDesc {
        base_color: LinearRgba::rgb(0.05, 0.3, 0.12),
        normal_texture: cloth.normal_texture,
        normal_scale: 0.6,
        roughness: 0.25,
        ..MaterialDesc::default()
    };
    let glowing = MaterialDesc {
        emissive: LinearRgba::rgb(30.0, 9.0, 2.0),
        emissive_texture: brushed.normal_texture,
        ..bricks
    };
    let [bricks, brushed, cloth, bumps, glowing] =
        [bricks, brushed, cloth, bumps, glowing].map(|desc| commands.add_material(desc));
    let mut spawn = |mesh, material, at: [f64; 3], turn: f32, scale: f32, object| {
        let place = LargeTransform::new(
            DVec3::from_array(at),
            Quat::from_rotation_y(turn),
            Vec3::splat(scale),
        );
        let _ = commands.spawn_mesh(MeshInstance::new(mesh, material, place).with_object(object));
    };
    spawn(floor, bricks, [0.0; 3], 0.0, 1.0, 0);
    spawn(teapot, brushed, [-3.6, 0.0, 0.6], -0.5, 1.0, 21);
    spawn(suzanne, cloth, [0.1, 1.0, 1.6], 0.25, 1.05, 22);
    spawn(teapot, bricks, [3.7, 0.0, 0.2], 0.6, 1.0, 23);
    spawn(suzanne, brushed, [-1.6, 1.9, -3.4], 0.5, 2.0, 24);
    spawn(teapot, cloth, [2.0, 0.0, -4.6], 2.6, 1.2, 25);
    spawn(suzanne, bumps, [7.2, 1.0, -5.0], -0.5, 1.1, 26);
    spawn(teapot, glowing, [-9.0, 0.0, -9.0], 0.0, 1.0, 27);
    // The same to the horizon, for the small mips.
    for i in 0..24u8 {
        let (row, column) = (f64::from(i / 6), f64::from(i % 6));
        let at = [(column - 2.5) * (9.0 + row * 4.0), 0.0, -18.0 * (row + 1.0)];
        let material = [brushed, bricks, cloth][usize::from(i) % 3];
        let (mesh, lift) = if i % 2 == 0 {
            (teapot, 0.0)
        } else {
            (suzanne, 1.0)
        };
        let at = [at[0], lift, at[2]];
        spawn(mesh, material, at, f32::from(i), 1.0, 30 + u64::from(i));
    }
    Ok(())
}

fn famous_camera(target: RenderTarget) -> Camera {
    Camera {
        position: DVec3::new(0.4, 3.4, 9.5),
        rotation: Quat::from_rotation_x(-0.2),
        background: Background::Sky,
        tonemapping: Tonemapping::None,
        ..Camera::new(target)
    }
}

fn camera(target: RenderTarget) -> Camera {
    Camera {
        position: DVec3::new(0.3, 2.4, 6.4),
        rotation: Quat::from_rotation_x(-0.32),
        background: Background::Color(LinearRgba::rgb(0.05, 0.06, 0.09)),
        tonemapping: Tonemapping::None,
        ..Camera::new(target)
    }
}

/// What was said that changes no picture, each once for a scene.
static NOTED: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

/// Whether a warning says only that something takes longer, as where other programs have the memory for a cache. It is
/// printed, and [`main`] says how many there were.
fn keeps_the_picture(name: &str, warning: &RenderWarning) -> bool {
    let RenderWarning::ContentSkipped { kind, error, .. } = warning else {
        return false;
    };
    // As `FrameReport::is_out_of_memory` has it.
    if !kind.ends_with("cache") {
        return false;
    }
    let text = format!("{name}: no {kind}");
    if NOTED
        .lock()
        .is_ok_and(|mut noted| noted.insert(text.clone()))
    {
        println!("{text}: {error}");
    }
    true
}

/// Where the images go.
struct Output<'a> {
    gpu: &'a Choice,
    dir: &'a Path,
    picks: String,
    /// In scenes with sprites.
    sprite_picks: String,
    /// And of the kinds beside them.
    kind_picks: String,
    /// And of all of them in light.
    lit_picks: String,
    limits: Option<Limits>,
    size: (u32, u32),
    /// Only scenes with this in their names.
    only: Option<&'a str>,
    /// Not those with this.
    skip: Option<&'a str>,
    /// The scene is shown in the middle of a cross-fade of a second, which begins with the changes
    /// of each frame, and the time stands still.
    fade: bool,
    /// What the scenes are drawn in, if not in the default mode.
    quality: Option<(PbrTier, AntiAliasing, RenderResolution)>,
    /// If not the default ones.
    shadows: Option<ShadowSettings>,
    /// With the feature for it.
    occlusion: Option<AmbientOcclusionSettings>,
    /// The same.
    develop: Option<(BloomSettings, LocalExposureSettings)>,
    /// The scene has reflection probes: frames until they are ready.
    probes: bool,
    /// It has impostors: frames until their pictures are taken.
    pictures: bool,
}

impl Output<'_> {
    fn save(&self, name: &str, (w, h): (u32, u32), format: &str, bytes: &[u8]) -> Res<()> {
        std::fs::write(self.dir.join(format!("{name}.{w}x{h}.{format}")), bytes)?;
        Ok(())
    }
}

/// Renders one scene to an offscreen surface and writes its surface and HDR image.
fn scene(
    adapter: &Adapter,
    pool: &ThreadPool,
    out: &mut Output<'_>,
    name: &str,
    pick: bool,
    setup: impl FnOnce(&mut SceneCommands, RenderTarget) -> Res<()>,
    each: impl Fn(&mut SceneCommands),
) -> Res<()> {
    let shown = Shown {
        name,
        pick,
        flat: None,
    };
    shown_scene(adapter, pool, out, &shown, setup, each)
}

/// How a scene is drawn and what is kept of it.
struct Shown<'a> {
    name: &'a str,
    pick: bool,
    /// With sprites: `Some(true)` without the 3D features.
    flat: Option<bool>,
}

fn shown_scene(
    adapter: &Adapter,
    pool: &ThreadPool,
    out: &mut Output<'_>,
    &Shown { name, pick, flat }: &Shown<'_>,
    setup: impl FnOnce(&mut SceneCommands, RenderTarget) -> Res<()>,
    each: impl Fn(&mut SceneCommands),
) -> Res<()> {
    let named = |part: Option<&str>| part.is_some_and(|part| name.contains(part));
    if (out.only.is_some() && !named(out.only)) || named(out.skip) {
        return Ok(());
    }
    let desc = RendererDescriptor {
        required_limits: out.limits,
        ..RendererDescriptor::default()
    };
    // Pipelines of other modes are made while frames are drawn.
    let executor = Executor::new(pool, AsyncConfig::default())?;
    let mut features = match out.quality {
        Some(_) => {
            let mut features = features();
            features[0] = Box::new(Scene3d::new().with_executor(&executor));
            if flat.is_some() {
                features.insert(1, Box::new(Scene2d::new()?));
            }
            features.push(Box::new(Upscale::new()));
            features
        }
        None => match flat {
            None => features(),
            Some(true) => {
                let scene: Box<dyn RenderFeature> = Box::new(Scene2d::new()?);
                vec![scene, Box::new(UiRenderer::new())]
            }
            Some(false) => {
                let mut features = features();
                features.insert(1, Box::new(Scene2d::new()?));
                features
            }
        },
    };
    if out.occlusion.is_some() {
        features.insert(1, Box::new(AmbientOcclusion::new()));
    }
    if out.develop.is_some() {
        features.push(Box::new(Develop::new()));
    }
    let mut renderer = Renderer::new(adapter, &desc, features)?;
    // The renderer names settings that nothing in it reads: 2D alone gets none of 3D.
    let solid = flat != Some(true) || out.quality.is_some();
    let mut settings = if solid {
        out.gpu.settings()
    } else {
        RenderSettings::default()
    };
    if let Some((bloom, local)) = out.develop {
        settings.set(bloom);
        settings.set(local);
    }
    if out.fade
        && let Some(lod) = settings.get::<LodSettings>().copied()
    {
        settings.set(LodSettings { fade: 1.0, ..lod });
    }
    if let Some((tier, samples, resolution)) = out.quality {
        settings.set(PbrSettings {
            tier,
            ..PbrSettings::default()
        });
        settings.set(samples);
        settings.set(resolution);
    }
    if let Some(shadows) = out.shadows.filter(|_| solid) {
        settings.set(shadows);
    }
    if let Some(occlusion) = out.occlusion {
        settings.set(occlusion);
    }
    if out.probes {
        settings.set(rooms::settings());
    }
    renderer.apply_settings(settings)?;
    let size = out.size;
    let surface = renderer.add_offscreen_surface(&SurfaceDesc {
        width: size.0,
        height: size.1,
        ..SurfaceDesc::default()
    })?;
    let target = RenderTarget::Surface(surface);
    let mut commands = renderer.commands();
    setup(&mut commands, target)?;
    renderer.apply(commands)?;
    let mut input = FrameInput::fixed(0, 1.0 / 60.0);
    let mut delta = 1.0 / 60.0;
    if out.fade {
        renderer.render(pool, &input)?;
        let mut commands = renderer.commands();
        each(&mut commands);
        renderer.apply(commands)?;
        input = input.next(delta);
        renderer.render(pool, &input)?;
        input = input.next(0.5);
        delta = 0.0;
    }
    if let Some((tier, samples, resolution)) = out.quality {
        let start = std::time::Instant::now();
        loop {
            renderer.render(pool, &input)?;
            let states = renderer.frame_data::<QualityStates>();
            let settled = states.is_some_and(|states| {
                states.modes().iter().all(|state| state.waiting == 0)
                    && states.cameras().all(|(_, drawn)| {
                        let full = resolution == RenderResolution::Native;
                        drawn.mode == QualityMode::new(tier, samples)
                            && (drawn.scene_size == size) == full
                    })
            });
            if settled {
                break;
            }
            if start.elapsed().as_secs() > 60 {
                return Err(format!("{name}: {states:?}").into());
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }
    // Until every probe has seen the rooms and faded in.
    if out.probes {
        for _ in 0..60 {
            renderer.render(pool, &input)?;
            input = input.next(0.05);
        }
    }
    // Until the pictures of what is far away are taken, and the meshes have faded out.
    let (mut still, begun) = (0, std::time::Instant::now());
    while out.pictures && still < 12 {
        let report = renderer.render(pool, &input)?;
        // A failure is reported in the frame that has it.
        let failed = report.warnings.iter().any(|warning| {
            use RenderWarning::{ContentSkipped, PipelineFailed};
            matches!(warning, ContentSkipped { .. } | PipelineFailed { .. })
                && !keeps_the_picture(name, warning)
        });
        if failed || begun.elapsed().as_secs() > 60 {
            let impostors = report.counters.impostors;
            return Err(format!("{name}: {impostors:?}, {:?}", report.warnings).into());
        }
        still += u32::from(report.counters.impostors.waiting == 0);
        input = input.next(0.05);
    }
    let mut picks = Vec::new();
    let mut saved = false;
    renderer.capture(ViewIndex(0))?;
    // The image of the third frame: enough frames for everything asynchronous to settle.
    for frame in 0..8 {
        let mut commands = renderer.commands();
        each(&mut commands);
        renderer.apply(commands)?;
        if pick && frame == 0 {
            for y in (4..size.1).step_by(8) {
                for x in (4..size.0).step_by(8) {
                    let _ = renderer.pick(target, x, y);
                }
            }
        }
        let report = renderer.render(pool, &input)?;
        let expected = |w: &RenderWarning| {
            out.limits.is_some() && matches!(w, RenderWarning::LimitsReduced { .. })
                || keeps_the_picture(name, w)
        };
        if !report.warnings.iter().all(expected) || !report.quarantined.is_empty() {
            return Err(format!("{name}: {:?} {:?}", report.warnings, report.quarantined).into());
        }
        picks.extend(
            report
                .picks
                .iter()
                .map(|p| (p.request.0, p.object.map_or(0, |o| o.get()))),
        );
        if frame == 2 {
            out.save(name, size, "rgba8", &renderer.read_surface(surface)?)?;
        }
        if !saved && let Some(image) = renderer.poll_capture() {
            let image = image?;
            out.save(name, (image.width, image.height), "rgba16f", &image.pixels)?;
            saved = true;
        }
        input = input.next(delta);
    }
    if !saved {
        return Err(format!("{name}: no HDR image").into());
    }
    if pick {
        picks.sort_unstable();
        if picks.len() != (size.0 / 8 * (size.1 / 8)) as usize {
            return Err(format!("{name}: {} picks answered", picks.len()).into());
        }
        let answers: Vec<_> = picks.iter().map(|(_, object)| object.to_string()).collect();
        // The answers for sprites have a file of their own, so that those of before stay as they are.
        let answered = match flat {
            None => &mut out.picks,
            Some(_) if name.starts_with("kinds") => &mut out.kind_picks,
            Some(_) if name.starts_with("lit_2d") => &mut out.lit_picks,
            Some(_) => &mut out.sprite_picks,
        };
        answered.push_str(&format!("{name}: {}\n", answers.join(" ")));
    }
    renderer.wait_idle()?;
    Ok(())
}

// -------------------------------------------------------------------------------------------
// Shaders without a public path on an offscreen target: a feature that draws and reads
// back with the device in its first `prepare`.

/// A picture: name, size, format, texels.
type Image = (String, (u32, u32), &'static str, Vec<u8>);
type Images = Arc<Mutex<Vec<Image>>>;

struct Probe {
    images: Images,
    ui: Option<pragma_renderer::pragma_rhi::ShaderModule>,
    done: bool,
}

const UI_ENTRIES: [&str; 8] = [
    "fs_srgb",
    "fs_linear",
    "fs_coverage",
    "fs_straight",
    "fs_srgb_encode",
    "fs_linear_encode",
    "fs_coverage_encode",
    "fs_straight_encode",
];

impl RenderFeature for Probe {
    fn name(&self) -> &'static str {
        "probe"
    }

    fn criticality(&self) -> Criticality {
        Criticality::Essential
    }

    fn init(&mut self, cx: &mut InitContext<'_>) -> Result<(), RenderError> {
        self.ui = Some(cx.shader_module("pragma::ui")?);
        Ok(())
    }

    fn prepare(&mut self, cx: &mut PrepareContext<'_>) -> Result<(), RenderError> {
        if std::mem::replace(&mut self.done, true) {
            return Ok(());
        }
        let mut images = Vec::new();
        self.ui_entries(cx, &mut images)?;
        if let Ok(mut out) = self.images.lock() {
            out.append(&mut images);
        }
        Ok(())
    }

    fn build(&self, _: &mut RenderGraphBuilder, _: &ViewDesc) -> Result<(), RenderError> {
        Ok(())
    }
}

impl Probe {
    /// Every UI fragment entry into an sRGB and a plain 8-bit target.
    fn ui_entries(
        &self,
        cx: &mut PrepareContext<'_>,
        images: &mut Vec<Image>,
    ) -> Result<(), RenderError> {
        let module = self.ui.ok_or(RenderError::invalid("probe", "no module"))?;
        let device = cx.device();
        let empty = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: None,
            entries: &[],
        })?;
        let page_layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: None,
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Texture {
                        sample_type: TextureSampleType::Float { filterable: true },
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                },
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                },
            ],
        })?;
        let screen_layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: None,
            entries: &[BindGroupLayoutEntry {
                binding: 0,
                visibility: ShaderStages::VERTEX,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
            }],
        })?;
        let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[empty, empty, page_layout, screen_layout],
        })?;
        let empty_group = device.create_bind_group(
            empty,
            &BindGroupDescriptor {
                label: None,
                entries: &[],
            },
        )?;
        let sampler = device.create_sampler(&SamplerDescriptor {
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..SamplerDescriptor::default()
        })?;
        // The page: every alpha with every color level, premultiplied and not.
        let page_size = Extent3d {
            width: 32,
            height: 32,
            depth_or_array_layers: 1,
        };
        let page = device.create_texture(&TextureDescriptor {
            size: page_size,
            format: TextureFormat::Rgba8Unorm,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            ..Default::default()
        })?;
        device.upload_texture(
            TexelCopyTextureInfo::new(page),
            &noise(32 * 32 * 4, 99),
            TexelCopyBufferLayout {
                bytes_per_row: Some(128),
                ..Default::default()
            },
            page_size,
        )?;
        let page_view = device.create_texture_view(page, &TextureViewDescriptor::default())?;
        let page_group = device.create_bind_group(
            page_layout,
            &BindGroupDescriptor {
                label: None,
                entries: &[
                    BindGroupEntry {
                        binding: 0,
                        resource: BindingResource::TextureView(page_view),
                    },
                    BindGroupEntry {
                        binding: 1,
                        resource: BindingResource::Sampler(sampler),
                    },
                ],
            },
        )?;
        let screen = device.create_buffer(&BufferDescriptor {
            label: None,
            size: 16,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
        })?;
        let transform: Vec<u8> = [2.0f32, -2.0, -1.0, 1.0]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        device.write_buffer(screen, 0, &transform)?;
        let screen_group = device.create_bind_group(
            screen_layout,
            &BindGroupDescriptor {
                label: None,
                entries: &[BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::Buffer(BufferBinding {
                        buffer: screen,
                        offset: 0,
                        size: None,
                    }),
                }],
            },
        )?;
        // Four corners with different alphas, one of them additive (alpha 0 with color).
        let corners = [
            ([0.0, 0.0], [255u8, 255, 255, 255]),
            ([1.0, 0.0], [120, 40, 10, 160]),
            ([1.0, 1.0], [30, 60, 90, 0]),
            ([0.0, 1.0], [0, 128, 200, 220]),
        ];
        let mut vertices = Vec::new();
        for ([x, y], color) in corners {
            vertices.extend(UiVertex::new(Vec2::new(x, y), Vec2::new(x, y), color).to_bytes());
        }
        let vertex_buffer = device.create_buffer(&BufferDescriptor {
            label: None,
            size: vertices.len() as u64,
            usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
        })?;
        device.write_buffer(vertex_buffer, 0, &vertices)?;
        let indices: Vec<u8> = [0u32, 1, 2, 0, 2, 3]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        let index_buffer = device.create_buffer(&BufferDescriptor {
            label: None,
            size: indices.len() as u64,
            usage: BufferUsages::INDEX | BufferUsages::COPY_DST,
        })?;
        device.write_buffer(index_buffer, 0, &indices)?;
        let size = Extent3d {
            width: 128,
            height: 128,
            depth_or_array_layers: 1,
        };
        for (format, suffix) in [
            (TextureFormat::Rgba8UnormSrgb, "srgb"),
            (TextureFormat::Rgba8Unorm, "plain"),
        ] {
            for entry in UI_ENTRIES {
                let texture = device.create_texture(&TextureDescriptor {
                    size,
                    format,
                    usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
                    ..Default::default()
                })?;
                let view =
                    device.create_texture_view(texture, &TextureViewDescriptor::default())?;
                let pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
                    label: None,
                    layout,
                    vertex: VertexState {
                        module,
                        entry_point: Some("vs"),
                        buffers: &[VertexBufferLayout {
                            array_stride: UiVertex::SIZE,
                            step_mode: VertexStepMode::Vertex,
                            attributes: &UiVertex::ATTRIBUTES,
                        }],
                    },
                    primitive: PrimitiveState::default(),
                    depth_stencil: None,
                    multisample: MultisampleState::default(),
                    fragment: Some(FragmentState {
                        module,
                        entry_point: Some(entry),
                        targets: &[Some(ColorTargetState::from(format))],
                    }),
                })?;
                let mut encoder = CommandEncoder::new(None);
                let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                    label: None,
                    color_attachments: &[Some(RenderPassColorAttachment::clear(
                        view,
                        Color::TRANSPARENT,
                    ))],
                    ..Default::default()
                });
                pass.set_pipeline(pipeline);
                pass.set_bind_group(0, empty_group, &[]);
                pass.set_bind_group(1, empty_group, &[]);
                pass.set_bind_group(2, page_group, &[]);
                pass.set_bind_group(3, screen_group, &[]);
                pass.set_vertex_buffer(0, vertex_buffer, 0, None);
                pass.set_index_buffer(index_buffer, IndexFormat::Uint32, 0, None);
                pass.draw_indexed(0..6, 0, 0..1);
                pass.end();
                device.submit([encoder.finish()])?;
                let bytes = device.read_texture(TexelCopyTextureInfo::new(texture), size)?;
                images.push((format!("ui_{entry}_{suffix}"), (128, 128), "rgba8", bytes));
            }
        }
        Ok(())
    }
}

/// The probed images: every UI fragment entry.
fn probe(adapter: &Adapter, pool: &ThreadPool, out: &Output<'_>) -> Res<()> {
    let images: Images = Arc::default();
    let probe = Probe {
        images: Arc::clone(&images),
        ui: None,
        done: false,
    };
    let mut renderer = Renderer::new(
        adapter,
        &RendererDescriptor::default(),
        vec![Box::new(UiRenderer::new()), Box::new(probe)],
    )?;
    let _ = renderer.add_offscreen_surface(&SurfaceDesc {
        width: 8,
        height: 8,
        ..SurfaceDesc::default()
    })?;
    let report = renderer.render(pool, &FrameInput::fixed(0, 1.0 / 60.0))?;
    if !report.warnings.is_empty() || !report.quarantined.is_empty() {
        return Err(format!("probe: {:?} {:?}", report.warnings, report.quarantined).into());
    }
    renderer.wait_idle()?;
    for (name, size, kind, bytes) in images.lock().map_err(|_| "poisoned")?.iter() {
        out.save(name, *size, kind, bytes)?;
    }
    Ok(())
}

// -------------------------------------------------------------------------------------------

/// The four page kinds and the white texel through the UI path.
fn ui(commands: &mut SceneCommands, target: RenderTarget) -> Res<()> {
    let _ = commands.spawn_camera(camera(target));
    let texels = |seed| noise(16 * 16 * 4, seed);
    // Premultiplied pages: no channel above its alpha.
    let premultiplied = |seed| {
        let mut texels = texels(seed);
        for t in texels.as_chunks_mut::<4>().0 {
            for c in 0..3 {
                t[c] = t[c].min(t[3]);
            }
        }
        texels
    };
    let mut page = |format: UiTextureFormat, bytes: Vec<u8>| -> Res<UiTexture> {
        let image = ImageData::new(format.image_format(), 16, 16, bytes)?;
        Ok(UiTexture::Page(commands.create_ui_texture(
            UiTextureDesc::new(format, 16, 16).with_filter(UiFilter::Linear),
            Some(image),
        )))
    };
    let pages = [
        page(UiTextureFormat::Rgba8Srgb, premultiplied(21))?,
        page(UiTextureFormat::Rgba8Linear, premultiplied(22))?,
        page(UiTextureFormat::Coverage, noise(256, 23))?,
        UiTexture::White,
    ];
    let asset = commands.add_texture(ImageData::new(
        ImageFormat::Rgba8UnormSrgb,
        16,
        16,
        texels(24),
    )?);
    let mut frame = UiFrame::new(target).with_layout_size(SIZE.0, SIZE.1);
    let textures = pages.into_iter().chain([UiTexture::Asset(asset)]);
    for (i, texture) in textures.enumerate() {
        let min = Vec2::new(6.0 + 62.0 * i as f32, 20.0 + 9.5 * i as f32);
        let rect = Rect::from_min_size(min, Vec2::new(58.3, 150.0));
        let quad = [
            (rect.min, Vec2::ZERO, [255u8, 255, 255, 255]),
            (
                Vec2::new(rect.max.x, rect.min.y),
                Vec2::new(1.0, 0.0),
                [110, 60, 20, 180],
            ),
            (rect.max, Vec2::ONE, [40, 40, 90, 0]),
            (
                Vec2::new(rect.min.x, rect.max.y),
                Vec2::new(0.0, 1.0),
                [10, 90, 120, 130],
            ),
        ]
        .map(|(p, uv, c)| UiVertex::new(p, uv, c));
        frame.push_mesh(texture, None, &quad, &[0, 1, 2, 0, 2, 3])?;
    }
    commands.set_ui(frame);
    Ok(())
}

fn shapes(commands: &mut SceneCommands) {
    for (depth_test, shift) in [(true, 0.0), (false, 0.7)] {
        let at = |x: f64, y: f64, z: f64| DVec3::new(x + shift, y + shift * 0.5, z);
        for (shape, color) in [
            (
                DebugShape::Line {
                    from: at(-3.0, 0.0, 1.0),
                    to: at(3.0, 1.0, -1.0),
                },
                [1.0, 0.2, 0.1, 1.0],
            ),
            (
                DebugShape::Arrow {
                    from: at(-2.0, 1.5, 0.0),
                    to: at(0.5, 0.2, 1.5),
                },
                [0.2, 1.0, 0.3, 0.7],
            ),
            (
                DebugShape::Box {
                    center: at(-1.0, 0.3, 0.5),
                    half_extents: Vec3::new(0.9, 0.7, 0.6),
                    rotation: Quat::from_rotation_y(0.6),
                },
                [0.2, 0.4, 1.0, 1.0],
            ),
            (
                DebugShape::Sphere {
                    center: at(1.2, 0.5, 0.0),
                    radius: 1.1,
                },
                [1.0, 1.0, 0.2, 0.5],
            ),
        ] {
            let [r, g, b, a] = color;
            commands.debug(DebugDraw {
                shape,
                color: LinearRgba::new(r, g, b, a),
                depth_test,
            });
        }
    }
}

/// The [`famous`] models from physical light to the screen: every tone curve by day and by night, fog,
/// a bright beach, a dark room, and views that differ in all of it.
fn tones(adapter: &Adapter, pool: &ThreadPool, out: &mut Output<'_>) -> Res<()> {
    let sun = |illuminance| {
        Light::Directional(DirectionalLight {
            illuminance,
            ..DirectionalLight::default()
        })
    };
    // The haze of a morning: thin above the models, dense at the end of the floor.
    let haze = Fog {
        falloff: 0.15,
        ..Fog::from_visibility(120.0)
    };
    let nothing = |_: &mut SceneCommands| {};
    for (curve, tonemapping) in CURVES {
        let night = Exposure::Ev100(4.0);
        for (name, exposure, fog) in [
            ("day", Exposure::default(), None),
            ("night", night, None),
            ("fog_day", Exposure::default(), Some(haze)),
            ("fog_night", night, Some(haze)),
        ] {
            // Without a curve and fog these are `models` and `models_lamps`.
            if tonemapping == Tonemapping::None && fog.is_none() {
                continue;
            }
            let name = format!("models_{name}_{curve}");
            let setup = |c: &mut SceneCommands, target| {
                famous(c)?;
                if exposure == night {
                    famous_night(c)?;
                    c.set_environment(Environment { fog, ..night_sky() });
                } else {
                    let _ = c.spawn_light(Light::Directional(DirectionalLight::default()));
                    c.set_environment(Environment {
                        fog,
                        ..Environment::default()
                    });
                }
                let _ = c.spawn_camera(Camera {
                    exposure,
                    tonemapping,
                    ..famous_camera(target)
                });
                Ok(())
            };
            scene(adapter, pool, out, &name, false, setup, nothing)?;
        }
    }
    // The Sun at noon, one stop more than the rule of a sunny day has: f/11 at 1/125 s.
    let beach = PhysicalCamera {
        aperture: 11.0,
        shutter: 1.0 / 125.0,
        iso: 100.0,
    };
    // One lamp of 400 lm, some 4 lux on the models: f/1.4 at 1/15 s with ISO 1600.
    let room = PhysicalCamera {
        aperture: 1.4,
        shutter: 1.0 / 15.0,
        iso: 1600.0,
    };
    let lamp = |c: &mut SceneCommands| {
        let _ = c.spawn_light(Light::Point(PointLight {
            position: DVec3::new(1.2, 3.6, 3.0),
            color: LinearRgba::rgb(1.0, 0.72, 0.42),
            lumens: 400.0,
            range: 30.0,
            ..PointLight::default()
        }));
        c.set_environment(Environment {
            sky: Sky {
                zenith: LinearRgba::BLACK,
                horizon: LinearRgba::BLACK,
                ground: LinearRgba::BLACK,
            },
            ..Environment::default()
        });
    };
    let setup = |c: &mut SceneCommands, target| {
        famous(c)?;
        let _ = c.spawn_light(sun(100_000.0));
        let _ = c.spawn_camera(Camera {
            exposure: Exposure::Physical(beach),
            tonemapping: Tonemapping::AgX,
            ..famous_camera(target)
        });
        Ok(())
    };
    scene(adapter, pool, out, "models_bright", true, setup, nothing)?;
    let setup = |c: &mut SceneCommands, target| {
        famous(c)?;
        lamp(c);
        let _ = c.spawn_camera(Camera {
            exposure: Exposure::Physical(room),
            tonemapping: Tonemapping::AgX,
            ..famous_camera(target)
        });
        Ok(())
    };
    scene(adapter, pool, out, "models_dark", false, setup, nothing)?;
    // A plain color in the background, which fog covers as it covers the sky.
    let setup = |c: &mut SceneCommands, target| {
        famous(c)?;
        let _ = c.spawn_light(sun(100_000.0));
        c.set_environment(Environment {
            fog: Some(haze),
            ..Environment::default()
        });
        let _ = c.spawn_camera(Camera {
            background: Background::Color(LinearRgba::rgb(0.8, 0.1, 0.1)),
            ..famous_camera(target)
        });
        Ok(())
    };
    scene(
        adapter,
        pool,
        out,
        "models_fog_color",
        false,
        setup,
        nothing,
    )?;
    // Four views of one scene, each with its own curve, exposure and fog.
    let setup = |c: &mut SceneCommands, target| {
        famous(c)?;
        let _ = c.spawn_light(sun(20_000.0));
        c.set_environment(Environment {
            fog: Some(haze),
            ..Environment::default()
        });
        let half = Vec2::splat(0.5);
        for (order, (_, tonemapping)) in (0..).zip(CURVES) {
            let corner = Vec2::new((order % 2) as f32 * 0.5, (order / 2) as f32 * 0.5);
            let _ = c.spawn_camera(Camera {
                viewport: Some(Rect::from_min_size(corner, half)),
                order,
                tonemapping,
                exposure: Exposure::Ev100(13.0),
                exposure_compensation: order as f32 * 0.7 - 1.0,
                fog: order % 2 == 1,
                ..famous_camera(target)
            });
        }
        Ok(())
    };
    scene(adapter, pool, out, "models_views", false, setup, nothing)
}

/// The [`famous`] models in every quality tier, with several samples and at other resolutions: by day with
/// outlines and picks, among lamps, and with maps.
fn qualities(adapter: &Adapter, pool: &ThreadPool, out: &mut Output<'_>) -> Res<()> {
    let (low, medium) = (PbrTier::Low, PbrTier::Medium);
    let (off, four) = (AntiAliasing::Off, AntiAliasing::Msaa4);
    let (native, scale) = (RenderResolution::Native, RenderResolution::Scale);
    for (name, quality) in [
        ("low", (low, off, native)),
        ("msaa4", (medium, four, native)),
        ("low_msaa4", (low, four, native)),
        ("scale_75", (medium, off, scale(0.75))),
        ("scale_50", (medium, off, scale(0.5))),
        ("msaa4_scale_50", (medium, four, scale(0.5))),
        ("low_msaa4_scale_50", (low, four, scale(0.5))),
    ] {
        out.quality = Some(quality);
        for (kind, night, maps) in [
            ("", false, false),
            ("_lamps", true, false),
            ("_maps", false, true),
        ] {
            let setup = |c: &mut SceneCommands, target| {
                if maps {
                    mapped(c, false)?;
                } else {
                    famous(c)?;
                }
                let mut camera = famous_camera(target);
                camera.object_ids = true;
                if night {
                    famous_night(c)?;
                    camera.exposure = Exposure::Ev100(4.0);
                    camera.tonemapping = Tonemapping::AgX;
                } else {
                    let _ = c.spawn_light(Light::Directional(DirectionalLight::default()));
                    let orange = LinearRgba::rgb(1.0, 0.5, 0.05);
                    c.set_outline(0, Outline::new(vec![21, 24], orange).with_width(3.0));
                }
                let _ = c.spawn_camera(camera);
                Ok(())
            };
            let name = format!("quality_{name}{kind}");
            scene(adapter, pool, out, &name, !night && !maps, setup, |_| {})?;
        }
    }
    out.quality = None;
    Ok(())
}

/// Panes, a glass monkey and a teapot with holes among the [`famous`] models (DECISIONS.md #169).
fn alphas(commands: &mut SceneCommands) -> Res<()> {
    alphas_with(commands, false)
}

/// As [`alphas`], also with shadows of what is transparent.
fn alphas_with(commands: &mut SceneCommands, pattern_shadow: bool) -> Res<()> {
    famous(commands)?;
    let teapot = commands.add_mesh(models::teapot(12)?);
    let suzanne = commands.add_mesh(models::suzanne()?);
    let pane = commands.add_mesh(MeshData::cuboid(Vec3::new(1.6, 2.4, 0.04))?);
    // Round holes, with the alpha rising over some texels at the edge.
    let texels = (0..128 * 128).flat_map(|i: usize| {
        let at = |i: usize| (i % 32) as f32 - 15.5;
        let (x, y) = (at(i % 128), at(i / 128));
        let alpha = (((x * x + y * y).sqrt() - 7.0) * 64.0).clamp(0.0, 255.0);
        [235, 225, 200, alpha as u8]
    });
    let image = ImageData::new(ImageFormat::Rgba8UnormSrgb, 128, 128, texels.collect())?;
    let holes = commands.add_texture(image);
    let mut material = |rgb: [f32; 3], a, roughness, texture, alpha| {
        commands.add_material(MaterialDesc {
            base_color: LinearRgba::new(rgb[0], rgb[1], rgb[2], a),
            roughness,
            base_color_texture: texture,
            alpha,
            pattern_shadow,
            ..MaterialDesc::default()
        })
    };
    let lattice = AlphaMode::Mask { cutoff: 0.5 };
    let lattice = material([0.9, 0.5, 0.3], 1.0, 0.6, Some(holes), lattice);
    let blend = AlphaMode::Blend;
    let glass = material([0.5, 0.8, 0.9], 0.35, 0.05, None, blend);
    let red = material([0.9, 0.1, 0.1], 0.5, 0.3, None, blend);
    let green = material([0.1, 0.8, 0.2], 0.5, 0.3, None, blend);
    let dots = material([0.9, 0.9, 0.3], 0.8, 0.5, Some(holes), blend);
    let mut spawn = |mesh, material, at: [f64; 3], turn: f32, scale: f32, object| {
        let place = LargeTransform::new(
            DVec3::from_array(at),
            Quat::from_rotation_y(turn),
            Vec3::splat(scale),
        );
        let _ = commands.spawn_mesh(MeshInstance::new(mesh, material, place).with_object(object));
    };
    spawn(teapot, lattice, [-1.9, 0.0, 3.6], 0.4, 0.8, 31);
    spawn(suzanne, glass, [2.0, 0.9, 3.4], -0.3, 0.9, 32);
    spawn(pane, red, [4.4, 1.2, 2.2], 0.5, 1.0, 33);
    spawn(pane, green, [5.0, 1.2, 1.4], 0.2, 1.0, 34);
    spawn(pane, dots, [-4.6, 1.2, 2.6], 0.3, 1.0, 35);
    Ok(())
}

fn alpha_scenes(adapter: &Adapter, pool: &ThreadPool, out: &mut Output<'_>) -> Res<()> {
    let (low, medium) = (PbrTier::Low, PbrTier::Medium);
    let native = RenderResolution::Native;
    for (name, quality, object_ids) in [
        ("alpha", None, false),
        ("alpha_ids", None, true),
        ("alpha_low", Some((low, AntiAliasing::Off, native)), false),
        (
            "alpha_msaa4",
            Some((medium, AntiAliasing::Msaa4, native)),
            true,
        ),
    ] {
        out.quality = quality;
        let setup = |c: &mut SceneCommands, target| {
            alphas(c)?;
            let _ = c.spawn_light(Light::Directional(DirectionalLight::default()));
            let _ = c.spawn_camera(Camera {
                object_ids,
                ..famous_camera(target)
            });
            Ok(())
        };
        scene(adapter, pool, out, name, object_ids, setup, |_| {})?;
    }
    out.quality = None;
    Ok(())
}

/// The [`famous`] models with shadows (DECISIONS.md #170), by day and by night, with materials with holes and
/// transparent ones, and what the debug views show of them.
fn shadow_scenes(adapter: &Adapter, pool: &ThreadPool, out: &mut Output<'_>) -> Res<()> {
    let (low, medium) = (PbrTier::Low, PbrTier::Medium);
    let native = RenderResolution::Native;
    let low = Some((low, AntiAliasing::Off, native));
    let smooth = Some((medium, AntiAliasing::Msaa4, native));
    let none = DebugView::None;
    // The least with which there are shadows: more than the base needs.
    if let Some(limits) = &mut out.limits {
        limits.max_sampled_textures_per_shader_stage = 12;
        limits.max_samplers_per_shader_stage = 3;
        limits.max_uniform_buffers_per_shader_stage = 4;
        limits.max_uniform_buffer_binding_size = 16_384;
        limits.max_bindings_per_bind_group = limits.max_bindings_per_bind_group.max(10);
        limits.max_texture_dimension_2d = 4096;
    }
    // Every light in the first frame.
    out.shadows = Some(ShadowSettings {
        max_views_per_frame: 64,
        ..ShadowSettings::default()
    });
    for (name, night, alpha, quality, debug_view) in [
        ("shadows", false, false, None, none),
        ("shadows_low", false, false, low, none),
        ("shadows_msaa4", false, false, smooth, none),
        ("shadows_view", false, false, None, DebugView::Shadows),
        ("shadows_night", true, false, None, none),
        ("shadows_night_low", true, false, low, none),
        ("shadows_night_view", true, false, None, DebugView::Shadows),
        ("shadows_atlas", true, false, None, DebugView::ShadowAtlas),
        ("shadows_holes", false, true, None, none),
    ] {
        out.quality = quality;
        let setup = |c: &mut SceneCommands, target| {
            if alpha {
                alphas(c)?;
            } else {
                famous(c)?;
            }
            let mut camera = Camera {
                debug_view,
                ..famous_camera(target)
            };
            if night {
                lit_night(c, Some(1.0))?;
                camera.exposure = Exposure::Ev100(4.0);
            } else {
                let _ = c.spawn_light(Light::Directional(DirectionalLight {
                    shadows: true,
                    ..DirectionalLight::default()
                }));
            }
            let _ = c.spawn_camera(camera);
            Ok(())
        };
        scene(adapter, pool, out, name, false, setup, |_| {})?;
    }
    (out.quality, out.shadows) = (None, None);
    Ok(())
}

/// The [`famous`] models in the light of what is around them (DECISIONS.md #172, #173, #174), and the values
/// of their materials (#175).
fn surrounding_scenes(adapter: &Adapter, pool: &ThreadPool, out: &mut Output<'_>) -> Res<()> {
    #[derive(Clone, Copy, PartialEq)]
    enum Around {
        Nothing,
        Sky,
        Image,
    }
    use Around::{Image, Nothing, Sky};
    let native = RenderResolution::Native;
    let low = Some((PbrTier::Low, AntiAliasing::Off, native));
    let smooth = Some((PbrTier::Medium, AntiAliasing::Msaa4, native));
    let none = DebugView::None;
    // The least with which there are surroundings: more than the base needs.
    if let Some(limits) = &mut out.limits {
        limits.max_sampled_textures_per_shader_stage = 14;
        limits.max_samplers_per_shader_stage = 4;
        limits.max_uniform_buffers_per_shader_stage = 5;
        limits.max_uniform_buffer_binding_size = 16_384;
        limits.max_storage_textures_per_shader_stage = 1;
        limits.max_texture_array_layers = 6;
        limits.max_bindings_per_bind_group = limits.max_bindings_per_bind_group.max(14);
    }
    let meadow = LinearRgba::rgb(0.12, 0.2, 0.06);
    let sand = LinearRgba::rgb(0.5, 0.33, 0.16);
    for (name, around, ground, quality, occluded, alpha, debug_view) in [
        ("around_sky", Sky, None, None, false, false, none),
        ("around_image", Image, None, None, false, false, none),
        ("around_low", Image, None, low, false, false, none),
        ("around_msaa4", Image, None, smooth, true, false, none),
        ("around_alpha", Image, None, None, false, true, none),
        ("around_ground", Sky, Some(sand), None, false, false, none),
        (
            "around_shade",
            Image,
            Some(meadow),
            None,
            false,
            false,
            none,
        ),
        (
            "around_occluded",
            Image,
            Some(meadow),
            None,
            true,
            false,
            none,
        ),
        ("ground", Nothing, Some(sand), None, false, false, none),
        (
            "view_albedo",
            Nothing,
            None,
            None,
            false,
            false,
            DebugView::Albedo,
        ),
        (
            "view_roughness",
            Nothing,
            None,
            None,
            false,
            false,
            DebugView::Roughness,
        ),
        (
            "view_metallic",
            Nothing,
            None,
            None,
            false,
            false,
            DebugView::Metallic,
        ),
        (
            "view_mips",
            Nothing,
            None,
            None,
            false,
            false,
            DebugView::MipLevel,
        ),
    ] {
        let shade = occluded || name == "around_shade";
        out.quality = quality;
        out.occlusion = occluded.then(|| AmbientOcclusionSettings {
            radius: 1.0,
            ..AmbientOcclusionSettings::default()
        });
        let setup = |c: &mut SceneCommands, target| {
            if alpha {
                alphas(c)?;
            } else {
                famous(c)?;
            }
            let surroundings = match around {
                Nothing => Surroundings::None,
                Sky => Surroundings::Sky,
                Image => Surroundings::Image(SurroundingsImage {
                    intensity: 1000.0,
                    ..SurroundingsImage::new(c.add_texture(surround::image()?))
                }),
            };
            c.set_environment(Environment {
                ground,
                surroundings,
                ..Environment::default()
            });
            // In the shade there is nothing but the light from around.
            let light = c.spawn_light(Light::Directional(DirectionalLight {
                illuminance: if around == Image { 30_000.0 } else { 100_000.0 },
                shadows: around != Nothing,
                ..DirectionalLight::default()
            }));
            if shade {
                c.despawn_light(light);
            }
            let exposure = if around == Image { 13.5 } else { 15.0 };
            let _ = c.spawn_camera(Camera {
                debug_view,
                exposure: Exposure::Ev100(exposure),
                tonemapping: if debug_view == none {
                    Tonemapping::AgX
                } else {
                    Tonemapping::None
                },
                ..famous_camera(target)
            });
            Ok(())
        };
        scene(adapter, pool, out, name, false, setup, |_| {})?;
    }
    (out.quality, out.occlusion) = (None, None);
    Ok(())
}

/// Teapots and Suzannes with the layers of materials (DECISIONS.md #198): lacquer over metal and over a bumpy
/// ground, metal brushed around and along, velvet and satin, and rough metal in the row behind.
fn layered(commands: &mut SceneCommands) -> Res<()> {
    let teapot = commands.add_mesh(surfaces::with_tangents(models::teapot(12)?)?);
    let suzanne = commands.add_mesh(surfaces::with_tangents(models::suzanne()?)?);
    let floor = commands.add_mesh(MeshData::cuboid(Vec3::new(60.0, 0.2, 60.0))?);
    let bumps = surfaces::cloth(commands)?.material().normal_texture;
    let none = MaterialLayers::default();
    let mut material = |rgb: [f32; 3], metallic, roughness, layers, normal_texture| {
        commands.add_material(MaterialDesc {
            base_color: LinearRgba::rgb(rgb[0], rgb[1], rgb[2]),
            metallic,
            roughness,
            layers,
            normal_texture,
            ..MaterialDesc::default()
        })
    };
    let coat = MaterialLayers {
        clearcoat: 1.0,
        ..none
    };
    let brushed = |turn| MaterialLayers {
        anisotropy: 0.85,
        anisotropy_rotation: turn,
        ..none
    };
    let sheen = |r, g, b, sheen_roughness| MaterialLayers {
        sheen_color: LinearRgba::rgb(r, g, b),
        sheen_roughness,
        ..none
    };
    let ground = material([0.22, 0.21, 0.2], 0.0, 0.8, none, None);
    let paint = material([0.55, 0.02, 0.03], 0.75, 0.45, coat, None);
    let carbon = material([0.05, 0.05, 0.055], 0.2, 0.55, coat, bumps);
    let around = material([0.9, 0.88, 0.85], 1.0, 0.35, brushed(0.0), None);
    let along = material(
        [0.95, 0.7, 0.45],
        1.0,
        0.35,
        brushed(std::f32::consts::FRAC_PI_2),
        None,
    );
    let velvet = material(
        [0.12, 0.01, 0.06],
        0.0,
        0.9,
        sheen(0.9, 0.35, 0.55, 0.35),
        None,
    );
    let satin = material([0.03, 0.08, 0.2], 0.0, 0.8, sheen(0.3, 0.5, 0.9, 0.2), None);
    let gold = material([1.0, 0.76, 0.33], 1.0, 0.9, none, None);
    let steel = material([0.9, 0.9, 0.9], 1.0, 0.7, none, None);
    let mut spawn = |mesh, material, at: [f64; 3], turn: f32, scale: f32| {
        let place = LargeTransform::new(
            DVec3::from_array(at),
            Quat::from_rotation_y(turn),
            Vec3::splat(scale),
        );
        let _ = commands.spawn_mesh(MeshInstance::new(mesh, material, place));
    };
    spawn(floor, ground, [0.0, -0.1, 0.0], 0.0, 1.0);
    spawn(teapot, paint, [-4.4, 0.0, 1.4], -0.5, 0.9);
    spawn(suzanne, velvet, [-1.4, 0.95, 1.8], 0.25, 1.0);
    spawn(teapot, around, [1.6, 0.0, 1.5], 0.5, 0.9);
    spawn(suzanne, carbon, [4.6, 0.95, 1.5], -0.35, 1.0);
    spawn(suzanne, paint, [-5.9, 1.2, -2.6], 0.5, 1.25);
    spawn(teapot, gold, [-2.6, 0.0, -2.6], 0.3, 1.1);
    spawn(suzanne, along, [1.0, 1.2, -2.8], 0.1, 1.25);
    spawn(teapot, satin, [4.2, 0.0, -2.6], -0.4, 1.1);
    spawn(suzanne, steel, [7.6, 1.2, -2.8], -0.5, 1.25);
    Ok(())
}

/// What the tier `High` adds to `Medium` in the light of the surroundings (DECISIONS.md #198).
fn fine_scenes(adapter: &Adapter, pool: &ThreadPool, out: &mut Output<'_>) -> Res<()> {
    let limits = out.limits;
    enough_for_high(out);
    let of = |tier, samples| Some((tier, samples, RenderResolution::Native));
    let (one, four) = (AntiAliasing::Off, AntiAliasing::Msaa4);
    let (medium, high) = (PbrTier::Medium, PbrTier::High);
    #[derive(Clone, Copy, PartialEq)]
    enum What {
        Layers,
        Famous,
        Alpha,
    }
    use What::{Alpha, Famous, Layers};
    for (name, what, quality, occluded, sun) in [
        ("fine_medium", Layers, of(medium, one), false, true),
        ("fine_high", Layers, of(high, one), false, true),
        ("fine_high_msaa4", Layers, of(high, four), false, true),
        ("fine_shade_medium", Famous, of(medium, one), true, false),
        ("fine_shade_high", Famous, of(high, one), true, false),
        ("fine_alpha", Alpha, of(high, one), false, true),
    ] {
        out.quality = quality;
        out.occlusion = occluded.then(|| AmbientOcclusionSettings {
            radius: 1.0,
            ..AmbientOcclusionSettings::default()
        });
        let setup = |c: &mut SceneCommands, target| {
            match what {
                Layers => layered(c)?,
                Famous => famous(c)?,
                Alpha => alphas(c)?,
            }
            let image = c.add_texture(surround::image()?);
            c.set_environment(Environment {
                ground: Some(LinearRgba::rgb(0.2, 0.19, 0.18)),
                surroundings: Surroundings::Image(SurroundingsImage {
                    intensity: 1000.0,
                    ..SurroundingsImage::new(image)
                }),
                ..Environment::default()
            });
            if sun {
                let _ = c.spawn_light(Light::Directional(DirectionalLight {
                    direction: Vec3::new(-0.45, -0.7, -0.55),
                    illuminance: 30_000.0,
                    shadows: true,
                    ..DirectionalLight::default()
                }));
            }
            let _ = c.spawn_camera(Camera {
                exposure: Exposure::Ev100(13.0),
                tonemapping: Tonemapping::AgX,
                ..famous_camera(target)
            });
            Ok(())
        };
        scene(adapter, pool, out, name, false, setup, |_| {})?;
    }
    (out.quality, out.occlusion, out.limits) = (None, None, limits);
    Ok(())
}

/// The least with which there are probes, patterns and the tier `High`.
fn enough_for_high(out: &mut Output<'_>) {
    if let Some(limits) = &mut out.limits {
        limits.max_sampled_textures_per_shader_stage = 16;
        limits.max_uniform_buffers_per_shader_stage = 7;
        limits.max_storage_buffers_per_shader_stage = 8;
        // Three cubes; a pattern in each of eight layers.
        limits.max_texture_array_layers = 18;
        limits.max_bindings_per_bind_group = limits.max_bindings_per_bind_group.max(18);
    }
}

/// Two rooms without and with reflection probes (DECISIONS.md #199), and a pattern in front of a lamp (#200).
fn room_scenes(adapter: &Adapter, pool: &ThreadPool, out: &mut Output<'_>) -> Res<()> {
    let limits = out.limits;
    enough_for_high(out);
    let of = |tier, samples| Some((tier, samples, RenderResolution::Native));
    let (one, four) = (AntiAliasing::Off, AntiAliasing::Msaa4);
    let (low, high) = (of(PbrTier::Low, one), of(PbrTier::High, one));
    let smooth = of(PbrTier::High, four);
    for (name, probes, pattern, quality) in [
        ("rooms", false, false, None),
        ("rooms_pattern", false, true, None),
        ("rooms_probes", true, true, None),
        ("rooms_ball", true, false, None),
        ("rooms_low", true, true, low),
        ("rooms_high", true, true, high),
        ("rooms_msaa4", true, true, smooth),
    ] {
        (out.quality, out.probes) = (quality, probes);
        let setup = |c: &mut SceneCommands, target| {
            let rooms = rooms::Rooms {
                probes: probes.then_some(ProbeRefresh::Once),
                pattern,
                layers: quality == high || quality == smooth,
                shadows: true,
                ball: name == "rooms_ball",
                still: false,
            };
            rooms::build(c, rooms)?;
            let (position, rotation, fov_y) = rooms::view();
            let _ = c.spawn_camera(Camera {
                position,
                rotation,
                projection: Projection::Perspective { fov_y, near: 0.1 },
                exposure: Exposure::Ev100(5.5),
                tonemapping: Tonemapping::AgX,
                ..Camera::new(target)
            });
            Ok(())
        };
        scene(adapter, pool, out, name, false, setup, |_| {})?;
    }
    (out.quality, out.probes, out.limits) = (None, false, limits);
    Ok(())
}

/// Fields of teapots and Suzannes in instance groups, each in a color of its own (DECISIONS.md #203).
fn field_scenes(adapter: &Adapter, pool: &ThreadPool, out: &mut Output<'_>) -> Res<()> {
    let native = RenderResolution::Native;
    let smooth = Some((PbrTier::Low, AntiAliasing::Msaa4, native));
    for (name, quality) in [("groups", None), ("groups_low_msaa4", smooth)] {
        out.quality = quality;
        let setup = |c: &mut SceneCommands, target| {
            let _ = Field::plant(c, 3_000, Made::Groups, true, false)?;
            field::light(c);
            let _ = c.spawn_camera(field::camera(target));
            Ok(())
        };
        scene(adapter, pool, out, name, name == "groups", setup, |_| {})?;
    }
    out.quality = None;
    Ok(())
}

/// The field again, with impostors for what is farther away than some rows (DECISIONS.md #205).
fn impostor_scenes(adapter: &Adapter, pool: &ThreadPool, out: &mut Output<'_>) -> Res<()> {
    let native = RenderResolution::Native;
    let of = |tier, samples| Some((tier, samples, native));
    let limits = out.limits;
    enough_for_high(out);
    if let Some(limits) = &mut out.limits {
        limits.max_color_attachments = 4;
    }
    out.pictures = true;
    for (name, quality, occlusion) in [
        ("impostors", None, false),
        ("impostors_occlusion", None, true),
        (
            "impostors_low_msaa4",
            of(PbrTier::Low, AntiAliasing::Msaa4),
            false,
        ),
        (
            "impostors_high",
            of(PbrTier::High, AntiAliasing::Off),
            false,
        ),
    ] {
        out.quality = quality;
        out.occlusion = occlusion.then(AmbientOcclusionSettings::default);
        let setup = |c: &mut SceneCommands, target| {
            let _ = Field::plant(c, 3_000, Made::Groups, true, true)?;
            field::light(c);
            let _ = c.spawn_camera(field::camera(target));
            Ok(())
        };
        scene(adapter, pool, out, name, name == "impostors", setup, |_| {})?;
    }
    (out.quality, out.occlusion, out.pictures, out.limits) = (None, None, false, limits);
    Ok(())
}

/// Suzannes and teapots in other shapes, some with joints as well (DECISIONS.md #204).
fn face_scenes(adapter: &Adapter, pool: &ThreadPool, out: &mut Output<'_>) -> Res<()> {
    let native = RenderResolution::Native;
    let smooth = Some((PbrTier::Low, AntiAliasing::Msaa4, native));
    for (name, quality, time) in [
        ("faces", None, 0.4),
        ("faces_later", None, 1.7),
        ("faces_low_msaa4", smooth, 1.7),
    ] {
        out.quality = quality;
        let setup = |c: &mut SceneCommands, target| {
            Faces::new(c, 18)?.pose(c, time)?;
            faces::light(c);
            let _ = c.spawn_camera(faces::camera(target));
            Ok(())
        };
        scene(adapter, pool, out, name, name == "faces", setup, |_| {})?;
    }
    out.quality = None;
    Ok(())
}

/// The [`famous`] models under the sky of an atmosphere (DECISIONS.md #177, #178), with Suzannes as large as
/// mountains up to 60 km away.
fn sky_scenes(adapter: &Adapter, pool: &ThreadPool, out: &mut Output<'_>) -> Res<()> {
    let native = RenderResolution::Native;
    let low = Some((PbrTier::Low, AntiAliasing::Off, native));
    let smooth = Some((PbrTier::Medium, AntiAliasing::Msaa4, native));
    // The height of the sun in degrees, how high the camera is, and the exposure.
    for (name, sun, height, ev, quality) in [
        ("air_noon", 50.0f32, 3.4, 14.5, None),
        ("air_evening", 2.5, 3.4, 11.5, None),
        ("air_dusk", -4.0, 3.4, 6.5, None),
        ("air_high", 25.0, 9_000.0, 14.5, None),
        ("air_low", 50.0, 3.4, 14.5, low),
        ("air_msaa4", 2.5, 3.4, 11.5, smooth),
    ] {
        out.quality = quality;
        let setup = |c: &mut SceneCommands, target| {
            famous(c)?;
            let suzanne = c.add_mesh(models::suzanne()?);
            let rock = c.add_material(MaterialDesc {
                base_color: LinearRgba::rgb(0.2, 0.19, 0.17),
                roughness: 0.9,
                ..MaterialDesc::default()
            });
            for (x, z, size) in [
                (-4_000.0, -8_000.0, 1_000.0f32),
                (9_000.0, -20_000.0, 2_200.0),
                (-22_000.0, -38_000.0, 4_000.0),
                (22_000.0, -60_000.0, 6_000.0),
            ] {
                let place = LargeTransform::new(
                    DVec3::new(x, f64::from(size) * 0.3, z),
                    Quat::IDENTITY,
                    Vec3::splat(size),
                );
                let _ = c.spawn_mesh(MeshInstance::new(suzanne, rock, place));
            }
            c.set_environment(Environment {
                atmosphere: Some(Atmosphere::default()),
                surroundings: Surroundings::Sky,
                ground: Some(LinearRgba::rgb(0.16, 0.15, 0.1)),
                ..Environment::default()
            });
            // Before the camera.
            let up = sun.to_radians();
            let to_sun = Vec3::new(0.12 * up.cos(), up.sin(), -0.9928 * up.cos());
            let _ = c.spawn_light(Light::Directional(DirectionalLight {
                direction: -to_sun,
                illuminance: Atmosphere::SUN,
                shadows: true,
                ..DirectionalLight::default()
            }));
            let near = famous_camera(target);
            let _ = c.spawn_camera(Camera {
                position: DVec3::new(near.position.x, height, near.position.z),
                rotation: Quat::from_rotation_x(-0.08),
                exposure: Exposure::Ev100(ev),
                tonemapping: Tonemapping::AgX,
                ..near
            });
            Ok(())
        };
        scene(adapter, pool, out, name, false, setup, |_| {})?;
    }
    out.quality = None;
    Ok(())
}

/// The [`famous`] models as `Develop` shows them (DECISIONS.md #180 to #182): with an exposure from their own
/// light, with bright and dark places nearer to each other, and with bloom.
fn develop_scenes(adapter: &Adapter, pool: &ThreadPool, out: &mut Output<'_>) -> Res<()> {
    let auto = Exposure::Auto(AutoExposure::default());
    let night = Exposure::Ev100(4.0);
    // The sun, or lamps.
    for (name, sun, exposure, bloom, local, tonemapping) in [
        (
            "develop_day",
            Some(50.0f32),
            auto,
            false,
            false,
            Tonemapping::AgX,
        ),
        (
            "develop_evening",
            Some(4.0),
            auto,
            true,
            false,
            Tonemapping::AgX,
        ),
        ("develop_night", None, auto, true, false, Tonemapping::AgX),
        ("develop_bloom", None, night, true, false, Tonemapping::Aces),
        (
            "develop_local",
            Some(4.0),
            auto,
            false,
            true,
            Tonemapping::AgX,
        ),
        (
            "develop_all",
            Some(4.0),
            auto,
            true,
            true,
            Tonemapping::None,
        ),
    ] {
        let mut settings = (BloomSettings::default(), LocalExposureSettings::default());
        settings.0.enabled = bloom;
        settings.1.enabled = local;
        out.develop = Some(settings);
        let setup = |c: &mut SceneCommands, target| {
            famous(c)?;
            match sun {
                Some(height) => {
                    c.set_environment(Environment {
                        atmosphere: Some(Atmosphere::default()),
                        surroundings: Surroundings::Sky,
                        ground: Some(LinearRgba::rgb(0.16, 0.15, 0.1)),
                        ..Environment::default()
                    });
                    let up = height.to_radians();
                    let _ = c.spawn_light(Light::Directional(DirectionalLight {
                        direction: -Vec3::new(0.12 * up.cos(), up.sin(), -0.9928 * up.cos()),
                        illuminance: Atmosphere::SUN,
                        shadows: true,
                        ..DirectionalLight::default()
                    }));
                }
                None => lit_night(c, None)?,
            }
            let _ = c.spawn_camera(Camera {
                exposure,
                tonemapping,
                ..famous_camera(target)
            });
            Ok(())
        };
        scene(adapter, pool, out, name, false, setup, |_| {})?;
    }
    out.develop = None;
    day_scenes(adapter, pool, out)?;
    night_scenes(adapter, pool, out)
}

/// The [`famous`] models from noon to night with an exposure that follows the light, and with that of the noon
/// (DECISIONS.md #190); then places with lamps, whose light is known from `docs/light-reference.md`.
fn day_scenes(adapter: &Adapter, pool: &ThreadPool, out: &mut Output<'_>) -> Res<()> {
    let auto = Exposure::Auto(AutoExposure::default());
    out.develop = Some(<_>::default());
    for (name, fixed, height) in [
        ("hours_1_noon", "hours_1_noon_fixed", 50.0f32),
        ("hours_2_low_sun", "hours_2_low_sun_fixed", 8.0),
        ("hours_3_sunset", "hours_3_sunset_fixed", 0.0),
        ("hours_4_dusk", "hours_4_dusk_fixed", -6.0),
        ("hours_5_night", "hours_5_night_fixed", -30.0),
    ] {
        for (name, exposure) in [(name, auto), (fixed, Exposure::Ev100(14.5))] {
            let setup = |c: &mut SceneCommands, target| {
                famous(c)?;
                c.set_environment(Environment {
                    atmosphere: Some(Atmosphere::default()),
                    surroundings: Surroundings::Sky,
                    ground: Some(LinearRgba::rgb(0.16, 0.15, 0.1)),
                    ..Environment::default()
                });
                let up = height.to_radians();
                // From the left, and a little from the front.
                let _ = c.spawn_light(Light::Directional(DirectionalLight {
                    direction: -Vec3::new(-0.8 * up.cos(), up.sin(), 0.6 * up.cos()),
                    illuminance: Atmosphere::SUN,
                    shadows: true,
                    ..DirectionalLight::default()
                }));
                let _ = c.spawn_camera(Camera {
                    exposure,
                    tonemapping: Tonemapping::AgX,
                    ..famous_camera(target)
                });
                Ok(())
            };
            scene(adapter, pool, out, name, false, setup, |_| {})?;
        }
    }
    for (name, place) in [
        ("eye_room", Place::Room),
        ("eye_street", Place::Street),
        ("eye_candle", Place::Candle),
    ] {
        let setup = |c: &mut SceneCommands, target| {
            let known = place.scene();
            let _ = known.spawn(c)?;
            let _ = c.spawn_camera(Camera {
                exposure: auto,
                ..known.camera(target)
            });
            Ok(())
        };
        scene(adapter, pool, out, name, false, setup, |_| {})?;
    }
    out.develop = None;
    Ok(())
}

/// The [`famous`] models under the sky of a night (DECISIONS.md #192 to #196): by a full moon, by the stars alone, with a
/// young moon after sunset, on a planet of another star without air, and the sky alone as with a longer
/// exposure. The stars and the Milky Way are generated ones.
fn night_scenes(adapter: &Adapter, pool: &ThreadPool, out: &mut Output<'_>) -> Res<()> {
    let auto = Exposure::Auto(AutoExposure::default());
    let towards = |height: f32, turn: f32| {
        let (up, turn) = (height.to_radians(), turn.to_radians());
        Vec3::new(up.cos() * turn.sin(), up.sin(), -up.cos() * turn.cos())
    };
    // From the left, and a little from the front, as the Sun of `day_scenes`.
    let front = towards(42.0, -127.0);
    out.develop = Some(<_>::default());
    for (name, exposure, sun, moon) in [
        ("night_full_moon", auto, -front, Some(front)),
        ("night_stars", auto, towards(-40.0, 60.0), None),
        (
            "night_young_moon",
            auto,
            towards(-7.0, -28.0),
            Some(towards(9.0, -16.0)),
        ),
        (
            "night_other_planet",
            auto,
            towards(35.0, -110.0),
            Some(towards(9.0, 12.0)),
        ),
        (
            "night_sky",
            Exposure::Ev100(-7.0),
            towards(-40.0, 60.0),
            None,
        ),
    ] {
        let other = name == "night_other_planet";
        let setup = |c: &mut SceneCommands, target| {
            famous(c)?;
            let milky_way = MilkyWay::new(c.add_texture(generated_milky_way(1)?));
            let mut moon = moon.map(|direction| Moon {
                direction,
                ..Moon::default()
            });
            if other {
                moon = moon.map(|moon| Moon {
                    // As bright as ours, and as much more light as it is larger.
                    size: 0.12,
                    illuminance: 56.0,
                    color: LinearRgba::rgb(1.5, 0.9, 0.6),
                    ..moon
                });
            }
            c.set_environment(Environment {
                atmosphere: (!other).then(Atmosphere::default),
                sky: if other {
                    Sky {
                        zenith: LinearRgba::BLACK,
                        horizon: LinearRgba::BLACK,
                        ground: LinearRgba::rgb(2_000.0, 1_500.0, 1_100.0),
                    }
                } else {
                    Sky::default()
                },
                surroundings: Surroundings::Sky,
                ground: Some(LinearRgba::rgb(0.16, 0.15, 0.1)),
                night: Some(NightSky {
                    // The middle of the galaxy is over the horizon, and its band goes up from there.
                    turn: Quat::from_xyzw(0.287_14, 0.267_62, 0.837_86, 0.379_37),
                    milky_way: Some(milky_way),
                    moon,
                    ..NightSky::default()
                }),
                ..Environment::default()
            });
            let _ = c.spawn_light(Light::Directional(DirectionalLight {
                direction: -sun,
                illuminance: Atmosphere::SUN,
                shadows: true,
                ..DirectionalLight::default()
            }));
            let mut camera = Camera {
                exposure,
                tonemapping: Tonemapping::AgX,
                ..famous_camera(target)
            };
            if name == "night_sky" {
                camera.rotation = Quat::from_rotation_x(0.45);
            }
            let _ = c.spawn_camera(camera);
            Ok(())
        };
        scene(adapter, pool, out, name, false, setup, |_| {})?;
    }
    out.develop = None;
    Ok(())
}

/// How the frames of [`steady_scenes`] are drawn.
struct Steady {
    name: &'static str,
    mode: AntiAliasing,
    scale: f32,
    /// The camera and two of the models move.
    moves: bool,
    /// With transparent things that have shadows of points.
    glass: bool,
    tier: PbrTier,
}

/// The [`famous`] models with smooth edges: in one picture, over time, and at half the resolution, also while
/// they move (DECISIONS.md #184 to #187); and the shadows of what is transparent (#188). Each is the last of 24
/// frames after a cut, as a screenshot (#189).
fn steady_scenes(adapter: &Adapter, pool: &ThreadPool, out: &mut Output<'_>) -> Res<()> {
    let steady = |name, mode, scale, moves| Steady {
        name,
        mode,
        scale,
        moves,
        glass: false,
        tier: PbrTier::Medium,
    };
    let glass = |name, mode, tier| Steady {
        glass: true,
        tier,
        ..steady(name, mode, 1.0, false)
    };
    let (off, temporal) = (AntiAliasing::Off, AntiAliasing::Temporal);
    for one in [
        steady("steady_temporal", temporal, 1.0, false),
        steady("steady_half", temporal, 0.5, false),
        steady("steady_moves", temporal, 1.0, true),
        steady("steady_moves_half", temporal, 0.5, true),
        glass("steady_glass", temporal, PbrTier::Medium),
        glass("steady_glass_off", off, PbrTier::Medium),
        glass("steady_glass_low", off, PbrTier::Low),
    ] {
        let named = |part: Option<&str>| part.is_some_and(|part| one.name.contains(part));
        if (out.only.is_some() && !named(out.only)) || named(out.skip) {
            continue;
        }
        steady_scene(adapter, pool, out, &one)?;
    }
    Ok(())
}

fn steady_scene(adapter: &Adapter, pool: &ThreadPool, out: &Output<'_>, one: &Steady) -> Res<()> {
    let name = one.name;
    let executor = Executor::new(pool, AsyncConfig::default())?;
    let desc = RendererDescriptor {
        required_limits: out.limits,
        ..RendererDescriptor::default()
    };
    let features: Vec<Box<dyn RenderFeature>> = vec![
        Box::new(Scene3d::new().with_executor(&executor)),
        Box::new(Upscale::new()),
        Box::new(Smooth::new()),
    ];
    let mut renderer = Renderer::new(adapter, &desc, features)?;
    let mut settings = out.gpu.settings();
    settings.set(PbrSettings {
        tier: one.tier,
        ..PbrSettings::default()
    });
    settings.set(one.mode);
    settings.set(if one.scale < 1.0 {
        RenderResolution::Scale(one.scale)
    } else {
        RenderResolution::Native
    });
    settings.set(ShadowSettings {
        max_views_per_frame: 64,
        ..ShadowSettings::default()
    });
    renderer.apply_settings(settings)?;
    let size = out.size;
    let surface = renderer.add_offscreen_surface(&SurfaceDesc {
        width: size.0,
        height: size.1,
        ..SurfaceDesc::default()
    })?;
    let mut camera = Camera {
        tonemapping: Tonemapping::AgX,
        ..famous_camera(RenderTarget::Surface(surface))
    };
    let mut commands = renderer.commands();
    if one.glass {
        alphas_with(&mut commands, true)?;
    } else {
        famous(&mut commands)?;
    }
    let _ = commands.spawn_light(Light::Directional(DirectionalLight {
        shadows: true,
        ..DirectionalLight::default()
    }));
    let id = commands.spawn_camera(camera);
    let place = |at: [f64; 3], turn: f32, scale: f32| {
        let turn = Quat::from_rotation_y(turn);
        LargeTransform::new(DVec3::from_array(at), turn, Vec3::splat(scale))
    };
    let mut movers = Vec::new();
    if one.moves {
        let gold = commands.add_material(MaterialDesc {
            base_color: LinearRgba::rgb(0.95, 0.65, 0.3),
            metallic: 1.0,
            roughness: 0.3,
            ..MaterialDesc::default()
        });
        for mesh in [models::suzanne()?, models::teapot(12)?] {
            let mesh = commands.add_mesh(mesh);
            let at = place([0.0, 1.0, 3.0], 0.0, 0.8);
            movers.push(commands.spawn_mesh(MeshInstance::new(mesh, gold, at)));
        }
    }
    renderer.apply(commands)?;
    let mode = QualityMode::new(one.tier, one.mode);
    let picture = steady_picture(
        name,
        &mut renderer,
        pool,
        surface,
        (mode, one.scale >= 1.0),
        |c, frame| {
            let t = f64::from(frame) / 60.0;
            camera.cuts = 1;
            if one.moves {
                camera.position = DVec3::new(0.4 - t * 1.5, 3.4, 9.5);
                if let [suzanne, teapot] = movers[..] {
                    let at = [-3.0 + t * 8.0, 1.2, 3.2];
                    c.set_mesh_transform(suzanne, place(at, 0.4, 0.8));
                    let at = [3.4, 1.0, 3.4];
                    c.set_mesh_transform(teapot, place(at, t as f32 * 5.0, 0.5));
                }
            }
            c.update_camera(id, camera);
        },
    )
    .map_err(|err| format!("{name}: {err}"))?;
    out.save(name, size, "rgba8", &picture.pixels)
}

/// Waits for a mode, also for whether the scene has all pixels of the view. Then 24 frames, each after `change`,
/// and a screenshot of the last one.
fn steady_picture(
    name: &str,
    renderer: &mut Renderer,
    pool: &ThreadPool,
    surface: SurfaceId,
    (mode, native): (QualityMode, bool),
    mut change: impl FnMut(&mut SceneCommands, u32),
) -> Res<Screenshot> {
    let size = renderer
        .surface_configuration(surface)
        .map(|of| (of.width, of.height))
        .ok_or("no surface")?;
    let mut input = FrameInput::fixed(0, 1.0 / 60.0);
    let start = std::time::Instant::now();
    // The time stands still until everything is there. Shadows of lamps come one after the other and need a quarter
    // of a second to be as dark as they are; an exposure measured before that would still be seen at the end.
    let mut rests = 0;
    loop {
        let report = renderer.render(pool, &input)?;
        let expected = |w: &RenderWarning| {
            matches!(w, RenderWarning::LimitsReduced { .. }) || keeps_the_picture(name, w)
        };
        if !report.warnings.iter().all(expected) || !report.quarantined.is_empty() {
            return Err(format!("{:?} {:?}", report.warnings, report.quarantined).into());
        }
        let settled = renderer
            .frame_data::<QualityStates>()
            .is_some_and(|states| {
                states.modes().iter().all(|state| state.waiting == 0)
                    && states.cameras().all(|(_, drawn)| {
                        drawn.mode == mode && (drawn.scene_size == size) == native
                    })
            });
        let shadows = report.counters.shadows;
        rests = if settled && shadows.drawn == 0 && shadows.postponed == 0 {
            rests + 1
        } else {
            0
        };
        if rests > 20 {
            break;
        }
        if start.elapsed().as_secs() > 60 {
            let states = renderer.frame_data::<QualityStates>();
            return Err(format!("{mode:?} never came: {states:?}, {shadows:?}").into());
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    for frame in 0..24u32 {
        let mut commands = renderer.commands();
        change(&mut commands, frame);
        renderer.apply(commands)?;
        if frame == 23 {
            renderer.screenshot(surface)?;
        }
        let _ = renderer.render(pool, &input)?;
        input = input.next(1.0 / 60.0);
    }
    renderer.wait_idle()?;
    Ok(renderer.poll_screenshot().ok_or("no screenshot")??)
}

/// The four levels of quality: the [`famous`] models with a teapot of chrome and a row of posts
/// that goes 180 m away, in the light of a low sun and of lamps.
fn quality_scenes(adapter: &Adapter, pool: &ThreadPool, out: &mut Output<'_>) -> Res<()> {
    for (day, light) in [(true, "sun"), (false, "lamps")] {
        for quality in QualityLevel::ALL {
            let name = format!("quality_{light}_{}", quality.name());
            let named = |part: Option<&str>| part.is_some_and(|part| name.contains(part));
            // An atlas of 8192 texels is not in the least limits, and the level has a smaller one.
            let most = out.limits.map_or(u32::MAX, |l| l.max_texture_dimension_2d);
            let fits = quality < QualityLevel::Ultra || most >= 8192;
            if (out.only.is_some() && !named(out.only)) || named(out.skip) || !fits {
                continue;
            }
            quality_scene(adapter, pool, out, quality, day)
                .and_then(|(size, pixels)| out.save(&name, size, "rgba8", &pixels))
                .map_err(|err| format!("{name}: {err}"))?;
        }
    }
    Ok(())
}

fn quality_scene(
    adapter: &Adapter,
    pool: &ThreadPool,
    out: &Output<'_>,
    quality: QualityLevel,
    day: bool,
) -> Res<((u32, u32), Vec<u8>)> {
    let executor = Executor::new(pool, AsyncConfig::default())?;
    let desc = RendererDescriptor {
        required_limits: out.limits,
        ..RendererDescriptor::default()
    };
    let scene = Scene3d::new()
        .with_executor(&executor)
        .with_lighting_inputs();
    let features: Vec<Box<dyn RenderFeature>> = vec![
        Box::new(scene),
        Box::new(AmbientOcclusion::new()),
        Box::new(Upscale::new()),
        Box::new(Develop::new()),
        Box::new(Smooth::new()),
    ];
    let mut renderer = Renderer::new(adapter, &desc, features)?;
    let mut settings = renderer.quality_settings(quality);
    out.gpu.put(&mut settings);
    renderer.apply_settings(settings)?;
    let surface = renderer.add_offscreen_surface(&SurfaceDesc {
        width: out.size.0,
        height: out.size.1,
        ..SurfaceDesc::default()
    })?;
    let mut commands = renderer.commands();
    let c = &mut commands;
    famous(c)?;
    let teapot = c.add_mesh(models::teapot(12)?);
    let post = c.add_mesh(MeshData::cuboid(Vec3::new(0.5, 6.0, 0.5))?);
    let chrome = c.add_material(MaterialDesc {
        base_color: LinearRgba::rgb(0.75, 0.77, 0.8),
        metallic: 1.0,
        roughness: 0.03,
        ..MaterialDesc::default()
    });
    let wood = c.add_material(MaterialDesc {
        base_color: LinearRgba::rgb(0.4, 0.27, 0.16),
        ..MaterialDesc::default()
    });
    let mut put = |mesh, material, at: [f64; 3]| {
        let at = LargeTransform::from_translation(DVec3::from_array(at));
        let _ = c.spawn_mesh(MeshInstance::new(mesh, material, at));
    };
    put(teapot, chrome, [6.6, 0.0, 0.4]);
    for i in 0..18 {
        put(post, wood, [-9.0, 3.0, -10.0 * f64::from(i)]);
    }
    if day {
        c.set_environment(Environment {
            atmosphere: Some(Atmosphere::default()),
            surroundings: Surroundings::Sky,
            ground: Some(LinearRgba::rgb(0.16, 0.15, 0.1)),
            ..Environment::default()
        });
        let _ = c.spawn_light(Light::Directional(DirectionalLight {
            direction: Vec3::new(0.8, -0.35, -0.45),
            illuminance: Atmosphere::SUN,
            shadows: true,
            ..DirectionalLight::default()
        }));
    } else {
        lit_night(c, Some(1.0))?;
    }
    let mut camera = Camera {
        exposure: Exposure::Auto(AutoExposure::default()),
        tonemapping: Tonemapping::AgX,
        ..famous_camera(RenderTarget::Surface(surface))
    };
    let id = c.spawn_camera(camera);
    renderer.apply(commands)?;
    // Without surroundings there is nothing that `High` would do better.
    let tier = if day {
        quality.into()
    } else {
        PbrTier::from(quality).min(PbrTier::Medium)
    };
    let mode = QualityMode::new(tier, quality.into());
    let native = RenderResolution::from(quality) == RenderResolution::Native;
    let picture = steady_picture(
        "reference",
        &mut renderer,
        pool,
        surface,
        (mode, native),
        |c, _| {
            camera.cuts = 1;
            c.update_camera(id, camera);
        },
    )?;
    Ok(((picture.width, picture.height), picture.pixels))
}

/// The color chart with every tone curve, and the places of `docs/light-reference.md`.
fn references(adapter: &Adapter, pool: &ThreadPool, out: &mut Output<'_>) -> Res<()> {
    for place in Place::ALL {
        let known = place.scene();
        let curves: &[_] = if place == Place::Chart {
            &CURVES
        } else {
            &[("", Tonemapping::AgX)]
        };
        for &(curve, tonemapping) in curves {
            let name = format!("reference_{}_{curve}", place.name());
            let setup = |c: &mut SceneCommands, target| {
                let _ = known.spawn(c)?;
                let _ = c.spawn_camera(Camera {
                    tonemapping,
                    ..known.camera(target)
                });
                Ok(())
            };
            let name = name.trim_end_matches('_');
            scene(adapter, pool, out, name, false, setup, |_| {})?;
        }
    }
    Ok(())
}

/// Sprites (roadmap M4a): the first ones without any 3D feature, the last ones in and over a 3D scene.
fn sprite_scenes(adapter: &Adapter, pool: &ThreadPool, out: &mut Output<'_>) -> Res<()> {
    type Setup = fn(&mut SceneCommands, RenderTarget) -> Res<()>;
    let nothing = |_: &mut SceneCommands| {};
    out.size = SIZE;
    let alone: [(&str, bool, Setup); 19] = [
        ("sprites_order", true, sprites::order),
        ("sprites_blend", false, sprites::blends),
        ("sprites_turns", false, sprites::turns),
        ("sprites_edges", false, sprites::edges),
        ("sprites_views", true, sprites::views),
        ("sprites_pixels", true, |c, t| {
            sprites::pixels(c, t, PixelFit::Letterbox, false)
        }),
        ("sprites_pixels_cut", false, |c, t| {
            sprites::pixels(c, t, PixelFit::Cut, false)
        }),
        ("sprites_pixels_over", true, |c, t| {
            sprites::pixels(c, t, PixelFit::Letterbox, true)
        }),
        ("kinds_maps", true, kinds::maps),
        ("kinds_slices", true, kinds::slices),
        ("kinds_texts", true, kinds::texts),
        ("kinds_shapes", true, kinds::shapes),
        ("kinds_pixels", true, kinds::pixels),
        ("lit_2d_figures", true, lit::figures),
        ("lit_2d_mixed", true, lit::mixed),
        ("lit_2d_pixels", true, lit::pixels),
        ("lit_2d_figures_shadows", false, lit::figures_shadows),
        ("lit_2d_mixed_shadows", false, lit::mixed_shadows),
        ("lit_2d_pixels_shadows", false, lit::pixels_shadows),
    ];
    for (name, pick, setup) in alone {
        let shown = Shown {
            name,
            pick,
            flat: Some(true),
        };
        shown_scene(adapter, pool, out, &shown, setup, nothing)?;
    }
    out.size = LARGE;
    let default = out.quality;
    for (name, night, quality) in [
        ("sprites_models", false, None),
        ("sprites_models_lamps", true, None),
        (
            "sprites_models_scaled",
            false,
            Some((
                PbrTier::Medium,
                AntiAliasing::Msaa4,
                RenderResolution::Scale(0.5),
            )),
        ),
    ] {
        out.quality = quality;
        let shown = Shown {
            name,
            pick: true,
            flat: Some(false),
        };
        let setup = |c: &mut SceneCommands, target| {
            famous(c)?;
            let mut camera = famous_camera(target);
            let mut white = 8000.0;
            if night {
                famous_night(c)?;
                camera.exposure = Exposure::Ev100(4.0);
                white = 12.0;
            } else {
                let _ = c.spawn_light(Light::Directional(DirectionalLight::default()));
            }
            let _ = c.spawn_camera(camera);
            sprites::composition(c, target, white)
        };
        shown_scene(adapter, pool, out, &shown, setup, nothing)?;
    }
    out.quality = default;
    let shown = Shown {
        name: "kinds_models",
        pick: true,
        flat: Some(false),
    };
    let setup = |c: &mut SceneCommands, target| {
        famous(c)?;
        let _ = c.spawn_light(Light::Directional(DirectionalLight::default()));
        let _ = c.spawn_camera(famous_camera(target));
        kinds::composition(c, target, 8000.0)
    };
    shown_scene(adapter, pool, out, &shown, setup, nothing)?;
    for (name, night) in [("lit_2d_models", false), ("lit_2d_models_lamps", true)] {
        let shown = Shown {
            name,
            pick: true,
            flat: Some(false),
        };
        let setup = |c: &mut SceneCommands, target| {
            famous(c)?;
            let mut camera = famous_camera(target);
            if night {
                famous_night(c)?;
                camera.exposure = Exposure::Ev100(4.0);
            } else {
                let _ = c.spawn_light(Light::Directional(DirectionalLight::default()));
            }
            let _ = c.spawn_camera(camera);
            lit::composition(c)
        };
        shown_scene(adapter, pool, out, &shown, setup, nothing)?;
    }
    Ok(())
}

fn run(options: &Options) -> Res<()> {
    let (_instance, adapter) = options.gpu.open()?;
    println!("{}", options.gpu.describe(&adapter));
    let pool = ThreadPool::new(PoolConfig::default().with_workers(options.workers))?;
    std::fs::create_dir_all(&options.out)?;
    let mut out = Output {
        dir: &options.out,
        gpu: &options.gpu,
        picks: String::new(),
        sprite_picks: String::new(),
        kind_picks: String::new(),
        lit_picks: String::new(),
        limits: options.minimum_limits.then(|| {
            let mut limits = DeviceRequirements::minimum().limits;
            // A mesh has to fit into a binding, and the teapot is larger than the base needs.
            limits.max_storage_buffer_binding_size = 1 << 20;
            // And the HDR image that is read back into a buffer.
            limits.max_buffer_size = 16 << 20;
            // Every device has 4, and what smooths over time needs 3.
            limits.max_color_attachments = 3;
            limits
        }),
        size: SIZE,
        only: options.only.as_deref(),
        skip: options.skip.as_deref(),
        fade: false,
        quality: None,
        shadows: None,
        occlusion: None,
        develop: None,
        probes: false,
        pictures: false,
    };
    let nothing = |_: &mut SceneCommands| {};

    for (name, layout) in LAYOUTS {
        for (suffix, object_ids) in [("", false), ("_ids", true)] {
            scene(
                &adapter,
                &pool,
                &mut out,
                &format!("lit_{name}{suffix}"),
                object_ids,
                |c, target| {
                    objects(c, layout)?;
                    let _ = c.spawn_camera(Camera {
                        object_ids,
                        ..camera(target)
                    });
                    Ok(())
                },
                nothing,
            )?;
        }
        for (mode, object_ids, debug_view) in [
            ("lamps", false, DebugView::None),
            ("lamps_ids", true, DebugView::None),
            ("clusters", false, DebugView::LightsPerCluster),
        ] {
            scene(
                &adapter,
                &pool,
                &mut out,
                &format!("{mode}_{name}"),
                object_ids,
                |c, target| {
                    objects(c, layout)?;
                    lamps(c);
                    let _ = c.spawn_camera(Camera {
                        object_ids,
                        debug_view,
                        ..camera(target)
                    });
                    Ok(())
                },
                nothing,
            )?;
        }
        for (mode, debug_view) in [
            ("normals", DebugView::Normals),
            ("overdraw", DebugView::Overdraw),
            ("wire", DebugView::Wireframe),
            ("id_view", DebugView::ObjectIds),
        ] {
            scene(
                &adapter,
                &pool,
                &mut out,
                &format!("{mode}_{name}"),
                false,
                |c, target| {
                    objects(c, layout)?;
                    let _ = c.spawn_camera(Camera {
                        debug_view,
                        ..camera(target)
                    });
                    Ok(())
                },
                nothing,
            )?;
        }
    }
    for (name, object_ids) in [("sky", false), ("sky_ids", true)] {
        scene(
            &adapter,
            &pool,
            &mut out,
            name,
            false,
            |c, target| {
                let _ = c.spawn_camera(Camera {
                    background: Background::Sky,
                    object_ids,
                    ..camera(target)
                });
                Ok(())
            },
            nothing,
        )?;
    }
    let compact = LAYOUTS[0].1;
    scene(
        &adapter,
        &pool,
        &mut out,
        "outline",
        true,
        |c, target| {
            objects(c, compact)?;
            let _ = c.spawn_camera(Camera {
                object_ids: true,
                ..camera(target)
            });
            for (group, objects, color, width) in [
                (0, vec![11], [1.0, 0.5, 0.05, 1.0], 3.0),
                (1, vec![12, 15], [1.0, 1.0, 1.0, 0.6], 1.5),
                (2, vec![13], [0.1, 0.9, 0.4, 0.9], 8.0),
                (3, vec![14], [0.9, 0.1, 0.9, 1.0], 0.4),
            ] {
                let [r, g, b, a] = color;
                c.set_outline(
                    group,
                    Outline::new(objects, LinearRgba::new(r, g, b, a)).with_width(width),
                );
            }
            Ok(())
        },
        nothing,
    )?;
    scene(
        &adapter,
        &pool,
        &mut out,
        "debug_lines",
        false,
        |c, target| {
            objects(c, compact)?;
            let _ = c.spawn_camera(camera(target));
            Ok(())
        },
        shapes,
    )?;
    scene(
        &adapter,
        &pool,
        &mut out,
        "grid",
        false,
        |c, target| {
            objects(c, compact)?;
            let _ = c.spawn_camera(camera(target));
            Ok(())
        },
        |c| {
            c.debug_grid(Grid {
                height: -0.6,
                ..Grid::default()
            })
        },
    )?;
    // The output pass with a viewport offset: two cameras side by side over the sky.
    scene(
        &adapter,
        &pool,
        &mut out,
        "split",
        false,
        |c, target| {
            objects(c, compact)?;
            for (order, x) in [(0, 0.0), (1, 0.5)] {
                let _ = c.spawn_camera(Camera {
                    viewport: Some(Rect::from_min_size(Vec2::new(x, 0.1), Vec2::new(0.5, 0.8))),
                    background: Background::Sky,
                    order,
                    ..camera(target)
                });
            }
            Ok(())
        },
        nothing,
    )?;
    scene(&adapter, &pool, &mut out, "ui", false, ui, nothing)?;
    out.size = options.size;
    for (name, debug_view, outlined) in [
        ("models", DebugView::None, false),
        ("models_outline", DebugView::None, true),
        ("models_normals", DebugView::Normals, false),
        ("models_wire", DebugView::Wireframe, false),
    ] {
        scene(
            &adapter,
            &pool,
            &mut out,
            name,
            outlined,
            |c, target| {
                famous(c)?;
                let _ = c.spawn_light(Light::Directional(DirectionalLight::default()));
                let _ = c.spawn_camera(Camera {
                    debug_view,
                    object_ids: outlined,
                    ..famous_camera(target)
                });
                if outlined {
                    let orange = LinearRgba::rgb(1.0, 0.5, 0.05);
                    let green = LinearRgba::new(0.1, 0.9, 0.4, 0.9);
                    c.set_outline(0, Outline::new(vec![21, 24], orange).with_width(3.0));
                    c.set_outline(1, Outline::new(vec![25], green).with_width(5.0));
                }
                Ok(())
            },
            nothing,
        )?;
    }
    for (name, debug_view) in [
        ("models_lamps", DebugView::None),
        ("models_clusters", DebugView::LightsPerCluster),
    ] {
        scene(
            &adapter,
            &pool,
            &mut out,
            name,
            false,
            |c, target| {
                famous(c)?;
                famous_night(c)?;
                let _ = c.spawn_camera(Camera {
                    debug_view,
                    exposure: Exposure::Ev100(4.0),
                    ..famous_camera(target)
                });
                Ok(())
            },
            nothing,
        )?;
    }
    tones(&adapter, &pool, &mut out)?;
    for (name, debug_view, night, fade) in [
        ("lod_levels", DebugView::None, false, false),
        ("lod_levels_wire", DebugView::Wireframe, false, false),
        ("lod_levels_night", DebugView::None, true, false),
        ("lod_fade", DebugView::None, false, true),
        ("lod_fade_night", DebugView::None, true, true),
        ("lod_fade_ids", DebugView::ObjectIds, false, true),
        ("lod_fade_view", DebugView::LodLevels, false, true),
        ("lod_fade_wire", DebugView::Wireframe, false, true),
    ] {
        out.fade = fade;
        let height = out.size.1;
        let places = std::cell::RefCell::new(Vec::new());
        scene(
            &adapter,
            &pool,
            &mut out,
            name,
            fade,
            |c, target| {
                places.replace(levels(c, target, fade.then_some(height))?);
                let camera = levels_camera(target);
                let mut exposure = camera.exposure;
                if night {
                    famous_night(c)?;
                    exposure = Exposure::Ev100(4.0);
                } else {
                    let _ = c.spawn_light(Light::Directional(DirectionalLight::default()));
                }
                let _ = c.spawn_camera(Camera {
                    debug_view,
                    exposure,
                    ..camera
                });
                Ok(())
            },
            |c| {
                for (id, place) in places.borrow().iter().filter(|_| fade) {
                    c.set_mesh_transform(*id, *place);
                }
            },
        )?;
    }
    out.fade = false;
    for (name, debug_view) in [
        ("lod_far", DebugView::None),
        ("lod_far_view", DebugView::LodLevels),
        ("lod_far_wire", DebugView::Wireframe),
    ] {
        scene(
            &adapter,
            &pool,
            &mut out,
            name,
            true,
            |c, target| {
                far(c)?;
                let _ = c.spawn_light(Light::Directional(DirectionalLight::default()));
                let _ = c.spawn_camera(Camera {
                    position: DVec3::new(0.0, 5.0, 6.0),
                    rotation: Quat::from_rotation_x(-0.2),
                    background: Background::Sky,
                    debug_view,
                    tonemapping: Tonemapping::None,
                    ..Camera::new(target)
                });
                Ok(())
            },
            nothing,
        )?;
    }
    for (name, night, near, tangents, debug_view) in [
        ("maps", false, false, false, DebugView::None),
        ("maps_tangents", false, false, true, DebugView::None),
        ("maps_near", false, true, false, DebugView::None),
        ("maps_near_tangents", false, true, true, DebugView::None),
        ("maps_lamps", true, false, false, DebugView::None),
        ("maps_near_lamps", true, true, false, DebugView::None),
        ("maps_normals", false, false, false, DebugView::Normals),
        ("maps_wire", false, false, false, DebugView::Wireframe),
        ("maps_overdraw", false, false, false, DebugView::Overdraw),
        ("maps_id_view", false, false, false, DebugView::ObjectIds),
        ("maps_lod_view", false, false, false, DebugView::LodLevels),
        (
            "maps_clusters",
            true,
            false,
            false,
            DebugView::LightsPerCluster,
        ),
    ] {
        scene(
            &adapter,
            &pool,
            &mut out,
            name,
            false,
            |c, target| {
                mapped(c, tangents)?;
                let mut camera = famous_camera(target);
                if near {
                    camera.position = DVec3::new(1.5, 1.9, 4.6);
                    camera.rotation = Quat::from_rotation_x(-0.2);
                }
                camera.debug_view = debug_view;
                if night {
                    famous_night(c)?;
                    camera.exposure = Exposure::Ev100(4.0);
                } else {
                    let _ = c.spawn_light(Light::Directional(DirectionalLight::default()));
                }
                let _ = c.spawn_camera(camera);
                Ok(())
            },
            nothing,
        )?;
    }
    qualities(&adapter, &pool, &mut out)?;
    references(&adapter, &pool, &mut out)?;
    sprite_scenes(&adapter, &pool, &mut out)?;
    out.size = options.size;
    alpha_scenes(&adapter, &pool, &mut out)?;
    shadow_scenes(&adapter, &pool, &mut out)?;
    surrounding_scenes(&adapter, &pool, &mut out)?;
    fine_scenes(&adapter, &pool, &mut out)?;
    room_scenes(&adapter, &pool, &mut out)?;
    field_scenes(&adapter, &pool, &mut out)?;
    impostor_scenes(&adapter, &pool, &mut out)?;
    face_scenes(&adapter, &pool, &mut out)?;
    sky_scenes(&adapter, &pool, &mut out)?;
    develop_scenes(&adapter, &pool, &mut out)?;
    steady_scenes(&adapter, &pool, &mut out)?;
    quality_scenes(&adapter, &pool, &mut out)?;
    if out.only.is_none() {
        probe(&adapter, &pool, &out)?;
    }
    // Some more scenes for a folder leave its answers alone.
    if out.only.is_none() || !out.picks.is_empty() {
        std::fs::write(options.out.join("picks.txt"), &out.picks)?;
    }
    if !out.sprite_picks.is_empty() {
        std::fs::write(options.out.join("sprite_picks.txt"), &out.sprite_picks)?;
    }
    if !out.kind_picks.is_empty() {
        std::fs::write(options.out.join("kind_picks.txt"), &out.kind_picks)?;
    }
    if !out.lit_picks.is_empty() {
        std::fs::write(options.out.join("lit_picks.txt"), &out.lit_picks)?;
    }
    Ok(())
}

struct Options {
    gpu: Choice,
    workers: usize,
    minimum_limits: bool,
    out: PathBuf,
    /// Of the scenes with models.
    size: (u32, u32),
    only: Option<String>,
    skip: Option<String>,
}

fn options() -> Res<Options> {
    let mut options = Options {
        gpu: Choice::new("any"),
        workers: 4,
        minimum_limits: false,
        out: "target/passes".into(),
        size: LARGE,
        only: None,
        skip: None,
    };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if options.gpu.accept(&arg, &mut args)? {
            continue;
        }
        if arg == "--minimum-limits" {
            options.minimum_limits = true;
            continue;
        }
        let mut value = || args.next().ok_or_else(|| format!("{arg} needs a value"));
        match arg.as_str() {
            "--workers" => options.workers = value()?.parse()?,
            "--out" => options.out = value()?.into(),
            "--only" => options.only = Some(value()?),
            "--skip" => options.skip = Some(value()?),
            "--size" => {
                let value = value()?;
                let (width, height) = value.split_once('x').ok_or("--size needs WIDTHxHEIGHT")?;
                options.size = (width.parse()?, height.parse()?);
            }
            other => return Err(format!("unknown argument `{other}`").into()),
        }
    }
    Ok(options)
}

fn main() -> ExitCode {
    match options().and_then(|options| run(&options)) {
        Ok(()) => {
            let noted = NOTED.lock().map_or(0, |noted| noted.len());
            println!("{noted} warnings that change no picture");
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("pass_images: {err}");
            ExitCode::FAILURE
        }
    }
}
