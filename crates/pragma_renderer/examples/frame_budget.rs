//! Reference measurements to compare devices and versions on one machine: scenes that each stress
//! one part of the data and draw path, and the creation of renderers and pipelines.
//! `views_pick --budget` measures its own scene in the same way and prints the same lines.
//!
//! ```text
//! cargo run --release -p pragma_renderer --example frame_budget -- --adapter any
//! ```
//!
//! Every scene is on an offscreen surface, 1280 by 720 unless `--size WIDTHxHEIGHT` says otherwise, and nothing in it depends on time or chance:
//!
//! - `batches`: 40 meshes times 50 materials, two objects of each pair; the camera turns.
//!   `--batches N` takes fewer or more materials.
//! - `still`, `moving`: 10,000 static objects of 10 meshes and 10 materials over 4 km, with a
//!   camera that stands and one that flies.
//! - `crowd`: the same objects and flight, 1,000 of the objects move in every frame.
//! - `churn`: the same objects and flight, 100 of them are replaced in every frame.
//! - `materials`, `textures`: 2,000 objects of 40 meshes and 286 materials, which share 4 textures
//!   or have one each.
//! - `maps`: the same with a normal map and a packed map for each material, a thousand textures more.
//! - `meshes`: 500 small meshes, 4 objects of each.
//! - `views`: 2,500 objects in four views with flying cameras.
//!
//! Scenes larger than what a camera sees, for culling. A cube of 8 km holds 100,000 objects unless
//! something else is said, and the camera flies and turns in the middle of it:
//!
//! - `world`: it sees about 7% of the objects.
//! - `overview`: it sees all of them from outside, the worst case.
//! - `around`: four views to four sides.
//! - `fleets`: 10,000 objects and 1,000 spatial frames of 40 objects, 200 of the frames move.
//! - `traffic`: 40,000 objects and 200 spatial frames of 40; in every frame 100 objects and 4
//!   spatial frames with their objects are replaced.
//! - `dust`: 40,000 objects smaller than a pixel, all in front of the camera.
//! - `yard`: 20,000 objects within 1 km, about one cell.
//!
//! Scenes at night, for lamps and the depth prepass:
//!
//! - `lamps`: a map of 120 m with walls, 3,000 props and 48 lamps; the camera walks and turns.
//! - `city`: 1,000 lamps and 8,000 props over 1 km; most lamps are out of view.
//! - `convoy`: 80 vehicles in moving spatial frames, each with 12 objects, two headlights and a
//!   lantern, among 3,000 props.
//! - `panels`: 40 panels one behind the other that fill the view, the farthest drawn first, with 24
//!   lamps: the most overdraw.
//! - `lampviews`: `lamps` in four views.
//! - `statues`: 600 Utah teapots and Suzannes and 36 lamps on a map of 60 m: many small triangles.
//!
//! - `court`: the same map, where 40 of the statues walk around.
//!
//! Materials that fill the picture:
//!
//! - `relief`: teapots and Suzannes in front of a wall by the Sun and eight lamps. `--maps none|normal|all`
//!   gives them no maps, a normal map, or all of them (as without it), `--tangents` takes the tangents of
//!   the vertices instead of those of the pixels.
//!
//! Levels of detail:
//!
//! - `parade`: 6,000 Utah teapots and Suzannes with their levels from 3 m to 700 m in front of the
//!   camera, which walks towards them. `--no-lod` keeps the finest level, for comparison.
//!
//! Sprites, in a program without the 3D features; `--scene flats` measures all of them:
//!
//! - `sprites1k`, `sprites10k`, `sprites100k`: as many sprites that stay, all in view.
//! - `moving1k`, `moving10k`, `moving100k`: the same, all of them move in every frame.
//! - `instant10k`: 10,000 sprites that the program gives anew in every frame, unchanged.
//! - `lamps4`, `lamps400`: the 10,000 sprites with a normal map in the light of as many lamps;
//!   `tilelamps4`, `tilelamps400`: `tilemap` in the same way.
//! - `tilemap`: two maps of 4096 by 4096 tiles over each other, 120 by 67 tiles in view; `scrolling`: the
//!   camera moves over them; `digging`: and 100 tiles change in every frame.
//! - `text8k`, `outlined8k`: 7,680 glyphs of distances in 192 texts, without and with an outline.
//! - `shapes1k`, `shapes10k`: as many shapes of every form with a border.
//! - `walls8`: ground and walls of tiles and 200 sprites in the light of 8 lamps that each reach a third of the
//!   picture; `walls8shade`: the walls and sprites throw shadows; `walls8walk`, `walls8shadewalk`: the sprites walk, so
//!   that what stops light and the shadows of all lamps are made in every frame; `walls8pan`, `walls8shadepan`: the
//!   camera moves instead; `walls32`, `walls32shade`: 32 lamps, 8 of them with shadows.
//! - `moonlight`, only when it is asked for: teapots under half a picture of night, three times: the air alone
//!   (`moonlight_off`), with stars, a Milky Way and a full moon (`moonlight_still`), and with all of them moving
//!   (`moonlight_moving`).
//! - `rooms`, only when it is asked for: two rooms with teapots and Suzannes and three lamps: as they are
//!   (`rooms_off`), with a picture in front of a lamp (`rooms_pattern`), with two reflection probes that are ready
//!   (`rooms_probes`) and that are caught again all the time (`rooms_catching`), in the tier `High` with the probes
//!   (`rooms_high`), and with lacquer and velvet on two things (`rooms_layers`). The last two need `--tier high`.
//! - `groups`, only when it is asked for: a field of 1,000, 10,000 and 100,000 teapots and Suzannes as two instance
//!   groups (`group1k` and so on) and as single objects (`single1k`), and again with a tenth of them moving in
//!   every frame (`hopgroup1k`, `hopsingle1k`; the last two are `hopgroup100` and `hopsingle100`).
//! - `impostors`, only when it is asked for: a field of 10,000 and 100,000 of them in groups whose far ones are
//!   meshes with 64 triangles (`levels10k`) or, below 24 pixels, pictures (`pictures10k`), and with a material that changes twice in a
//!   second, so that the pictures are taken again (`taking10k`).
//! - `start`: from an adapter to the first picture, in time and memory, with sprites and UI alone and with
//!   everything.
//!
//! `--shadows none|all|still` gives shadows to no light (as without it), to the sun and all lamps, or to all of
//! them where what does not move says so (`MeshInstance::is_static`).
//! `--soft-sun` makes the shadows of the sun softer with the distance of what casts them (`ShadowSettings::soft_sun`),
//! where the edges are smoothed over time; `sunyard` shows it best.
//! `--around none|sky|image` is what surfaces mirror and get their ambient light from; at night `image` is as `sky`.
//! `--occlusion off|low|medium|high` takes ambient light from where things are near each other.
//! `--air none|still|moving` puts the sky of an atmosphere over the scenes by day, with its haze and the color of
//! its sun; in `relief` the sun can move in every frame. The scenes at night have none.
//! `--develop exposure,bloom,local` turns on what `Develop` does, one or more of them, for every view.
//! `--passes` prints what every pass takes of the GPU too, and in how many frames it was if not in all. The CPU then
//! also records the frames, so take its times from a run without.
//! `--try NAME[,NAME]` measures with the experiments of `docs/speed.md`: a change of the renderer that may be faster
//! (the picture stays), or a probe that leaves something out to say what it costs (the picture is wrong).
//! `--no-lights` leaves the lamps at night dark: what the lights cost is the difference.
//! `--tonemap reinhard|aces|agx` puts a tone curve on every view and `--fog` a fog with a visibility of
//! 2 km into every scene; without them the views have neither.
//!
//! Quality: `--tier low|medium|high`, `--samples 1|4` and `--scale 0.5` to `1` of every view; the frames before
//! the measurement wait for the pipelines of that mode. `--upscaler filter|edges|sharp` says how a smaller scene gets
//! to full size: by the renderer's own filter, by `Upscale`, or by that with its sharpening, as without the option.
//! `--smooth temporal` smooths the edges over time, and also brings a smaller scene
//! to full size.
//!
//! `--shade-field 128` to `2048`, `--shade-rays 256` to `4096` and `--shade-mask 1` to `8` change what the shadows of 2D
//! lamps are made of: `field_size`, `rays` and `mask_pixels` of `Shadow2dSettings`.
//!
//! `--quality low|medium|high|ultra` is a level of the library: tier, samples, scale, maps for
//! shadows, ambient occlusion and mirrors; of the scenes of sprites it changes the shadows of lamps. Options after it change single ones. What it takes of the GPU's memory is
//! in the line `GPU memory`.
//!
//! `--scene NAME` measures only that one, `--scene pipelines` only the pipelines. `--workers N` sets
//! the threads of the pool. `--no-culling` draws everything in every view, `--every-size` what is
//! smaller than a pixel too. The scenes for culling and at night take `--objects N` for another number
//! of objects or props and `--out DIR` to write their last picture. "of it culling" is the time of the
//! visibility tests and lists alone, which on the null backend is the same work.
// Measurements: small counts and placements.
#![allow(clippy::arithmetic_side_effects, clippy::cast_precision_loss)]

