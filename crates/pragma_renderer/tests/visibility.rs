//! Culling never changes a picture (DECISIONS.md #78 to #80): frames with and without it are the
//! same byte for byte, with the same picks, on every GPU adapter there is.
#![cfg(feature = "3d")]
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss
)]

#[path = "../../pragma_renderer_core/tests/support/gpu.rs"]
mod gpu;

use pragma_renderer::core::{
    BindingBudget, Criticality, DeviceRequirements, FrameInput, FrameReport, InitContext,
    LargeTransform, LinearRgba, MaterialDesc, MaterialId, MeshData, MeshId, PickResult,
    PrepareContext, RenderError, RenderFeature, RenderGraphBuilder, RenderLayers, RenderSettings,
    RenderTarget, RenderWarning, Renderer, RendererDescriptor, SceneCommands, SpatialFrame,
    SpatialFrameId, SurfaceDesc, SurfaceId, Tonemapping, ViewDesc, ViewIndex,
};
use pragma_renderer::d3::{
    Background, Camera, CameraId, CullSettings, DebugView, DirectionalLight, Light, MeshInstance,
    MeshInstanceId, Outline, OutlineCommands, Projection, Scene3d, Scene3dCommands,
    SelectionOutline, VisibleObjects,
};
use pragma_renderer::pragma_math::{Affine3, DAabb, DQuat, DVec3, Quat, Rect, Vec2, Vec3};
use pragma_renderer::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer::pragma_rhi::{self as rhi, Adapter, Instance, InstanceDescriptor};

const SIZE: u32 = 192;

fn adapters() -> Vec<Adapter> {
    let mut adapters = gpu::gpu_adapters();
    adapters.extend(Instance::new(&InstanceDescriptor::null()).adapters());
    adapters
}

/// Numbers that look random and are the same in every run.
struct Dice(u64);

impl Dice {
    fn unit(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((z ^ (z >> 31)) >> 11) as f64 / (1u64 << 53) as f64
    }

    fn within(&mut self, reach: f64) -> f64 {
        (self.unit() * 2.0 - 1.0) * reach
    }

    fn turn(&mut self) -> Quat {
        let [y, x, z] = [3.1, 1.5, 3.1].map(|reach| self.within(reach) as f32);
        Quat::from_euler(y, x, z)
    }
}

struct World {
    renderer: Renderer,
    surface: SurfaceId,
    pool: ThreadPool,
    input: FrameInput,
    cameras: [CameraId; 4],
    ids: Vec<MeshInstanceId>,
    frames: [SpatialFrameId; 3],
    meshes: [MeshId; 3],
    materials: [MaterialId; 3],
    skinned: MeshInstanceId,
}

