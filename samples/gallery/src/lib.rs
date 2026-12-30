//! The scene of the sample extensions: teapots and Suzannes on a checkered floor, as in the comparison
//! pictures of the renderer, with each extension alone or all of them together. The program draws and
//! measures it, the tests look at it from every side.
#![allow(clippy::arithmetic_side_effects)]

use std::time::{Duration, Instant};

use std::error::Error;

use bounce_light::{BounceLight, Patch};
use pragma_renderer::core::{
    FrameInput, FrameReport, ImageData, ImageFormat, LargeTransform, LinearRgba, MaterialDesc,
    MeshData, PipelineKey, RenderFeature, RenderSettings, RenderTarget, RenderWarning, Renderer,
    RendererDescriptor, SceneCommands, SurfaceDesc, SurfaceId, Tonemapping, ViewIndex,
};
use pragma_renderer::d3::{
    Background, Camera, CameraId, DirectionalLight, Environment, Exposure, GeometryFeature, Light,
    MaterialShading, MeshInstance, MeshInstanceId, PointLight, Scene3d, Scene3dCommands,
    SelectionOutline, ShadowSettings, Sky,
};
use pragma_renderer::pragma_math::{Affine3, DVec3, Quat, Vec2, Vec3};
use pragma_renderer::pragma_rhi::Adapter;
use pragma_renderer::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer::pragma_rhi::pragma_core::tasks::{AsyncConfig, Executor};
use sdf_geometry::{SdfGeometry, SdfKind, SdfShape};
use soft_materials::{Soft, SoftTypes};
use toon_material::{Toon, ToonTypes};

/// Which GPU: `--adapter` and the settings, as in the renderer's examples.
#[allow(missing_docs)]
#[path = "../../../crates/pragma_renderer/examples/support/adapter.rs"]
pub mod adapter;
/// Frame times on the CPU and the GPU, as in the renderer's examples.
#[allow(missing_docs, clippy::unwrap_used)]
#[path = "../../../crates/pragma_renderer/examples/support/budget.rs"]
pub mod budget;
/// The Utah teapot and Suzanne.
#[allow(missing_docs)]
#[path = "../../../crates/pragma_renderer/examples/support/models/mod.rs"]
pub mod models;

/// Any error.
pub type Res<T> = Result<T, Box<dyn Error>>;

/// What the scene has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Content {
    /// Some materials have the cartoon look, and there is a banner with two sides.
    pub toon: bool,
    /// With `toon`: the banner is thin cloth with threads in its normal map, and patches of another
    /// thickness that let light through.
    pub cloth: bool,
    /// The materials that are a cartoon with `toon` are wax and skin.
    pub soft: bool,
    /// Two shapes from distance functions.
    pub sdf: bool,
    /// Light bounces off two colored walls. They stand there without it as well.
    pub bounce: bool,
    /// Lamps instead of the Sun.
    pub night: bool,
    /// Every light has shadows.
    pub shadows: bool,
    /// The meshes have levels of detail.
    pub levels: bool,
    /// The teapots are skinned.
    pub skinned: bool,
    /// `Scene3d::with_lighting_inputs`, also when nothing sets one.
    pub inputs: bool,
    /// The features of the samples are there, but they have nothing to do.
    pub idle: bool,
}

impl Content {
    /// The scene of a picture by its name; `None` for another name.
    #[must_use]
    pub fn named(name: &str) -> Option<Self> {
        let plain = Self::default();
        let all = Self {
            toon: true,
            sdf: true,
            bounce: true,
            ..plain
        };
        Some(match name {
            "plain" => plain,
            "toon" => Self {
                toon: true,
                ..plain
            },
            "cloth" => Self {
                toon: true,
                cloth: true,
                ..plain
            },
            "soft" => Self {
                soft: true,
                ..plain
            },
            "sdf" => Self { sdf: true, ..plain },
            "bounce" => Self {
                bounce: true,
                ..plain
            },
            "all" => all,
            "all_night" => Self { night: true, ..all },
            "shadows" => Self {
                shadows: true,
                ..all
            },
            "shadows_night" => Self {
                night: true,
                shadows: true,
                ..all
            },
            // Not pictures of their own: they show the cost of extensions that do nothing.
            "idle" => Self {
                inputs: true,
                idle: true,
                ..plain
            },
            _ => return None,
        })
    }
}