#[path = "support/adapter.rs"]
mod adapter;
#[path = "support/budget.rs"]
mod budget;
#[path = "support/face_budget.rs"]
mod face_budget;
#[path = "support/faces.rs"]
mod faces;
#[path = "support/field.rs"]
mod field;
#[path = "support/flats.rs"]
mod flats;
#[path = "support/groups.rs"]
mod groups;
#[path = "support/kinds.rs"]
mod kinds;
#[path = "support/lamps.rs"]
mod lamps;
#[path = "support/lampyard.rs"]
mod lampyard;
#[path = "support/lit.rs"]
mod lit;
#[path = "support/models/mod.rs"]
mod models;
#[path = "support/moonlight.rs"]
mod moonlight;
#[path = "support/parade.rs"]
mod parade;
#[path = "support/pipelines.rs"]
mod pipelines;
#[path = "support/relief.rs"]
mod relief;
#[path = "support/room_budget.rs"]
mod room_budget;
#[path = "support/rooms.rs"]
mod rooms;
#[path = "support/sprites.rs"]
mod sprites;
#[path = "support/surfaces.rs"]
mod surfaces;
#[path = "support/surround.rs"]
mod surround;
#[path = "support/worlds.rs"]
mod worlds;

use std::error::Error;
use std::path::PathBuf;
use std::process::ExitCode;