impl World {
    /// 1,500 objects around four cameras, in frames and out of them.
    fn new(adapter: &Adapter, workers: usize, enabled: bool) -> Self {
        let features: Vec<Box<dyn RenderFeature>> =
            vec![Box::new(Scene3d::new()), Box::new(SelectionOutline::new())];
        let mut renderer =
            Renderer::new(adapter, &RendererDescriptor::default(), features).unwrap();
        let mut settings = RenderSettings::default();
        settings.set(CullSettings {
            enabled,
            min_screen_size: 0.0,
            ..CullSettings::default()
        });
        renderer.apply_settings(settings).unwrap();
        let surface = renderer
            .add_offscreen_surface(&SurfaceDesc {
                width: SIZE,
                height: SIZE,
                ..SurfaceDesc::default()
            })
            .unwrap();
        let mut dice = Dice(7);
        let mut commands = renderer.commands();
        let c = &mut commands;
        let meshes = [
            c.add_mesh(MeshData::cube(1.0).unwrap()),
            c.add_mesh(MeshData::sphere(0.7, 12, 8).unwrap()),
            c.add_mesh(MeshData::cube(1.0).unwrap().with_tolerances(0.0, 1.0)),
        ];
        let materials = [LinearRgba::RED, LinearRgba::GREEN, LinearRgba::BLUE].map(|base_color| {
            c.add_material(MaterialDesc {
                base_color,
                ..MaterialDesc::default()
            })
        });
        let frames = [0, 1, 2].map(|_| {
            let at = DVec3::new(dice.within(60.0), dice.within(20.0), dice.within(60.0));
            c.add_spatial_frame(SpatialFrame::new(at, dice.turn().as_dquat()))
        });
        let ids = (0..1_500u32)
            .map(|i| c.spawn_mesh(object(&mut dice, i, (&meshes, &materials, &frames))))
            .collect();
        // A strip of two joints, one of which reaches far out of the first pose.
        let points = vec![Vec3::ZERO, Vec3::X, Vec3::Y, Vec3::new(1.0, 1.0, 0.0)];
        let strip = MeshData::new(points, vec![0, 1, 2, 2, 1, 3])
            .unwrap()
            .with_skin(
                vec![[0, 1, 0, 0]; 4],
                vec![
                    [1.0, 0.0, 0.0, 0.0],
                    [1.0, 0.0, 0.0, 0.0],
                    [0.0, 1.0, 0.0, 0.0],
                    [0.0, 1.0, 0.0, 0.0],
                ],
            )
            .unwrap();
        let strip = c.add_mesh(strip);
        let skinned = c.spawn_mesh(
            MeshInstance::new(
                strip,
                materials[0],
                LargeTransform::from_translation(DVec3::new(0.0, 0.0, 30.0)),
            )
            .with_object(5_000),
        );
        c.set_joint_palette(skinned, &[Affine3::IDENTITY; 2])
            .unwrap();
        let _ = c.spawn_light(Light::Directional(DirectionalLight::default()));
        // Every third object, wherever it is: most of them are in no view.
        c.set_outline(
            0,
            Outline::new((1..1_500).step_by(3).collect(), LinearRgba::WHITE),
        );
        let cameras = [0, 1, 2, 3].map(|i| c.spawn_camera(look(surface, i, 0)));
        renderer.apply(commands).unwrap();
        Self {
            renderer,
            surface,
            pool: ThreadPool::new(PoolConfig::default().with_workers(workers)).unwrap(),
            input: FrameInput::fixed(0, 1.0 / 60.0),
            cameras,
            ids,
            frames,
            meshes,
            materials,
            skinned,
        }
    }

    fn apply(&mut self, fill: impl FnOnce(&mut SceneCommands, &mut Self)) {
        let mut commands = self.renderer.commands();
        fill(&mut commands, self);
        self.renderer.apply(commands).unwrap();
    }

    /// What happens in frame `t`, the same in every world.
    fn step(&mut self, t: u32) {
        self.apply(|c, w| {
            let mut dice = Dice(u64::from(t) + 99);
            for i in 0..4 {
                c.update_camera(w.cameras[i as usize], look(w.surface, i, t));
            }
            let content = (&w.meshes, &w.materials, &w.frames);
            for n in 0..40 {
                let i = (dice.unit() * 1_500.0) as usize;
                let new = object(&mut dice, i as u32, content);
                match n % 3 {
                    0 => c.set_mesh_transform(w.ids[i], new.transform),
                    1 => c.update_mesh(w.ids[i], new),
                    _ => {
                        // Removed and replaced while earlier frames are in flight.
                        c.despawn_mesh(w.ids[i]);
                        w.ids[i] = c.spawn_mesh(new);
                    }
                }
            }
            let at = DVec3::new(dice.within(60.0), 0.0, dice.within(60.0));
            let pose = SpatialFrame::new(at, dice.turn().as_dquat());
            c.update_spatial_frame(w.frames[0], pose);
            if t % 4 == 3 {
                // With everything in it, which gets a place again with its next change.
                c.remove_spatial_frame(w.frames[1]);
                w.frames[1] = c.add_spatial_frame(pose);
            }
            let far = Affine3::from_translation(Vec3::new(dice.within(25.0) as f32, 3.0, 0.0));
            c.set_joint_palette(w.skinned, &[Affine3::IDENTITY, far])
                .unwrap();
        });
        for i in 0..4 {
            let (x, y) = (i % 2 * SIZE / 2, i / 2 * SIZE / 2);
            let _ = self.renderer.pick(
                RenderTarget::Surface(self.surface),
                x + (t * 13 + 5) % (SIZE / 2),
                y + (t * 29 + 7) % (SIZE / 2),
            );
        }
    }

