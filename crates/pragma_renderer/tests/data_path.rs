//! Resident objects, spatial frames and cells through whole frames (DECISIONS.md #73, #74): what a
//! frame uploads, and that the pictures are right far away, in moving frames and after changes.
//! Pictures are compared on every GPU adapter there is; the null adapter checks the counts.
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
    BindingBudget, DeviceRequirements, FrameInput, FrameReport, ImageData, ImageFormat,
    LargeTransform, LinearRgba, MaterialDesc, MaterialId, MeshData, MeshId, RenderError,
    RenderSettings, RenderTarget, RenderWarning, Renderer, RendererDescriptor, SceneCommands,
    SpatialFrame, SurfaceDesc, SurfaceId, Tonemapping,
};
use pragma_renderer::d3::{
    Background, Camera, CameraId, CullSettings, DebugView, Exposure, MeshInstance, MeshInstanceId,
    Scene3d, Scene3dCommands,
};
use pragma_renderer::pragma_math::{Affine3, DQuat, DVec3, Quat, Vec3};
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

struct World {
    renderer: Renderer,
    surface: SurfaceId,
    camera: CameraId,
    pool: ThreadPool,
    input: FrameInput,
    cube: MeshId,
    /// Shown as they are: no light that a turned frame would change.
    colors: [MaterialId; 3],
}

impl World {
    fn new(adapter: &Adapter) -> Self {
        Self::with(
            Renderer::new(
                adapter,
                &RendererDescriptor::default(),
                vec![Box::new(Scene3d::new())],
            )
            .unwrap(),
        )
    }

    fn with(mut renderer: Renderer) -> Self {
        let desc = SurfaceDesc {
            width: SIZE,
            height: SIZE,
            ..SurfaceDesc::default()
        };
        let surface = renderer.add_offscreen_surface(&desc).unwrap();
        let mut commands = renderer.commands();
        let cube = commands.add_mesh(MeshData::cube(1.0).unwrap());
        let colors = [LinearRgba::RED, LinearRgba::GREEN, LinearRgba::BLUE].map(|base_color| {
            commands.add_material(MaterialDesc {
                base_color,
                unlit: true,
                ..MaterialDesc::default()
            })
        });
        let camera = commands.spawn_camera(camera(surface, DVec3::ZERO));
        renderer.apply(commands).unwrap();
        Self {
            renderer,
            surface,
            camera,
            pool: ThreadPool::new(PoolConfig::default().with_workers(2)).unwrap(),
            input: FrameInput::fixed(0, 1.0 / 60.0),
            cube,
            colors,
        }
    }

    fn apply<T>(&mut self, fill: impl FnOnce(&mut SceneCommands, &Self) -> T) -> T {
        let mut commands = self.renderer.commands();
        let result = fill(&mut commands, self);
        self.renderer.apply(commands).unwrap();
        result
    }

    /// Draws everything, seen or not.
    fn draw_all(&mut self) {
        let mut settings = RenderSettings::default();
        settings.set(CullSettings {
            enabled: false,
            ..CullSettings::default()
        });
        self.renderer.apply_settings(settings).unwrap();
    }

    fn look(&mut self, position: DVec3) {
        self.apply(|c, w| c.update_camera(w.camera, camera(w.surface, position)));
    }

    fn render(&mut self) -> FrameReport {
        let report = self.renderer.render(&self.pool, &self.input).unwrap();
        self.input = self.input.next(1.0 / 60.0);
        assert!(report.presented());
        report
    }

    /// A frame without a warning, except that the ring grew.
    fn frame(&mut self) -> FrameReport {
        let report = self.render();
        let grew = |w: &RenderWarning| matches!(w, RenderWarning::RingGrew { .. });
        assert!(report.warnings.iter().all(grew), "{:?}", report.warnings);
        report
    }

    fn picture(&mut self) -> Vec<u8> {
        self.frame();
        self.renderer.read_surface(self.surface).unwrap()
    }

    /// Three cubes around the point 6 m before `eye`, in the frame of `place`.
    fn cubes(
        &mut self,
        eye: DVec3,
        place: impl Fn(MeshInstance) -> MeshInstance,
    ) -> [MeshInstanceId; 3] {
        self.apply(|c, w| [0, 1, 2].map(|i| c.spawn_mesh(place(w.cube_at(i, eye)))))
    }

