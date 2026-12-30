//! Morph targets (DECISIONS.md #204), on every GPU adapter there is: an instance with weights is drawn, lit, shadowed
//! and smoothed as one of a mesh that has that shape, and costs nothing while the weights stay.
#![cfg(all(feature = "3d", feature = "post"))]
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing
)]

#[path = "../../pragma_renderer_core/tests/support/gpu.rs"]
mod gpu;

use pragma_renderer::core::{
    AntiAliasing, AssetError, FrameInput, FrameReport, LargeTransform, LinearRgba, MaterialDesc,
    MeshData, MeshId, MeshLod, MorphTarget, RenderError, RenderFeature, RenderSettings,
    RenderTarget, RenderWarning, Renderer, RendererDescriptor, SceneCommands, SurfaceDesc,
    SurfaceId,
};
use pragma_renderer::d3::{
    Camera, CameraId, DebugView, DepthPrepass, DirectionalLight, Light, LodSettings, MeshInstance,
    MeshInstanceId, QualityStates, Scene3d, Scene3dCommands,
};
use pragma_renderer::post::Smooth;
use pragma_renderer::pragma_math::{Affine3, DVec3, Quat, Vec2, Vec3};
use pragma_renderer::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer::pragma_rhi::{self as rhi, Adapter, Backend, Instance, InstanceDescriptor};

const SIZE: u32 = 128;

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
    mesh: MeshId,
    object: MeshInstanceId,
    at: LargeTransform,
}

impl Stage {
    /// One instance of `mesh` over a floor that has its shadow.
    fn new(adapter: &Adapter, mesh: MeshData, smooth: AntiAliasing) -> Self {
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
        let mut settings = RenderSettings::default();
        settings.set(DepthPrepass::On);
        settings.set(LodSettings {
            fade: 0.0,
            ..LodSettings::default()
        });
        renderer.apply_settings(settings).unwrap();
        let mut c = renderer.commands();
        let _ = c.spawn_light(Light::Directional(DirectionalLight {
            shadows: true,
            direction: Vec3::new(0.4, -1.0, -0.3),
            ..DirectionalLight::default()
        }));
        let eye = Camera {
            position: DVec3::new(0.0, 2.5, 5.0),
            rotation: Quat::from_rotation_x(-0.4),
            anti_aliasing: Some(smooth),
            ..Camera::new(RenderTarget::Surface(surface))
        };
        let camera = c.spawn_camera(eye);
        let material = c.add_material(MaterialDesc {
            base_color: LinearRgba::rgb(0.7, 0.5, 0.4),
            ..MaterialDesc::default()
        });
        let floor = c.add_mesh(MeshData::plane(Vec2::splat(20.0)).unwrap());
        let down = LargeTransform::from_translation(DVec3::new(0.0, -1.2, 0.0));
        let _ = c.spawn_mesh(MeshInstance::new(floor, material, down));
        let mesh = c.add_mesh(mesh);
        let at = LargeTransform::new(
            DVec3::new(0.1, 0.2, 0.0),
            Quat::from_rotation_y(0.4),
            Vec3::new(1.0, 0.9, 1.1),
        );
        let object = c.spawn_mesh(MeshInstance::new(mesh, material, at));
        renderer.apply(c).unwrap();
        Self {
            renderer,
            surface,
            pool: ThreadPool::new(PoolConfig::default().with_workers(2)).unwrap(),
            input: FrameInput::fixed(0, 1.0 / 64.0),
            camera,
            eye,
            mesh,
            object,
            at,
        }
    }

    fn apply<R>(&mut self, change: impl FnOnce(&mut SceneCommands) -> R) -> R {
        let mut commands = self.renderer.commands();
        let result = change(&mut commands);
        self.renderer.apply(commands).unwrap();
        result
    }

    fn weights(&mut self, weights: &[f32]) {
        let object = self.object;
        self.apply(|c| c.set_morph_weights(object, weights).unwrap());
    }