use adapter::Choice;
use budget::Budget;
use flats::{FLATS, MIXES, YARDS};
use lamps::NIGHTS;
use pragma_renderer::core::experiments;
use pragma_renderer::core::{
    AntiAliasing, AutoExposure, FrameInput, ImageData, ImageFormat, LargeTransform, LinearRgba,
    MaterialDesc, MaterialId, MeshData, MeshId, QualityLevel, RenderFeature, RenderResolution,
    RenderTarget, Renderer, SceneCommands, SurfaceDesc, SurfaceId, Tonemapping,
};
use pragma_renderer::d3::{
    AmbientOcclusion, AmbientOcclusionQuality, AmbientOcclusionSettings, Atmosphere, Camera,
    DirectionalLight, Environment, Exposure, Fog, Light, MeshInstance, MeshInstanceId, PbrSettings,
    PbrTier, QualityMode, Scene3d, Scene3dCommands, ShadowSettings, Surroundings,
    SurroundingsImage,
};
use pragma_renderer::post::{
    BloomSettings, Develop, LocalExposureSettings, Smooth, Upscale, UpscaleSettings,
};
use pragma_renderer::pragma_math::{DVec3, Quat, Rect, Vec2, Vec3};
use pragma_renderer::pragma_rhi::Adapter;
use pragma_renderer::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer::pragma_rhi::pragma_core::tasks::{AsyncConfig, Executor};
use worlds::WORLDS;

type Res<T> = Result<T, Box<dyn Error>>;

const MESHES: u32 = 40;

/// Where and how the scenes are measured.
struct Setup {
    adapter: Adapter,
    settings: Choice,
    workers: usize,
    /// Another number of objects for the scenes that are larger than a view.
    objects: Option<u32>,
    /// Where those scenes leave their last picture.
    out: Option<PathBuf>,
    /// Whether the lamps at night shine.
    lights: bool,
    /// Whether the lights have shadows, and whether things say that they stand still.
    shadows: (bool, bool),
    soft_sun: bool,
    /// What is around, and the texture of it, if it is an image.
    around: Around,
    occlusion: AmbientOcclusionQuality,
    /// Whether there is an atmosphere, and whether the sun moves.
    air: (bool, bool),
    develop: Developed,
    /// Whether the time of each pass is printed.
    passes: bool,
    /// Of the picture, in pixels.
    size: (u32, u32),
    /// Of every view.
    tonemapping: Tonemapping,
    /// Of every scene.
    fog: Option<Fog>,
    /// Of `relief`.
    maps: relief::Maps,
    tangents: bool,
    /// Of every view.
    tier: PbrTier,
    samples: AntiAliasing,
    resolution: RenderResolution,
    /// Sizes of maps, if not the default ones.
    quality: Option<QualityLevel>,
    shade: Shade,
    /// How much `Upscale` sharpens; without it the renderer filters.
    upscaler: Option<f32>,
    /// Makes the pipelines of modes other than the default one.
    executor: Executor,
}

/// Of the options for the shadows of 2D lamps.
#[derive(Default)]
struct Shade {
    field: Option<u32>,
    rays: Option<u32>,
    pixels: Option<u32>,
}

/// Of `--around`.
#[derive(Clone, Copy, PartialEq)]
enum Around {
    Nothing,
    Sky,
    Image,
}

/// Of `--develop`.
#[derive(Clone, Copy, PartialEq, Default)]
struct Developed {
    exposure: bool,
    bloom: bool,
    local: bool,
}

impl Developed {
    fn named(names: &str) -> Option<Self> {
        let mut out = Self::default();
        for name in names.split(',') {
            match name {
                "exposure" => out.exposure = true,
                "bloom" => out.bloom = true,
                "local" => out.local = true,
                _ => return None,
            }
        }
        Some(out)
    }
}