    fn frame(&mut self) -> FrameReport {
        let report = self.renderer.render(&self.pool, &self.input).unwrap();
        self.input = self.input.next(1.0 / 60.0);
        assert!(report.presented());
        let expected = |warning: &RenderWarning| match warning {
            RenderWarning::RingGrew { .. } => true,
            // Objects of the frame that was removed.
            RenderWarning::ContentSkipped { kind, .. } => *kind == "mesh instance",
            _ => false,
        };
        assert!(
            report.warnings.iter().all(expected),
            "{:?}",
            report.warnings
        );
        report
    }
}

fn object(
    dice: &mut Dice,
    i: u32,
    (meshes, materials, frames): (&[MeshId; 3], &[MaterialId; 3], &[SpatialFrameId; 3]),
) -> MeshInstance {
    let at = DVec3::new(dice.within(80.0), dice.within(25.0), dice.within(80.0));
    let mut transform = LargeTransform::from_translation(at);
    transform.rotation = dice.turn();
    let mut size = || (0.3 + dice.unit() * 4.0) as f32;
    transform.scale = Vec3::new(size(), size(), size());
    if i.is_multiple_of(11) {
        transform.scale.x *= -1.0;
    }
    let pick = |n: u32| (i / n % 3) as usize;
    let mut instance = MeshInstance::new(meshes[pick(1)], materials[pick(3)], transform)
        .with_object(u64::from(i) + 1);
    instance.frame = i.is_multiple_of(4).then_some(frames[pick(4)]);
    instance.layers = RenderLayers(1 << (i % 5));
    instance
}

/// Camera `i` in frame `t`: a quarter of the picture each, all of them different.
fn look(surface: SurfaceId, i: u32, t: u32) -> Camera {
    let corner = Vec2::new((i % 2) as f32 * 0.5, (i / 2) as f32 * 0.5);
    let modes = [
        DebugView::None,
        DebugView::None,
        DebugView::Normals,
        DebugView::Wireframe,
        DebugView::None,
        DebugView::Overdraw,
        DebugView::ObjectIds,
    ];
    Camera {
        position: DVec3::new(f64::from(i) * 9.0, 2.0, f64::from(t) * 1.7),
        rotation: Quat::from_rotation_y(i as f32 * 1.6 + t as f32 * 0.21),
        projection: if i == 3 {
            Projection::Orthographic {
                height: 40.0,
                near: 0.1,
                far: 90.0,
            }
        } else {
            Projection::default()
        },
        viewport: Some(Rect::from_min_max(corner, corner + Vec2::splat(0.5))),
        background: Background::Color(LinearRgba::rgb(0.1, 0.1, 0.1)),
        debug_view: modes[((i + t) % 7) as usize],
        object_ids: true,
        layers: if i == 1 {
            RenderLayers(0b10110)
        } else {
            RenderLayers::ALL
        },
        tonemapping: Tonemapping::None,
        ..Camera::new(RenderTarget::Surface(surface))
    }
}

/// What a run shows: pictures, picks, and how much was drawn and left out.
fn run(adapter: &Adapter, workers: usize, enabled: bool) -> (Vec<Vec<u8>>, Vec<PickResult>, u32) {
    let mut world = World::new(adapter, workers, enabled);
    let (mut pictures, mut picks, mut drawn) = (Vec::new(), Vec::new(), 0);
    for t in 0..24 {
        world.step(t);
        let report = world.frame();
        drawn += report.counters.culling.drawn;
        assert_eq!(report.counters.culling.drawn, report.counters.instances);
        picks.extend(report.picks);
        pictures.push(world.renderer.read_surface(world.surface).unwrap());
    }
    picks.sort_by_key(|pick| pick.request.0);
    (pictures, picks, drawn)
}