/// The names of the pictures.
pub const PICTURES: [&str; 10] = [
    "plain",
    "toon",
    "cloth",
    "soft",
    "sdf",
    "bounce",
    "all",
    "all_night",
    "shadows",
    "shadows_night",
];

/// The object ids of the scene.
pub mod object {
    /// A teapot of metal, on the left.
    pub const METAL: u64 = 21;
    /// Suzanne in front; a cartoon with `Content::toon`.
    pub const SUZANNE: u64 = 22;
    /// The teapot with a pattern, on the right; a cartoon with `Content::toon`.
    pub const PATTERN: u64 = 23;
    /// The banner with two sides.
    pub const BANNER: u64 = 31;
    /// The shape in front.
    pub const FRAME: u64 = 41;
    /// The ring behind it.
    pub const RING: u64 = 42;
}

/// A renderer with the scene, and an offscreen surface to look at.
#[derive(Debug)]
pub struct Gallery {
    /// The renderer.
    pub renderer: Renderer,
    /// Where the camera draws.
    pub surface: SurfaceId,
    /// The camera.
    pub camera: CameraId,
    /// What the camera is.
    pub view: Camera,
    /// The teapot and the Suzanne in front.
    pub front: [MeshInstanceId; 3],
    /// The next frame.
    pub input: FrameInput,
}

/// The material types of the samples that a scene has.
#[derive(Debug, Clone, Copy, Default)]
pub struct Types {
    /// Of `toon_material`.
    pub toon: Option<ToonTypes>,
    /// Of `soft_materials`.
    pub soft: Option<SoftTypes>,
}

/// The features for `content`, in their order, and the types of materials.
#[must_use]
pub fn features(content: Content) -> (Vec<Box<dyn RenderFeature>>, Types) {
    features_of(Scene3d::new(), content)
}

/// The same with a scene that has an executor already: quality tiers, multisampling and other resolutions
/// make their pipelines with it.
#[must_use]
pub fn features_of(mut scene: Scene3d, content: Content) -> (Vec<Box<dyn RenderFeature>>, Types) {
    let types = Types {
        toon: (content.toon || content.idle).then(|| ToonTypes::add_to(&mut scene)),
        soft: content.soft.then(|| SoftTypes::add_to(&mut scene)),
    };
    if content.bounce || content.inputs {
        scene = scene.with_lighting_inputs();
    }
    let mut features: Vec<Box<dyn RenderFeature>> = vec![Box::new(scene)];
    if content.sdf || content.idle {
        features.push(Box::new(GeometryFeature::new(SdfGeometry::default())));
    }
    if content.bounce || content.idle {
        features.push(Box::new(BounceLight::default()));
    }
    features.push(Box::new(SelectionOutline::new()));
    (features, types)
}

/// A thread pool with `workers`.
///
/// # Errors
///
/// The threads could not be started.
pub fn pool(workers: usize) -> Res<ThreadPool> {
    Ok(ThreadPool::new(
        PoolConfig::default().with_workers(workers),
    )?)
}

impl Gallery {
    /// A gallery on a device of its own, with all pipelines compiled.
    ///
    /// # Errors
    ///
    /// Any of the renderer.
    pub fn new(
        adapter: &Adapter,
        settings: RenderSettings,
        size: (u32, u32),
        content: Content,
    ) -> Res<Self> {
        let (features, types) = features(content);
        let desc = RendererDescriptor::default();
        let mut renderer = Renderer::new(adapter, &desc, features)?;
        let mut settings = settings;
        if settings.get::<ShadowSettings>().is_none() {
            // Every shadow in the first frame, also after a lost device.
            settings.set(ShadowSettings {
                max_views_per_frame: 1000,
                ..ShadowSettings::default()
            });
        }
        renderer.apply_settings(settings)?;
        let mut gallery = Self::with(renderer, types, size, content)?;
        gallery.compile()?;
        Ok(gallery)
    }