    fn cube_at(&self, i: usize, eye: DVec3) -> MeshInstance {
        let at = [(-1.3, 0.4, -6.0), (0.2, -0.5, -5.0), (1.4, 0.6, -7.0)][i];
        let mut transform = LargeTransform::from_translation(eye + DVec3::new(at.0, at.1, at.2));
        transform.rotation = Quat::from_rotation_y(0.4 + i as f32);
        MeshInstance::new(self.cube, self.colors[i], transform)
    }
}

fn camera(surface: SurfaceId, position: DVec3) -> Camera {
    Camera {
        position,
        background: Background::Color(LinearRgba::rgb(0.1, 0.1, 0.1)),
        exposure: Exposure::Linear(1.0),
        tonemapping: Tonemapping::None,
        ..Camera::new(RenderTarget::Surface(surface))
    }
}

/// Pixels that differ by more than one step.
fn differing(a: &[u8], b: &[u8]) -> usize {
    a.chunks(4)
        .zip(b.chunks(4))
        .filter(|(a, b)| a.iter().zip(*b).any(|(a, b)| a.abs_diff(*b) > 1))
        .count()
}

fn covered(picture: &[u8]) -> usize {
    let background = &picture[..4];
    picture.chunks(4).filter(|p| *p != background).count()
}

fn skipped(report: &FrameReport) -> Vec<(&'static str, u32, RenderError)> {
    let one = |w: &RenderWarning| match w {
        RenderWarning::ContentSkipped { kind, count, error } => {
            Some((*kind, *count, error.clone()))
        }
        _ => None,
    };
    report.warnings.iter().filter_map(one).collect()
}

/// The point of cells and resident objects: 10,000 of them cost nothing while they stand still.
#[test]
fn a_moving_camera_uploads_its_tables_only() {
    for adapter in adapters() {
        let mut world = World::new(&adapter);
        world.draw_all();
        let ids: Vec<_> = world.apply(|c, w| {
            let at = |i: u32| {
                let (x, y) = (f64::from(i % 100) * 3.0, f64::from(i / 100) * 3.0);
                LargeTransform::from_translation(DVec3::new(x - 150.0, y - 150.0, -200.0))
            };
            (0..10_000)
                .map(|i| c.spawn_mesh(MeshInstance::new(w.cube, w.colors[i as usize % 3], at(i))))
                .collect()
        });
        let first = world.frame().counters;
        // Three materials without a texture: one draw.
        assert_eq!((first.instances, first.draws), (10_000, 1));
        assert!(first.upload_bytes > 1_280_000);
        // Every frame slot has its own ring.
        for _ in 0..3 {
            world.frame();
        }
        // The scene, and of the view uniform the last 64 bytes with the time.
        assert_eq!(world.frame().counters.upload_bytes, 192 + 64);
        for step in 1..5 {
            world.look(DVec3::new(f64::from(step), 0.0, 0.0));
            // No turn: of the view uniform again the time. And the one cell, with
            // the padding of its 64 bytes.
            let moved = world.frame().counters;
            assert_eq!(moved.upload_bytes, 192 + 64 + 64);
            assert_eq!(moved.instances, 10_000);
        }
        // One object that moves costs its record.
        world.apply(|c, _| {
            let to = LargeTransform::from_translation(DVec3::new(0.0, 0.0, -100.0));
            c.set_mesh_transform(ids[77], to);
        });
        // Rings of other slots still hold older cameras.
        assert!(world.frame().counters.upload_bytes <= 128 + 192 + 64 + 64);
    }
}

#[test]
fn far_away_the_picture_is_the_same_and_does_not_shake() {
    for adapter in adapters().iter().filter(|a| draws(a)) {
        // Multiples of a cell, so that nothing but the distance differs: over 1e7 m, the radius
        // of the Earth, the distance of the Sun.
        for cells in [16_384.0, 6_222.0, 146_484_375.0] {
            let far = DVec3::new(cells, -cells, cells) * 1024.0;
            let mut worlds = [World::new(adapter), World::new(adapter)];
            worlds[0].cubes(DVec3::ZERO, |cube| cube);
            worlds[1].cubes(far, |cube| cube);
            let mut previous = Vec::new();
            for step in 0..12 {
                // Steps that `f64` holds at each of the distances.
                let eye = DVec3::new(f64::from(step) / 64.0, f64::from(step) / 128.0, 0.0);
                worlds[0].look(eye);
                worlds[1].look(far + eye);
                let [here, there] = [0, 1].map(|i| worlds[i].picture());
                assert!(covered(&here) > 1_000);
                assert_eq!(differing(&here, &there), 0, "{cells} cells, step {step}");
                assert_ne!(here, previous);
                previous = here;
            }
        }
    }
}