impl Setup {
    /// What is around without an image.
    fn surroundings(&self) -> Surroundings {
        match self.around {
            Around::Nothing => Surroundings::None,
            Around::Sky | Around::Image => Surroundings::Sky,
        }
    }

    fn start(&self, name: &'static str) -> Res<(Budget, Renderer)> {
        let mut settings = self.settings.settings();
        let mode = QualityMode::new(self.tier, self.samples);
        let native = self.resolution == RenderResolution::Native;
        let mut features: Vec<Box<dyn RenderFeature>> = Vec::new();
        let mut scene = Scene3d::new();
        if let Some(quality) = self.quality {
            scene.quality(quality, self.adapter.limits(), &mut settings);
        }
        if self.occlusion != AmbientOcclusionQuality::Off {
            scene = scene.with_lighting_inputs();
        }
        if mode == QualityMode::default() && native {
            features.push(Box::new(scene));
        } else {
            features.push(Box::new(scene.with_executor(&self.executor)));
            if let Some(sharpness) = self.upscaler {
                features.push(Box::new(Upscale::new()));
                settings.set(UpscaleSettings { sharpness });
            }
            if self.samples.samples() == 1 && self.samples != AntiAliasing::Off {
                features.push(Box::new(Smooth::new()));
            }
            settings.set(PbrSettings {
                tier: self.tier,
                ..PbrSettings::default()
            });
            settings.set(self.samples);
            settings.set(self.resolution);
        }
        if self.soft_sun {
            settings.change::<ShadowSettings>(|shadows| shadows.soft_sun = true);
        }
        if self.occlusion != AmbientOcclusionQuality::Off {
            features.insert(1, Box::new(AmbientOcclusion::new()));
            settings.set(AmbientOcclusionSettings {
                quality: self.occlusion,
                ..AmbientOcclusionSettings::default()
            });
        }
        if self.develop != Developed::default() {
            features.push(Box::new(Develop::new()));
            settings.set(BloomSettings {
                enabled: self.develop.bloom,
                ..BloomSettings::default()
            });
            settings.set(LocalExposureSettings {
                enabled: self.develop.local,
                ..LocalExposureSettings::default()
            });
        }
        let (mut budget, mut renderer) = Budget::start(name, &self.adapter, settings, features)?;
        budget.each_pass = self.passes;
        budget.mode = mode;
        let mut commands = renderer.commands();
        let surroundings = match self.around {
            Around::Image => Surroundings::Image(SurroundingsImage {
                intensity: 1000.0,
                ..SurroundingsImage::new(commands.add_texture(surround::image()?))
            }),
            _ => self.surroundings(),
        };
        commands.set_environment(Environment {
            surroundings,
            fog: self.fog,
            atmosphere: self.air.0.then(Atmosphere::default),
            ..Environment::default()
        });
        renderer.apply(commands)?;
        Ok((budget, renderer))
    }

    fn sun(&self) -> DirectionalLight {
        DirectionalLight {
            shadows: self.shadows.0,
            ..DirectionalLight::default()
        }
    }

    /// That of `--develop`, or this one.
    fn exposure(&self, ev: f32) -> Exposure {
        if self.develop.exposure {
            Exposure::Auto(AutoExposure::default())
        } else {
            Exposure::Ev100(ev)
        }
    }

    /// For `shadows` of a lamp.
    fn lamp_shadows(&self) -> Option<f32> {
        self.shadows.0.then_some(1.0)
    }

    /// What never moves.
    const fn still(&self, instance: MeshInstance) -> MeshInstance {
        MeshInstance {
            is_static: self.shadows.1,
            ..instance
        }
    }

    /// A camera with the tone curve of `--tonemap`.
    fn camera(&self, target: RenderTarget) -> Camera {
        Camera {
            tonemapping: self.tonemapping,
            exposure: if self.develop.exposure {
                self.exposure(0.0)
            } else {
                Exposure::default()
            },
            ..Camera::new(target)
        }
    }

    fn surface(&self) -> SurfaceDesc {
        SurfaceDesc {
            width: self.size.0,
            height: self.size.1,
            ..SurfaceDesc::default()
        }
    }

    /// Writes the picture of `surface` when `--out` asked for it.
    fn save(&self, name: &str, renderer: &mut Renderer, surface: SurfaceId) -> Res<()> {
        if let Some(dir) = &self.out {
            std::fs::create_dir_all(dir)?;
            let picture = renderer.read_surface(surface)?;
            let (width, height) = self.size;
            std::fs::write(dir.join(format!("{name}.{width}x{height}.rgba8")), picture)?;
        }
        Ok(())
    }

