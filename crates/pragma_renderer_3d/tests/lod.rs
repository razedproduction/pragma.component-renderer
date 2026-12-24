//! Which level of detail a view draws, and when it fades (DECISIONS.md #93 to #95), on the null
//! backend.
#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::arithmetic_side_effects
)]

use pragma_math::{DQuat, DVec3, Quat, Vec2, Vec3};
use pragma_renderer_3d::{
    Camera, CameraId, CullSettings, LodSettings, MeshInstance, MeshInstanceId, Projection, Scene3d,
    Scene3dCommands, VisibleObjects,
};
use pragma_renderer_core::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer_core::pragma_rhi::{Instance, InstanceDescriptor};
use pragma_renderer_core::{
    FrameInput, FrameRecorder, FrameReport, LargeTransform, MaterialDesc, MaterialId, MeshData,
    MeshId, MeshLod, RenderSettings, RenderTarget, RenderTextureDesc, Renderer, RendererDescriptor,
    ReplayEvent, SceneCommands, SpatialFrame, TextureId,
};
use proptest::prelude::*;

const HEIGHT: u32 = 200;
/// The sizes in pixels at which the coarser levels of the mesh begin.
const BELOW: [f32; 3] = [80.0, 30.0, 10.0];
const DT: f64 = 1.0 / 64.0;
const CUBE: f64 = 1.732_050_807_568_877_2;

struct World {
    renderer: Renderer,
    pool: ThreadPool,
    input: FrameInput,
    target: TextureId,
    mesh: MeshId,
    material: MaterialId,
}

/// Levels that all have the box of a cube, which is what the size goes by: triangles from one of its
/// corners to the opposite one.
fn leveled() -> MeshData {
    let level = |triangles: u32| {
        let corner = |i: u32| Vec3::new((i & 1) as f32, (i >> 1 & 1) as f32, (i >> 2) as f32);
        let points = (0..8).map(|i| corner(i) - 0.5).collect();
        let indices = (0..triangles).flat_map(|i| [0, 7, 1 + i % 6]).collect();
        MeshData::new(points, indices).unwrap()
    };
    let coarser = [(6, BELOW[0]), (4, BELOW[1]), (2, BELOW[2])];
    let coarser = coarser.map(|(triangles, below)| MeshLod::new(level(triangles)).below(below));
    level(12).with_lods(coarser.into()).unwrap()
}

impl World {
    fn new(lod: LodSettings, workers: usize) -> Self {
        let adapter = Instance::new(&InstanceDescriptor::null())
            .adapters()
            .remove(0);
        let desc = RendererDescriptor::default();
        let mut renderer = Renderer::new(&adapter, &desc, vec![Box::new(Scene3d::new())]).unwrap();
        let mut commands = renderer.commands();
        let target = commands.add_render_texture(RenderTextureDesc::new(320, HEIGHT));
        let mesh = commands.add_mesh(leveled());
        let material = commands.add_material(MaterialDesc::default());
        renderer.apply(commands).unwrap();
        let mut world = Self {
            renderer,
            pool: ThreadPool::new(PoolConfig::default().with_workers(workers)).unwrap(),
            input: FrameInput::fixed(0, DT as f32),
            target,
            mesh,
            material,
        };
        world.set(lod);
        world
    }

    fn set(&mut self, lod: LodSettings) {
        let mut settings = RenderSettings::default();
        settings.set(lod);
        settings.set(CullSettings {
            min_screen_size: 0.0,
            ..CullSettings::default()
        });
        self.renderer.apply_settings(settings).unwrap();
    }

    fn apply<T>(&mut self, fill: impl FnOnce(&mut SceneCommands, &Self) -> T) -> T {
        let mut commands = self.renderer.commands();
        let out = fill(&mut commands, self);
        self.renderer.apply(commands).unwrap();
        out
    }

    fn frame(&mut self, dt: f64) -> FrameReport {
        let report = self.renderer.render(&self.pool, &self.input).unwrap();
        self.input = self.input.next(dt as f32);
        report
    }

    fn camera(&self) -> Camera {
        Camera::new(RenderTarget::Texture(self.target))
    }

    fn cube(&self, at: DVec3) -> MeshInstance {
        let at = LargeTransform::from_translation(at);
        MeshInstance::new(self.mesh, self.material, at)
    }

