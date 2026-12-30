//! Instance groups (DECISIONS.md #203), on every GPU adapter there is: a group is seen, lit, shadowed, picked and
//! smoothed as the same number of single objects, whatever is replaced in it.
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
    MaterialId, MeshData, MeshId, MeshLod, RenderError, RenderFeature, RenderLayers,
    RenderSettings, RenderTarget, RenderWarning, Renderer, RendererDescriptor, SceneCommands,
    SpatialFrame, SurfaceDesc, SurfaceId,
};
use pragma_renderer::d3::{
    Camera, CameraId, DepthPrepass, DirectionalLight, GroupInstance, InstanceGroup,
    InstanceGroupId, Light, LodSettings, MeshInstance, MeshInstanceId, QualityStates, Scene3d,
    Scene3dCommands, VisibleObjects,
};
use pragma_renderer::post::Smooth;
use pragma_renderer::pragma_math::{DQuat, DVec3, Quat, Transform, Vec2, Vec3};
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

struct Dice(u64);

impl Dice {
    /// From 0 to 1.
    fn next(&mut self) -> f32 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        (self.0 >> 40) as f32 / 16_777_216.0
    }

    fn within(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.next()
    }
}

struct Stage {
    renderer: Renderer,
    surface: SurfaceId,
    pool: ThreadPool,
    input: FrameInput,
    camera: CameraId,
    eye: Camera,
}

impl Stage {
    fn new(adapter: &Adapter, workers: usize, smooth: AntiAliasing) -> Self {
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
        let mut commands = renderer.commands();
        let _ = commands.spawn_light(Light::Directional(DirectionalLight {
            shadows: true,
            direction: Vec3::new(0.4, -1.0, -0.3),
            ..DirectionalLight::default()
        }));
        let eye = Camera {
            position: DVec3::new(0.0, 6.0, 9.0),
            rotation: Quat::from_rotation_x(-0.55),
            object_ids: true,
            anti_aliasing: Some(smooth),
            ..Camera::new(RenderTarget::Surface(surface))
        };
        let camera = commands.spawn_camera(eye);
        renderer.apply(commands).unwrap();
        Self {
            renderer,
            surface,
            pool: ThreadPool::new(PoolConfig::default().with_workers(workers)).unwrap(),
            input: FrameInput::fixed(0, 1.0 / 64.0),
            camera,
            eye,
        }
    }