#[test]
fn pictures_and_picks_are_the_same_with_and_without_culling() {
    for adapter in adapters() {
        let (everything, picks, all) = run(&adapter, 2, false);
        for workers in [1, 4] {
            let (pictures, found, drawn) = run(&adapter, workers, true);
            for (t, (a, b)) in everything.iter().zip(&pictures).enumerate() {
                let different = a.chunks(4).zip(b.chunks(4)).filter(|(a, b)| a != b).count();
                assert_eq!(different, 0, "pixels in frame {t}");
            }
            assert_eq!(picks, found);
            // The test is worth something: views leave out most, and picks hit objects.
            assert!(drawn > 0 && drawn * 3 < all, "{drawn} of {all}");
        }
        if adapter.info().backend != rhi::Backend::Null {
            assert!(picks.iter().filter(|pick| pick.object.is_some()).count() > 20);
        }
    }
}

/// An outline names objects that no view draws; then the frame of the camera itself goes.
#[test]
fn content_out_of_view_and_a_camera_without_a_place() {
    for adapter in adapters() {
        let mut world = World::new(&adapter, 2, true);
        world.apply(|c, w| {
            for i in 0..4 {
                c.update_camera(
                    w.cameras[i as usize],
                    Camera {
                        position: DVec3::new(0.0, 9_000.0, 0.0),
                        rotation: Quat::from_rotation_x(1.5),
                        debug_view: DebugView::Wireframe,
                        ..look(w.surface, i, 0)
                    },
                );
            }
        });
        let report = world.frame();
        assert_eq!((report.counters.instances, report.counters.draws), (0, 0));
        assert_eq!(report.counters.views, 4);
        let visible = world.renderer.frame_data::<VisibleObjects>().unwrap();
        assert!(world.ids.iter().all(|id| !visible.contains(*id)));
        world.apply(|c, w| {
            let on_board = Camera {
                frame: Some(w.frames[2]),
                position: DVec3::ZERO,
                ..look(w.surface, 0, 0)
            };
            c.update_camera(w.cameras[0], on_board);
        });
        assert!(world.frame().counters.instances > 0);
        world.apply(|c, w| c.remove_spatial_frame(w.frames[2]));
        let report = world.renderer.render(&world.pool, &world.input).unwrap();
        assert_eq!((report.counters.views, report.counters.instances), (3, 0));
        let lost =
            |w: &RenderWarning| matches!(w, RenderWarning::ContentSkipped { kind: "camera", .. });
        assert!(report.warnings.iter().any(lost), "{:?}", report.warnings);
    }
}

/// A moving frame carries its camera and its objects: only tables change, and nothing is lost at
/// the distance of the Sun.
#[test]
fn a_ship_far_away_keeps_what_is_on_board() {
    for adapter in adapters() {
        let mut world = World::new(&adapter, 2, true);
        for t in 0..6 {
            world.apply(|c, w| {
                let at = DVec3::new(1.5e11 + f64::from(t) * 7_000.0, -3.0e9, 1.0e10);
                let turn = DQuat::from_rotation_y(f64::from(t) * 0.3);
                c.update_spatial_frame(w.frames[2], SpatialFrame::new(at, turn));
                let on_board = Camera {
                    frame: Some(w.frames[2]),
                    position: DVec3::ZERO,
                    viewport: None,
                    order: 9,
                    ..look(w.surface, 0, 0)
                };
                c.update_camera(w.cameras[0], on_board);
            });
            world.frame();
            let visible = world.renderer.frame_data::<VisibleObjects>().unwrap();
            let view = visible.camera(world.cameras[0]).unwrap();
            let mut seen: Vec<_> = view.instances().collect();
            seen.sort_unstable();
            assert!(!seen.is_empty());
            let strangers: Vec<_> = seen.iter().filter(|id| !world.ids.contains(id)).collect();
            assert!(
                strangers.iter().all(|id| **id == world.skinned),
                "{strangers:?}"
            );
            assert_eq!(view.counts().drawn as usize, seen.len());
        }
    }
}

/// A feature of a game: its marks are drawn by nobody here, but it asks who sees them, and it
/// reads what the scene shows.
#[derive(Default)]
struct Marks {
    seen: Vec<(u32, bool, bool, usize)>,
}

