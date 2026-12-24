//! What a view draws and what it leaves out (DECISIONS.md #78 to #82), on the null backend.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::arithmetic_side_effects
)]

use std::collections::{BTreeSet, HashSet};

use pragma_math::{Affine3, DQuat, DVec3, Quat, Rect, Vec2, Vec3};
use pragma_renderer_3d::{
    Camera, CameraId, CullSettings, MeshInstance, MeshInstanceId, Projection, Scene3d,
    Scene3dCommands, VisibleObjects,
};
use pragma_renderer_core::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer_core::pragma_rhi::{Instance, InstanceDescriptor};
use pragma_renderer_core::{
    CullCounts, FrameInput, FrameReport, LargeTransform, MaterialDesc, MaterialId, MeshData,
    MeshId, RenderLayers, RenderSettings, RenderTarget, RenderTextureDesc, Renderer,
    RendererDescriptor, SceneCommands, SpatialFrame, SpatialFrameId, TextureId,
};
use proptest::prelude::*;

const SIZE: (u32, u32) = (320, 200);

struct World {
    renderer: Renderer,
    pool: ThreadPool,
    input: FrameInput,
    target: TextureId,
    cube: MeshId,
    material: MaterialId,
}

/// Neither small nor far away is a reason.
fn frustum_only() -> CullSettings {
    CullSettings {
        min_screen_size: 0.0,
        ..CullSettings::default()
    }
}

impl World {
    fn new(settings: CullSettings) -> Self {
        Self::with_workers(settings, 2)
    }

    fn with_workers(settings: CullSettings, workers: usize) -> Self {
        let adapter = Instance::new(&InstanceDescriptor::null())
            .adapters()
            .remove(0);
        let features: Vec<Box<dyn pragma_renderer_core::RenderFeature>> =
            vec![Box::new(Scene3d::new())];
        let mut renderer =
            Renderer::new(&adapter, &RendererDescriptor::default(), features).unwrap();
        let mut commands = renderer.commands();
        let target = commands.add_render_texture(RenderTextureDesc::new(SIZE.0, SIZE.1));
        let cube = commands.add_mesh(MeshData::cube(1.0).unwrap());
        let material = commands.add_material(MaterialDesc::default());
        renderer.apply(commands).unwrap();
        let mut world = Self {
            renderer,
            pool: ThreadPool::new(PoolConfig::default().with_workers(workers)).unwrap(),
            input: FrameInput::fixed(0, 1.0 / 60.0),
            target,
            cube,
            material,
        };
        world.set(settings);
        world
    }

    fn set(&mut self, cull: CullSettings) {
        let mut settings = RenderSettings::default();
        settings.set(cull);
        self.renderer.apply_settings(settings).unwrap();
    }

    fn apply<T>(&mut self, fill: impl FnOnce(&mut SceneCommands, &Self) -> T) -> T {
        let mut commands = self.renderer.commands();
        let result = fill(&mut commands, self);
        self.renderer.apply(commands).unwrap();
        result
    }

    fn frame(&mut self) -> FrameReport {
        let report = self.renderer.render(&self.pool, &self.input).unwrap();
        self.input = self.input.next(1.0 / 60.0);
        let grew = |w: &_| matches!(w, pragma_renderer_core::RenderWarning::RingGrew { .. });
        assert!(report.warnings.iter().all(grew), "{:?}", report.warnings);
        report
    }

    fn counts(&mut self) -> CullCounts {
        self.frame().counters.culling
    }

    fn visible(&self) -> VisibleObjects {
        self.renderer
            .frame_data::<VisibleObjects>()
            .unwrap()
            .clone()
    }

    fn seen(&self, camera: CameraId) -> HashSet<MeshInstanceId> {
        let visible = self.visible();
        let view = visible.camera(camera).unwrap();
        let seen: HashSet<_> = view.instances().collect();
        assert_eq!(seen.len(), view.counts().drawn as usize);
        assert!(seen.iter().all(|&id| view.contains(id)));
        seen
    }

    fn camera(&self) -> Camera {
        Camera::new(RenderTarget::Texture(self.target))
    }

    fn cube_at(&self, x: f64, y: f64, z: f64) -> MeshInstance {
        let at = LargeTransform::from_translation(DVec3::new(x, y, z));
        MeshInstance::new(self.cube, self.material, at)
    }
}

// The reference: triangles clipped in `f64`, without boxes, cells or groups.

/// Planes `(normal, distance)` of what `camera` sees, in its space, with the inside positive.
fn planes(camera: &Camera) -> Vec<(DVec3, f64)> {
    let (w, h) = (f64::from(SIZE.0), f64::from(SIZE.1));
    let aspect = camera.viewport.map_or(w / h, |r| {
        f64::from(r.max.x - r.min.x) * w / (f64::from(r.max.y - r.min.y) * h)
    });
    match camera.projection {
        Projection::Perspective { fov_y, near } => {
            let y = (f64::from(fov_y) * 0.5).tan();
            let x = y * aspect;
            vec![
                (DVec3::new(1.0, 0.0, -x).normalize_or(DVec3::X), 0.0),
                (DVec3::new(-1.0, 0.0, -x).normalize_or(DVec3::X), 0.0),
                (DVec3::new(0.0, 1.0, -y).normalize_or(DVec3::X), 0.0),
                (DVec3::new(0.0, -1.0, -y).normalize_or(DVec3::X), 0.0),
                (DVec3::NEG_Z, -f64::from(near)),
            ]
        }
        Projection::Orthographic { height, near, far } => {
            let y = f64::from(height) * 0.5;
            let x = y * aspect;
            vec![
                (DVec3::X, x),
                (DVec3::NEG_X, x),
                (DVec3::Y, y),
                (DVec3::NEG_Y, y),
                (DVec3::NEG_Z, -f64::from(near)),
                (DVec3::Z, f64::from(far)),
            ]
        }
        _ => panic!("another projection"),
    }
}

