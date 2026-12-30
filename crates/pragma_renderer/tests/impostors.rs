//! Impostors (DECISIONS.md #205), on every GPU adapter there is: far meshes are drawn as pictures that the renderer
//! takes itself, which look, pick, move and cast shadows as the meshes do, and take no more memory and work than
//! they may.
#![cfg(all(feature = "3d", feature = "post"))]
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing
)]

#[path = "../../pragma_renderer_core/tests/support/gpu.rs"]
mod gpu;
#[path = "../examples/support/models/mod.rs"]
mod models;

use pragma_renderer::core::{
    AlphaMode, AntiAliasing, FrameInput, FrameReport, ImageData, ImageFormat, ImpostorCounts,
    LargeTransform, LinearRgba, MaterialDesc, MaterialId, MeshData, MeshId, MeshLod, RenderError,
    RenderFeature, RenderSettings, RenderTarget, RenderWarning, Renderer, RendererDescriptor,
    SceneCommands, SurfaceDesc, SurfaceId,
};
use pragma_renderer::d3::{
    Camera, CameraId, DirectionalLight, Environment, GroupInstance, ImpostorSettings,
    InstanceGroup, Light, LodSettings, MeshInstance, MeshInstanceId, PbrTier, QualityStates,
    Scene3d, Scene3dCommands, Surroundings, VisibleObjects,
};
use pragma_renderer::post::Smooth;
use pragma_renderer::pragma_math::{DVec3, Quat, Transform, Vec2, Vec3};
use pragma_renderer::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer::pragma_rhi::pragma_core::tasks::{AsyncConfig, Executor};
use pragma_renderer::pragma_rhi::{
    self as rhi, Adapter, Backend, Instance, InstanceDescriptor, Limits, NullConfig,
};

const SIZE: u32 = 192;

fn adapters() -> Vec<Adapter> {
    let mut adapters = gpu::gpu_adapters();
    adapters.extend(Instance::new(&InstanceDescriptor::null()).adapters());
    adapters
}

fn draws(adapter: &Adapter) -> bool {
    adapter.info().backend != Backend::Null
}

struct Stage {
    renderer: Renderer,
    surface: SurfaceId,
    pool: ThreadPool,
    _executor: Executor,
    input: FrameInput,
    camera: CameraId,
    eye: Camera,
    lods: LodSettings,
    impostors: ImpostorSettings,
}

impl Stage {
    fn new(adapter: &Adapter, workers: usize) -> Self {
        let pool = ThreadPool::new(PoolConfig::default().with_workers(workers)).unwrap();
        let executor = Executor::new(&pool, AsyncConfig::default()).unwrap();
        let scene = Scene3d::new().with_executor(&executor);
        let desc = RendererDescriptor::default();
        let features: Vec<Box<dyn RenderFeature>> = vec![Box::new(scene), Box::new(Smooth::new())];
        let mut renderer = Renderer::new(adapter, &desc, features).unwrap();
        let surface = renderer
            .add_offscreen_surface(&SurfaceDesc {
                width: SIZE,
                height: SIZE,
                ..SurfaceDesc::default()
            })
            .unwrap();
        let mut commands = renderer.commands();
        let _ = commands.spawn_light(Light::Directional(DirectionalLight {
            shadows: true,
            direction: Vec3::new(0.5, -1.0, -0.6),
            ..DirectionalLight::default()
        }));
        let eye = Camera {
            position: DVec3::new(0.0, 4.0, 12.0),
            rotation: Quat::from_rotation_x(-0.32),
            object_ids: true,
            ..Camera::new(RenderTarget::Surface(surface))
        };
        let camera = commands.spawn_camera(eye);
        renderer.apply(commands).unwrap();
        let mut stage = Self {
            renderer,
            surface,
            pool,
            _executor: executor,
            input: FrameInput::fixed(0, 1.0 / 64.0),
            camera,
            eye,
            lods: LodSettings {
                fade: 0.0,
                ..LodSettings::default()
            },
            impostors: ImpostorSettings::default(),
        };
        stage.set(|_| ());
        stage
    }

    fn set(&mut self, change: impl FnOnce(&mut Self)) {
        change(self);
        let mut settings = RenderSettings::default();
        settings.set(self.lods);
        settings.set(self.impostors);
        self.renderer.apply_settings(settings).unwrap();
    }