/// A frame that turns and moves with a camera and objects inside: from inside nothing changes, and
/// nothing but tables goes up.
#[test]
fn a_moving_frame_carries_what_is_in_it() {
    for adapter in adapters() {
        let mut still = World::new(&adapter);
        still.cubes(DVec3::ZERO, |cube| cube);
        let expected = still.picture();

        let mut world = World::new(&adapter);
        let pose = |step: u32| {
            let step = f64::from(step);
            SpatialFrame::new(
                DVec3::new(1.5e11 + 30_000.0 * step, 7.0 * step, -4.0e9),
                DQuat::from_rotation_y(0.1 * step) * DQuat::from_rotation_x(0.02 * step),
            )
        };
        let (planet, ship) = world.apply(|c, w| {
            let planet = c.add_spatial_frame(pose(0));
            // Standing on the planet, turned against it.
            let standing =
                SpatialFrame::new(DVec3::new(0.0, 6.371e6, 0.0), DQuat::from_rotation_z(0.5));
            let ship = c.add_spatial_frame(standing.in_frame(planet));
            let mut inside = camera(w.surface, DVec3::ZERO);
            inside.frame = Some(ship);
            c.update_camera(w.camera, inside);
            (planet, ship)
        });
        world.cubes(DVec3::ZERO, |cube| cube.in_frame(ship));
        for step in 1..12 {
            world.apply(|c, _| c.update_spatial_frame(planet, pose(step)));
            let report = world.frame();
            assert_eq!(report.counters.instances, 3);
            if step > 4 {
                // Scene, view uniform, one cell.
                assert!(report.counters.upload_bytes <= 128 + 320 + 64);
            }
            if draws(&adapter) {
                let picture = world.renderer.read_surface(world.surface).unwrap();
                // The turn is in the matrices: a pixel on an edge may go to the other side.
                let count = differing(&expected, &picture);
                assert!(count <= 6, "{count} pixels at step {step}");
            }
        }
    }
}

#[test]
fn an_object_changes_its_frame_and_its_cell_in_place() {
    for adapter in adapters().iter().filter(|a| draws(a)) {
        let eye = DVec3::new(500.0, 0.0, 0.0);
        let mut world = World::new(adapter);
        let ids = world.cubes(eye, |cube| cube);
        world.look(eye);
        let expected = world.picture();
        // Into a frame, at the same place in the world.
        let pose = SpatialFrame::new(DVec3::new(400.0, 50.0, -3.0), DQuat::from_rotation_y(0.7));
        let frame = world.apply(|c, w| {
            let frame = c.add_spatial_frame(pose);
            let mut inside = w.cube_at(1, eye);
            let back = pose.rotation.conjugate();
            inside.transform.translation =
                back.mul_vec3(inside.transform.translation - pose.translation);
            inside.transform.rotation = back.as_quat() * inside.transform.rotation;
            c.update_mesh(ids[1], inside.in_frame(frame));
            frame
        });
        assert!(differing(&expected, &world.picture()) <= 4);
        // The frame moves on, and the object with it.
        world.apply(|c, _| {
            c.update_spatial_frame(frame, SpatialFrame::new(DVec3::ZERO, DQuat::IDENTITY));
        });
        assert!(differing(&expected, &world.picture()) > 500);
        // And out of it again.
        world.apply(|c, w| c.update_mesh(ids[1], w.cube_at(1, eye)));
        assert_eq!(differing(&expected, &world.picture()), 0);
        // Along the border between two cells, against a scene that never crossed one.
        for step in 0..10 {
            let eye = DVec3::new(508.0 + f64::from(step), 0.0, 0.0);
            world.apply(|c, w| {
                for (i, id) in ids.into_iter().enumerate() {
                    c.set_mesh_transform(id, w.cube_at(i, eye).transform);
                }
            });
            world.look(eye);
            assert_eq!(differing(&expected, &world.picture()), 0, "step {step}");
        }
    }
}