    fn level(&self, camera: CameraId, id: MeshInstanceId) -> Option<usize> {
        let visible = self.renderer.frame_data::<VisibleObjects>().unwrap();
        visible.camera(camera)?.level(id)
    }

    fn fading(&self, camera: CameraId) -> u32 {
        let visible = self.renderer.frame_data::<VisibleObjects>().unwrap();
        visible.camera(camera).unwrap().lods().fading
    }
}

/// How far from the default camera a cube is `pixels` large.
fn away(pixels: f64) -> f64 {
    CUBE * f64::from(HEIGHT) * 0.5 / 0.5f64.tan() / pixels
}

fn in_front(pixels: f64) -> DVec3 {
    DVec3::new(0.0, 0.0, -away(pixels))
}

/// A world with one cube that is `pixels` large.
fn one(fade: f32, pixels: f64) -> (World, CameraId, MeshInstanceId) {
    let settings = LodSettings {
        fade,
        ..LodSettings::default()
    };
    let mut world = World::new(settings, 1);
    let (camera, id) = world.apply(|c, w| {
        let id = c.spawn_mesh(w.cube(in_front(pixels)));
        (c.spawn_camera(w.camera()), id)
    });
    (world, camera, id)
}

fn resize(world: &mut World, id: MeshInstanceId, pixels: f64) {
    let at = LargeTransform::from_translation(in_front(pixels));
    world.apply(|c, _| c.set_mesh_transform(id, at));
}

// The reference: one object in one view, in `f64`.

#[derive(Clone, Copy, Default)]
struct Past {
    level: usize,
    /// When it began to fade.
    fades: Option<f64>,
}

/// The level by size alone.
fn by_size(size: f64) -> usize {
    BELOW
        .iter()
        .filter(|below| size < f64::from(**below))
        .count()
}

fn follow(past: Option<Past>, size: f64, now: f64, fade: f64) -> Past {
    let Some(mut past) = past else {
        return Past {
            level: by_size(size),
            fades: None,
        };
    };
    if past.fades.is_some_and(|start| now - start >= fade) {
        past.fades = None;
    }
    if past.fades.is_none() {
        let (finest, coarsest) = (by_size(size), by_size(size / 1.25));
        let level = if past.level < finest {
            finest
        } else if past.level > coarsest {
            coarsest
        } else {
            past.level
        };
        if level != past.level && fade > 0.0 {
            past.fades = Some(now);
        }
        past.level = level;
    }
    past
}

/// Too close to a limit to ask `f32` for the same answer.
fn unclear(size: f64) -> bool {
    BELOW
        .iter()
        .flat_map(|b| [f64::from(*b), f64::from(*b) * 1.25])
        .any(|limit| (size / limit - 1.0).abs() < 1.0e-4)
}

fn projection() -> impl Strategy<Value = Projection> {
    prop_oneof![
        (0.4f32..2.0).prop_map(|fov_y| Projection::Perspective { fov_y, near: 0.1 }),
        (4.0f32..60.0).prop_map(|height| Projection::Orthographic {
            height,
            near: 0.1,
            far: 1.0e4
        }),
    ]
}

type Object = (Vec3, f32, f32, bool);

fn object() -> impl Strategy<Value = Object> {
    let at =
        (-20.0f32..20.0, -8.0f32..8.0, -90.0f32..-2.0).prop_map(|(x, y, z)| Vec3::new(x, y, z));
    (at, 0.3f32..4.0, -3.0f32..3.0, any::<bool>())
}