fn distance(&(normal, d): &(DVec3, f64), p: DVec3) -> f64 {
    normal.dot(p) + d
}

/// Whether a part of the triangle is `margin` or more inside all planes.
fn shows(triangle: [DVec3; 3], planes: &[(DVec3, f64)], margin: f64) -> bool {
    let mut polygon = triangle.to_vec();
    for plane in planes {
        let mut kept = Vec::new();
        for (i, &a) in polygon.iter().enumerate() {
            let b = polygon[(i + 1) % polygon.len()];
            let (da, db) = (distance(plane, a) - margin, distance(plane, b) - margin);
            if da >= 0.0 {
                kept.push(a);
            }
            if (da >= 0.0) != (db >= 0.0) {
                kept.push(a + (b - a) * (da / (da - db)));
            }
        }
        polygon = kept;
        if polygon.is_empty() {
            return false;
        }
    }
    true
}

const CORNERS: [[f64; 3]; 8] = [
    [-0.5, -0.5, -0.5],
    [0.5, -0.5, -0.5],
    [-0.5, 0.5, -0.5],
    [0.5, 0.5, -0.5],
    [-0.5, -0.5, 0.5],
    [0.5, -0.5, 0.5],
    [-0.5, 0.5, 0.5],
    [0.5, 0.5, 0.5],
];
const TRIANGLES: [[usize; 3]; 12] = [
    [0, 1, 3],
    [0, 3, 2],
    [4, 5, 7],
    [4, 7, 6],
    [0, 1, 5],
    [0, 5, 4],
    [2, 3, 7],
    [2, 7, 6],
    [0, 2, 6],
    [0, 6, 4],
    [1, 3, 7],
    [1, 7, 5],
];

/// A pose in the world, by the frame's own.
type Pose = (DVec3, DQuat);

/// Points of the frame `inside` relative to the camera, in the camera's space. In the camera's
/// own frame the distance of that frame does not take part.
fn to_camera(
    p: DVec3,
    inside: Option<usize>,
    camera: &Camera,
    of: Option<usize>,
    poses: &[Pose],
) -> DVec3 {
    let turn = camera.rotation.as_dquat().conjugate();
    if inside == of {
        return turn.mul_vec3(p - camera.position);
    }
    let pose = |frame: Option<usize>| frame.map_or((DVec3::ZERO, DQuat::IDENTITY), |i| poses[i]);
    let (at, rotation) = pose(inside);
    let (camera_at, camera_rotation) = pose(of);
    let world = (at - camera_at) + rotation.mul_vec3(p);
    turn.mul_vec3(camera_rotation.conjugate().mul_vec3(world) - camera.position)
}

struct Object {
    transform: LargeTransform,
    frame: Option<usize>,
}

/// Whether the object is on the screen for certain, and whether its box in the axes of its frame
/// is outside for certain.
fn reference(
    object: &Object,
    camera: &Camera,
    of: Option<usize>,
    poses: &[Pose],
    margin: f64,
) -> (bool, bool) {
    let t = &object.transform;
    let place = |c: [f64; 3]| {
        let scaled = DVec3::from_array(c) * t.scale.as_dvec3();
        t.translation + t.rotation.as_dquat().mul_vec3(scaled)
    };
    let corners = CORNERS.map(place);
    let planes = planes(camera);
    let view = corners.map(|p| to_camera(p, object.frame, camera, of, poses));
    let on_screen = TRIANGLES
        .iter()
        .any(|t| shows(t.map(|i| view[i]), &planes, margin));
    let lo = corners.iter().fold(corners[0], |a, b| a.min(*b));
    let hi = corners.iter().fold(corners[0], |a, b| a.max(*b));
    let slack = DVec3::splat(margin * 20.0 + (hi - lo).length() * 1.0e-3);
    let (lo, hi) = (lo - slack, hi + slack);
    let boxed = CORNERS.map(|c| {
        let at = |i: usize, lo: f64, hi: f64| if c[i] < 0.0 { lo } else { hi };
        let p = DVec3::new(at(0, lo.x, hi.x), at(1, lo.y, hi.y), at(2, lo.z, hi.z));
        to_camera(p, object.frame, camera, of, poses)
    });
    let outside = planes
        .iter()
        .any(|plane| boxed.iter().all(|&p| distance(plane, p) < 0.0));
    (on_screen, outside)
}

fn turn() -> impl Strategy<Value = Quat> {
    (-3.2f32..3.2, -1.6f32..1.6, -3.2f32..3.2).prop_map(|(y, x, z)| Quat::from_euler(y, x, z))
}