    fn apply<R>(&mut self, change: impl FnOnce(&mut SceneCommands) -> R) -> R {
        let mut commands = self.renderer.commands();
        let result = change(&mut commands);
        self.renderer.apply(commands).unwrap();
        result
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

    fn pick(&mut self, x: u32, y: u32) -> u64 {
        let request = self
            .renderer
            .pick(RenderTarget::Surface(self.surface), x, y);
        for _ in 0..16 {
            let picks = self.frame().picks;
            if let Some(answer) = picks.iter().find(|answer| answer.request == request) {
                return answer.object.map_or(0, std::num::NonZeroU64::get);
            }
        }
        panic!("no answer");
    }

    fn assets(&mut self, mesh: MeshData) -> (MeshId, MaterialId) {
        self.apply(|c| {
            let material = c.add_material(MaterialDesc {
                base_color: LinearRgba::rgb(0.7, 0.5, 0.4),
                ..MaterialDesc::default()
            });
            let floor = c.add_mesh(MeshData::plane(Vec2::splat(40.0)).unwrap());
            let _ = c.spawn_mesh(MeshInstance::new(
                floor,
                material,
                LargeTransform::from_translation(DVec3::new(0.0, -0.8, 0.0)),
            ));
            (c.add_mesh(mesh), material)
        })
    }

    /// The numbers of the group's instances that the camera sees, with their levels.
    fn seen(&self) -> Vec<(u32, usize)> {
        let visible = self.renderer.frame_data::<VisibleObjects>().unwrap();
        let view = visible.camera(self.camera).unwrap();
        let mut all: Vec<_> = view.group_instances().map(|(_, at, l)| (at, l)).collect();
        all.sort_unstable();
        all
    }
}

/// Places on a field in front of the camera and far to its sides.
fn field(count: usize, seed: u64) -> Vec<GroupInstance> {
    let mut dice = Dice(seed);
    (0..count)
        .map(|_| {
            let place = Vec3::new(
                dice.within(-30.0, 30.0),
                dice.within(-0.3, 0.3),
                dice.within(-30.0, 12.0),
            );
            GroupInstance::new(Transform::from_scale_rotation_translation(
                Vec3::new(dice.within(0.3, 0.7), dice.within(0.3, 0.9), 0.5),
                Quat::from_rotation_y(dice.within(0.0, 6.0)),
                place,
            ))
        })
        .collect()
}

fn leveled() -> MeshData {
    let level = |n, below| MeshLod::new(MeshData::sphere(0.8, n, n).unwrap()).below(below);
    MeshData::sphere(0.8, 24, 16)
        .unwrap()
        .with_lods(vec![level(8, 14.0), level(4, 6.0)])
        .unwrap()
}

/// Draws the same with a group in one renderer and single objects in the other, through all changes.
struct Pair {
    group: (Stage, InstanceGroupId, InstanceGroup),
    single: (Stage, Vec<MeshInstanceId>),
    all: Vec<GroupInstance>,
}

impl Pair {
    fn new(adapter: &Adapter, workers: usize, smooth: AntiAliasing, of: InstanceGroup0) -> Self {
        let mut a = Stage::new(adapter, workers, smooth);
        let mut b = Stage::new(adapter, 1, smooth);
        let ((mesh, material), other) = (a.assets(leveled()), b.assets(leveled()));
        assert_eq!((mesh, material), other);
        let group = of.at(mesh, material);
        let id = a.apply(|c| c.spawn_group(group));
        Self {
            group: (a, id, group),
            single: (b, Vec::new()),
            all: Vec::new(),
        }
    }

    fn set(&mut self, first: usize, some: &[GroupInstance]) {
        let (stage, id, group) = &mut self.group;
        stage.apply(|c| c.set_group_instances(*id, first as u32, some).unwrap());
        let (stage, ids) = &mut self.single;
        for (at, one) in (first..).zip(some) {
            let instance = group.instance(one);
            if at < self.all.len() {
                self.all[at] = *one;
                stage.apply(|c| c.update_mesh(ids[at], instance));
            } else {
                self.all.push(*one);
                ids.push(stage.apply(|c| c.spawn_mesh(instance)));
            }
        }
    }

    /// Draws until the pipelines of the mode are there, the same number of frames in both.
    fn settle(&mut self) {
        let start = std::time::Instant::now();
        let mut ready = false;
        while !ready {
            assert!(start.elapsed().as_secs() < 60, "the mode never came");
            std::thread::sleep(std::time::Duration::from_millis(5));
            ready = [&mut self.group.0, &mut self.single.0]
                .map(|stage| {
                    stage.any_frame();
                    let states = stage.renderer.frame_data::<QualityStates>().unwrap();
                    let mode = states.drawn(stage.camera).unwrap().mode;
                    Some(mode.anti_aliasing) == stage.eye.anti_aliasing
                })
                .iter()
                .all(|ready| *ready);
        }
    }

    fn change(&mut self, change: impl FnOnce(&mut InstanceGroup)) {
        let (stage, id, group) = &mut self.group;
        change(group);
        stage.apply(|c| c.update_group(*id, *group));
        let (stage, ids) = &mut self.single;
        for (id, one) in ids.iter().zip(&self.all) {
            stage.apply(|c| c.update_mesh(*id, group.instance(one)));
        }
    }

    fn truncate(&mut self, len: usize) {
        let (stage, id, _) = &mut self.group;
        stage.apply(|c| c.truncate_group(*id, len as u32));
        let (stage, ids) = &mut self.single;
        for id in ids.drain(len..) {
            stage.apply(|c| c.despawn_mesh(id));
        }
        self.all.truncate(len);
    }