    fn pool(&self) -> Res<ThreadPool> {
        Ok(ThreadPool::new(
            PoolConfig::default().with_workers(self.workers),
        )?)
    }
}

fn batches(setup: &Setup, batches: u32) -> Res<()> {
    let (mut budget, mut renderer) = setup.start("batches")?;
    let surface = renderer.add_offscreen_surface(&setup.surface())?;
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
                let _ = commands.spawn_mesh(setup.still(MeshInstance::new(*mesh, *material, at)));
                place += 1;
            }
        }
    }
    let _ = commands.spawn_light(Light::Directional(setup.sun()));
    let camera = |angle: f32| Camera {
        position: DVec3::new(0.0, 0.0, 24.0),
        rotation: Quat::from_rotation_y(angle),
        ..setup.camera(RenderTarget::Surface(surface))
    };
    let view = commands.spawn_camera(camera(0.0));
    renderer.apply(commands)?;
    let pool = setup.pool()?;
    let mut input = FrameInput::fixed(0, 1.0 / 60.0);
    for frame in 0..Budget::total(&setup.adapter) {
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

/// What a scene of many objects has.
#[derive(Clone, Copy)]
struct Crowd {
    name: &'static str,
    objects: u32,
    meshes: u32,
    materials: u32,
    /// 0 for none.
    textures: u32,
    /// Each material has a normal map and a packed one.
    maps: bool,
    views: u32,
    /// The camera flies over the scene.
    fly: bool,
    /// Objects that move, and that are replaced, in every frame.
    moved: u32,
    replaced: u32,
}

const PLAIN: Crowd = Crowd {
    name: "still",
    objects: 10_000,
    meshes: 10,
    materials: 10,
    textures: 0,
    maps: false,
    views: 1,
    fly: false,
    moved: 0,
    replaced: 0,
};

const CROWDS: [Crowd; 9] = [
    PLAIN,
    Crowd {
        name: "moving",
        fly: true,
        ..PLAIN
    },
    Crowd {
        name: "crowd",
        fly: true,
        moved: 1_000,
        ..PLAIN
    },
    Crowd {
        name: "churn",
        fly: true,
        replaced: 100,
        ..PLAIN
    },
    Crowd {
        name: "materials",
        objects: 2_000,
        materials: 2_000,
        textures: 4,
        fly: true,
        ..PLAIN
    },
    Crowd {
        name: "textures",
        objects: 2_000,
        materials: 2_000,
        textures: 500,
        fly: true,
        ..PLAIN
    },
    Crowd {
        name: "maps",
        objects: 2_000,
        materials: 2_000,
        textures: 500,
        maps: true,
        fly: true,
        ..PLAIN
    },
    Crowd {
        name: "meshes",
        objects: 2_000,
        meshes: 500,
        materials: 1,
        fly: true,
        ..PLAIN
    },
    Crowd {
        name: "views",
        objects: 2_500,
        views: 4,
        fly: true,
        ..PLAIN
    },
];

impl Crowd {
    /// Object `i`: 40 m from the next one in rows of 100, `lift` above its place.
    fn instance(
        &self,
        (meshes, materials): (&[MeshId], &[MaterialId]),
        i: u32,
        lift: f64,
    ) -> Res<MeshInstance> {
        let at = DVec3::new(
            f64::from(i % 100) * 40.0 - 2_000.0,
            lift,
            f64::from(i / 100) * -40.0,
        );
        let mut transform = LargeTransform::from_translation(at);
        transform.rotation = Quat::from_rotation_y(i as f32 * 0.1);
        transform.scale = Vec3::splat(15.0);
        // Different steps, so that the objects of a mesh have several materials.
        let mesh = meshes.get((i % self.meshes) as usize);
        let material = materials.get((i / 7 % self.materials) as usize);
        let (mesh, material) = mesh.zip(material).ok_or("no content")?;
        Ok(MeshInstance::new(*mesh, *material, transform).with_object(u64::from(i) + 1))
    }

    fn content(&self, commands: &mut SceneCommands) -> Res<(Vec<MeshId>, Vec<MaterialId>)> {
        let mut meshes = Vec::new();
        for i in 0..self.meshes {
            let size = 1.0 + (i % 50) as f32 * 0.01;
            meshes.push(commands.add_mesh(MeshData::cuboid(Vec3::new(size, 1.0, 1.0))?));
        }
        let mut textures = Vec::new();
        for i in 0..self.textures {
            let texel = [(i % 256) as u8, (i / 256 * 90) as u8, 128, 255];
            textures.push(commands.add_texture(ImageData::new(
                ImageFormat::Rgba8UnormSrgb,
                4,
                4,
                texel.repeat(16),
            )?));
        }
        let mut maps = Vec::new();
        for i in 0..if self.maps { self.textures } else { 0 } {
            let normal = [128 + (i % 60) as u8, 128, 240, 255];
            let packed = [255, (i % 256) as u8, (i / 256 * 90) as u8, 255];
            maps.push([normal, packed].map(|texel| {
                ImageData::new(ImageFormat::Rgba8Unorm, 4, 4, texel.repeat(16))
                    .map(|image| commands.add_texture(image))
            }));
        }
        let maps: Vec<_> = maps
            .into_iter()
            .map(|[n, p]| Ok((n?, p?)))
            .collect::<Res<_>>()?;
        let materials = (0..self.materials)
            .map(|i| {
                let map = maps.get((i % self.textures.max(1)) as usize);
                let part = |n: u32| (i * n % 17) as f32 / 17.0;
                commands.add_material(MaterialDesc {
                    base_color: LinearRgba::rgb(part(3), part(5), part(7)),
                    base_color_texture: (self.textures > 0)
                        .then(|| textures.get((i % self.textures) as usize).copied())
                        .flatten(),
                    normal_texture: map.map(|(normal, _)| *normal),
                    metallic_roughness_texture: map.map(|(_, packed)| *packed),
                    ..MaterialDesc::default()
                })
            })
            .collect();
        Ok((meshes, materials))
    }

    fn measure(&self, setup: &Setup) -> Res<()> {
        let (mut budget, mut renderer) = setup.start(self.name)?;
        let surface = renderer.add_offscreen_surface(&setup.surface())?;
        let mut commands = renderer.commands();
        let (meshes, materials) = self.content(&mut commands)?;
        let content = (meshes.as_slice(), materials.as_slice());
        let mut ids: Vec<MeshInstanceId> = Vec::new();
        for i in 0..self.objects {
            ids.push(commands.spawn_mesh(self.instance(content, i, 0.0)?));
        }
        let _ = commands.spawn_light(Light::Directional(setup.sun()));
        let camera = |view: u32, frame: u64| {
            let way = if self.fly { frame as f64 * 0.37 } else { 0.0 };
            let half = |n: u32| Vec2::new((n % 2) as f32 * 0.5, (n / 2) as f32 * 0.5);
            Camera {
                position: DVec3::new(way, 300.0, 600.0 + way),
                rotation: Quat::from_rotation_x(-0.3 - view as f32 * 0.05),
                viewport: (self.views > 1)
                    .then(|| Rect::from_min_max(half(view), half(view) + Vec2::splat(0.5))),
                ..setup.camera(RenderTarget::Surface(surface))
            }
        };
        let cameras: Vec<_> = (0..self.views)
            .map(|view| commands.spawn_camera(camera(view, 0)))
            .collect();
        renderer.apply(commands)?;
        let pool = setup.pool()?;
        let mut input = FrameInput::fixed(0, 1.0 / 60.0);
        for frame in 0..Budget::total(&setup.adapter) {
            let mut commands = renderer.commands();
            for (view, id) in (0..).zip(&cameras) {
                commands.update_camera(*id, camera(view, frame));
            }
            let step = u32::try_from(frame)?;
            for n in 0..self.moved {
                // Every tenth object, so that they are not next to each other.
                let i = n * 10 % self.objects;
                let moved = self.instance(content, i, f64::from(step % 50) * 0.1)?;
                if let Some(id) = ids.get(i as usize) {
                    commands.set_mesh_transform(*id, moved.transform);
                }
            }
            for n in 0..self.replaced {
                let i = (step * self.replaced + n) * 37 % self.objects;
                if let Some(id) = ids.get_mut(i as usize) {
                    commands.despawn_mesh(*id);
                    *id = commands.spawn_mesh(self.instance(content, i, 1.0)?);
                }
            }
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
        Ok(())
    }
}

/// The experiments that change no shader.
const NO_SHADERS: [&str; 1] = ["wide_off"];

/// Turns the experiments of `--try` on, with their shaders.
fn start_experiments(names: &str) -> Res<()> {
    let place = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/experiments");
    let names: Vec<&str> = names.split(',').collect();
    let mut shaders: Vec<(String, Vec<u8>)> = Vec::new();
    for name in names.iter().filter(|name| !NO_SHADERS.contains(name)) {
        if !place.join(name).with_extension("patch").is_file() {
            return Err(format!("there is no experiment `{name}` in {}", place.display()).into());
        }
        for file in std::fs::read_dir(place.join(name))? {
            let file = file?;
            let shader = file.file_name().to_string_lossy().into_owned();
            if shaders.iter().any(|(other, _)| *other == shader) {
                return Err(
                    format!("two of the experiments change {shader}: one at a time").into(),
                );
            }
            shaders.push((shader, std::fs::read(file.path())?));
        }
    }
    println!(
        "experiments: {}, {} shaders",
        names.join(", "),
        shaders.len()
    );
    if !experiments::start(&names, &shaders) {
        return Err("--try can be given once, with shaders that are SPIR-V".into());
    }
    Ok(())
}

fn run() -> Res<()> {
    let (mut gpu, mut count, mut scene) = (Choice::new("null"), 2000, None);
    let (mut workers, mut objects, mut out) = (4, None, None);
    let (mut size, mut lights) = ((1280, 720), true);
    let mut shadows = (false, false);
    let mut soft_sun = false;
    let (mut around, mut occlusion) = (Around::Nothing, AmbientOcclusionQuality::Off);
    let (mut air, mut develop) = ((false, false), Developed::default());
    let mut passes = false;
    let (mut tonemapping, mut fog) = (Tonemapping::None, None);
    let (mut maps, mut tangents) = (relief::Maps::All, false);
    let (mut tier, mut samples) = (PbrTier::Medium, AntiAliasing::Off);
    let mut resolution = RenderResolution::Native;
    let (mut quality, mut shade) = (None, Shade::default());
    let mut upscaler = Some(UpscaleSettings::default().sharpness);
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if gpu.accept(&arg, &mut args)? {
            continue;
        }
        match arg.as_str() {
            "--batches" => count = args.next().ok_or("--batches needs a number")?.parse()?,
            "--workers" => workers = args.next().ok_or("--workers needs a number")?.parse()?,
            "--out" => out = Some(PathBuf::from(args.next().ok_or("--out needs a directory")?)),
            "--no-lights" => lights = false,
            "--passes" => passes = true,
            "--try" => start_experiments(&args.next().ok_or("--try needs names: a,b")?)?,
            "--shadows" => {
                shadows = match args.next().as_deref() {
                    Some("none") => (false, false),
                    Some("all") => (true, false),
                    Some("still") => (true, true),
                    _ => return Err("--shadows needs none, all or still".into()),
                }
            }
            "--soft-sun" => soft_sun = true,
            "--around" => {
                around = match args.next().as_deref() {
                    Some("none") => Around::Nothing,
                    Some("sky") => Around::Sky,
                    Some("image") => Around::Image,
                    _ => return Err("--around needs none, sky or image".into()),
                }
            }
            "--occlusion" => {
                occlusion = match args.next().as_deref() {
                    Some("off") => AmbientOcclusionQuality::Off,
                    Some("low") => AmbientOcclusionQuality::Low,
                    Some("medium") => AmbientOcclusionQuality::Medium,
                    Some("high") => AmbientOcclusionQuality::High,
                    _ => return Err("--occlusion needs off, low, medium or high".into()),
                }
            }
            "--air" => {
                air = match args.next().as_deref() {
                    Some("none") => (false, false),
                    Some("still") => (true, false),
                    Some("moving") => (true, true),
                    _ => return Err("--air needs none, still or moving".into()),
                }
            }
            "--develop" => {
                develop = args
                    .next()
                    .and_then(|names| Developed::named(&names))
                    .ok_or("--develop needs some of exposure,bloom,local")?;
            }
            "--tangents" => tangents = true,
            "--maps" => {
                maps = args
                    .next()
                    .and_then(|name| relief::Maps::named(&name))
                    .ok_or("--maps needs none, normal or all")?;
            }
            "--tonemap" => {
                tonemapping = match args.next().as_deref() {
                    Some("none") => Tonemapping::None,
                    Some("reinhard") => Tonemapping::Reinhard,
                    Some("aces") => Tonemapping::Aces,
                    Some("agx") => Tonemapping::AgX,
                    _ => return Err("--tonemap needs none, reinhard, aces or agx".into()),
                };
            }
            "--quality" => {
                let one = args.next().and_then(|name| QualityLevel::named(&name));
                let one = one.ok_or("--quality needs low, medium, high or ultra")?;
                (tier, samples) = (one.into(), one.into());
                (resolution, occlusion) = (one.into(), one.into());
                quality = Some(one);
            }
            "--shade-field" | "--shade-rays" | "--shade-mask" => {
                let value = args.next().ok_or("the options for shades need a number")?;
                let value = Some(value.parse()?);
                match arg.as_str() {
                    "--shade-field" => shade.field = value,
                    "--shade-rays" => shade.rays = value,
                    _ => shade.pixels = value,
                }
            }
            "--tier" => {
                tier = match args.next().as_deref() {
                    Some("low") => PbrTier::Low,
                    Some("medium") => PbrTier::Medium,
                    Some("high") => PbrTier::High,
                    _ => return Err("--tier needs low, medium or high".into()),
                };
            }
            "--samples" => {
                samples = match args.next().as_deref() {
                    Some("1") => AntiAliasing::Off,
                    Some("4") => AntiAliasing::Msaa4,
                    _ => return Err("--samples needs 1 or 4".into()),
                };
            }
            "--smooth" => {
                samples = match args.next().as_deref() {
                    Some("temporal") => AntiAliasing::Temporal,
                    _ => return Err("--smooth needs temporal".into()),
                };
            }
            "--scale" => {
                let scale: f32 = args.next().ok_or("--scale needs a number")?.parse()?;
                resolution = if scale < 1.0 {
                    RenderResolution::Scale(scale)
                } else {
                    RenderResolution::Native
                };
            }
            "--upscaler" => {
                upscaler = match args.next().as_deref() {
                    Some("filter") => None,
                    Some("edges") => Some(0.0),
                    Some("sharp") => upscaler,
                    _ => return Err("--upscaler needs filter, edges or sharp".into()),
                };
            }
            "--fog" => fog = Some(Fog::from_visibility(2_000.0)),
            "--size" => {
                let value = args.next().ok_or("--size needs WIDTHxHEIGHT")?;
                let (width, height) = value.split_once('x').ok_or("--size needs WIDTHxHEIGHT")?;
                size = (width.parse()?, height.parse()?);
            }
            "--objects" => {
                objects = Some(args.next().ok_or("--objects needs a number")?.parse()?);
            }
            "--scene" => scene = Some(args.next().ok_or("--scene needs a name")?),
            other => return Err(format!("unknown argument `{other}`").into()),
        }
    }
    let wanted = |name: &str| scene.as_deref().is_none_or(|scene| scene == name);
    if let Some(name) = &scene
        && ![
            "pipelines",
            "batches",
            "parade",
            "relief",
            "lampyard",
            "sunyard",
            "moonlight",
            "rooms",
            "groups",
            "faces",
            "impostors",
            "start",
            "flats",
        ]
        .contains(&name.as_str())
        && CROWDS.iter().all(|crowd| crowd.name != name)
        && WORLDS.iter().all(|world| world.name != name)
        && NIGHTS.iter().all(|night| night.name != name)
        && FLATS.iter().all(|flat| flat.name != name)
        && MIXES.iter().all(|mix| mix.name != name)
        && YARDS.iter().all(|yard| yard.name != name)
    {
        return Err(format!("unknown scene `{name}`").into());
    }
    let (_instance, adapter) = gpu.open()?;
    println!("{}", gpu.describe(&adapter));
    let background = ThreadPool::new(PoolConfig::default().with_workers(2))?;
    let setup = Setup {
        adapter,
        settings: gpu,
        workers,
        objects,
        out,
        lights,
        shadows,
        soft_sun,
        around,
        occlusion,
        air,
        develop,
        passes,
        size,
        tonemapping,
        fog,
        maps,
        tangents,
        tier,
        samples,
        resolution,
        quality,
        shade,
        upscaler,
        executor: Executor::new(&background, AsyncConfig::default())?,
    };
    if wanted("pipelines") {
        pipelines::measure(&setup.adapter)?;
    }
    if wanted("batches") {
        batches(&setup, count)?;
    }
    for crowd in CROWDS.iter().filter(|crowd| wanted(crowd.name)) {
        crowd.measure(&setup)?;
    }
    for world in WORLDS.iter().filter(|world| wanted(world.name)) {
        world.measure(&setup)?;
    }
    for night in NIGHTS.iter().filter(|night| wanted(night.name)) {
        night.measure(&setup)?;
    }
    if wanted("parade") {
        parade::measure(&setup)?;
    }
    if wanted("relief") {
        relief::measure(&setup)?;
    }
    for (name, sunny) in [("lampyard", false), ("sunyard", true)] {
        if scene.as_deref() == Some(name) {
            lampyard::measure(&setup, name, sunny)?;
        }
    }
    if scene.as_deref() == Some("moonlight") {
        moonlight::measure(&setup)?;
    }
    if scene.as_deref() == Some("rooms") {
        room_budget::measure(&setup)?;
    }
    if scene.as_deref() == Some("groups") {
        groups::measure(&setup)?;
    }
    if scene.as_deref() == Some("impostors") {
        groups::measure_far(&setup)?;
    }
    if scene.as_deref() == Some("faces") {
        face_budget::measure(&setup)?;
    }
    if wanted("start") {
        flats::start(&setup)?;
    }
    let all = scene.as_deref() == Some("flats");
    for flat in FLATS.iter().filter(|flat| all || wanted(flat.name)) {
        flat.measure(&setup)?;
    }
    for mix in MIXES.iter().filter(|mix| all || wanted(mix.name)) {
        mix.measure(&setup)?;
    }
    for yard in YARDS.iter().filter(|yard| all || wanted(yard.name)) {
        yard.measure(&setup)?;
    }
    Ok(())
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