fn projection() -> impl Strategy<Value = Projection> {
    prop_oneof![
        3 => (0.02f32..2.6, 0.01f32..2.0)
            .prop_map(|(fov_y, near)| Projection::Perspective { fov_y, near }),
        1 => (0.5f32..400.0, -50.0f32..5.0, 10.0f32..4_000.0)
            .prop_map(|(height, near, far)| Projection::Orthographic { height, near, far }),
    ]
}

fn viewport() -> impl Strategy<Value = Option<Rect>> {
    prop_oneof![
        Just(None),
        (0.0f32..0.6, 0.0f32..0.6, 0.1f32..0.4, 0.1f32..0.4).prop_map(|(x, y, w, h)| Some(
            Rect::from_min_max(Vec2::new(x, y), Vec2::new(x + w, y + h))
        )),
    ]
}

/// Distances from a hand's width to kilometres, on both sides.
fn offset() -> impl Strategy<Value = f64> {
    (-1.0f64..4.2, any::<bool>()).prop_map(|(e, minus)| {
        let d = 10f64.powf(e) - 0.1;
        if minus { -d } else { d }
    })
}

fn scale() -> impl Strategy<Value = f32> {
    prop_oneof![
        8 => (-1.5f32..1.5).prop_map(|e| 10f32.powf(e)),
        2 => (-1.5f32..1.5).prop_map(|e| -(10f32.powf(e))),
        1 => (1.5f32..4.0).prop_map(|e| 10f32.powf(e)),
        1 => Just(0.0),
    ]
}

/// The offset from the camera, or the place on a border of a cell near it; and in which frame.
type Spec = ([f64; 3], Option<[i8; 3]>, Quat, [f32; 3], Option<usize>);

fn object() -> impl Strategy<Value = Spec> {
    (
        [offset(), offset(), offset()],
        proptest::option::weighted(0.2, [-3i8..3, -3i8..3, -3i8..3]),
        turn(),
        [scale(), scale(), scale()],
        proptest::option::of(0usize..3),
    )
}

fn frames(far: bool) -> impl Strategy<Value = Vec<Pose>> {
    let reach = if far { 1.0e4 } else { 300.0 };
    proptest::collection::vec(
        (
            [-reach..reach, -reach..reach, -reach..reach],
            turn().prop_map(|q| q.as_dquat()),
        )
            .prop_map(|(at, q)| (DVec3::from_array(at), q.conjugate().conjugate())),
        3,
    )
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 192, failure_persistence: None, ..ProptestConfig::default() })]

    /// Nothing that is on the screen is ever left out, and what is well outside is not drawn.
    #[test]
    fn culling_agrees_with_clipped_triangles(
        objects in proptest::collection::vec(object(), 1..80),
        rotation in turn(),
        projection in projection(),
        viewport in viewport(),
        poses in frames(false),
        of in proptest::option::of(0usize..3),
        // The origin, over a planet, and at the distance of the Sun.
        far in prop_oneof![Just(0.0), Just(6.371e6), Just(1.5e11)],
    ) {
        let base = DVec3::new(far, -far * 0.3, far * 0.7);
        // The camera is at `base` in the world, or near the origin of a frame there.
        let poses: Vec<_> = poses.iter().map(|&(at, q)| (at + base, q)).collect();
        let origin = |frame: Option<usize>| if frame.is_some() { DVec3::ZERO } else { base };
        let margin = if far > 1.0e9 { 2.0e-3 } else { 2.0e-4 };
        let mut world = World::new(frustum_only());
        let mut camera = Camera { rotation, projection, viewport, ..world.camera() };
        camera.position = origin(of) + DVec3::new(3.0, -2.0, 7.0);
        let objects: Vec<_> = objects.iter().map(|(offset, border, rotation, scale, frame)| {
            let at = camera.position - origin(of) + origin(*frame);
            let mut translation = at + DVec3::from_array(*offset);
            if let Some(cells) = border {
                // A corner of cells: the smallest rounding moves it into another one.
                let cell = |v: f64, by: i8| ((v / 1024.0).round() + f64::from(by)) * 1024.0 + 512.0;
                translation = DVec3::new(
                    cell(at.x, cells[0]), cell(at.y, cells[1]), cell(at.z, cells[2]));
            }
            let transform = LargeTransform {
                translation,
                rotation: *rotation,
                scale: Vec3::from_array(*scale),
            };
            Object { transform, frame: *frame }
        }).collect();
        let (camera_id, ids) = world.apply(|c, w| {
            let frames: Vec<SpatialFrameId> = poses.iter()
                .map(|&(at, q)| c.add_spatial_frame(SpatialFrame::new(at, q)))
                .collect();
            camera.frame = of.map(|i| frames[i]);
            let ids: Vec<_> = objects.iter().map(|object| {
                let mut instance = MeshInstance::new(w.cube, w.material, object.transform);
                instance.frame = object.frame.map(|i| frames[i]);
                c.spawn_mesh(instance)
            }).collect();
            (c.spawn_camera(camera), ids)
        });
        let counts = world.counts();
        prop_assert_eq!(counts.drawn + counts.frustum, objects.len() as u32);
        let seen = world.seen(camera_id);
        for (object, id) in objects.iter().zip(&ids) {
            let (on_screen, outside) = reference(object, &camera, of, &poses, margin);
            let drawn = seen.contains(id);
            prop_assert!(drawn || !on_screen, "lost {:?} in {:?}", object.transform, object.frame);
            prop_assert!(!drawn || !outside, "kept {:?} in {:?}", object.transform, object.frame);
        }
    }

}

