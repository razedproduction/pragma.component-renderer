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
    AlphaMode, AntiAliasing, FrameInput, FrameReport, ImpostorCounts, LargeTransform, LinearRgba,
    MaterialDesc, MaterialId, MeshData, MeshId, MeshLod, RenderError, RenderFeature,
    RenderSettings, RenderTarget, RenderWarning, Renderer, RendererDescriptor, SceneCommands,
    SurfaceDesc, SurfaceId,
};
use pragma_renderer::d3::{
    Camera, CameraId, DirectionalLight, Environment, GroupInstance, ImpostorSettings,
    InstanceGroup, Light, LodSettings, MeshInstance, MeshInstanceId, Scene3d, Scene3dCommands,
    VisibleObjects,
};
use pragma_renderer::post::Smooth;
use pragma_renderer::pragma_math::{DVec3, Quat, Transform, Vec2, Vec3};
use pragma_renderer::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer::pragma_rhi::{self as rhi, Adapter, Backend, Instance, InstanceDescriptor};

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
    input: FrameInput,
    camera: CameraId,
    eye: Camera,
    lods: LodSettings,
    impostors: ImpostorSettings,
}

impl Stage {
    fn new(adapter: &Adapter, workers: usize) -> Self {
        let desc = RendererDescriptor::default();
        let features: Vec<Box<dyn RenderFeature>> =
            vec![Box::new(Scene3d::new()), Box::new(Smooth::new())];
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
            pool: ThreadPool::new(PoolConfig::default().with_workers(workers)).unwrap(),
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
        .chunks_exact(4)
        .zip(b.chunks_exact(4))
        .zip(ground.chunks_exact(4))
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
            let (floor, material) = stage.apply(|c| {
                let floor = c.add_mesh(MeshData::plane(Vec2::splat(60.0)).unwrap());
                let material = c.add_material(MaterialDesc {
                    base_color: LinearRgba::rgb(0.7, 0.35, 0.2),
                    roughness: 0.5,
                    ..MaterialDesc::default()
                });
                let _ = c.spawn_mesh(MeshInstance::new(floor, material, LargeTransform::IDENTITY));
                (floor, material)
            });
            let _ = floor;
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
                stage.set(|stage| stage.impostors.enabled = false);
                let near = stage.picture();
                assert!(ids.iter().all(|id| stage.level(*id) == Some(0)));
                stage.set(|stage| stage.impostors.enabled = true);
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