    /// Both show the same picture of the same objects with the same levels. Returns how many.
    #[track_caller]
    fn compare(&mut self, what: &str) -> usize {
        let (a, b) = (self.group.0.picture(), self.single.0.picture());
        let differ = a.iter().zip(&b).filter(|(a, b)| a != b).count();
        assert_eq!(differ, 0, "{what}");
        let seen = self.group.0.seen();
        let stage = &self.single.0;
        let visible = stage.renderer.frame_data::<VisibleObjects>().unwrap();
        let view = visible.camera(stage.camera).unwrap();
        let single: Vec<_> = (0u32..)
            .zip(&self.single.1)
            .filter_map(|(at, id)| Some((at, view.level(*id)?)))
            .collect();
        assert_eq!(seen, single, "{what}");
        seen.len()
    }
}

/// A group without its mesh and material.
struct InstanceGroup0(LargeTransform);

impl InstanceGroup0 {
    fn at(&self, mesh: MeshId, material: MaterialId) -> InstanceGroup {
        InstanceGroup::new(mesh, material, self.0).with_object(5)
    }
}

const PLACE: InstanceGroup0 = InstanceGroup0(LargeTransform::IDENTITY);

#[test]
fn a_group_looks_like_single_objects() {
    for adapter in adapters() {
        for workers in [1, 4] {
            let mut pair = Pair::new(&adapter, workers, AntiAliasing::Off, PLACE);
            pair.set(0, &field(3000, 1));
            let seen = pair.compare("all");
            assert!((200..2500).contains(&seen), "{seen}");
            // Two ranges, one of which makes it longer.
            pair.set(100, &field(500, 2));
            pair.set(2900, &field(400, 3));
            pair.compare("ranges");
            pair.truncate(700);
            pair.compare("fewer");
            pair.change(|group| {
                group.transform = LargeTransform::new(
                    DVec3::new(0.3, 0.1, -0.4),
                    Quat::from_rotation_y(0.5),
                    Vec3::splat(0.8),
                );
            });
            pair.compare("moved");
            pair.change(|group| (group.cast_shadows, group.draw_distance) = (false, Some(12.0)));
            pair.compare("without shadows, near only");
            pair.change(|group| group.layers = RenderLayers::NONE);
            assert_eq!(pair.compare("in no layer"), 0);
            pair.change(|group| {
                (group.layers, group.visible) = (RenderLayers::ALL, false);
            });
            assert_eq!(pair.compare("hidden"), 0);
            pair.change(|group| group.visible = true);
            assert!(pair.compare("back") > 0);
        }
    }
}

/// Far from the origin, over several cells, in a spatial frame that turns, goes and comes back.
#[test]
fn a_group_in_a_large_world_and_a_frame_that_moves() {
    for adapter in adapters() {
        let mut pair = Pair::new(&adapter, 2, AntiAliasing::Temporal, PLACE);
        // The cells meet at 512.
        let from = DVec3::new(1.0e9 + 512.0, 0.0, 512.0);
        let pose = |turn: f64| SpatialFrame::new(-from, DQuat::from_rotation_y(turn));
        let frames = [&mut pair.group.0, &mut pair.single.0]
            .map(|stage| stage.apply(|c| c.add_spatial_frame(pose(0.0))));
        assert_eq!(frames[0], frames[1]);
        pair.set(0, &field(800, 4));
        pair.change(|group| {
            group.frame = Some(frames[0]);
            group.transform = LargeTransform::from_translation(from);
        });
        pair.settle();
        assert!(pair.compare("in a frame") > 50);
        for turn in [1.0e-11, 3.0e-11] {
            for stage in [&mut pair.group.0, &mut pair.single.0] {
                stage.apply(|c| c.update_spatial_frame(frames[0], pose(turn)));
            }
            pair.compare("the frame turns");
        }
        // Everything moves, then a part; each has its own way in the history.
        pair.change(|group| group.transform.translation.y += 0.2);
        pair.compare("all move");
        let moved: Vec<_> = pair.all[100..500]
            .iter()
            .map(|one| {
                let mut one = *one;
                one.transform.translation.x += 0.15;
                one
            })
            .collect();
        pair.set(100, &moved);
        pair.compare("some move");
        pair.compare("nothing moves");

        for stage in [&mut pair.group.0, &mut pair.single.0] {
            stage.apply(|c| c.remove_spatial_frame(frames[0]));
            let warnings = stage.any_frame().warnings;
            assert!(!warnings.is_empty());
        }
        assert!(pair.group.0.seen().is_empty());
        let again = pair.group.0.apply(|c| c.add_spatial_frame(pose(0.0)));
        pair.group.2.frame = Some(again);
        let (stage, id, group) = &mut pair.group;
        stage.apply(|c| c.update_group(*id, *group));
        stage.frame();
        assert!(!stage.seen().is_empty());
    }
}

#[test]
fn picks_say_the_group_or_the_instance() {
    for adapter in adapters().iter().filter(|adapter| draws(adapter)) {
        let mut stage = Stage::new(adapter, 2, AntiAliasing::Off);
        let (mesh, material) = stage.assets(MeshData::cube(1.0).unwrap());
        // One in the middle of the picture, one to its right.
        let ahead = stage.eye.rotation * Vec3::new(0.0, 0.0, -5.0) + Vec3::new(0.0, 6.0, 9.0);
        let mut both =
            [Vec3::ZERO, Vec3::new(1.5, 0.0, 0.0)].map(|by| GroupInstance::at(ahead + by));
        let group = InstanceGroup::new(mesh, material, LargeTransform::IDENTITY).with_object(9);
        let id = stage.apply(|c| {
            let id = c.spawn_group(group);
            c.set_group_instances(id, 0, &both).unwrap();
            id
        });
        stage.frame();
        let (middle, right) = ((SIZE / 2, SIZE / 2), (SIZE / 2 + 34, SIZE / 2));
        assert_eq!(stage.pick(middle.0, middle.1), 9);
        assert_eq!(stage.pick(right.0, right.1), 9);
        both[1].object = 77;
        stage.apply(|c| c.set_group_instances(id, 1, &both[1..]).unwrap());
        assert_eq!(stage.pick(middle.0, middle.1), 9);
        assert_eq!(stage.pick(right.0, right.1), 77);
        stage.apply(|c| c.update_group(id, group.with_object(10)));
        assert_eq!(stage.pick(middle.0, middle.1), 10);
        assert_eq!(stage.pick(right.0, right.1), 77);
    }
}

#[test]
fn an_instance_has_a_color_of_its_own() {
    for adapter in adapters().iter().filter(|adapter| draws(adapter)) {
        let mut stage = Stage::new(adapter, 2, AntiAliasing::Off);
        let (mesh, _) = stage.assets(MeshData::cube(1.0).unwrap());
        // As a material of that color, whose steps the word has.
        let color = LinearRgba::rgb(0.0, 1.0, (51.0f32 / 255.0).powi(2));
        let [white, tinted] = [LinearRgba::WHITE, color].map(|base_color| {
            stage.apply(|c| {
                c.add_material(MaterialDesc {
                    base_color,
                    ..MaterialDesc::default()
                })
            })
        });
        let group = InstanceGroup::new(mesh, white, LargeTransform::IDENTITY);
        let one = GroupInstance {
            color,
            ..GroupInstance::at(Vec3::new(0.0, 1.0, 2.0))
        };
        let id = stage.apply(|c| {
            let id = c.spawn_group(group);
            c.set_group_instances(id, 0, &[one]).unwrap();
            id
        });
        let own = stage.picture();
        stage.apply(|c| {
            c.despawn_group(id);
            c.spawn_mesh(
                InstanceGroup {
                    material: tinted,
                    ..group
                }
                .instance(&one),
            )
        });
        let material = stage.picture();
        let apart = own.iter().zip(&material).map(|(a, b)| a.abs_diff(*b)).max();
        assert!(apart.unwrap() <= 1, "{apart:?}");
    }
}

/// What cannot be drawn says why, takes nothing, and comes when it can.
#[test]
fn groups_that_cannot_be_drawn() {
    for adapter in adapters() {
        let mut stage = Stage::new(&adapter, 2, AntiAliasing::Off);
        let (cube, material) = stage.assets(MeshData::cube(1.0).unwrap());
        let skinned = MeshData::cube(1.0).unwrap();
        let count = skinned.positions().len();
        let skinned = skinned.with_skin(vec![[0; 4]; count], vec![[1.0, 0.0, 0.0, 0.0]; count]);
        let skinned = stage.apply(|c| c.add_mesh(skinned.unwrap()));
        let all = field(300, 7);
        let good = InstanceGroup::new(cube, material, LargeTransform::IDENTITY);
        let id = stage.apply(|c| {
            let id = c.spawn_group(InstanceGroup {
                mesh: skinned,
                ..good
            });
            c.set_group_instances(id, 0, &all).unwrap();
            id
        });
        let refused = |stage: &mut Stage| {
            let warnings = stage.any_frame().warnings;
            let RenderWarning::ContentSkipped { count, error, .. } = &warnings[0] else {
                panic!("{warnings:?}");
            };
            assert_eq!((warnings.len(), *count), (1, 300));
            let RenderError::Invalid { reason, .. } = error else {
                panic!("{error}");
            };
            *reason
        };
        assert_eq!(refused(&mut stage), "a skinned mesh");
        let odd = LargeTransform::new(DVec3::ZERO, Quat::IDENTITY, Vec3::new(1.0, 2.0, 1.0));
        stage.apply(|c| {
            c.update_group(
                id,
                InstanceGroup {
                    transform: odd,
                    ..good
                },
            )
        });
        assert!(refused(&mut stage).contains("scale"));
        assert!(refused(&mut stage).contains("scale")); // It stays so.
        stage.apply(|c| c.update_group(id, good));
        stage.frame();
        assert!(!stage.seen().is_empty());

        // It waits for its material, and for a mesh that is on its way.
        let gone = stage.apply(|c| c.add_material(MaterialDesc::default()));
        stage.apply(|c| {
            c.update_group(
                id,
                InstanceGroup {
                    material: gone,
                    ..good
                },
            )
        });
        stage.frame();
        stage.apply(|c| c.remove_material(gone));
        stage.any_frame();
        assert!(stage.seen().is_empty());

        // Wrong commands.
        let mut commands = stage.renderer.commands();
        let mut bad = all[0];
        bad.transform.translation.x = f32::NAN;
        assert_eq!(
            commands.set_group_instances(id, 0, &[bad]),
            Err(AssetError::NotFinite("instances"))
        );
        let far = commands.set_group_instances(id, u32::MAX, &all);
        assert_eq!(far, Err(AssetError::TooManyInstances(300)));
        assert!(commands.is_empty());
        stage.apply(|c| {
            c.update_group(id, good);
            c.set_group_instances(id, 301, &all).unwrap();
        });
        assert_eq!(stage.any_frame().warnings.len(), 1);
        assert_eq!(stage.frame().warnings, []);
        stage.apply(|c| c.despawn_group(id));
        stage.apply(|c| {
            c.truncate_group(id, 0);
            c.set_group_instances(id, 0, &all).unwrap();
        });
        let report = stage.any_frame();
        assert!(matches!(
            report.warnings[..],
            [RenderWarning::StaleId { count: 2, .. }]
        ));
        assert!(stage.seen().is_empty());
    }
}

/// A lost device: the group is there again.
#[test]
fn a_group_comes_back_on_a_new_device() {
    for adapter in adapters() {
        let mut stage = Stage::new(&adapter, 2, AntiAliasing::Off);
        let (mesh, material) = stage.assets(MeshData::cube(1.0).unwrap());
        stage.apply(|c| {
            let group = InstanceGroup::new(mesh, material, LargeTransform::IDENTITY);
            let id = c.spawn_group(group);
            c.set_group_instances(id, 0, &field(500, 9)).unwrap();
        });
        let before = stage.picture();
        stage.renderer.simulate_device_loss();
        stage.renderer.recover(&adapter).unwrap();
        assert!(stage.picture() == before);
    }
}