proptest! {
    // Each case makes a renderer for every round.
    #![proptest_config(ProptestConfig { cases: 48, failure_persistence: None, ..ProptestConfig::default() })]

    /// Whatever came, went and moved before, a view sees what it would see in a new world with the
    /// same content.
    #[test]
    fn changes_leave_nothing_behind(
        rounds in proptest::collection::vec(
            proptest::collection::vec((0usize..40, 0u8..8, object()), 1..30), 1..8),
        turns in proptest::collection::vec(turn(), 8),
        poses in frames(true),
    ) {
        let mut world = World::new(frustum_only());
        let mut slots: Vec<Option<(MeshInstanceId, Spec, RenderLayers)>> = vec![None; 40];
        let mut frames: Vec<Option<SpatialFrameId>> = vec![None; 3];
        let camera = world.apply(|c, w| c.spawn_camera(w.camera()));
        let transform = |(offset, _, rotation, scale, _): &Spec| LargeTransform {
            translation: DVec3::from_array(*offset),
            rotation: *rotation,
            scale: Vec3::from_array(*scale),
        };
        for (round, turn) in rounds.iter().zip(&turns) {
            let look = Camera {
                rotation: *turn,
                layers: RenderLayers(0b11),
                ..world.camera()
            };
            world.apply(|c, w| {
                c.update_camera(camera, look);
                for (slot, what, spec) in round {
                    let frame = |frames: &[Option<SpatialFrameId>]| spec.4.map(|i| {
                        // One that is gone stays named: its objects wait.
                        frames[i].unwrap_or_else(|| pragma_renderer_core::ObjectId::from_raw(
                            pragma_renderer_core::RawId::INVALID))
                    });
                    match (what, &slots[*slot]) {
                        (0, Some((id, ..))) => {
                            c.despawn_mesh(*id);
                            slots[*slot] = None;
                        }
                        (1, _) => {
                            let i = slot % 3;
                            match frames[i].take() {
                                Some(id) => {
                                    c.remove_spatial_frame(id);
                                    // What was in it is nowhere, also when another frame comes.
                                    for (_, spec, _) in slots.iter_mut().flatten() {
                                        if spec.4 == Some(i) {
                                            spec.4 = Some(9);
                                        }
                                    }
                                }
                                None => {
                                    let pose = SpatialFrame::new(poses[i].0, poses[i].1);
                                    frames[i] = Some(c.add_spatial_frame(pose));
                                }
                            }
                        }
                        (2, Some((id, old, layers))) => {
                            let mut new = *spec;
                            new.4 = old.4;
                            c.set_mesh_transform(*id, transform(&new));
                            slots[*slot] = Some((*id, new, *layers));
                        }
                        (_, old) => {
                            let layers = RenderLayers(1 << (what % 3));
                            let mut instance =
                                MeshInstance::new(w.cube, w.material, transform(spec));
                            instance.frame = frame(&frames);
                            instance.layers = layers;
                            let id = match old {
                                Some((id, ..)) => {
                                    c.update_mesh(*id, instance);
                                    *id
                                }
                                None => c.spawn_mesh(instance),
                            };
                            let mut spec = *spec;
                            if instance.frame.is_some_and(|f| !frames.contains(&Some(f))) {
                                spec.4 = Some(9); // Nowhere until its next update.
                            }
                            slots[*slot] = Some((id, spec, layers));
                        }
                    }
                }
            });
            world.renderer.render(&world.pool, &world.input).unwrap();
            world.input = world.input.next(1.0 / 60.0);
            let seen = world.seen(camera);
            let seen: BTreeSet<_> = (0..40)
                .filter(|&i| slots[i].as_ref().is_some_and(|(id, ..)| seen.contains(id)))
                .collect();

            let mut fresh = World::new(frustum_only());
            let (camera, ids) = fresh.apply(|c, w| {
                let made: Vec<_> = poses.iter()
                    .map(|&(at, q)| c.add_spatial_frame(SpatialFrame::new(at, q)))
                    .collect();
                let look = Camera { target: w.camera().target, ..look };
                let ids: Vec<_> = slots.iter().map(|slot| slot.as_ref()
                    .filter(|(_, spec, _)| spec.4 != Some(9))
                    .map(|(_, spec, layers)| {
                        let mut instance = MeshInstance::new(w.cube, w.material, transform(spec));
                        instance.frame = spec.4.map(|i| made[i]);
                        instance.layers = *layers;
                        c.spawn_mesh(instance)
                    })).collect();
                (c.spawn_camera(look), ids)
            });
            fresh.frame();
            let expected = fresh.seen(camera);
            let expected: BTreeSet<_> = (0..40)
                .filter(|&i| ids[i].is_some_and(|id| expected.contains(&id)))
                .collect();
            prop_assert_eq!(&seen, &expected);
        }
    }

    /// A skinned mesh is found wherever its joints put its vertices.
    #[test]
    fn poses_are_never_outside_their_bounds(
        vertices in proptest::collection::vec(
            ([-2.0f32..2.0, -2.0f32..2.0, -2.0f32..2.0], [0u16..4, 0u16..4, 0u16..4, 0u16..4],
             [0.0f32..1.0, 0.0f32..1.0, 0.0f32..1.0, 0.01f32..1.0]), 3..12),
        joints in proptest::collection::vec(
            (turn(), [-8.0f32..8.0, -8.0f32..8.0, -8.0f32..8.0], 0.1f32..3.0), 4),
        rotation in turn(),
        fov_y in 0.1f32..1.5,
    ) {
        let mut world = World::new(frustum_only());
        let points: Vec<_> = vertices.iter().map(|(p, ..)| Vec3::from_array(*p)).collect();
        let indices: Vec<u32> = (2..points.len() as u32).flat_map(|i| [0, i - 1, i]).collect();
        let weights: Vec<[f32; 4]> = vertices.iter().map(|(_, _, w)| {
            let sum: f32 = w.iter().sum();
            w.map(|w| w / sum)
        }).collect();
        let named = vertices.iter().map(|(_, j, _)| *j).collect();
        let mesh = MeshData::new(points.clone(), indices.clone()).unwrap()
            .with_skin(named, weights.clone()).unwrap();
        let palette: Vec<_> = joints.iter().map(|(q, t, s)| {
            Affine3::from_scale_rotation_translation(Vec3::splat(*s), *q, Vec3::from_array(*t))
        }).collect();
        let camera = Camera {
            position: DVec3::new(0.0, 0.0, 6.0),
            rotation,
            projection: Projection::Perspective { fov_y, near: 0.1 },
            ..world.camera()
        };
        let (id, camera_id) = world.apply(|c, w| {
            let mesh = c.add_mesh(mesh);
            let at = LargeTransform::IDENTITY;
            let id = c.spawn_mesh(MeshInstance::new(mesh, w.material, at));
            // First in another pose: the bounds follow the last one.
            c.set_joint_palette(id, &[Affine3::from_translation(Vec3::splat(900.0)); 4]).unwrap();
            (id, c.spawn_camera(camera))
        });
        world.frame();
        world.apply(|c, _| c.set_joint_palette(id, &palette).unwrap());
        world.frame();
        let posed: Vec<_> = vertices.iter().zip(&points).zip(&weights).map(|(((_, j, _), p), w)| {
            let p = j.iter().zip(w).fold(DVec3::ZERO, |sum, (&j, &w)| {
                sum + palette[usize::from(j)].transform_point3(*p).as_dvec3() * f64::from(w)
            });
            to_camera(p, None, &camera, None, &[])
        }).collect();
        let planes = planes(&camera);
        let on_screen = indices.chunks(3).any(|t| {
            shows([t[0], t[1], t[2]].map(|i| posed[i as usize]), &planes, 1.0e-3)
        });
        prop_assert!(!on_screen || world.seen(camera_id).contains(&id));
    }
}