/// Where a camera is, how it is turned, and the time after the frame in 64ths of a second.
fn path() -> impl Strategy<Value = Vec<(f64, f32, u32)>> {
    prop::collection::vec((-60.0f64..30.0, -0.7f32..0.7, 0u32..12), 4..24)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]

    /// Two views of the same objects, each with its own past.
    #[test]
    fn levels_agree_with_a_simple_reference(
        objects in prop::collection::vec(object(), 1..24),
        projections in [projection(), projection()],
        path in path(),
        fade in prop_oneof![Just(0u32), 1u32..24],
        bias in 0.4f32..2.5,
        origin in prop_oneof![Just(0.0f64), Just(3.0e6)],
    ) {
        // An odd number of 128ths: no frame is just at the end of a fade.
        let fade = if fade == 0 { 0.0 } else { (f64::from(fade) * 2.0 + 1.0) / 128.0 };
        let settings = LodSettings { bias, fade: fade as f32, ..LodSettings::default() };
        let mut world = World::new(settings, 2);
        let base = DVec3::new(origin, 0.0, -origin);
        let place = |(at, scale, turn, _): Object| LargeTransform::new(
            at.as_dvec3(), Quat::from_rotation_y(turn), Vec3::new(scale, 1.0, scale * 0.5),
        );
        let (cameras, ids) = world.apply(|c, w| {
            let frame = c.add_spatial_frame(SpatialFrame::new(base, DQuat::IDENTITY));
            let ids: Vec<_> = objects.iter().map(|&object| {
                let mut cube = w.cube(DVec3::ZERO);
                cube.transform = place(object);
                if object.3 {
                    cube.frame = Some(frame);
                } else {
                    cube.transform.translation += base;
                }
                c.spawn_mesh(cube)
            }).collect();
            ([0, 1].map(|_| c.spawn_camera(w.camera())), ids)
        });
        let mut pasts = vec![[None::<Past>; 2]; objects.len()];
        let mut now = 0.0;
        for (step, &(z, yaw, wait)) in path.iter().enumerate() {
            let looks = [0, 1].map(|i| {
                let side = if i == 0 { 1.0 } else { -0.5 };
                Camera {
                    position: base + DVec3::new(0.0, 0.0, z * side),
                    rotation: Quat::from_rotation_y(yaw * side as f32),
                    projection: projections[i],
                    ..world.camera()
                }
            });
            world.apply(|c, _| for (id, look) in cameras.iter().zip(looks) {
                c.update_camera(*id, look);
            });
            world.frame(f64::from(wait) * DT);
            for i in [0, 1] {
                let mut fading = 0;
                for (n, id) in ids.iter().enumerate() {
                    let seen = world.level(cameras[i], *id);
                    if seen.is_none() {
                        pasts[n][i] = None;
                        continue;
                    }
                    let place = place(objects[n]);
                    let distance = (place.translation + base).distance(looks[i].position);
                    let pixels = f64::from(HEIGHT) * match projections[i] {
                        Projection::Perspective { fov_y, .. } => {
                            0.5 / (f64::from(fov_y) * 0.5).tan() / distance
                        }
                        Projection::Orthographic { height, .. } => 1.0 / f64::from(height),
                        other => panic!("{other:?}"),
                    };
                    let size = place.scale.as_dvec3().length() * pixels * f64::from(bias);
                    if unclear(size) {
                        return Ok(());
                    }
                    let past = follow(pasts[n][i], size, now, fade);
                    prop_assert_eq!(seen, Some(past.level), "step {}, size {}", step, size);
                    fading += u32::from(past.fades.is_some());
                    pasts[n][i] = Some(past);
                }
                prop_assert_eq!(world.fading(cameras[i]), fading, "step {}", step);
            }
            now += f64::from(wait) * DT;
        }
    }
}

#[test]
fn an_object_that_trembles_at_a_limit_changes_once_each_way() {
    let (mut world, camera, id) = one(0.0, 100.0);
    for (from, to, levels) in [(83.0, 77.0, [0, 1]), (97.0, 103.0, [1, 0])] {
        let mut seen = Vec::new();
        for step in 0..400 {
            let shake = f64::from(step % 7 - 3) * 0.3;
            let size = from + (to - from) * f64::from(step) / 400.0 + shake;
            resize(&mut world, id, size);
            world.frame(DT);
            seen.push(world.level(camera, id).unwrap());
        }
        seen.dedup();
        assert_eq!(seen, levels);
    }
}