impl RenderFeature for Marks {
    fn name(&self) -> &'static str {
        "marks"
    }

    fn criticality(&self) -> Criticality {
        Criticality::Optional
    }

    fn init(&mut self, _: &mut InitContext<'_>) -> Result<(), RenderError> {
        Ok(())
    }

    fn build(&self, _: &mut RenderGraphBuilder, _: &ViewDesc) -> Result<(), RenderError> {
        Ok(())
    }

    fn prepare(&mut self, cx: &mut PrepareContext<'_>) -> Result<(), RenderError> {
        self.seen.clear();
        for i in 0..cx.views().len() as u32 {
            let view = ViewIndex(i);
            let mark = |z| DAabb::from_center_half_extents(DVec3::new(0.0, 0.0, z), DVec3::ONE);
            let (ahead, behind) = (
                cx.sees(view, None, &mark(-9.0)),
                cx.sees(view, None, &mark(9.0)),
            );
            let shown = cx
                .table()
                .get::<VisibleObjects>()
                .and_then(|visible| visible.view(view))
                .map_or(0, |view| view.instances().count());
            self.seen.push((i, ahead, behind, shown));
        }
        let seen = std::mem::take(&mut self.seen);
        cx.table().insert(seen);
        Ok(())
    }
}

#[test]
fn a_feature_outside_the_scene_reads_what_views_see() {
    let adapter = Instance::new(&InstanceDescriptor::null())
        .adapters()
        .remove(0);
    let features: Vec<Box<dyn RenderFeature>> =
        vec![Box::new(Scene3d::new()), Box::new(Marks::default())];
    let mut renderer = Renderer::new(&adapter, &RendererDescriptor::default(), features).unwrap();
    let surface = renderer
        .add_offscreen_surface(&SurfaceDesc {
            width: 64,
            height: 64,
            ..SurfaceDesc::default()
        })
        .unwrap();
    let mut c = renderer.commands();
    let mesh = c.add_mesh(MeshData::cube(1.0).unwrap());
    let material = c.add_material(MaterialDesc::default());
    for z in [-5.0, -7.0, 5.0] {
        let at = LargeTransform::from_translation(DVec3::new(0.0, 0.0, z));
        let _ = c.spawn_mesh(MeshInstance::new(mesh, material, at));
    }
    for (order, yaw) in [(0, 0.0), (1, std::f32::consts::PI)] {
        let _ = c.spawn_camera(Camera {
            rotation: Quat::from_rotation_y(yaw),
            order,
            tonemapping: Tonemapping::None,
            ..Camera::new(RenderTarget::Surface(surface))
        });
    }
    renderer.apply(c).unwrap();
    let pool = ThreadPool::new(PoolConfig::default().with_workers(1)).unwrap();
    renderer.render(&pool, &FrameInput::fixed(0, 0.1)).unwrap();
    let seen = renderer
        .frame_data::<Vec<(u32, bool, bool, usize)>>()
        .unwrap();
    assert_eq!(*seen, [(0, true, false, 2), (1, false, true, 1)]);
}