/// Cubes that touch each plane from outside and from inside, and one that lies on it.
#[test]
fn objects_on_the_planes() {
    for projection in [
        Projection::Perspective {
            fov_y: 1.0,
            near: 0.1,
        },
        Projection::Orthographic {
            height: 20.0,
            near: 1.0,
            far: 90.0,
        },
    ] {
        let mut world = World::new(frustum_only());
        let camera = Camera {
            projection,
            ..world.camera()
        };
        let camera_id = world.apply(|c, _| c.spawn_camera(camera));
        let middle = DVec3::new(0.0, 0.0, -30.0);
        for plane in planes(&camera) {
            let on_plane = middle - plane.0 * distance(&plane, middle);
            // The farthest point of a cube along the normal.
            let reach = (plane.0.x.abs() + plane.0.y.abs() + plane.0.z.abs()) * 0.5;
            let ids = [-0.01, 0.0, 0.01, reach, 2.0 * reach - 0.01].map(|inside| {
                let at = on_plane + plane.0 * (inside - reach);
                world.apply(|c, w| c.spawn_mesh(w.cube_at(at.x, at.y, at.z)))
            });
            world.frame();
            let seen = world.seen(camera_id);
            assert!(!seen.contains(&ids[0]), "{plane:?}");
            for id in &ids[2..] {
                assert!(seen.contains(id), "{plane:?}");
            }
        }
    }
}

#[test]
fn an_object_around_the_camera_and_huge_ones() {
    let mut world = World::new(frustum_only());
    let camera = world.apply(|c, w| c.spawn_camera(w.camera()));
    let ids = world.apply(|c, w| {
        let mut sized = |at: DVec3, size: f32| {
            let mut cube = w.cube_at(at.x, at.y, at.z);
            cube.transform.scale = Vec3::splat(size);
            c.spawn_mesh(cube)
        };
        [
            sized(DVec3::ZERO, 10.0),
            // A planet under the feet, a sky, one that no `f32` holds a radius of.
            sized(DVec3::new(0.0, -6.4e6, 0.0), 1.28e7),
            sized(DVec3::ZERO, 1.0e20),
            sized(DVec3::ZERO, f32::MAX),
        ]
    });
    world.frame();
    assert_eq!(world.seen(camera).len(), ids.len());
}