#[test]
fn a_fade_goes_by_the_time_of_the_frames() {
    let (mut world, camera, id) = one(4.0 * DT as f32, 100.0);
    world.frame(DT);
    resize(&mut world, id, 50.0);
    // It begins with the frame that shows the change.
    for _ in 0..4 {
        let report = world.frame(DT);
        assert_eq!(
            (world.fading(camera), world.level(camera, id)),
            (1, Some(1))
        );
        let lods = report.counters.lods;
        assert_eq!((lods.fading, lods.levels[1]), (1, 1));
        // Both levels, each once in the list, and the object once in the results.
        assert_eq!(report.counters.draws, 2 + base_draws());
        let visible = world.renderer.frame_data::<VisibleObjects>().unwrap();
        assert_eq!(visible.camera(camera).unwrap().instances().count(), 1);
    }
    let report = world.frame(DT);
    assert_eq!(world.fading(camera), 0);
    assert_eq!(report.counters.draws, 1 + base_draws());
    // While the time stands still, so does the fade; the object may not change again meanwhile.
    resize(&mut world, id, 20.0);
    world.frame(0.0);
    resize(&mut world, id, 5.0);
    for _ in 0..20 {
        world.frame(0.0);
        assert_eq!(
            (world.fading(camera), world.level(camera, id)),
            (1, Some(2))
        );
    }
    world.frame(1.0);
    world.frame(DT);
    assert_eq!(
        (world.fading(camera), world.level(camera, id)),
        (1, Some(3))
    );
    world.frame(1.0);
    world.frame(DT);
    assert_eq!(
        (world.fading(camera), world.level(camera, id)),
        (0, Some(3))
    );
}

/// The draws of a frame that shows nothing.
fn base_draws() -> u32 {
    let mut world = World::new(LodSettings::default(), 1);
    world.apply(|c, w| {
        let _ = c.spawn_camera(w.camera());
    });
    world.frame(DT).counters.draws
}

/// The past belongs to one object with one mesh in one view.
#[test]
fn what_is_new_has_no_past_and_does_not_fade() {
    // Within the hysteresis: the finest without a past, level 1 when it comes from there.
    const BETWEEN: f64 = 90.0;
    let coarse = |world: &mut World, camera, id| {
        resize(world, id, 50.0);
        world.frame(1.0);
        world.frame(1.0);
        resize(world, id, BETWEEN);
        world.frame(DT);
        assert_eq!(
            (world.fading(camera), world.level(camera, id)),
            (0, Some(1))
        );
    };
    let (mut world, camera, mut id) = one(0.25, BETWEEN);
    world.frame(DT);
    assert_eq!(world.level(camera, id), Some(0));
    let fresh = |world: &mut World, camera, id, what: &str| {
        world.frame(DT);
        let now = (world.fading(camera), world.level(camera, id));
        assert_eq!(now, (0, Some(0)), "{what}");
    };

    coarse(&mut world, camera, id);
    let old = id;
    id = world.apply(|c, w| {
        c.despawn_mesh(old);
        c.spawn_mesh(w.cube(in_front(BETWEEN)))
    });
    fresh(
        &mut world,
        camera,
        id,
        "another object in the place of a removed one",
    );
    assert_eq!(world.level(camera, old), None);

    coarse(&mut world, camera, id);
    let mesh = world.apply(|c, w| {
        let mesh = c.add_mesh(leveled());
        let mut cube = w.cube(in_front(BETWEEN));
        cube.mesh = mesh;
        c.update_mesh(id, cube);
        mesh
    });
    assert_ne!(mesh, world.mesh);
    fresh(&mut world, camera, id, "another mesh");

    coarse(&mut world, camera, id);
    let behind = LargeTransform::from_translation(DVec3::new(0.0, 0.0, 500.0));
    world.apply(|c, _| c.set_mesh_transform(id, behind));
    world.frame(DT);
    assert_eq!(world.level(camera, id), None);
    resize(&mut world, id, BETWEEN);
    fresh(&mut world, camera, id, "back in view");

    coarse(&mut world, camera, id);
    let active = |world: &mut World, active| {
        world.apply(|c, w| {
            c.update_camera(
                camera,
                Camera {
                    active,
                    ..w.camera()
                },
            );
        });
    };
    active(&mut world, false);
    world.frame(DT);
    active(&mut world, true);
    fresh(&mut world, camera, id, "a view that was away");

    coarse(&mut world, camera, id);
    world.set(LodSettings {
        bias: 1.01,
        ..LodSettings::default()
    });
    fresh(&mut world, camera, id, "new settings");

    coarse(&mut world, camera, id);
    let other = world.apply(|c, w| {
        c.despawn_camera(camera);
        c.spawn_camera(w.camera())
    });
    fresh(
        &mut world,
        other,
        id,
        "another camera in the place of a removed one",
    );
}