    fn pose(&mut self, matrices: &[Affine3]) {
        let object = self.object;
        self.apply(|c| c.set_joint_palette(object, matrices).unwrap());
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

    fn picture(&mut self) -> Vec<u8> {
        self.frame();
        self.renderer.read_surface(self.surface).unwrap()
    }

    /// The picture once it stays: the pipelines for a new layout come over some frames.
    fn still(&mut self) -> Vec<u8> {
        let mut last = self.picture();
        for _ in 0..1000 {
            let next = self.picture();
            if next == last && self.settled() {
                return next;
            }
            last = next;
        }
        panic!("the picture never stays");
    }

    fn settled(&mut self) -> bool {
        self.frame().counters.pipeline_compiles == 0
    }

    fn smooth(&self) -> bool {
        let states = self.renderer.frame_data::<QualityStates>().unwrap();
        let mode = states.drawn(self.camera).unwrap().mode;
        Some(mode.anti_aliasing) == self.eye.anti_aliasing
    }
}

/// Draws until both have the pipelines of their mode, as many frames in one as in the other.
fn settle(a: &mut Stage, b: &mut Stage) {
    let start = std::time::Instant::now();
    loop {
        a.any_frame();
        b.any_frame();
        if a.smooth() && b.smooth() {
            return;
        }
        assert!(start.elapsed().as_secs() < 60, "the mode never came");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// How many channels differ by more than `by`.
fn differ(a: &[u8], b: &[u8], by: u8) -> usize {
    a.iter()
        .zip(b)
        .filter(|(a, b)| a.abs_diff(**b) > by)
        .count()
}

/// The layouts of the meshes.
#[derive(Debug, Clone, Copy)]
struct Kind {
    wide: bool,
    skinned: bool,
}

const KINDS: [Kind; 4] = {
    const fn of(wide: bool, skinned: bool) -> Kind {
        Kind { wide, skinned }
    }
    [
        of(false, false),
        of(true, false),
        of(false, true),
        of(true, true),
    ]
};

fn kind(mesh: MeshData, kind: Kind) -> MeshData {
    let mesh = if kind.wide {
        mesh.with_tolerances(0.0, 0.0)
    } else {
        mesh
    };
    if !kind.skinned {
        return mesh;
    }
    // The upper half goes with the second joint, whatever shape it has.
    let rings = (3..64).find(|n| ball(*n, round).positions().len() == mesh.positions().len());
    let positions = ball(rings.unwrap(), round).positions().to_vec();
    let up = |p: &Vec3| (p.y + 0.5).clamp(0.0, 1.0);
    let weights = positions.iter().map(|p| [1.0 - up(p), up(p), 0.0, 0.0]);
    let weights = weights.collect();
    mesh.with_skin(vec![[0, 1, 0, 0]; positions.len()], weights)
        .unwrap()
}

/// A ball with `n` rings after `f` moved its vertices, with the normals of the new surface.
fn ball(n: u32, f: impl Fn(Vec3) -> Vec3) -> MeshData {
    let ball = MeshData::sphere(1.0, n, n).unwrap();
    let positions = ball.positions().iter().map(|p| f(*p)).collect();
    MeshData::new(positions, ball.indices().to_vec()).unwrap()
}

fn squeezed(p: Vec3) -> Vec3 {
    Vec3::new(p.x * 0.5, p.y * 1.5, p.z)
}

fn nosed(p: Vec3) -> Vec3 {
    p + Vec3::new(0.0, 0.0, if p.z > 0.8 { 0.6 } else { 0.0 })
}

fn round(p: Vec3) -> Vec3 {
    p
}

fn target(n: u32, f: impl Fn(Vec3) -> Vec3) -> MorphTarget {
    MorphTarget::between(&ball(n, round), &ball(n, f)).unwrap()
}

fn morphed(n: u32, of: Kind) -> MeshData {
    let targets = vec![target(n, squeezed), target(n, nosed)];
    kind(ball(n, round).with_morphs(targets).unwrap(), of)
}

/// What `weights` make of the ball, as a mesh.
fn baked(n: u32, weights: [f32; 2], of: Kind) -> MeshData {
    let start = ball(n, round);
    let ends = [ball(n, squeezed), ball(n, nosed)];
    let mix = |get: fn(&MeshData) -> &[Vec3]| -> Vec<Vec3> {
        let own = get(&start).iter().enumerate();
        own.map(|(i, a)| {
            *a + (get(&ends[0])[i] - *a) * weights[0] + (get(&ends[1])[i] - *a) * weights[1]
        })
        .collect()
    };
    let (positions, normals) = (mix(MeshData::positions), mix(MeshData::normals));
    let mesh = MeshData::new(positions, start.indices().to_vec()).unwrap();
    kind(mesh.with_normals(normals).unwrap(), of)
}

fn bent(by: f32) -> [Affine3; 2] {
    [Affine3::IDENTITY, Affine3::from_rotation_z(by)]
}

#[test]
fn weights_look_like_a_mesh_of_that_shape() {
    for adapter in adapters() {
        for of in KINDS {
            let mut a = Stage::new(&adapter, morphed(24, of), AntiAliasing::Off);
            let mut plain = None;
            for weights in [[0.0, 0.0], [1.0, 0.0], [0.5, 1.0], [-0.4, 1.5]] {
                let baked = baked(24, weights, Kind { wide: true, ..of });
                let mut b = Stage::new(&adapter, baked, AntiAliasing::Off);
                a.weights(&weights);
                if of.skinned {
                    a.pose(&bent(0.6));
                    b.pose(&bent(0.6));
                }
                let (shown, wanted) = (a.still(), b.still());
                // Directions are rounded twice.
                let off = differ(&shown, &wanted, 3);
                assert!(off < 60, "{of:?} {weights:?}: {off}");
                if draws(&adapter) {
                    let plain = plain.get_or_insert(shown.clone());
                    let moved = differ(&shown, plain, 20);
                    assert_eq!(
                        moved > 1000,
                        weights != [0.0; 2],
                        "{of:?} {weights:?}: {moved}"
                    );
                }
            }
        }
    }
}

/// A shape that shifts all vertices has the same way in the history as an object that moves.
#[test]
fn a_shape_moves_as_an_object() {
    let by = Vec3::new(0.25, 0.1, 0.0);
    for adapter in adapters() {
        for of in [KINDS[0], KINDS[3]] {
            let mesh = |targets| {
                kind(ball(16, round).with_morphs(targets).unwrap(), of).with_tolerances(0.0, 0.0)
            };
            let shift = target(16, |p| p + by);
            let mut a = Stage::new(&adapter, mesh(vec![shift]), AntiAliasing::Temporal);
            let mut b = Stage::new(&adapter, mesh(Vec::new()), AntiAliasing::Temporal);
            a.weights(&[0.0]);
            for stage in [&mut a, &mut b] {
                stage.at = LargeTransform::from_translation(DVec3::new(-0.5, 0.0, 0.0));
                let (object, at) = (stage.object, stage.at);
                stage.apply(|c| c.set_mesh_transform(object, at));
                if of.skinned {
                    stage.pose(&bent(0.0));
                }
            }
            settle(&mut a, &mut b);
            for step in 1..5u8 {
                let step = f32::from(step);
                a.weights(&[step]);
                let (object, mut at) = (b.object, b.at);
                at.translation += (by * step).as_dvec3();
                b.apply(|c| c.set_mesh_transform(object, at));
                let off = differ(&a.picture(), &b.picture(), 6);
                assert!(off < 40, "{of:?}, step {step}: {off}");
            }
            let off = differ(&a.picture(), &b.picture(), 6);
            assert!(off < 40, "{of:?}, still: {off}");
        }
    }
}

/// While a shape moves the level of detail changes: what the frame before had of the new level is where it was.
#[test]
fn a_new_level_knows_where_it_was() {
    let by = Vec3::new(0.25, 0.1, 0.0);
    for adapter in adapters() {
        let mesh = |shaped: bool| {
            let level = |n: u32| {
                let ball = ball(n, round).with_tolerances(0.0, 0.0);
                let targets = if shaped {
                    vec![target(n, |p| p + by)]
                } else {
                    Vec::new()
                };
                ball.with_morphs(targets).unwrap()
            };
            let lods = vec![MeshLod::new(level(12)).below(50.0)];
            level(16).with_lods(lods).unwrap()
        };
        let [mut a, mut b] =
            [true, false].map(|shaped| Stage::new(&adapter, mesh(shaped), AntiAliasing::Temporal));
        a.weights(&[0.0]);
        for stage in [&mut a, &mut b] {
            stage.at = LargeTransform::from_translation(DVec3::new(-0.5, 0.0, 0.0));
            let (object, at) = (stage.object, stage.at);
            stage.apply(|c| c.set_mesh_transform(object, at));
        }
        settle(&mut a, &mut b);
        let fine = ball(16, round).positions().len() as u64;
        let coarse = ball(12, round).positions().len() as u64;
        for step in 1..7u8 {
            a.weights(&[f32::from(step)]);
            let (object, mut at) = (b.object, b.at);
            at.translation += (by * f32::from(step)).as_dvec3();
            b.apply(|c| c.set_mesh_transform(object, at));
            // The finest level, the other one from the fourth step on, and back.
            let bias = if step == 4 || step == 5 { 0.1 } else { 10.0 };
            for stage in [&mut a, &mut b] {
                let mut settings = RenderSettings::default();
                settings.set(DepthPrepass::On);
                settings.set(LodSettings {
                    bias,
                    fade: 0.0,
                    ..LodSettings::default()
                });
                stage.renderer.apply_settings(settings).unwrap();
            }
            let written = a.frame().counters.morphed_vertices;
            b.frame();
            // For this frame, and once for the one before.
            let expected = match step {
                4 => coarse * 2,
                5 => coarse,
                6 => fine * 2,
                _ => fine,
            };
            assert_eq!(written, expected, "step {step}");
            let [a, b] =
                [&mut a, &mut b].map(|stage| stage.renderer.read_surface(stage.surface).unwrap());
            let off = differ(&a, &b, 6);
            assert!(off < 40, "step {step}: {off}");
        }
    }
}

/// Only what changes and is drawn costs something, with its shadow; what is gone gives its room back.
#[test]
fn only_changes_are_written() {
    for adapter in adapters() {
        let level = |n| MeshLod::new(morphed(n, KINDS[0])).below(10.0);
        let mesh = morphed(16, KINDS[0]).with_lods(vec![level(8)]).unwrap();
        let vertices = |n: u32| ball(n, round).positions().len() as u64;
        // Of the levels only the one that is drawn.
        let all = vertices(16);
        let mut stage = Stage::new(&adapter, mesh, AntiAliasing::Off);
        let object = stage.object;
        let written = |report: FrameReport| report.counters.morphed_vertices;
        assert_eq!(written(stage.frame()), 0);
        let plain = stage.picture();
        stage.weights(&[1.0]);
        assert_eq!(written(stage.frame()), all);
        stage.weights(&[1.0]);
        assert_eq!(written(stage.frame()), 0);
        // A camera that goes away, and a change that nobody sees until it is back.
        let (camera, eye) = (stage.camera, stage.eye);
        let away = Camera {
            position: DVec3::new(0.0, 2.5, 5000.0),
            ..eye
        };
        stage.apply(|c| c.update_camera(camera, away));
        stage.weights(&[0.5]);
        assert_eq!(written(stage.frame()), 0);
        stage.apply(|c| c.update_camera(camera, eye));
        assert_eq!(written(stage.frame()), all);
        // Long unseen: the room is for others, and is there again.
        stage.apply(|c| c.update_camera(camera, away));
        for _ in 0..200 {
            stage.frame();
        }
        stage.apply(|c| c.update_camera(camera, eye));
        assert_eq!(written(stage.frame()), all);
        // Another mesh has the same weights.
        let id = stage.mesh;
        stage.apply(|c| c.replace_mesh(id, morphed(12, KINDS[0])));
        assert_eq!(written(stage.frame()), vertices(12));
        stage.apply(|c| c.replace_mesh(id, morphed(16, KINDS[0])));
        stage.apply(|c| c.set_morph_weights(object, &[]).unwrap());
        assert_eq!(written(stage.frame()), 0);
        assert_eq!(differ(&stage.picture(), &plain, 0), 0, "without weights");
        stage.weights(&[1.0]);
        stage.frame();
        stage.apply(|c| c.despawn_mesh(object));
        assert_eq!(written(stage.frame()), 0);
        stage.apply(|c| c.set_morph_weights(object, &[1.0]).unwrap());
        let warnings = stage.any_frame().warnings;
        assert!(matches!(warnings[..], [RenderWarning::StaleId { .. }]));
    }
}

#[test]
fn what_cannot_be_is_a_typed_error() {
    let adapter = Instance::new(&InstanceDescriptor::null())
        .adapters()
        .remove(0);
    let mut stage = Stage::new(&adapter, morphed(8, KINDS[0]), AntiAliasing::Off);
    let object = stage.object;
    stage.apply(|c| {
        let before = c.len();
        let nan = c.set_morph_weights(object, &[f32::NAN]);
        assert!(matches!(nan, Err(AssetError::NotFinite(_))));
        let many = c.set_morph_weights(object, &[0.0; 257]);
        assert!(matches!(many, Err(AssetError::TooManyMorphs(257))));
        assert_eq!(c.len(), before);
        // More weights than targets.
        c.set_morph_weights(object, &[0.5; 100]).unwrap();
    });
    assert!(stage.frame().counters.morphed_vertices > 0);
}

/// Every pass draws the shape: the debug views too.
#[test]
fn debug_views_show_the_shape() {
    for adapter in adapters().iter().filter(|adapter| draws(adapter)) {
        for of in [KINDS[0], KINDS[2]] {
            let weights = [0.5, 1.0];
            let mut a = Stage::new(adapter, morphed(16, of), AntiAliasing::Off);
            let mut b = Stage::new(
                adapter,
                baked(16, weights, Kind { wide: true, ..of }),
                AntiAliasing::Off,
            );
            a.weights(&weights);
            for stage in [&mut a, &mut b] {
                if of.skinned {
                    stage.pose(&bent(0.6));
                }
                stage.frame();
            }
            for view in [DebugView::Wireframe, DebugView::Normals] {
                for stage in [&mut a, &mut b] {
                    let (camera, eye) = (stage.camera, stage.eye);
                    stage.apply(|c| {
                        c.update_camera(
                            camera,
                            Camera {
                                debug_view: view,
                                ..eye
                            },
                        );
                    });
                }
                let off = differ(&a.still(), &b.still(), 6);
                assert!(off < 100, "{of:?} {view:?}: {off}");
            }
        }
    }
}

#[test]
fn a_lost_device_writes_the_shapes_again() {
    for adapter in adapters() {
        let mut stage = Stage::new(&adapter, morphed(16, KINDS[0]), AntiAliasing::Off);
        stage.weights(&[0.5, 1.0]);
        let before = stage.picture();
        stage.renderer.simulate_device_loss();
        assert!(matches!(
            stage.renderer.render(&stage.pool, &stage.input),
            Err(RenderError::Rhi(rhi::RhiError::DeviceLost))
        ));
        stage.renderer.recover(&adapter).unwrap();
        assert!(stage.any_frame().counters.morphed_vertices > 0);
        assert_eq!(differ(&stage.picture(), &before, 0), 0);
    }
}