#[test]
fn what_is_in_a_missing_frame_is_left_out_alone() {
    for adapter in adapters() {
        let mut world = World::new(&adapter);
        let frame = world
            .apply(|c, _| c.add_spatial_frame(SpatialFrame::new(DVec3::ZERO, DQuat::IDENTITY)));
        world.cubes(DVec3::ZERO, |cube| cube);
        world.cubes(DVec3::ZERO, |cube| cube.in_frame(frame));
        assert_eq!(world.frame().counters.instances, 6);
        let loops = SpatialFrame::new(DVec3::ZERO, DQuat::IDENTITY).in_frame(frame);
        world.apply(|c, _| c.update_spatial_frame(frame, loops));
        for _ in 0..2 {
            let report = world.render();
            assert_eq!(report.counters.instances, 3);
            assert!(matches!(
                skipped(&report)[..],
                [("mesh instance", 3, RenderError::Invalid { .. })]
            ));
        }
        world.apply(|c, _| {
            c.update_spatial_frame(frame, SpatialFrame::new(DVec3::X, DQuat::IDENTITY));
        });
        assert_eq!(world.frame().counters.instances, 6);
        // A camera in it goes with the frame.
        world.apply(|c, w| {
            let mut inside = camera(w.surface, DVec3::ZERO);
            inside.frame = Some(frame);
            let _ = c.spawn_camera(inside);
        });
        assert_eq!(world.frame().counters.views, 2);
        world.apply(|c, _| c.remove_spatial_frame(frame));
        let report = world.render();
        assert_eq!((report.counters.views, report.counters.instances), (1, 3));
        assert_eq!(skipped(&report).len(), 2, "{:?}", report.warnings);
    }
}

/// A position that is not finite, and one object more than the device can hold.
#[test]
fn content_over_a_limit_fails_alone_and_comes_back() {
    let desc = RendererDescriptor::default();
    for adapter in adapters() {
        let needs =
            DeviceRequirements::renderer(&adapter, &desc, BindingBudget::default()).unwrap();
        let mut limits = needs.limits;
        limits.max_storage_buffer_binding_size = 64 << 10;
        let device = DeviceRequirements::new(limits, needs.features)
            .request(&adapter, &desc)
            .unwrap();
        let features: Vec<Box<dyn pragma_renderer::core::RenderFeature>> =
            vec![Box::new(Scene3d::new())];
        let renderer =
            Renderer::from_device(device, &desc, features, BindingBudget::default()).unwrap();
        let mut world = World::with(renderer);
        let ids: Vec<_> = world.apply(|c, w| {
            (0..600)
                .map(|i| c.spawn_mesh(w.cube_at(i % 3, DVec3::ZERO)))
                .collect()
        });
        let full =
            RenderError::limit_exceeded("max_storage_buffer_binding_size", 513 * 128, 65_536);
        let report = world.render();
        // `LimitsReduced` tells of the binding size.
        assert_eq!(report.counters.instances, 512);
        assert_eq!(skipped(&report), [("mesh instance", 88, full)]);
        // Palettes have half of a binding: 512 joints, so 2 of 3 instances with 200.
        world.draw_all();
        let skinned = world.apply(|c, w| {
            let points = vec![Vec3::ZERO, Vec3::X, Vec3::Y];
            let mesh = MeshData::new(points, vec![0, 1, 2])
                .unwrap()
                .with_skin(vec![[199, 0, 0, 0]; 3], vec![[1.0, 0.0, 0.0, 0.0]; 3])
                .unwrap();
            let mesh = c.add_mesh(mesh);
            ids[..100].iter().for_each(|&id| c.despawn_mesh(id));
            [0, 1, 2].map(|i| {
                let instance = MeshInstance::new(mesh, w.colors[i], LargeTransform::IDENTITY);
                let id = c.spawn_mesh(instance);
                c.set_joint_palette(id, &[Affine3::IDENTITY; 200]).unwrap();
                id
            })
        });
        let report = world.render();
        assert_eq!(report.counters.instances, 502);
        let full = RenderError::limit_exceeded("joint palettes", 600 * 64, 512 * 64);
        assert_eq!(skipped(&report), [("mesh instance", 1, full)]);
        world.apply(|c, _| c.despawn_mesh(skinned[0]));
        assert_eq!(world.frame().counters.instances, 502);
        world.apply(|c, _| skinned[1..].iter().for_each(|&id| c.despawn_mesh(id)));
        assert_eq!(world.frame().counters.instances, 500);
        world.apply(|c, _| {
            let nowhere = LargeTransform::from_translation(DVec3::new(f64::NAN, 0.0, 0.0));
            c.set_mesh_transform(ids[200], nowhere);
        });
        let report = world.render();
        assert_eq!(report.counters.instances, 499);
        assert!(matches!(
            skipped(&report)[..],
            [("mesh instance", 1, RenderError::Invalid { .. })]
        ));
        world.apply(|c, w| c.update_mesh(ids[200], w.cube_at(0, DVec3::ZERO)));
        assert_eq!(world.frame().counters.instances, 500);
    }
}