    /// The scene in a renderer that has [`features`] for `content`. Nothing is compiled yet.
    ///
    /// # Errors
    ///
    /// Any of the renderer.
    pub fn with(
        mut renderer: Renderer,
        mut types: Types,
        (width, height): (u32, u32),
        content: Content,
    ) -> Res<Self> {
        let surface = renderer.add_offscreen_surface(&SurfaceDesc {
            width,
            height,
            ..SurfaceDesc::default()
        })?;
        let mut commands = renderer.commands();
        types.toon = types.toon.filter(|_| content.toon);
        let front = scene(&mut commands, content, types)?;
        let view = Camera {
            position: DVec3::new(0.4, 3.4, 9.5),
            rotation: Quat::from_rotation_x(-0.2),
            background: Background::Sky,
            exposure: if content.night {
                Exposure::Ev100(4.0)
            } else {
                Exposure::default()
            },
            tonemapping: Tonemapping::None,
            ..Camera::new(RenderTarget::Surface(surface))
        };
        let camera = commands.spawn_camera(view);
        renderer.apply(commands)?;
        Ok(Self {
            renderer,
            surface,
            camera,
            view,
            front,
            input: FrameInput::fixed(0, 1.0 / 60.0),
        })
    }

    /// Loses the device and goes on with another, which compiles its pipelines again.
    ///
    /// # Errors
    ///
    /// Any of the renderer.
    pub fn lose_device(&mut self, adapter: &Adapter, pool: &ThreadPool) -> Res<()> {
        self.renderer.simulate_device_loss();
        match self.renderer.render(pool, &self.input) {
            Err(error) if error.is_device_lost() => {}
            other => return Err(format!("the device is not lost: {other:?}").into()),
        }
        self.renderer.recover(adapter)?;
        self.compile()
    }