#[test]
fn layers_and_draw_distances() {
    let mut world = World::new(frustum_only());
    let ids = world.apply(|c, w| {
        let mut spawn = |z: f64, layers, draw_distance| {
            c.spawn_mesh(MeshInstance {
                layers,
                draw_distance,
                ..w.cube_at(0.0, 0.0, z)
            })
        };
        [
            spawn(-20.0, RenderLayers::ALL, None),
            spawn(-20.0, RenderLayers::layer(3), None),
            spawn(-20.0, RenderLayers::NONE, None),
            spawn(-20.0, RenderLayers::ALL, Some(19.0)),
            spawn(-20.0, RenderLayers::ALL, Some(19.2)),
            spawn(-50.0, RenderLayers::layer(3), Some(1.0e9)),
        ]
    });
    let mut look = |layers, draw_distance| {
        let camera = Camera {
            layers,
            draw_distance,
            ..world.camera()
        };
        let id = world.apply(|c, _| c.spawn_camera(camera));
        let counts = world.counts();
        let seen = world.seen(id);
        world.apply(|c, _| c.despawn_camera(id));
        let seen: Vec<_> = (0..6).filter(|&i| seen.contains(&ids[i])).collect();
        (seen, counts.layers, counts.distance)
    };
    // The sphere around a cube of 1 m has a radius of 0.866 m.
    assert_eq!(look(RenderLayers::ALL, None), (vec![0, 1, 4, 5], 1, 1));
    assert_eq!(look(RenderLayers::layer(3), None), (vec![0, 1, 4, 5], 1, 1));
    assert_eq!(look(RenderLayers::layer(4), None), (vec![0, 4], 3, 1));
    assert_eq!(look(RenderLayers::NONE, None), (vec![], 6, 0));
    assert_eq!(look(RenderLayers::ALL, Some(30.0)), (vec![0, 1, 4], 1, 2));
    // The bounds of the group are too far away: nobody asks for layers.
    assert_eq!(look(RenderLayers::ALL, Some(5.0)), (vec![], 0, 6));
}

/// The diameter in pixels of the sphere around a cube of 1 m at `distance`.
fn pixels(distance: f64) -> f64 {
    f64::from(SIZE.1) / (0.5f64).tan() * 0.5 * 3f64.sqrt() / distance
}

#[test]
fn small_objects_go_and_come_back_without_flicker() {
    let mut world = World::new(CullSettings {
        min_screen_size: 2.0,
        ..CullSettings::default()
    });
    let (camera, id, lamp) = world.apply(|c, w| {
        let lamp = MeshInstance {
            always_draw: true,
            ..w.cube_at(0.0, 0.0, 0.0)
        };
        // Others in the group, so that it does not answer for all.
        let _ = c.spawn_mesh(w.cube_at(3.0, 0.0, 100.0));
        (
            c.spawn_camera(w.camera()),
            c.spawn_mesh(w.cube_at(0.0, 0.0, 0.0)),
            c.spawn_mesh(lamp),
        )
    });
    let mut look = |distance: f64| {
        world.apply(|c, w| {
            let position = DVec3::new(0.0, 0.0, distance);
            c.update_camera(
                camera,
                Camera {
                    position,
                    ..w.camera()
                },
            );
        });
        world.frame();
        let seen = world.seen(camera);
        assert!(seen.contains(&lamp));
        seen.contains(&id)
    };
    let (gone, back) = (pixels(2.0), pixels(2.5));
    assert!(look(gone * 0.99));
    assert!(!look(gone * 1.01));
    assert!(!look(gone * 0.99));
    assert!(!look(back * 1.01));
    assert!(look(back * 0.99));
    assert!(look(gone * 0.99));
    // A camera that trembles and drifts across the threshold: one change on each way.
    for (from, to) in [(gone * 0.97, gone * 1.03), (back * 1.03, back * 0.97)] {
        let (mut changes, mut last) = (0, None);
        for step in 0..400 {
            let t = f64::from(step) / 400.0;
            let shake = f64::from(step % 7 - 3) * gone * 0.002;
            let drawn = look(from + (to - from) * t + shake);
            changes += u32::from(last.is_some_and(|last| last != drawn));
            last = Some(drawn);
        }
        assert_eq!(changes, 1);
    }
}

/// The memory of what was small belongs to one object and one camera, not to their indices.
#[test]
fn reused_ids_do_not_inherit_what_was_small() {
    let settings = CullSettings {
        min_screen_size: 2.0,
        ..CullSettings::default()
    };
    let at = |w: &World, distance: f64| Camera {
        position: DVec3::new(0.0, 0.0, distance),
        ..w.camera()
    };
    let between = pixels(2.2);
    let far = pixels(1.0);
    let mut world = World::new(settings);
    let near = world.apply(|c, w| c.spawn_mesh(w.cube_at(0.0, 0.0, 0.0)));
    let camera = world.apply(|c, w| c.spawn_camera(at(w, far)));
    world.frame();
    world.apply(|c, w| c.update_camera(camera, at(w, between)));
    world.frame();
    assert!(!world.seen(camera).contains(&near));
    // Another object in its slot starts as large.
    let new = world.apply(|c, w| {
        c.despawn_mesh(near);
        c.spawn_mesh(w.cube_at(0.0, 0.0, 0.0))
    });
    world.frame();
    assert!(world.seen(camera).contains(&new));
    world.apply(|c, w| c.update_camera(camera, at(w, far)));
    world.frame();
    // And another camera has not seen it small.
    let other = world.apply(|c, w| {
        c.despawn_camera(camera);
        c.spawn_camera(at(w, between))
    });
    world.frame();
    assert!(world.seen(other).contains(&new));
    assert!(world.visible().camera(camera).is_none());
}