/// A drawn instance that leaves its place, in whatever way, makes room for one that waits.
#[test]
fn an_instance_that_goes_lets_a_waiting_one_in() {
    let desc = RendererDescriptor::default();
    for adapter in adapters() {
        let needs =
            DeviceRequirements::renderer(&adapter, &desc, BindingBudget::default()).unwrap();
        let mut limits = needs.limits;
        limits.max_storage_buffer_binding_size = 64 << 10;
        let device = DeviceRequirements::new(limits, needs.features)
            .request(&adapter, &desc)
            .unwrap();
        let features: Vec<Box<dyn pragma_renderer::core::RenderFeature>> =
            vec![Box::new(Scene3d::new())];
        let renderer =
            Renderer::from_device(device, &desc, features, BindingBudget::default()).unwrap();
        let mut world = World::with(renderer);
        // Room for 512: the last three wait, in the order they are written.
        let ids: Vec<_> = world.apply(|c, w| {
            (0..515)
                .map(|_| c.spawn_mesh(w.cube_at(0, DVec3::ZERO)))
                .collect()
        });
        let seen = |report: &FrameReport| {
            let waiting: u32 = skipped(report).iter().map(|(_, count, _)| count).sum();
            (report.counters.instances, waiting)
        };
        assert_eq!(seen(&world.render()), (512, 3));
        assert_eq!(seen(&world.render()), (512, 3));

        let hide = |world: &mut World, id| {
            world.apply(|c, w| {
                let mut cube = w.cube_at(0, DVec3::ZERO);
                cube.visible = false;
                c.update_mesh(id, cube);
            });
        };
        hide(&mut world, ids[7]);
        assert_eq!(seen(&world.render()), (512, 2));
        // Nothing changed: nothing is written again. Every frame slot has its own ring.
        for _ in 0..3 {
            world.render();
        }
        let still = world.render();
        assert_eq!(
            (seen(&still), still.counters.upload_bytes),
            ((512, 2), 192 + 64)
        );

        // One that waited is hidden: there is no more room than before.
        hide(&mut world, ids[514]);
        assert_eq!(seen(&world.render()), (512, 1));

        // Refused where it stood: its place is free from the next frame on.
        world.apply(|c, _| {
            let nowhere = LargeTransform::from_translation(DVec3::new(f64::NAN, 0.0, 0.0));
            c.set_mesh_transform(ids[8], nowhere);
        });
        world.render();
        assert_eq!(seen(&world.render()), (512, 1));
        assert!(matches!(
            skipped(&world.render())[..],
            [("mesh instance", 1, RenderError::Invalid { .. })]
        ));

        // The hidden one comes back and waits, as the device is full.
        world.apply(|c, w| c.update_mesh(ids[7], w.cube_at(0, DVec3::ZERO)));
        assert_eq!(seen(&world.render()), (512, 2));
        hide(&mut world, ids[9]);
        assert_eq!(seen(&world.render()), (512, 1));
    }
}