    /// Compiles every pipeline that is registered and waits for them.
    ///
    /// # Errors
    ///
    /// One does not compile, or none comes for a minute: the error says which are missing and how far each of them is.
    pub fn compile(&mut self) -> Res<()> {
        let keys: Vec<PipelineKey> = self.renderer.pipeline_keys().collect();
        let pool = pool(2)?;
        let executor = Executor::new(&pool, AsyncConfig::default())?;
        self.renderer.prewarm(&keys, &executor)?;
        // They are taken over at the start of a frame. How long that takes is a matter of the machine, but as long as
        // it gets on, something comes in a minute.
        let (mut left, mut since) = (keys.len(), Instant::now());
        while since.elapsed() < Duration::from_secs(60) {
            let report = self.frame(&pool)?;
            let lost = |w: &RenderWarning| matches!(w, RenderWarning::AssetFailed { .. });
            if let Some(lost) = report.warnings.iter().find(|w| lost(w)) {
                return Err(format!("{lost:?}").into());
            }
            if !report.quarantined.is_empty() {
                return Err(format!("left out: {:?}", report.warnings).into());
            }
            let progress = self.renderer.prewarm_progress(&keys);
            if progress.failed != 0 {
                return Err(format!("pipelines failed: {progress:?}").into());
            }
            if progress.pending == 0 {
                return Ok(());
            }
            if progress.pending != left {
                (left, since) = (progress.pending, Instant::now());
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        let waiting: Vec<_> = self.renderer.pending_pipelines().collect();
        Err(format!("for a minute no pipeline came, {left} are missing: {waiting:#?}").into())
    }

    /// Renders the next frame. Warnings are the caller's to judge.
    ///
    /// # Errors
    ///
    /// Any of the renderer.
    pub fn frame(&mut self, pool: &ThreadPool) -> Res<FrameReport> {
        let report = self.renderer.render(pool, &self.input)?;
        self.input = self.input.next(1.0 / 60.0);
        Ok(report)
    }

    /// Renders `count` frames, which must have no warnings, and returns the last one's picture in
    /// RGBA with 8 bits.
    ///
    /// # Errors
    ///
    /// A warning, a feature that was left out, or any error of the renderer.
    pub fn picture(&mut self, pool: &ThreadPool, count: usize) -> Res<Vec<u8>> {
        for _ in 0..count {
            let report = self.frame(pool)?;
            if !report.warnings.is_empty() || !report.quarantined.is_empty() {
                return Err(format!("{:?} {:?}", report.warnings, report.quarantined).into());
            }
        }
        Ok(self.renderer.read_surface(self.surface)?)
    }

    /// The object at each point of a grid of `step` pixels, row by row: 0 for none.
    ///
    /// # Errors
    ///
    /// Any of the renderer, or picks that are not answered.
    pub fn objects(&mut self, pool: &ThreadPool, (w, h): (u32, u32), step: u32) -> Res<Vec<u64>> {
        let target = RenderTarget::Surface(self.surface);
        let mut asked = 0;
        for y in (step / 2..h).step_by(step as usize) {
            for x in (step / 2..w).step_by(step as usize) {
                let _ = self.renderer.pick(target, x, y);
                asked += 1;
            }
        }
        let mut found = Vec::new();
        for _ in 0..16 {
            let report = self.frame(pool)?;
            let answers = report.picks.iter();
            found.extend(answers.map(|p| (p.request.0, p.object.map_or(0, |o| o.get()))));
            if found.len() == asked {
                found.sort_unstable();
                return Ok(found.into_iter().map(|(_, object)| object).collect());
            }
        }
        Err(format!("{} of {asked} picks answered", found.len()).into())
    }

    /// The scene color of the next frame, in nits: `Rgba16Float`.
    ///
    /// # Errors
    ///
    /// Any of the renderer.
    pub fn capture(&mut self, pool: &ThreadPool, view: ViewIndex) -> Res<Vec<u8>> {
        self.renderer.capture(view)?;
        for _ in 0..8 {
            self.frame(pool)?;
            if let Some(image) = self.renderer.poll_capture() {
                return Ok(image?.pixels);
            }
        }
        Err("no capture".into())
    }
}

/// How many pixels of 4 bytes differ.
#[must_use]
pub fn differing(a: &[u8], b: &[u8]) -> usize {
    let pairs = a.chunks(4).zip(b.chunks(4));
    pairs.filter(|(a, b)| a != b).count() + a.len().abs_diff(b.len()) / 4
}

fn checker(
    commands: &mut SceneCommands,
    side: usize,
    dark: [u8; 3],
    light: [u8; 3],
) -> Res<pragma_renderer::core::TextureId> {
    let texels = (0..256 * 256)
        .flat_map(|i| {
            let odd = (i % 256 / side + i / 256 / side) % 2 == 1;
            let [r, g, b] = if odd { dark } else { light };
            [r, g, b, 255]
        })
        .collect();
    let image = ImageData::new(ImageFormat::Rgba8UnormSrgb, 256, 256, texels)?;
    Ok(commands.add_texture(image))
}

/// The normal map of round threads that cross: two channels are enough for it.
fn threads(commands: &mut SceneCommands) -> Res<pragma_renderer::core::TextureId> {
    let texels = (0..128 * 128)
        .flat_map(|i| {
            let (x, y) = (i % 128, i / 128);
            let slope = |at: usize| (at % 16) as f32 / 15.0 * 1.4 - 0.7;
            let (u, v) = if (x / 16 + y / 16) % 2 == 0 {
                (slope(x), 0.0)
            } else {
                (0.0, -slope(y))
            };
            [u, v].map(|c| ((c * 0.5 + 0.5) * 255.0).round() as u8)
        })
        .collect();
    let image = ImageData::new(ImageFormat::Rg8Unorm, 128, 128, texels)?;
    Ok(commands.add_texture(image))
}

/// The mesh with two joints, blended along y.
fn skinned(data: MeshData) -> Res<MeshData> {
    let (min, max) = data.bounds();
    let weights: Vec<_> = data
        .positions()
        .iter()
        .map(|p| {
            let t = ((p.y - min.y) / (max.y - min.y).max(1e-3)).clamp(0.0, 1.0);
            [1.0 - t, t, 0.0, 0.0]
        })
        .collect();
    let joints = vec![[0u16, 1, 0, 0]; weights.len()];
    Ok(data.with_skin(joints, weights)?)
}

/// Records the scene. The three instances in front.
fn scene(
    commands: &mut SceneCommands,
    content: Content,
    Types { toon, soft }: Types,
) -> Res<[MeshInstanceId; 3]> {
    let skin = |mesh| {
        if content.skinned {
            skinned(mesh)
        } else {
            Ok(mesh)
        }
    };
    let (teapot, suzanne) = if content.levels {
        (
            // Each level has the skin.
            models::with_levels(
                models::teapot_levels()?
                    .into_iter()
                    .map(skin)
                    .collect::<Res<_>>()?,
            )?,
            models::with_levels(models::suzanne_levels()?)?,
        )
    } else {
        (skin(models::teapot(12)?)?, models::suzanne()?)
    };
    let teapot = commands.add_mesh(teapot);
    let suzanne = commands.add_mesh(suzanne);
    let corners = [(-1.0, 1.0), (1.0, 1.0), (1.0, -1.0), (-1.0, -1.0)];
    let floor = commands.add_mesh(
        MeshData::new(
            corners
                .map(|(x, z)| Vec3::new(x * 200.0, 0.0, z * 200.0))
                .into(),
            vec![0, 1, 2, 0, 2, 3],
        )?
        .with_normals(vec![Vec3::Y; 4])?
        .with_uvs(corners.map(|(x, z)| Vec2::new(x * 50.0, z * 50.0)).into())?,
    );
    let cube = commands.add_mesh(MeshData::cube(1.0)?);
    let tiles = checker(commands, 64, [70, 80, 95], [205, 200, 190])?;
    let squares = checker(commands, 32, [170, 60, 40], [235, 225, 200])?;
    let mut material = |rgb: [f32; 3], metallic, roughness, base_color_texture| {
        let [r, g, b] = rgb;
        commands.add_material(MaterialDesc {
            base_color: LinearRgba::rgb(r, g, b),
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
    let banner = material([0.85, 0.75, 0.2], 0.0, 0.8, None);
    let walls = WALLS.map(|(_, rgb)| material(rgb, 0.0, 0.9, None));
    if let Some(types) = soft {
        for (material, look) in [(rough, Soft::SKIN), (textured, Soft::WAX)] {
            commands.set_material_shading(material, Some(look.shading(types.solid)));
        }
    }
    if let Some(types) = toon {
        let look = Toon::default();
        for material in [rough, textured] {
            commands.set_material_shading(material, Some(look.shading(types.solid)));
        }
        let look = Toon { bands: 2.0, ..look };
        let shading: MaterialShading = if content.cloth {
            let thickness = checker(commands, 32, [20; 3], [255; 3])?;
            let normal_texture = Some(threads(commands)?);
            commands.replace_material(
                banner,
                MaterialDesc {
                    base_color: LinearRgba::rgb(0.85, 0.75, 0.2),
                    roughness: 0.8,
                    normal_texture,
                    ..MaterialDesc::default()
                },
            );
            look.cloth(types, Some(thickness))
        } else {
            look.shading(types.sheet)
        };
        commands.set_material_shading(banner, Some(shading));
    }
    let mut spawn = |mesh, material, at: [f64; 3], turn: f32, scale: Vec3, object| {
        let place = LargeTransform::new(DVec3::from_array(at), Quat::from_rotation_y(turn), scale);
        commands.spawn_mesh(MeshInstance::new(mesh, material, place).with_object(object))
    };
    let one = Vec3::ONE;
    let _ = spawn(floor, ground, [0.0; 3], 0.0, one, 0);
    let front = [
        spawn(teapot, metal, [-3.6, 0.0, 0.6], -0.5, one, object::METAL),
        spawn(
            suzanne,
            rough,
            [0.1, 1.0, 1.6],
            0.25,
            one * 1.05,
            object::SUZANNE,
        ),
        spawn(teapot, textured, [3.7, 0.0, 0.2], 0.6, one, object::PATTERN),
    ];
    let mut pots = vec![front[0], front[2]];
    let _ = spawn(suzanne, metal, [-1.6, 1.9, -3.4], 0.5, one * 2.0, 24);
    pots.push(spawn(teapot, glazed, [2.0, 0.0, -4.6], 2.6, one * 1.2, 25));
    let _ = spawn(suzanne, textured, [7.2, 1.0, -5.0], -0.5, one * 1.1, 26);
    pots.push(spawn(teapot, rough, [-9.0, 0.0, -9.0], 0.0, one, 27));
    // The walls stand on both sides, a little behind the first row.
    for ((at, _), material) in WALLS.into_iter().zip(walls) {
        let _ = spawn(
            cube,
            material,
            [at.x, 1.3, at.z],
            0.0,
            Vec3::new(0.15, 2.6, 3.2),
            0,
        );
    }
    if toon.is_some() {
        let points = 25u32;
        let mut positions = Vec::new();
        let mut uvs = Vec::new();
        let mut indices = Vec::new();
        for i in 0..points {
            let t = i as f32 / (points - 1) as f32;
            let (x, z) = ((t - 0.5) * 2.4, (t * 9.0).sin() * 0.7);
            positions.extend([Vec3::new(x, 0.0, z), Vec3::new(x, 1.3, z)]);
            uvs.extend([Vec2::new(t * 3.0, 1.0), Vec2::new(t * 3.0, 0.0)]);
            if i > 0 {
                let at = i * 2;
                indices.extend([at - 2, at, at - 1, at - 1, at, at + 1]);
            }
        }
        let sheet = commands.add_mesh(MeshData::new(positions, indices)?.with_uvs(uvs)?);
        let place = LargeTransform::new(DVec3::new(-1.2, 2.9, -0.4), Quat::IDENTITY, one);
        let instance = MeshInstance::new(sheet, banner, place).with_object(object::BANNER);
        let _ = commands.spawn_mesh(instance);
    }
    if content.skinned {
        let bent = Affine3::from_rotation_translation(
            Quat::from_rotation_z(0.25),
            Vec3::new(0.2, 0.1, 0.0),
        );
        for pot in pots {
            commands.set_joint_palette(pot, &[Affine3::IDENTITY, bent])?;
        }
    }
    if content.sdf {
        let bounds = commands.add_mesh(MeshData::cube(2.0)?);
        let place = |x, y, z, turn: Quat, scale| {
            LargeTransform::new(DVec3::new(x, y, z), turn, Vec3::splat(scale))
        };
        commands.push(SdfShape {
            color: LinearRgba::rgb(0.85, 0.3, 0.1),
            roughness: 0.35,
            object: object::FRAME,
            // Suzanne's ear goes into it.
            ..SdfShape::new(
                SdfKind::Frame,
                bounds,
                place(1.75, 0.75, 1.5, Quat::from_rotation_y(0.5), 0.75),
            )
        });
        commands.push(SdfShape {
            color: LinearRgba::rgb(0.9, 0.9, 0.95),
            metallic: 1.0,
            roughness: 0.3,
            object: object::RING,
            ..SdfShape::new(
                SdfKind::Ring,
                bounds,
                place(-1.7, 0.9, 2.2, Quat::from_rotation_x(0.9), 0.9),
            )
        });
    }
    if content.bounce {
        for (at, [r, g, b]) in WALLS {
            // Several times what such a wall sends back in the Sun, to be seen in a picture.
            let nits = if content.night { 150.0 } else { 80_000.0 };
            commands.push(Patch {
                position: at + DVec3::new(-at.x.signum() * 0.1, 1.3, 0.0),
                normal: Vec3::new(-at.x.signum() as f32, 0.0, 0.0),
                radius: 1.6,
                radiance: LinearRgba::rgb(r * nits, g * nits, b * nits),
            });
        }
    }
    if content.night {
        night(commands, content.shadows);
    } else {
        let _ = commands.spawn_light(Light::Directional(DirectionalLight {
            shadows: content.shadows,
            ..DirectionalLight::default()
        }));
    }
    Ok(front)
}

/// Where the walls stand and their colors.
const WALLS: [(DVec3, [f32; 3]); 2] = [
    (DVec3::new(-5.9, 0.0, 0.4), [0.8, 0.08, 0.05]),
    (DVec3::new(6.1, 0.0, 0.2), [0.08, 0.6, 0.12]),
];

/// Lamps, and a sky with little light.
fn night(commands: &mut SceneCommands, shadows: bool) {
    for (at, [r, g, b], lumens) in [
        ([-1.7, 1.3, 2.9], [1.0, 0.6, 0.25], 1_500.0),
        ([2.4, 0.7, 2.9], [0.3, 0.55, 1.0], 1_200.0),
        ([0.4, 3.4, -1.6], [1.0, 0.85, 0.7], 3_000.0),
        ([5.0, 1.8, -2.6], [1.0, 0.25, 0.2], 1_500.0),
        ([-6.2, 1.2, -4.4], [0.3, 1.0, 0.4], 2_000.0),
    ] {
        let _ = commands.spawn_light(Light::Point(PointLight {
            position: DVec3::from_array(at),
            color: LinearRgba::rgb(r, g, b),
            lumens,
            shadows: shadows.then_some(1.0),
            ..PointLight::default()
        }));
    }
    let _ = commands.spawn_light(Light::Directional(DirectionalLight {
        illuminance: 0.3,
        shadows,
        ..DirectionalLight::default()
    }));
    let gray = |nits| LinearRgba::rgb(nits, nits, nits * 1.5);
    commands.set_environment(Environment {
        sky: Sky {
            zenith: gray(0.4),
            horizon: gray(0.8),
            ground: gray(0.3),
        },
        ..Environment::default()
    });
}