/// A busy world: objects that move, come and go, in frames and out of them.
fn play(
    workers: usize,
    objects: u64,
    views: usize,
    frames: u64,
) -> Vec<(u64, CullCounts, Vec<MeshInstanceId>)> {
    let mut world = World::with_workers(CullSettings::default(), workers);
    let place = |i: u64, t: u64| {
        let h =
            i.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ (i >> 3).wrapping_mul(0xD6E8_FEB8_6659_FD93);
        let f = |shift: u32| ((h >> shift) & 0xFFFF) as f64 / 65_536.0 - 0.5;
        // Most of them close together, some over many cells.
        let size = if i.is_multiple_of(6) {
            130_000.0
        } else {
            900.0
        };
        DVec3::new(f(0) * size + t as f64 * 3.0, f(16) * 300.0, f(32) * size)
    };
    let (cameras, ids, ship) = world.apply(|c, w| {
        let ship = c.add_spatial_frame(SpatialFrame::new(DVec3::ZERO, DQuat::IDENTITY));
        let mut ids = Vec::new();
        for i in 0..objects {
            let p = place(i, 0);
            let mut cube = w.cube_at(p.x, p.y, p.z);
            cube.transform.scale = Vec3::splat(1.0 + (i % 13) as f32);
            cube.frame = (i % 5 == 0).then_some(ship);
            cube.draw_distance = (i % 7 == 0).then_some(1_500.0);
            ids.push(c.spawn_mesh(cube));
        }
        let cameras: Vec<_> = (0..views).map(|_| c.spawn_camera(w.camera())).collect();
        (cameras, ids, ship)
    });
    let mut out = Vec::new();
    for t in 0..frames {
        world.apply(|c, w| {
            for (i, camera) in cameras.iter().enumerate() {
                let yaw = t as f32 * 0.03 + i as f32 * 2.0;
                c.update_camera(
                    *camera,
                    Camera {
                        position: DVec3::new(t as f64 * 20.0, 3.0, 0.0),
                        rotation: Quat::from_rotation_y(yaw),
                        ..w.camera()
                    },
                );
            }
            let pose =
                SpatialFrame::new(DVec3::Y * t as f64, DQuat::from_rotation_y(t as f64 * 0.01));
            c.update_spatial_frame(ship, pose);
            for i in (t..objects).step_by(97) {
                c.set_mesh_transform(
                    ids[i as usize],
                    LargeTransform::from_translation(place(i, t)),
                );
            }
            c.despawn_mesh(ids[t as usize]);
            let _ = c.spawn_mesh(w.cube_at(t as f64, 0.0, -30.0));
        });
        let report = world.frame();
        let visible = world.visible();
        let drawn = visible.views().flat_map(|view| view.instances()).collect();
        out.push((report.capture_hash, report.counters.culling, drawn));
    }
    out
}

/// Equal lists and hashes on any number of workers, and again in every run: the memory of small
/// objects takes part.
#[test]
fn a_run_replays_exactly_on_any_number_of_workers() {
    let same = |objects, views, frames| {
        let one = play(1, objects, views, frames);
        for workers in [1, 2, 4] {
            assert!(
                one == play(workers, objects, views, frames),
                "{workers} workers"
            );
        }
        one.into_iter()
            .map(|(_, counts, _)| counts)
            .collect::<Vec<_>>()
    };
    // Views side by side.
    let two = same(36_000, 2, 16);
    assert!(two.iter().any(|c| c.small > 0 && c.distance > 0));
    // One view, with so many groups and objects that the pool takes part in both.
    let one = same(90_000, 1, 3);
    assert!(
        one.iter()
            .any(|c| c.tested >= 70_000 && c.groups_tested >= 8_192),
        "{one:?}"
    );
}

#[test]
fn a_still_view_is_not_tested_again() {
    let mut world = World::new(CullSettings::default());
    let (camera, ids) = world.apply(|c, w| {
        let ids: Vec<_> = (0..500)
            .map(|i| {
                c.spawn_mesh(w.cube_at(
                    f64::from(i % 25) * 4.0 - 50.0,
                    0.0,
                    f64::from(i / 25) * -9.0,
                ))
            })
            .collect();
        (c.spawn_camera(w.camera()), ids)
    });
    let first = world.counts();
    assert!(first.tested == 500 && first.drawn > 100 && first.drawn < 450);
    for _ in 0..4 {
        let again = world.counts();
        assert_eq!((again.groups_tested, again.tested), (0, 0));
        assert_eq!((again.drawn, again.frustum), (first.drawn, first.frustum));
    }
    // An object that changes, a camera that moves, a frame that moves: again.
    world.apply(|c, w| c.set_mesh_transform(ids[0], w.cube_at(0.0, 0.0, -3.0).transform));
    assert_eq!(world.counts().tested, 500);
    assert_eq!(world.counts().tested, 0);
    world.apply(|c, w| {
        let position = DVec3::new(0.0, 0.0, 1.0);
        c.update_camera(
            camera,
            Camera {
                position,
                ..w.camera()
            },
        );
    });
    assert_eq!(world.counts().tested, 500);
    assert_eq!(world.counts().tested, 0);
}