/// More lists than a binding holds: the views that find no room draw no objects and say so, the
/// others are complete, and all of them are when there is room again.
#[test]
fn a_list_over_the_limit_fails_alone() {
    for adapter in adapters() {
        let desc = RendererDescriptor::default();
        let needs =
            DeviceRequirements::renderer(&adapter, &desc, BindingBudget::default()).unwrap();
        let mut limits = needs.limits;
        limits.max_storage_buffer_binding_size = 64 << 10;
        let device = DeviceRequirements::new(limits, needs.features)
            .request(&adapter, &desc)
            .unwrap();
        let features: Vec<Box<dyn RenderFeature>> = vec![Box::new(Scene3d::new())];
        let mut renderer =
            Renderer::from_device(device, &desc, features, BindingBudget::default()).unwrap();
        let surface = renderer
            .add_offscreen_surface(&SurfaceDesc {
                width: 64,
                height: 64,
                ..SurfaceDesc::default()
            })
            .unwrap();
        let mut c = renderer.commands();
        let mesh = c.add_mesh(MeshData::cube(1.0).unwrap());
        let material = c.add_material(MaterialDesc::default());
        for i in 0..500 {
            let at = DVec3::new(
                f64::from(i % 20) * 0.1,
                0.0,
                -20.0 - f64::from(i / 20) * 0.1,
            );
            let at = LargeTransform::from_translation(at);
            let _ = c.spawn_mesh(MeshInstance::new(mesh, material, at));
        }
        let cameras: Vec<_> = (0..24)
            .map(|order| {
                c.spawn_camera(Camera {
                    order,
                    tonemapping: Tonemapping::None,
                    ..Camera::new(RenderTarget::Surface(surface))
                })
            })
            .collect();
        renderer.apply(c).unwrap();
        let pool = ThreadPool::new(PoolConfig::default().with_workers(2)).unwrap();
        let input = FrameInput::fixed(0, 0.1);
        let report = renderer.render(&pool, &input).unwrap();
        let drawn = report.counters.instances;
        assert_eq!(report.counters.views, 24);
        assert!(
            (500..24 * 500).contains(&drawn) && drawn.is_multiple_of(500),
            "{drawn}"
        );
        let left_out: u32 = report
            .warnings
            .iter()
            .filter_map(|warning| match warning {
                RenderWarning::ContentSkipped {
                    kind: "mesh instance",
                    count,
                    error: RenderError::LimitExceeded { .. },
                } => Some(*count),
                _ => None,
            })
            .sum();
        assert_eq!(drawn + left_out, 24 * 500, "{:?}", report.warnings);
        let mut c = renderer.commands();
        cameras[4..].iter().for_each(|&id| c.despawn_camera(id));
        renderer.apply(c).unwrap();
        let report = renderer.render(&pool, &input.next(0.1)).unwrap();
        assert_eq!(report.counters.instances, 4 * 500, "{:?}", report.warnings);
    }
}

/// More picks in one frame than a device keeps memory allocations: the frame and what is read
/// around it succeed, and every pick has the answer that it has alone.
#[test]
fn a_pick_for_every_pixel_never_fails_a_frame() {
    for adapter in adapters() {
        let mut world = World::new(&adapter, 2, true);
        let target = RenderTarget::Surface(world.surface);
        let _ = world.frame();
        let mut answers = Vec::new();
        // A few at a time, then all at once, while the scene stands still.
        let sample = |i: u32| (i * 37 % SIZE, i * 23 % SIZE);
        for i in 0..64 {
            let (x, y) = sample(i);
            let _ = world.renderer.pick(target, x, y);
            answers.extend(world.frame().picks);
        }
        while world.renderer.pending_picks() > 0 {
            answers.extend(world.frame().picks);
        }
        answers.sort_by_key(|pick| pick.request);
        let alone = std::mem::take(&mut answers);
        assert_eq!(alone.len(), 64);

        for y in 0..SIZE {
            for x in 0..SIZE {
                let _ = world.renderer.pick(target, x, y);
            }
        }
        world.renderer.capture(ViewIndex(0)).unwrap();
        let mut frames = 0;
        while world.renderer.pending_picks() > 0 {
            answers.extend(world.frame().picks);
            let _ = world.renderer.read_surface(world.surface).unwrap();
            frames += 1;
            assert!(frames < 16, "{} left", world.renderer.pending_picks());
        }
        // It may arrive after the picks.
        let captured = (0..16).find_map(|_| {
            let captured = world.renderer.poll_capture();
            if captured.is_none() {
                let _ = world.frame();
            }
            captured
        });
        assert!(captured.unwrap().is_ok());
        answers.sort_by_key(|pick| pick.request);
        assert_eq!(answers.len(), (SIZE * SIZE) as usize);
        for (i, pick) in (0..).zip(&answers) {
            assert_eq!(pick.position, (i % SIZE, i / SIZE));
        }
        for (i, pick) in (0..).zip(&alone) {
            let (x, y) = sample(i);
            assert_eq!(pick.position, (x, y));
            assert_eq!(answers[(y * SIZE + x) as usize].object, pick.object);
        }
        if adapter.info().backend != rhi::Backend::Null {
            let hits = answers.iter().filter(|pick| pick.object.is_some()).count();
            assert!(hits > 5_000, "{hits}");
        }
    }
}