#[test]
fn a_forced_level_is_drawn_at_any_size() {
    for forced in [0u8, 1, 3, 200] {
        let (mut world, camera, id) = one(0.25, 100.0);
        world.set(LodSettings {
            forced: Some(forced),
            ..LodSettings::default()
        });
        for size in [100.0, 50.0, 5.0] {
            resize(&mut world, id, size);
            world.frame(DT);
            let now = (world.fading(camera), world.level(camera, id));
            assert_eq!(now, (0, Some(usize::from(forced).min(3))));
        }
    }
}

#[test]
fn settings_out_of_range_are_refused() {
    let good = LodSettings::default();
    let mut world = World::new(good, 1);
    let with = |bias, fade| LodSettings { bias, fade, ..good };
    for (settings, ok) in [
        (with(1.0e-3, 0.0), true),
        (with(8.0, 60.0), true),
        (with(0.0, 0.2), false),
        (with(-1.0, 0.2), false),
        (with(f32::NAN, 0.2), false),
        (with(f32::INFINITY, 0.2), false),
        (with(1.0, -0.1), false),
        (with(1.0, 60.1), false),
        (with(1.0, f32::NAN), false),
    ] {
        let mut all = RenderSettings::default();
        all.set(settings);
        assert_eq!(
            world.renderer.apply_settings(all).is_ok(),
            ok,
            "{settings:?}"
        );
    }
}

/// The hash of the frame, the objects of each level, those that fade, and the level of each.
type Played = (u64, [u32; 8], u32, Vec<Option<usize>>);

/// Many objects through many limits.
fn play(workers: usize) -> Vec<Played> {
    let mut world = World::new(LodSettings::default(), workers);
    let place = |i: u32| {
        let (x, z) = (f64::from(i % 90) - 45.0, f64::from(i / 90));
        DVec3::new(x * 3.0, f64::from(i % 7) - 3.0, -z * 3.0)
    };
    let (cameras, mut ids) = world.apply(|c, w| {
        let ids: Vec<_> = (0..12_000)
            .map(|i| c.spawn_mesh(w.cube(place(i))))
            .collect();
        ([0, 1].map(|_| c.spawn_camera(w.camera())), ids)
    });
    let mut out = Vec::new();
    for t in 0..24u32 {
        world.apply(|c, w| {
            for (i, camera) in (0u8..).zip(cameras) {
                c.update_camera(
                    camera,
                    Camera {
                        position: DVec3::Z * (f64::from(t) * 4.0 - 40.0 + f64::from(i) * 30.0),
                        ..w.camera()
                    },
                );
            }
            for i in (t..12_000).step_by(311) {
                let n = i as usize;
                if i % 2 == 0 {
                    c.despawn_mesh(ids[n]);
                    ids[n] = c.spawn_mesh(w.cube(place(i + 40)));
                } else {
                    let at = LargeTransform::from_translation(place((i * 7 + t) % 12_000));
                    c.set_mesh_transform(ids[n], at);
                }
            }
        });
        let report = world.frame(1.0 / 60.0);
        let levels = cameras
            .iter()
            .flat_map(|camera| ids.iter().map(|id| world.level(*camera, *id)))
            .collect();
        let lods = report.counters.lods;
        out.push((report.capture_hash, lods.levels, lods.fading, levels));
    }
    out
}

#[test]
fn a_run_with_levels_repeats_on_any_number_of_workers() {
    let first = play(1);
    assert!(first.iter().any(|(_, _, fading, _)| *fading > 100));
    let all = |l: &[u32; 8]| l[..4].iter().all(|n| *n > 0);
    assert!(first.iter().any(|(_, levels, _, _)| all(levels)));
    for workers in [1, 2, 4, 8] {
        assert!(play(workers) == first, "{workers} workers");
    }
}