#[test]
fn a_cell_inside_the_view_needs_no_object_tests() {
    let mut world = World::new(frustum_only());
    world.apply(|c, w| {
        for i in 0..100 {
            let _ = c.spawn_mesh(w.cube_at(f64::from(i % 10), f64::from(i / 10), -80.0));
        }
        let _ = c.spawn_camera(w.camera());
    });
    let counts = world.counts();
    assert_eq!((counts.drawn, counts.tested), (100, 0));
    // And one behind the camera, no more than the test of its bounds.
    let behind = Camera {
        rotation: Quat::from_rotation_y(std::f32::consts::PI),
        ..world.camera()
    };
    world.apply(|c, _| {
        let _ = c.spawn_camera(behind);
    });
    let counts = world.counts();
    assert_eq!((counts.drawn, counts.tested, counts.frustum), (100, 0, 100));
}

#[test]
fn freezing_shows_what_a_camera_saw() {
    let mut world = World::new(CullSettings::default());
    let (eye, bird) = world.apply(|c, w| {
        for i in 0..400 {
            let (x, z) = (
                f64::from(i % 20) * 5.0 - 50.0,
                f64::from(i / 20) * 5.0 - 50.0,
            );
            let _ = c.spawn_mesh(w.cube_at(x, 0.0, z));
        }
        let above = Camera {
            position: DVec3::new(0.0, 150.0, 0.0),
            rotation: Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2),
            ..w.camera()
        };
        (c.spawn_camera(w.camera()), c.spawn_camera(above))
    });
    world.frame();
    let (narrow, all) = (world.seen(eye), world.seen(bird));
    assert!(narrow.len() < 150 && all.len() == 400);
    world.set(CullSettings {
        freeze: Some(eye),
        ..CullSettings::default()
    });
    world.frame();
    assert_eq!(world.seen(bird), narrow);
    // The camera looks elsewhere; what is drawn stays.
    let elsewhere = Camera {
        rotation: Quat::from_rotation_y(2.0),
        ..world.camera()
    };
    world.apply(|c, _| c.update_camera(eye, elsewhere));
    world.frame();
    assert_eq!(
        (world.seen(eye), world.seen(bird)),
        (narrow.clone(), narrow.clone())
    );
    world.set(CullSettings::default());
    world.frame();
    assert_eq!(world.seen(bird), all);
    assert_ne!(world.seen(eye), narrow);
    // Off: everything, whoever looks.
    world.set(CullSettings {
        enabled: false,
        ..CullSettings::default()
    });
    world.frame();
    assert_eq!(world.seen(eye), all);
}

#[test]
fn views_come_and_go_with_their_results() {
    let mut world = World::new(CullSettings::default());
    let id = world.apply(|c, w| c.spawn_mesh(w.cube_at(0.0, 0.0, -9.0)));
    world.frame();
    // Without a view nothing is visible.
    assert!(!world.visible().contains(id));
    assert_eq!(world.visible().views().count(), 0);
    let away = Camera {
        rotation: Quat::from_rotation_y(3.0),
        ..world.camera()
    };
    let (a, b) = world.apply(|c, w| (c.spawn_camera(away), c.spawn_camera(w.camera())));
    world.frame();
    assert!(world.visible().contains(id));
    assert!(!world.visible().camera(a).unwrap().contains(id));
    assert!(world.visible().camera(b).unwrap().contains(id));
    world.apply(|c, w| {
        let active = false;
        c.update_camera(
            b,
            Camera {
                active,
                ..w.camera()
            },
        );
    });
    world.frame();
    assert!(!world.visible().contains(id));
    world.apply(|c, _| c.despawn_mesh(id));
    world.frame();
    assert!(!world.visible().contains(id));
}

#[test]
fn settings_must_be_numbers() {
    let mut world = World::new(CullSettings::default());
    for min_screen_size in [f32::NAN, -1.0, f32::INFINITY] {
        let mut settings = RenderSettings::default();
        settings.set(CullSettings {
            min_screen_size,
            ..CullSettings::default()
        });
        assert!(world.renderer.apply_settings(settings).is_err());
    }
}

/// The index of a frame that is gone goes to the next one.
#[test]
fn objects_in_a_frame_with_a_reused_id() {
    let mut world = World::new(frustum_only());
    let camera = world.apply(|c, w| c.spawn_camera(w.camera()));
    let pose = SpatialFrame::new(DVec3::new(0.0, 0.0, -9.0), DQuat::IDENTITY);
    let mut frame = world.apply(|c, _| c.add_spatial_frame(pose));
    for round in 0..6 {
        world.frame();
        frame = world.apply(|c, _| {
            if round % 2 == 0 {
                c.remove_spatial_frame(frame);
            }
            let next = c.add_spatial_frame(pose);
            if round % 2 == 1 {
                c.remove_spatial_frame(frame);
            }
            next
        });
        let id = world.apply(|c, w| c.spawn_mesh(w.cube_at(0.0, 0.0, 0.0).in_frame(frame)));
        let report = world.frame();
        assert!(world.seen(camera).contains(&id), "{round} {report:?}");
        world.apply(|c, _| c.despawn_mesh(id));
    }
}