/// Palettes make the ring grow while frames are in flight; more than 512 instances in one draw.
#[test]
fn the_ring_grows_and_wraps_under_skinned_and_static_draws() {
    for adapter in adapters().iter().filter(|a| draws(a)) {
        let fill = |world: &mut World, count: u32, first: u32| {
            world.apply(|c, w| {
                let quad = MeshData::new(
                    vec![Vec3::ZERO, Vec3::X, Vec3::Y, Vec3::X + Vec3::Y],
                    vec![0, 1, 2, 2, 1, 3],
                )
                .unwrap()
                .with_skin(vec![[0, 15, 0, 0]; 4], vec![[0.5, 0.5, 0.0, 0.0]; 4])
                .unwrap();
                let skin = c.add_mesh(quad);
                for i in first..count {
                    let (x, y) = (f64::from(i % 40), f64::from(i / 40));
                    let at = DVec3::new(x * 0.5 - 10.0, y * 0.5 - 10.0, -20.0);
                    let mut transform = LargeTransform::from_translation(at);
                    transform.scale = Vec3::splat(0.4);
                    let color = w.colors[(i / 7) as usize % 3];
                    let mesh = if i % 2 == 0 { skin } else { w.cube };
                    let id = c.spawn_mesh(MeshInstance::new(mesh, color, transform));
                    let bend = Affine3::from_translation(Vec3::X * (i % 5) as f32 * 0.1);
                    if i % 2 == 0 {
                        c.set_joint_palette(id, &[bend; 16]).unwrap();
                    }
                }
            });
        };
        let mut grown = World::new(adapter);
        let mut capacity = 0;
        for (first, count) in [(0, 40), (40, 400), (400, 1_600)] {
            fill(&mut grown, count, first);
            for _ in 0..4 {
                capacity = capacity.max(grown.frame().counters.ring_bytes);
            }
        }
        assert!(capacity > 800 * 16 * 64);
        let mut fresh = World::new(adapter);
        fill(&mut fresh, 1_600, 0);
        let (a, b) = (grown.picture(), fresh.picture());
        assert!(covered(&a) > 4_000);
        assert_eq!(differing(&a, &b), 0);
    }
}

/// Materials share draws and one buffer; what changes about one reaches the picture in that frame,
/// while earlier frames are in flight, and costs its 48 bytes.
#[test]
fn materials_change_while_frames_are_in_flight() {
    let tint = |base_color| MaterialDesc {
        base_color,
        unlit: true,
        ..MaterialDesc::default()
    };
    for adapter in adapters() {
        let mut world = World::new(&adapter);
        world.draw_all();
        let cubes = world.cubes(DVec3::ZERO, |cube| cube);
        let expected = world.picture();
        assert_eq!(world.frame().counters.draws, 1);
        for _ in 0..3 {
            world.frame();
        }
        let quiet = world.frame().counters.upload_bytes;
        for step in 0..6 {
            let color = LinearRgba::rgb(0.0, 0.1 * step as f32, 1.0);
            world.apply(|c, w| c.replace_material(w.colors[1], tint(color)));
            let changed = world.frame().counters;
            assert_eq!((changed.upload_bytes, changed.draws), (quiet + 48, 1));
            let mut other = World::new(&adapter);
            other.apply(|c, w| c.replace_material(w.colors[1], tint(color)));
            other.cubes(DVec3::ZERO, |cube| cube);
            assert!(world.picture() == other.picture(), "step {step}");
        }
        // More materials than the first buffer has room for: it grows under the others.
        world.apply(|c, w| {
            c.replace_material(w.colors[1], tint(LinearRgba::GREEN));
            for i in 0..600 {
                let gray = c.add_material(tint(LinearRgba::rgb(0.001 * i as f32, 0.0, 0.0)));
                let behind = LargeTransform::from_translation(DVec3::new(0.0, 0.0, 50.0));
                let _ = c.spawn_mesh(MeshInstance::new(w.cube, gray, behind));
            }
        });
        assert!(world.picture() == expected);
        assert_eq!(world.frame().counters.draws, 1);

        // A texture: its own draw. Another one in its place changes the bind group only.
        let (texture, material) = world.apply(|c, w| {
            let white = ImageData::new(ImageFormat::Rgba8UnormSrgb, 1, 1, vec![255; 4]);
            let texture = c.add_texture(white.unwrap());
            let material = c.add_material(MaterialDesc {
                base_color_texture: Some(texture),
                ..tint(LinearRgba::GREEN)
            });
            c.update_mesh(
                cubes[1],
                MeshInstance {
                    material,
                    ..w.cube_at(1, DVec3::ZERO)
                },
            );
            (texture, material)
        });
        assert!(world.picture() == expected);
        assert_eq!(world.frame().counters.draws, 2);
        world.apply(|c, _| {
            let black = [0, 0, 0, 255].repeat(4);
            let black = ImageData::new(ImageFormat::Rgba8UnormSrgb, 2, 2, black).unwrap();
            c.replace_texture(texture, black);
        });
        let dark = world.picture();
        // Without the texture again, in the same material: back in the one draw.
        world.apply(|c, _| c.replace_material(material, tint(LinearRgba::GREEN)));
        assert!(world.picture() == expected);
        assert_eq!(world.frame().counters.draws, 1);

        // Removed under its object, then its index goes to another material.
        world.apply(|c, _| c.remove_material(material));
        assert_eq!(world.frame().counters.instances, 602);
        let gone = world.picture();
        world.apply(|c, w| {
            let again = c.add_material(tint(LinearRgba::GREEN));
            c.update_mesh(
                cubes[1],
                MeshInstance {
                    material: again,
                    ..w.cube_at(1, DVec3::ZERO)
                },
            );
        });
        assert!(world.picture() == expected);
        if draws(&adapter) {
            assert!(differing(&expected, &dark) > 300);
            assert!(differing(&expected, &gone) > 300);
            assert!(differing(&dark, &gone) > 300);
        }
    }
}