    fn apply<R>(&mut self, change: impl FnOnce(&mut SceneCommands) -> R) -> R {
        let mut commands = self.renderer.commands();
        let result = change(&mut commands);
        self.renderer.apply(commands).unwrap();
        result
    }

    fn look(&mut self, change: impl FnOnce(&mut Camera)) {
        change(&mut self.eye);
        let (camera, eye) = (self.camera, self.eye);
        self.apply(|c| c.update_camera(camera, eye));
    }

    fn any_frame(&mut self) -> FrameReport {
        let report = self.renderer.render(&self.pool, &self.input).unwrap();
        self.input = self.input.next(1.0 / 64.0);
        report
    }

    fn frame(&mut self) -> FrameReport {
        let report = self.any_frame();
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
        report
    }

    /// Draws until all pictures are there that a view wants. Returns the counts of the frames that took some.
    fn settle(&mut self) -> Vec<ImpostorCounts> {
        let mut taken = Vec::new();
        for _ in 0..400 {
            let counts = self.frame().counters.impostors;
            if counts.waiting == 0 {
                self.frame();
                return taken;
            }
            if counts.pictures > 0 {
                taken.push(counts);
            }
        }
        panic!("the pictures never came");
    }

    fn picture(&mut self) -> Vec<u8> {
        self.frame();
        self.renderer.read_surface(self.surface).unwrap()
    }

    fn pick(&mut self, x: u32, y: u32) -> u64 {
        let target = RenderTarget::Surface(self.surface);
        let request = self.renderer.pick(target, x, y);
        for _ in 0..16 {
            let picks = self.frame().picks;
            if let Some(answer) = picks.iter().find(|answer| answer.request == request) {
                return answer.object.map_or(0, std::num::NonZeroU64::get);
            }
        }
        panic!("no answer");
    }

    /// The same place drawn as meshes, with nothing else changed.
    fn as_meshes(&mut self) -> Vec<u8> {
        self.set(|stage| stage.impostors.enabled = false);
        let picture = self.picture();
        self.set(|stage| stage.impostors.enabled = true);
        picture
    }