/// A session written to bytes, read and played again: the hashes hold the levels and the fades, so
/// a camera that goes another way is noticed.
#[test]
fn a_recorded_session_with_fades_replays() {
    let world = |workers| {
        let mut world = World::new(LodSettings::default(), workers);
        let camera = world.apply(|c, w| {
            for i in 0..300u32 {
                let at = DVec3::new(f64::from(i % 5) - 2.0, 0.0, -3.0 - f64::from(i / 5));
                let _ = c.spawn_mesh(w.cube(at));
            }
            c.spawn_camera(w.camera())
        });
        (world, camera)
    };
    let step = |c: &mut SceneCommands, camera, look: Camera, t: u8| {
        let position = DVec3::Z * f64::from(t);
        c.update_camera(camera, Camera { position, ..look });
    };
    let (mut live, camera) = world(1);
    live.renderer.start_recording();
    let mut fading = 0;
    for t in 0..12u8 {
        live.renderer.record_input(&[t]).unwrap();
        live.apply(|c, w| step(c, camera, w.camera(), t));
        live.frame(DT);
        fading += live.fading(camera);
    }
    assert!(fading > 20, "{fading}");
    let bytes = live.renderer.finish_recording().unwrap().write().unwrap();
    let recording = FrameRecorder::read(&bytes).unwrap();
    for (workers, late, same) in [(1, 0, true), (4, 0, true), (1, 1, false)] {
        let (mut other, camera) = world(workers);
        let look = other.camera();
        let result = recording.replay(&mut other.renderer, &other.pool, |renderer, frame| {
            for event in &frame.events {
                if let ReplayEvent::Payload(t) = event {
                    let mut commands = renderer.commands();
                    step(&mut commands, camera, look, t[0] + late);
                    renderer.apply(commands)?;
                }
            }
            Ok(())
        });
        assert_eq!(
            result.is_ok(),
            same,
            "{workers} workers: {:?}",
            result.err()
        );
    }
}

/// Objects between levels: draws go with the levels, not with the objects, and what does not change
/// uploads nothing.
#[test]
fn levels_cost_neither_uploads_nor_a_draw_for_each_object() {
    let settings = LodSettings {
        bias: 4.0,
        ..LodSettings::default()
    };
    let mut world = World::new(settings, 1);
    let camera = world.apply(|c, w| {
        for i in 0..2_000u32 {
            let at = DVec3::new(
                f64::from(i % 50) * 2.0 - 49.0,
                f64::from(i % 3),
                -3.0 - f64::from(i / 50) * 8.0,
            );
            let _ = c.spawn_mesh(w.cube(at));
        }
        let plane = c.add_mesh(MeshData::plane(Vec2::splat(500.0)).unwrap());
        let _ = c.spawn_mesh(MeshInstance::new(
            plane,
            w.material,
            LargeTransform::IDENTITY,
        ));
        c.spawn_camera(w.camera())
    });
    for _ in 0..4 {
        world.frame(DT);
    }
    let still = world.frame(DT);
    let levels = still
        .counters
        .lods
        .levels
        .iter()
        .filter(|n| **n > 0)
        .count() as u32;
    assert_eq!(levels, 4);
    // Four levels and the plane, which has none.
    assert_eq!(still.counters.draws, base_draws() + levels + 1);
    let [_, one, two, three, ..] = still.counters.lods.levels.map(u64::from);
    let saved = one * 6 + two * 8 + three * 10;
    assert_eq!(still.counters.lod_triangles_saved, saved);
    let empty = {
        let mut world = World::new(LodSettings::default(), 1);
        world.apply(|c, w| {
            let _ = c.spawn_camera(w.camera());
        });
        (0..5).map(|_| world.frame(DT)).last().unwrap()
    };
    let moved = {
        world.apply(|c, w| {
            c.update_camera(
                camera,
                Camera {
                    position: DVec3::Z * 6.0,
                    ..w.camera()
                },
            );
        });
        world.frame(DT)
    };
    let lods = moved.counters.lods;
    assert!(lods.fading > 20, "{lods:?}");
    assert!(moved.counters.draws <= base_draws() + 1 + 2 * levels + 2);
    println!(
        "bytes uploaded: {} in a still frame, {} without objects, {} with a new list",
        still.counters.upload_bytes, empty.counters.upload_bytes, moved.counters.upload_bytes
    );
    // The list has 8 bytes for each object and one more entry for each that fades.
    let list = u64::from(lods.fading + 2_001) * 8;
    assert!(moved.counters.upload_bytes <= still.counters.upload_bytes + list + 1_024);
}