/// Meshes behind others in their pages are drawn from their own vertices and indices, with every
/// vertex layout, shaded and as a wireframe.
#[test]
fn meshes_that_share_pages_keep_their_shapes() {
    for adapter in adapters().iter().filter(|a| draws(a)) {
        // No tolerance asks for wide vertices.
        for (wide, skinned) in [(false, false), (true, false), (false, true), (true, true)] {
            let shape = |sides: u32| {
                let ring = (0..sides).map(|i| {
                    let angle = i as f32 / sides as f32 * std::f32::consts::TAU;
                    Vec3::new(angle.cos(), angle.sin(), 0.0)
                });
                let points: Vec<_> = std::iter::once(Vec3::ZERO).chain(ring).collect();
                let fan = (1..=sides).flat_map(|i| [0, i, i % sides + 1]).collect();
                let count = points.len();
                let mut mesh = MeshData::new(points, fan).unwrap();
                if wide {
                    mesh = mesh.with_tolerances(0.0, 1.0);
                }
                if skinned {
                    let weights = vec![[1.0, 0.0, 0.0, 0.0]; count];
                    mesh = mesh.with_skin(vec![[1, 0, 0, 0]; count], weights).unwrap();
                }
                mesh
            };
            for debug_view in [DebugView::None, DebugView::Wireframe] {
                let picture = |before: u32| {
                    let mut world = World::new(adapter);
                    let mesh = world.apply(|c, _| {
                        for i in 0..before {
                            let _ = c.add_mesh(shape(3 + 5 * i));
                        }
                        c.add_mesh(shape(7))
                    });
                    world.apply(|c, w| {
                        c.update_camera(
                            w.camera,
                            Camera {
                                debug_view,
                                ..camera(w.surface, DVec3::new(0.0, 0.0, 3.0))
                            },
                        );
                        let id = c.spawn_mesh(MeshInstance::new(
                            mesh,
                            w.colors[1],
                            LargeTransform::IDENTITY,
                        ));
                        if skinned {
                            let moved = Affine3::from_translation(Vec3::X * 0.2);
                            c.set_joint_palette(id, &[Affine3::IDENTITY, moved])
                                .unwrap();
                        }
                    });
                    let picture = world.picture();
                    let gpu = world.renderer.assets().mesh(mesh).unwrap();
                    assert_eq!(gpu.compact, !wide);
                    assert!(before == 0 || gpu.base_vertex > 100);
                    picture
                };
                let alone = picture(0);
                assert!(covered(&alone) > 300, "{debug_view:?}");
                assert!(alone == picture(9), "{wide} {skinned} {debug_view:?}");
            }
        }
    }
}