    fn still(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        let start = std::time::Instant::now();
        while !done(self) {
            if start.elapsed().as_secs() >= 20 {
                let modes = self.renderer.frame_data::<QualityStates>();
                panic!("{what} never came: {modes:?}");
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
            self.any_frame();
        }
    }

    fn floor(&mut self) -> MaterialId {
        self.apply(|c| {
            let floor = c.add_mesh(MeshData::plane(Vec2::splat(60.0)).unwrap());
            let material = c.add_material(clay());
            let _ = c.spawn_mesh(MeshInstance::new(floor, material, LargeTransform::IDENTITY));
            material
        })
    }

    fn level(&self, id: MeshInstanceId) -> Option<usize> {
        let visible = self.renderer.frame_data::<VisibleObjects>().unwrap();
        visible.camera(self.camera).unwrap().level(id)
    }
}

/// The mean difference of two pictures in steps of 255, over the pixels where either is not `ground`, and how many of
/// those there are.
fn differ(a: &[u8], b: &[u8], ground: &[u8]) -> (f64, usize) {
    let (mut sum, mut count) = (0.0, 0);
    for ((a, b), ground) in a
        .as_chunks::<4>()
        .0
        .iter()
        .zip(b.as_chunks::<4>().0)
        .zip(ground.as_chunks::<4>().0)
    {
        if a != ground || b != ground {
            count += 1;
            sum += a
                .iter()
                .zip(b)
                .map(|(a, b)| f64::from(a.abs_diff(*b)))
                .sum::<f64>()
                / 3.0;
        }
    }
    (sum / f64::from(count.max(1) as u32), count)
}

fn clay() -> MaterialDesc {
    MaterialDesc {
        base_color: LinearRgba::rgb(0.7, 0.35, 0.2),
        roughness: 0.5,
        ..MaterialDesc::default()
    }
}

/// A ball with one level for what is coarse, and then its picture, below 100 pixels across.
fn ball() -> MeshData {
    let coarse = MeshLod::new(MeshData::sphere(1.0, 24, 12).unwrap()).below(300.0);
    let ball = MeshData::sphere(1.0, 32, 20).unwrap();
    ball.with_lods(vec![coarse])
        .unwrap()
        .with_impostor(100.0)
        .unwrap()
}

fn at(x: f64, y: f64, z: f64) -> LargeTransform {
    LargeTransform::from_translation(DVec3::new(x, y, z))
}

fn dump(name: &str, picture: &[u8]) {
    if let Some(dir) = std::env::var_os("PRAGMA_DUMP") {
        std::fs::write(
            std::path::Path::new(&dir).join(format!("{name}.rgba8")),
            picture,
        )
        .unwrap();
    }
}

/// The models of the example scenes, each a metre or so large.
fn shapes() -> [(&'static str, MeshData, f32); 2] {
    [
        ("teapot", models::teapot(6).unwrap(), 0.75),
        ("suzanne", models::suzanne().unwrap(), 1.4),
    ]
}

/// From all sides, with a perspective and without, a mesh that is drawn as a picture looks like the mesh.
#[test]
fn an_impostor_looks_like_its_mesh() {
    for adapter in adapters().iter().filter(|adapter| draws(adapter)) {
        for (name, mesh, scale) in shapes() {
            let mut stage = Stage::new(adapter, 2);
            // Larger than anybody would draw them.
            stage.set(|stage| stage.lods.bias = 0.5);
            let mesh = mesh.with_impostor(100.0).unwrap();
            let material = stage.floor();
            let ground = stage.picture();
            let mesh = stage.apply(|c| c.add_mesh(mesh));
            let turns = [0.0, 0.9, 2.2, 3.6, 5.1];
            let at = |i: usize| {
                let x = (i % 3) as f64 * 3.6 - 3.6;
                let place = DVec3::new(x, 1.6, (i / 3) as f64 * -4.0 + 2.0);
                let turn =
                    Quat::from_rotation_y(turns[i % 5]) * Quat::from_rotation_x(i as f32 * 0.6);
                LargeTransform::new(place, turn, Vec3::splat(scale))
            };
            let ids: Vec<_> = (0..6)
                .map(|i| stage.apply(|c| c.spawn_mesh(MeshInstance::new(mesh, material, at(i)))))
                .collect();
            for (view, look) in ["perspective", "orthographic"].into_iter().enumerate() {
                if view == 1 {
                    stage.look(|eye| {
                        eye.projection = pragma_renderer::d3::Projection::Orthographic {
                            height: 11.0,
                            near: 0.0,
                            far: 60.0,
                        };
                    });
                }
                stage.settle();
                let levels: Vec<_> = ids.iter().map(|id| stage.level(*id)).collect();
                assert_eq!(levels, [Some(1); 6]);
                let far = stage.picture();
                let near = stage.as_meshes();
                assert!(ids.iter().all(|id| stage.level(*id) == Some(0)));
                dump(&format!("{name}_{look}_picture"), &far);
                dump(&format!("{name}_{look}_mesh"), &near);
                let (mean, pixels) = differ(&far, &near, &ground);
                println!("{name} {look}: {mean:.1} over {pixels}");
                assert!(pixels > 1000);
                assert!(mean < 9.0, "{name} {look}: {mean}");
            }
        }
    }
}

/// With maps, holes, light of its own and without any; and what has no picture stays a mesh.
#[test]
fn materials_in_pictures() {
    for adapter in adapters().iter().filter(|adapter| draws(adapter)) {
        let mut stage = Stage::new(adapter, 2);
        stage.set(|stage| stage.lods.bias = 0.5);
        stage.floor();
        let ground = stage.picture();
        let texels = |of: &dyn Fn(u32, u32) -> [u8; 4]| -> Vec<u8> {
            (0..64 * 64).flat_map(|i| of(i % 64, i / 64)).collect()
        };
        let squares = texels(&|x, y| match (x / 16 + y / 16) % 2 {
            0 => [230, 220, 60, 255],
            _ => [40, 90, 200, 60],
        });
        let bumps = texels(&|x, _| [(128 + (x % 16) * 8 - 64) as u8, 128, 230, 255]);
        let (squares, bumps, mesh) = stage.apply(|c| {
            let image = |format, pixels| ImageData::new(format, 64, 64, pixels).unwrap();
            (
                c.add_texture(image(ImageFormat::Rgba8UnormSrgb, squares)),
                c.add_texture(image(ImageFormat::Rgba8Unorm, bumps)),
                c.add_mesh(ball()),
            )
        });
        let maps = MaterialDesc {
            base_color_texture: Some(squares),
            normal_texture: Some(bumps),
            ..MaterialDesc::default()
        };
        let all = [
            ("maps", maps, 9.0),
            (
                "holes",
                MaterialDesc {
                    alpha: AlphaMode::Mask { cutoff: 0.5 },
                    ..maps
                },
                14.0,
            ),
            (
                "light",
                MaterialDesc {
                    emissive: LinearRgba::rgb(0.0, 3000.0, 400.0),
                    ..clay()
                },
                9.0,
            ),
            (
                "unlit",
                MaterialDesc {
                    unlit: true,
                    ..clay()
                },
                6.0,
            ),
            (
                "metal",
                MaterialDesc {
                    metallic: 1.0,
                    roughness: 0.25,
                    ..clay()
                },
                9.0,
            ),
        ];
        for (name, desc, most) in all {
            let ids = stage.apply(|c| {
                let material = c.add_material(desc);
                [-3.0, 0.0, 3.0]
                    .map(|x| c.spawn_mesh(MeshInstance::new(mesh, material, at(x, 1.4, 0.0))))
            });
            stage.settle();
            assert_eq!(ids.map(|id| stage.level(id)), [Some(2); 3], "{name}");
            let far = stage.picture();
            let near = stage.as_meshes();
            dump(&format!("{name}_picture"), &far);
            dump(&format!("{name}_mesh"), &near);
            let (mean, pixels) = differ(&far, &near, &ground);
            println!("= {name}: {mean:.1} over {pixels}");
            assert!(pixels > 1000 && mean < most, "{name}: {mean} over {pixels}");
            stage.apply(|c| ids.map(|id| c.despawn_mesh(id)));
        }
        let id = stage.apply(|c| {
            let glass = c.add_material(MaterialDesc {
                alpha: AlphaMode::Blend,
                ..clay()
            });
            c.spawn_mesh(MeshInstance::new(mesh, glass, at(0.0, 1.4, 0.0)))
        });
        for _ in 0..4 {
            assert_eq!(stage.frame().counters.impostors.waiting, 0);
        }
        assert_eq!(stage.level(id), Some(1));
    }
}

/// In the other modes, with and without what they need of the scene.
#[test]
fn pictures_in_every_mode() {
    for adapter in adapters().iter().filter(|adapter| draws(adapter)) {
        let mut stage = Stage::new(adapter, 2);
        stage.set(|stage| stage.lods.bias = 0.5);
        let material = stage.floor();
        // High has something to mirror.
        stage.apply(|c| {
            c.set_environment(Environment {
                surroundings: Surroundings::Sky,
                ..Environment::default()
            });
        });
        let ground = stage.picture();
        let mesh = stage.apply(|c| c.add_mesh(ball()));
        let id = stage.apply(|c| {
            [-3.0, 0.0, 3.0]
                .map(|x| c.spawn_mesh(MeshInstance::new(mesh, material, at(x, 1.4, 0.0))))
        })[1];
        stage.settle();
        let tiers = [PbrTier::Low, PbrTier::Medium, PbrTier::High];
        for tier in tiers {
            for smooth in [
                AntiAliasing::Off,
                AntiAliasing::Msaa4,
                AntiAliasing::Temporal,
            ] {
                stage.look(|eye| (eye.tier, eye.anti_aliasing) = (Some(tier), Some(smooth)));
                stage.still("the mode", |stage| {
                    let states = stage.renderer.frame_data::<QualityStates>().unwrap();
                    let mode = states.drawn(stage.camera).map(|drawn| drawn.mode);
                    mode.is_some_and(|mode| (mode.tier, mode.anti_aliasing) == (tier, smooth))
                });
                stage.settle();
                assert_eq!(stage.level(id), Some(2));
                let far = stage.picture();
                stage.set(|stage| stage.impostors.enabled = false);
                (0..4).for_each(|_| drop(stage.any_frame()));
                let near = stage.picture();
                stage.set(|stage| stage.impostors.enabled = true);
                let (mean, pixels) = differ(&far, &near, &ground);
                println!("= {tier:?} {smooth:?}: {mean:.1} over {pixels}");
                assert!(
                    pixels > 1000 && mean < 9.0,
                    "{tier:?} {smooth:?}: {mean} over {pixels}"
                );
            }
        }
    }
}

/// Pictures that nobody may see take no memory, and come back when they are wanted again.
#[test]
fn pictures_go_when_they_are_off() {
    for adapter in adapters() {
        let mut stage = Stage::new(&adapter, 1);
        stage.set(|stage| stage.lods.bias = 0.5);
        let material = stage.floor();
        let mesh = stage.apply(|c| c.add_mesh(ball()));
        let instance = MeshInstance::new(mesh, material, at(0.0, 1.4, 0.0));
        let id = stage.apply(|c| c.spawn_mesh(instance));
        let used = |stage: &Stage| stage.renderer.device().allocated_bytes();
        for _ in 0..3 {
            stage.frame();
        }
        stage.settle();
        assert_eq!(stage.level(id), Some(2));
        let with = used(&stage);
        stage.set(|stage| stage.impostors.enabled = false);
        for _ in 0..300 {
            stage.frame();
        }
        assert_ne!(stage.level(id), Some(2));
        if let (Some(with), Some(without)) = (with, used(&stage)) {
            assert!(without + (15 << 20) < with, "{with} {without}");
        }
        stage.set(|stage| stage.impostors.enabled = true);
        for _ in 0..3 {
            stage.frame();
        }
        stage.settle();
        assert_eq!(stage.level(id), Some(2));
    }
}

/// The settings are kept in every frame: the bytes and the triangles; what is wanted now takes the place of what was.
#[test]
fn pictures_have_a_budget() {
    for adapter in adapters() {
        let mut stage = Stage::new(&adapter, 2);
        // 19.6 MB each; room for two.
        let most = ImpostorSettings {
            enabled: true,
            memory: 45 << 20,
            triangles_per_frame: 4000,
        };
        stage.set(|stage| (stage.impostors, stage.lods.bias) = (most, 0.5));
        let material = stage.floor();
        let meshes = [(); 4].map(|()| stage.apply(|c| c.add_mesh(ball())));
        let spawn = |stage: &mut Stage, mesh: MeshId| {
            let instance = MeshInstance::new(mesh, material, at(0.0, 1.4, 0.0));
            stage.apply(|c| c.spawn_mesh(instance))
        };
        let triangles = ball().lods()[0].mesh().triangle_count() as u64;
        let two = [spawn(&mut stage, meshes[0]), spawn(&mut stage, meshes[1])];
        let taken = stage.settle();
        assert!(
            taken.len() as u64 >= 2 * 64 * triangles / 4000,
            "{}",
            taken.len()
        );
        assert_eq!(taken.iter().map(|of| of.pictures).sum::<u32>(), 128);
        for of in &taken {
            assert!(of.triangles <= 4000 && of.bytes <= most.memory, "{of:?}");
        }
        assert_eq!(two.map(|id| stage.level(id)), [Some(2); 2]);

        // Another one has no room while both are drawn, and says so.
        let third = spawn(&mut stage, meshes[2]);
        let report = stage.any_frame();
        assert!(
            matches!(
                &report.warnings[..],
                [RenderWarning::ContentSkipped {
                    kind: "impostor",
                    count: 1,
                    error: RenderError::LimitExceeded { .. }
                }]
            ),
            "{:?}",
            report.warnings
        );
        assert_eq!(report.counters.impostors.ready, 2);
        assert_eq!(stage.level(third), Some(1));
        // The first goes, and its place is free.
        stage.apply(|c| {
            c.update_mesh(
                two[0],
                MeshInstance::new(meshes[0], material, at(0.0, 0.0, 900.0)),
            )
        });
        stage.any_frame();
        stage.settle();
        assert_eq!(stage.level(third), Some(2));
        let counts = stage.frame().counters.impostors;
        assert_eq!((counts.ready, counts.waiting), (2, 0));
        assert!(counts.bytes <= most.memory);

        // Less memory is less at once, and none is asked for when nothing may be drawn.
        stage.set(|stage| stage.impostors.memory = 20 << 20);
        stage.any_frame();
        assert!(stage.any_frame().counters.impostors.bytes <= 20 << 20);
        stage.set(|stage| {
            (stage.impostors.memory, stage.impostors.triangles_per_frame) = (64 << 20, 0)
        });
        for _ in 0..4 {
            assert_eq!(stage.frame().counters.impostors.pictures, 0);
        }
        // Without the mesh nothing is kept.
        stage.apply(|c| meshes.map(|mesh| c.remove_mesh(mesh)));
        stage.any_frame();
        assert_eq!(stage.any_frame().counters.impostors.bytes, 0);
    }
}

/// Pictures take four color attachments. A device with fewer draws the mesh, says why, and gives them no memory.
#[test]
fn a_device_that_cannot_take_pictures() {
    let mut limits = Limits::default();
    limits.max_color_attachments = 3;
    let desc = InstanceDescriptor {
        null: NullConfig {
            limits,
            ..NullConfig::default()
        },
        ..InstanceDescriptor::null()
    };
    let adapter = Instance::new(&desc).adapters().remove(0);
    let mut stage = Stage::new(&adapter, 1);
    stage.set(|stage| stage.lods.bias = 0.5);
    let material = stage.floor();
    let id = stage.apply(|c| {
        let mesh = c.add_mesh(ball());
        c.spawn_mesh(MeshInstance::new(mesh, material, at(0.0, 1.4, 0.0)))
    });
    for _ in 0..3 {
        let report = stage.any_frame();
        assert!(report.presented() && report.quarantined.is_empty());
        let refused = report.warnings.iter().any(|warning| {
            matches!(
                warning,
                RenderWarning::ContentSkipped {
                    kind: "impostor",
                    count: 1,
                    error: RenderError::LimitExceeded { .. }
                }
            )
        });
        assert!(refused, "{:?}", report.warnings);
        assert_eq!(report.counters.impostors.bytes, 0);
        assert_eq!(stage.level(id), Some(1));
    }
}

/// When its pictures are there, a mesh becomes them little by little.
#[test]
fn pictures_fade_in() {
    for adapter in adapters() {
        let mut stage = Stage::new(&adapter, 2);
        stage.set(|stage| (stage.lods.bias, stage.lods.fade) = (0.5, 0.5));
        let material = stage.floor();
        let id = stage.apply(|c| {
            let mesh = c.add_mesh(ball());
            c.spawn_mesh(MeshInstance::new(mesh, material, at(0.0, 1.4, 0.0)))
        });
        let mut all = vec![stage.picture()];
        assert_eq!(stage.level(id), Some(1));
        for _ in 0..400 {
            all.push(stage.picture());
            let ready = stage.level(id) == Some(2);
            if ready && all.len() > 40 && all[all.len() - 1] == all[all.len() - 2] {
                break;
            }
        }
        if !draws(&adapter) {
            continue;
        }
        let count = |a: &[u8], b: &[u8]| {
            a.as_chunks::<4>()
                .0
                .iter()
                .zip(b.as_chunks::<4>().0)
                .filter(|(a, b)| a != b)
                .count()
        };
        let whole = count(&all[0], &all[all.len() - 1]);
        let steps: Vec<_> = all.windows(2).map(|two| count(&two[0], &two[1])).collect();
        println!("= {whole} pixels, {steps:?}");
        assert!(whole > 300);
        // Half a second are 32 frames.
        assert!(
            (20..=40).contains(&(steps.iter().filter(|step| **step > 0).count())),
            "{steps:?}"
        );
        assert!(steps.iter().all(|step| *step < whole / 6), "{steps:?}");
    }
}

/// Pictures never show what was: a replaced mesh or material is there in the next frame, and has new ones later.
#[test]
fn pictures_of_what_was_replaced() {
    for adapter in adapters() {
        let mut stage = Stage::new(&adapter, 2);
        stage.set(|stage| stage.lods.bias = 0.5);
        stage.floor();
        let (mesh, material) = stage.apply(|c| (c.add_mesh(ball()), c.add_material(clay())));
        let id =
            stage.apply(|c| c.spawn_mesh(MeshInstance::new(mesh, material, at(0.0, 1.4, 0.0))));
        stage.settle();
        let first = stage.picture();
        for turn in 0..2 {
            stage.apply(|c| match turn {
                0 => c.replace_material(
                    material,
                    MaterialDesc {
                        base_color: LinearRgba::rgb(0.1, 0.4, 0.8),
                        ..clay()
                    },
                ),
                _ => {
                    let cube = MeshData::cube(1.4).unwrap().with_impostor(100.0).unwrap();
                    c.replace_mesh(mesh, cube)
                }
            });
            let now = stage.picture();
            assert!(stage.level(id) < Some(2 - turn));
            assert!(now == stage.as_meshes());
            // While it changes in every frame there are no pictures of it.
            stage.settle();
            assert_eq!(stage.level(id), Some(2 - turn));
            let later = stage.picture();
            assert!(!draws(&adapter) || later != first);
            let (mean, _) = differ(&later, &now, &vec![0; now.len()]);
            assert!(mean < 1.0, "{mean}");
        }
        // The same on a new device.
        let before = stage.picture();
        stage.renderer.simulate_device_loss();
        stage.renderer.recover(&adapter).unwrap();
        stage.frame();
        assert_eq!(stage.level(id), Some(0));
        stage.settle();
        assert!(stage.picture() == before);
    }
}

/// Many of them, by one worker or by four, one by one or as a group: the same, and picks find each.
#[test]
fn pictures_of_many() {
    for adapter in adapters() {
        let mut pictures = Vec::new();
        for (workers, grouped) in [(1, false), (4, false), (3, true)] {
            let mut stage = Stage::new(&adapter, workers);
            let material = stage.floor();
            let instance = |i: u32| {
                let (x, z) = ((i % 20) as f32 * 1.9 - 18.0, (i / 20) as f32 * -2.5);
                let turn = Quat::from_rotation_y(i as f32);
                let place = Vec3::new(x, 0.7, z);
                GroupInstance {
                    object: u64::from(i) + 1,
                    ..GroupInstance::new(Transform::from_scale_rotation_translation(
                        Vec3::splat(0.5),
                        turn,
                        place,
                    ))
                }
            };
            let all: Vec<_> = (0..400).map(instance).collect();
            stage.apply(|c| {
                let mesh = c.add_mesh(models::teapot(4).unwrap().with_impostor(80.0).unwrap());
                let group = InstanceGroup::new(mesh, material, LargeTransform::IDENTITY);
                if grouped {
                    let id = c.spawn_group(group);
                    c.set_group_instances(id, 0, &all).unwrap();
                } else {
                    all.iter().for_each(|one| {
                        let _ = c.spawn_mesh(group.instance(one));
                    });
                }
            });
            stage.settle();
            let picture = stage.picture();
            if draws(&adapter) {
                dump("many_picture", &picture);
            }
            let counts = stage.frame().counters;
            assert_eq!((counts.impostors.ready, counts.impostors.waiting), (1, 0));
            let picks: Vec<_> = [(96, 100), (60, 92), (140, 88)]
                .iter()
                .filter(|_| draws(&adapter))
                .map(|(x, y)| stage.pick(*x, *y))
                .collect();
            pictures.push((picture, picks));
        }
        assert!(pictures.iter().all(|one| *one == pictures[0]));
        println!("= picks {:?}", pictures[0].1);
    }
}

/// The history follows a picture that moves as it follows the mesh, and the ids and the shadows are where it is.
#[test]
fn a_picture_that_moves() {
    for adapter in adapters().iter().filter(|adapter| draws(adapter)) {
        let mut stage = Stage::new(adapter, 2);
        stage.set(|stage| stage.lods.bias = 0.5);
        let material = stage.floor();
        let ground = stage.picture();
        let (mesh, id) = stage.apply(|c| {
            let mesh = c.add_mesh(ball());
            let instance = MeshInstance::new(mesh, material, at(0.0, 1.4, 0.0)).with_object(7);
            (mesh, c.spawn_mesh(instance))
        });
        stage.settle();
        let mut last = [Vec::new(), Vec::new(), Vec::new(), Vec::new()];
        for (at_all, last) in last.iter_mut().enumerate() {
            let smooth = [AntiAliasing::Temporal, AntiAliasing::Off][at_all % 2];
            stage.look(|eye| eye.anti_aliasing = Some(smooth));
            stage.set(|stage| stage.impostors.enabled = at_all < 2);
            stage.still("the mode", |stage| {
                let states = stage.renderer.frame_data::<QualityStates>().unwrap();
                states
                    .drawn(stage.camera)
                    .is_some_and(|drawn| drawn.mode.anti_aliasing == smooth)
            });
            for step in 0..24 {
                let instance =
                    MeshInstance::new(mesh, material, at(f64::from(step) * 0.12 - 1.4, 1.4, 0.0));
                stage.apply(|c| c.update_mesh(id, instance.with_object(7)));
                *last = stage.picture();
            }
            dump(&format!("moving_{at_all}"), last);
            let expected = if at_all < 2 { Some(2) } else { Some(1) };
            assert_eq!(stage.level(id), expected);
            let middle = stage.pick(SIZE / 2 + 20, 77);
            assert_eq!((middle, stage.pick(SIZE / 2 - 60, 77)), (7, 0));
        }
        let [(picture, _), (mesh, _)] = [0, 2].map(|at| differ(&last[at], &last[at + 1], &ground));
        println!("= smooth against sharp: {picture:.2} for the picture, {mesh:.2} for the mesh");
        assert!(picture < mesh + 0.4, "{picture} and {mesh}");
    }
}

/// Without anything that smooths over time, pictures under a camera that moves change from frame to frame about as
/// much as meshes do, and never at once.
#[test]
fn pictures_do_not_flicker() {
    for adapter in adapters().iter().filter(|adapter| draws(adapter)) {
        for (across, height) in [(20, 30.0), (40, 15.0)] {
            // The same with pictures, with meshes, and the ground alone.
            let mut stages = [2, 1, 0].map(|kind| {
                let mut stage = Stage::new(adapter, 2);
                stage.set(|stage| stage.lods.bias = 0.5);
                let material = stage.floor();
                for (kind_at, (_, mesh, scale)) in shapes().into_iter().enumerate() {
                    if kind == 0 {
                        break;
                    }
                    let mesh = if kind == 2 {
                        mesh.with_impostor(100.0).unwrap()
                    } else {
                        mesh
                    };
                    let mesh = stage.apply(|c| c.add_mesh(mesh));
                    for i in (0..36u16).filter(|i| usize::from(i % 2) == kind_at) {
                        let x = f64::from(i % 6) * 3.0 - 7.5;
                        let place = DVec3::new(x, 1.0, f64::from(i / 6) * 3.0 - 7.5);
                        let turn = Quat::from_rotation_y(f32::from(i) * 1.7);
                        let place = LargeTransform::new(place, turn, Vec3::splat(scale));
                        stage.apply(|c| c.spawn_mesh(MeshInstance::new(mesh, material, place)));
                    }
                }
                stage
            });
            // Around them, a third of a degree in a frame, and up.
            let frames = 60;
            let look = |stage: &mut Stage, frame: i32| {
                let turn = Quat::from_rotation_y(frame as f32 * 0.006)
                    * Quat::from_rotation_x(-0.4 - frame as f32 * 0.003);
                stage.look(|eye| {
                    eye.rotation = turn;
                    eye.position = (turn * Vec3::new(0.0, 0.0, 40.0)).as_dvec3();
                    eye.projection = pragma_renderer::d3::Projection::Orthographic {
                        height,
                        near: 0.0,
                        far: 90.0,
                    };
                });
            };
            for stage in &mut stages {
                look(stage, 0);
                stage.settle();
            }
            let mut last: Option<[Vec<u8>; 2]> = None;
            let (mut off, mut steps, mut most) = (0.0, [0.0; 2], 0.0f64);
            for frame in 0..frames {
                let [a, b, ground] = stages.each_mut().map(|stage| {
                    look(stage, frame);
                    stage.picture()
                });
                off += differ(&a, &b, &ground).0;
                if let Some([last_a, last_b]) = &last {
                    let step = [(&a, last_a), (&b, last_b)].map(|(a, b)| differ(a, b, &ground).0);
                    steps[0] += step[0];
                    steps[1] += step[1];
                    most = most.max(step[0] / step[1]);
                }
                if frame % 20 == 0 {
                    dump(&format!("steady_{across}_{frame}_picture"), &a);
                    dump(&format!("steady_{across}_{frame}_mesh"), &b);
                }
                last = Some([a, b]);
            }
            let n = f64::from(frames);
            let [off, pictures, meshes] = [off, steps[0], steps[1]].map(|sum| sum / n);
            println!(
                "= steady {across}: off {off:.2}, from frame to frame {pictures:.2} and {meshes:.2}, at most {most:.2} times as much"
            );
            assert!(off < 8.5, "{across}: {off}");
            assert!(
                pictures < meshes * 1.05,
                "{across}: {pictures} and {meshes}"
            );
            assert!(most < 1.15, "{across}: {most}");
        }
    }
}
