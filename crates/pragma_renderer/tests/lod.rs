//! Levels of detail in pictures (DECISIONS.md #92 to #95), on every GPU adapter there is: a level
//! looks like a mesh of its own, and an object that changes has every pixel of one level or of the
//! other, in all passes.
#![cfg(feature = "3d")]
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing
)]

use std::collections::HashMap;

#[path = "../../pragma_renderer_core/tests/support/gpu.rs"]
mod gpu;

use pragma_renderer::core::{
    FrameInput, FrameReport, LargeTransform, LinearRgba, MaterialDesc, MaterialId, MeshData,
    MeshId, MeshLod, PickResult, RenderSettings, RenderTarget, Renderer, RendererDescriptor,
    SceneCommands, SurfaceDesc, SurfaceId, Tonemapping,
};
use pragma_renderer::d3::{
    Background, Camera, CameraId, DebugView, DepthPrepass, DirectionalLight, Light, LodSettings,
    MeshInstance, MeshInstanceId, PointLight, Scene3d, Scene3dCommands,
};
use pragma_renderer::pragma_math::{Affine3, DVec3, Quat, Rect, Vec2, Vec3};
use pragma_renderer::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer::pragma_rhi::{self as rhi, Adapter, Backend, Instance, InstanceDescriptor};

const SIZE: u32 = 160;
/// Exact in binary, so that a test knows where a fade is.
const DT: f32 = 1.0 / 64.0;
const FADE: f32 = 0.25;

fn adapters() -> Vec<Adapter> {
    let mut adapters = gpu::gpu_adapters();
    adapters.extend(Instance::new(&InstanceDescriptor::null()).adapters());
    adapters
}

fn draws(adapter: &Adapter) -> bool {
    adapter.info().backend != Backend::Null
}

/// The ways in which a mesh is stored and drawn.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Compact,
    Wide,
    SkinnedCompact,
    SkinnedWide,
}

const KINDS: [Kind; 4] = [
    Kind::Compact,
    Kind::Wide,
    Kind::SkinnedCompact,
    Kind::SkinnedWide,
];

/// A hilly square with `n` by `n` fields. Corners and middle are vertices for every `n`, so that all
/// have the same box.
fn hills(n: u32, kind: Kind) -> MeshData {
    let at = |i: u32| i as f32 / n as f32 * 2.0 - 1.0;
    let points: Vec<Vec3> = (0..=n)
        .flat_map(|y| (0..=n).map(move |x| (at(x), at(y))))
        .map(|(x, y)| {
            let hill = (1.0 - x * x) * (1.0 - y * y);
            Vec3::new(x, y, hill * (0.6 + 0.4 * (x * 9.0).cos() * (y * 7.0).cos()))
        })
        .collect();
    let row = n + 1;
    let indices = (0..n)
        .flat_map(|y| (0..n).map(move |x| y * row + x))
        .flat_map(|i| [i, i + 1, i + row, i + row, i + 1, i + row + 1])
        .collect();
    let weights = |p: &Vec3| [0.5 - p.x * 0.5, 0.5 + p.x * 0.5, 0.0, 0.0];
    let skin = (
        vec![[0u16, 1, 0, 0]; points.len()],
        points.iter().map(weights).collect::<Vec<_>>(),
    );
    let mut mesh = MeshData::new(points, indices).unwrap();
    if matches!(kind, Kind::SkinnedCompact | Kind::SkinnedWide) {
        mesh = mesh.with_skin(skin.0, skin.1).unwrap();
    }
    if matches!(kind, Kind::Wide | Kind::SkinnedWide) {
        mesh = mesh.with_tolerances(0.0, 1.0);
    }
    mesh
}

const FIELDS: [u32; 3] = [16, 4, 2];

/// Meant for 0 to 40, 40 to 90 and more pixels.
fn leveled(kind: Kind) -> MeshData {
    let level = |i: usize, below| MeshLod::new(hills(FIELDS[i], kind)).below(below);
    let finest = hills(FIELDS[0], kind);
    finest
        .with_lods(vec![level(1, 90.0), level(2, 40.0)])
        .unwrap()
}

struct Stage {
    renderer: Renderer,
    surface: SurfaceId,
    pool: ThreadPool,
    input: FrameInput,
    material: MaterialId,
}

impl Stage {
    fn new(adapter: &Adapter, workers: usize, prepass: DepthPrepass, lod: LodSettings) -> Self {
        let mut renderer = Renderer::new(
            adapter,
            &RendererDescriptor::default(),
            vec![Box::new(Scene3d::new())],
        )
        .unwrap();
        let surface = renderer
            .add_offscreen_surface(&SurfaceDesc {
                width: SIZE,
                height: SIZE,
                ..SurfaceDesc::default()
            })
            .unwrap();
        let mut settings = RenderSettings::default();
        settings.set(prepass);
        settings.set(lod);
        renderer.apply_settings(settings).unwrap();
        let mut commands = renderer.commands();
        let material = commands.add_material(MaterialDesc {
            base_color: LinearRgba::rgb(0.8, 0.5, 0.3),
            ..MaterialDesc::default()
        });
        let _ = commands.spawn_light(Light::Directional(DirectionalLight::default()));
        renderer.apply(commands).unwrap();
        Self {
            renderer,
            surface,
            pool: ThreadPool::new(PoolConfig::default().with_workers(workers)).unwrap(),
            input: FrameInput::fixed(0, DT),
            material,
        }
    }

    fn apply<T>(&mut self, fill: impl FnOnce(&mut SceneCommands) -> T) -> T {
        let mut commands = self.renderer.commands();
        let out = fill(&mut commands);
        self.renderer.apply(commands).unwrap();
        out
    }

    fn frame(&mut self, dt: f32) -> FrameReport {
        let report = self.renderer.render(&self.pool, &self.input).unwrap();
        self.input = self.input.next(dt);
        assert!(report.presented());
        report
    }

    fn picture(&mut self) -> Vec<u8> {
        self.renderer.read_surface(self.surface).unwrap()
    }

    fn camera(&self) -> Camera {
        Camera {
            background: Background::Color(LinearRgba::BLACK),
            tonemapping: Tonemapping::None,
            ..Camera::new(RenderTarget::Surface(self.surface))
        }
    }

    fn spawn(&mut self, mesh: MeshId, kind: Kind, place: LargeTransform) -> MeshInstanceId {
        let instance = MeshInstance::new(mesh, self.material, place).with_object(7);
        self.apply(|c| {
            let id = c.spawn_mesh(instance);
            if matches!(kind, Kind::SkinnedCompact | Kind::SkinnedWide) {
                let bent = Affine3::from_rotation_translation(
                    Quat::from_rotation_z(0.5),
                    Vec3::new(0.1, 0.2, 0.1),
                );
                c.set_joint_palette(id, &[Affine3::IDENTITY, bent]).unwrap();
            }
            id
        })
    }
}

/// A turned object that far from the default camera.
fn place(distance: f64) -> LargeTransform {
    LargeTransform::new(
        DVec3::new(0.0, 0.0, -distance),
        Quat::from_euler(0.5, 0.3, 0.0),
        Vec3::ONE,
    )
}

fn forced(level: u8) -> LodSettings {
    LodSettings {
        forced: Some(level),
        ..LodSettings::default()
    }
}

fn fading() -> LodSettings {
    LodSettings {
        fade: FADE,
        ..LodSettings::default()
    }
}

fn pixels(picture: &[u8]) -> &[[u8; 4]] {
    picture.as_chunks::<4>().0
}

/// All vertex layouts: a level of a mesh is what the mesh of that level alone is.
#[test]
fn a_level_looks_like_a_mesh_of_its_own() {
    for adapter in adapters() {
        for kind in KINDS {
            let mut seen = Vec::new();
            for (level, fields) in (0u8..).zip(FIELDS) {
                let [of_many, alone] = [leveled(kind), hills(fields, kind)].map(|mesh| {
                    let mut stage = Stage::new(&adapter, 1, DepthPrepass::Off, forced(level));
                    let camera = stage.camera();
                    let mesh = stage.apply(|c| {
                        let _ = c.spawn_camera(camera);
                        c.add_mesh(mesh)
                    });
                    stage.spawn(mesh, kind, place(3.0));
                    let report = stage.frame(DT);
                    (stage.picture(), report.counters.triangles)
                });
                assert_eq!(of_many.1, alone.1);
                assert!(of_many.0 == alone.0, "{kind:?}, level {level}");
                seen.push(of_many.0);
            }
            if draws(&adapter) {
                assert!(seen[0] != seen[1] && seen[1] != seen[2], "{kind:?}");
            }
        }
    }
}

/// Every pixel of a fade is that of the one level or of the other, first few of the new one and then
/// more, and never one that it had before the fade was over; with and without the depth prepass,
/// by day and with a lamp.
#[test]
fn a_fade_has_every_pixel_of_one_level_or_the_other() {
    // From above 90 pixels to well below, also for the larger box of a pose.
    // Seen from the side, where the hills stand out over the edge.
    let [near, far] = [4.7, 8.0].map(|distance| LargeTransform {
        rotation: Quat::from_euler(0.3, -1.2, 0.0),
        ..place(distance)
    });
    for adapter in adapters() {
        for (kind, lamp, debug_view) in [
            (Kind::Compact, false, DebugView::None),
            (Kind::Wide, true, DebugView::None),
            (Kind::SkinnedCompact, true, DebugView::None),
            (Kind::SkinnedWide, false, DebugView::None),
            (Kind::Compact, false, DebugView::Normals),
        ] {
            let stage = |lod, prepass| {
                let mut stage = Stage::new(&adapter, 1, prepass, lod);
                let camera = Camera {
                    debug_view,
                    ..stage.camera()
                };
                let mesh = stage.apply(|c| {
                    let _ = c.spawn_camera(camera);
                    if lamp {
                        let _ = c.spawn_light(Light::Point(PointLight {
                            position: DVec3::new(1.0, 1.0, -4.0),
                            range: 8.0,
                            lumens: 3.0e4,
                            ..PointLight::default()
                        }));
                    }
                    c.add_mesh(leveled(kind))
                });
                let id = stage.spawn(mesh, kind, near);
                stage.frame(DT);
                stage.apply(|c| c.set_mesh_transform(id, far));
                stage
            };
            let [fine, coarse] = [0, 1].map(|level| {
                let mut stage = stage(forced(level), DepthPrepass::Off);
                stage.frame(DT);
                stage.picture()
            });
            let mut fades = Vec::new();
            for prepass in [DepthPrepass::Off, DepthPrepass::On, DepthPrepass::Auto] {
                let mut stage = stage(fading(), prepass);
                let mut frames = Vec::new();
                for t in 0..17 {
                    let report = stage.frame(DT);
                    assert_eq!(report.counters.lods.fading, u32::from(t < 16), "frame {t}");
                    frames.push(stage.picture());
                }
                fades.push(frames);
            }
            assert!(fades[0] == fades[1] && fades[0] == fades[2], "{kind:?}");
            if !draws(&adapter) {
                continue;
            }
            let (a, b) = (pixels(&fine), pixels(&coarse));
            let differ = a.iter().zip(b).filter(|(a, b)| a != b).count();
            assert!(differ > 50, "{kind:?} {debug_view:?}: {differ}");
            let mut last = vec![false; a.len()];
            let mut shares = Vec::new();
            for (t, picture) in fades[0].iter().enumerate() {
                let mut new = 0;
                for (i, pixel) in pixels(picture).iter().enumerate() {
                    let at = (i as u32 % SIZE, i as u32 / SIZE);
                    assert!(
                        *pixel == a[i] || *pixel == b[i],
                        "{kind:?} {debug_view:?}, frame {t}, pixel {at:?}: {pixel:?}, not {:?} or {:?}",
                        a[i],
                        b[i]
                    );
                    if a[i] != b[i] {
                        let is_new = *pixel == b[i];
                        assert!(is_new || !last[i], "frame {t}, pixel {at:?} goes back");
                        last[i] = is_new;
                        new += u32::from(is_new);
                    }
                }
                shares.push(f64::from(new) / differ as f64);
            }
            for (t, share) in shares.iter().enumerate() {
                let due = t as f64 / 16.0;
                assert!(
                    (share - due).abs() < 0.2,
                    "{kind:?} {debug_view:?}: {shares:?}"
                );
            }
            assert!(*fades[0].last().unwrap() == coarse);
        }
    }
}

/// Objects in front of and behind each other that fade at different times, seen by two cameras with
/// levels of their own: equal pictures and picks for all modes of the prepass, on any number of
/// workers, in every run; and a pick finds what the picture of the ids shows.
#[test]
fn fades_agree_in_all_passes_and_runs() {
    type Seen = Vec<(Vec<u8>, Vec<PickResult>, u32)>;
    fn run(adapter: &Adapter, workers: usize, prepass: DepthPrepass, view: DebugView) -> Seen {
        let mut stage = Stage::new(adapter, workers, prepass, fading());
        let camera = stage.camera();
        let look = |i: u8, t: u32| Camera {
            position: DVec3::Z * (f64::from(t) * 0.5 * if i == 0 { 1.0 } else { -0.4 }),
            order: i32::from(i),
            debug_view: view,
            viewport: Some(Rect::from_min_max(
                Vec2::new(f32::from(i) * 0.5, 0.0),
                Vec2::new(f32::from(i) * 0.5 + 0.5, 1.0),
            )),
            ..camera
        };
        let material = stage.material;
        let cameras: [CameraId; 2] = stage.apply(|c| {
            let _ = c.spawn_light(Light::Point(PointLight {
                position: DVec3::new(0.0, 0.0, -4.0),
                range: 9.0,
                lumens: 3.0e4,
                ..PointLight::default()
            }));
            for (k, kind) in KINDS.into_iter().enumerate() {
                let mesh = c.add_mesh(leveled(kind));
                for i in 0..10usize {
                    let n = i * 4 + k;
                    let mut at = place(4.0 + n as f64 * 0.45);
                    at.translation.x = (n % 5) as f64 * 0.7 - 1.4;
                    at.translation.y = (n % 3) as f64 - 1.0;
                    let id = c.spawn_mesh(
                        MeshInstance::new(mesh, material, at).with_object(n as u64 + 1),
                    );
                    if k > 1 {
                        c.set_joint_palette(id, &[Affine3::IDENTITY; 2]).unwrap();
                    }
                }
            }
            [0, 1].map(|i| c.spawn_camera(look(i, 0)))
        });
        let (mut seen, mut asked) = (Seen::new(), HashMap::new());
        for t in 0..12usize {
            stage.apply(|c| {
                for (i, id) in (0u8..).zip(cameras) {
                    c.update_camera(id, look(i, t as u32));
                }
            });
            for n in 0..64 {
                let target = RenderTarget::Surface(stage.surface);
                let (x, y) = (1 + n % 8 * 20, 1 + n / 8 * 20);
                let request = stage.renderer.pick(target, x, y);
                asked.insert(request, (t, (y * SIZE + x) as usize));
            }
            let report = stage.frame(DT);
            let mut picks = report.picks.clone();
            picks.sort_by_key(|pick| pick.request.0);
            seen.push((stage.picture(), picks, report.counters.lods.fading));
            // What is not black is an object, also between the pixels of a fade.
            for pick in seen[t]
                .1
                .iter()
                .filter(|_| view == DebugView::None && draws(adapter))
            {
                let (frame, at) = asked[&pick.request];
                let black = pixels(&seen[frame].0)[at][..3] == [0; 3];
                assert_eq!(pick.object.is_none(), black, "frame {frame}, {pick:?}");
            }
        }
        seen
    }
    for adapter in adapters() {
        let first = run(&adapter, 1, DepthPrepass::Off, DebugView::None);
        assert!(first.iter().filter(|(_, _, fading)| *fading > 3).count() > 6);
        for (workers, prepass) in [
            (1, DepthPrepass::Off),
            (4, DepthPrepass::On),
            (2, DepthPrepass::Auto),
        ] {
            let again = run(&adapter, workers, prepass, DebugView::None);
            for (t, (a, b)) in first.iter().zip(&again).enumerate() {
                assert!(a.0 == b.0, "{prepass:?}, picture {t}");
                assert_eq!(a.1, b.1, "{prepass:?}, picks {t}");
                assert_eq!(a.2, b.2);
            }
        }
        for view in [
            DebugView::LodLevels,
            DebugView::ObjectIds,
            DebugView::Wireframe,
            DebugView::Overdraw,
        ] {
            let modes = [DepthPrepass::Off, DepthPrepass::On];
            let [off, on] = modes.map(|prepass| run(&adapter, 1, prepass, view));
            assert!(off == on, "{view:?}");
            assert_eq!(off[11].1, first[11].1, "{view:?}");
        }
        if draws(&adapter) {
            let picks: Vec<_> = first.iter().flat_map(|(_, picks, _)| picks).collect();
            assert!(picks.len() > 400);
            assert!(picks.iter().filter(|pick| pick.object.is_some()).count() > 100);
        }
    }
}

/// In the middle of a fade: the same picture from the new device, and the fade goes on.
#[test]
fn a_fade_survives_a_lost_device() {
    for adapter in adapters() {
        let run = |lose: bool| {
            let mut stage = Stage::new(&adapter, 1, DepthPrepass::On, fading());
            let camera = stage.camera();
            let mesh = stage.apply(|c| {
                let _ = c.spawn_camera(camera);
                c.add_mesh(leveled(Kind::Compact))
            });
            let id = stage.spawn(mesh, Kind::Compact, place(4.7));
            stage.frame(DT);
            stage.apply(|c| c.set_mesh_transform(id, place(6.6)));
            let mut seen = Vec::new();
            for t in 0..20 {
                if lose && t % 5 == 3 {
                    stage.renderer.simulate_device_loss();
                    let lost = stage.renderer.render(&stage.pool, &stage.input);
                    assert!(lost.unwrap_err().is_device_lost());
                    stage.renderer.recover(&adapter).unwrap();
                }
                let report = stage.frame(DT);
                seen.push((stage.picture(), report.counters.lods));
            }
            seen
        };
        let (kept, lost) = (run(false), run(true));
        assert!(kept.iter().filter(|(_, lods)| lods.fading == 1).count() == 16);
        for (t, (kept, lost)) in kept.iter().zip(&lost).enumerate() {
            assert_eq!(kept.1, lost.1, "frame {t}");
            assert!(kept.0 == lost.0, "frame {t}");
        }
    }
}

/// The view of the levels has a color for each, and gray for a mesh without levels.
#[test]
fn the_debug_view_shows_the_levels() {
    for adapter in adapters() {
        let mut seen = Vec::new();
        for level in [Some(0), Some(1), Some(2), None] {
            let lod = forced(level.unwrap_or(0));
            let mut stage = Stage::new(&adapter, 1, DepthPrepass::Off, lod);
            let camera = Camera {
                debug_view: DebugView::LodLevels,
                ..stage.camera()
            };
            let mesh = level.map_or_else(|| hills(8, Kind::Compact), |_| leveled(Kind::Compact));
            let mesh = stage.apply(|c| {
                let _ = c.spawn_camera(camera);
                c.add_mesh(mesh)
            });
            stage.spawn(mesh, Kind::Compact, place(3.0));
            stage.frame(DT);
            let picture = stage.picture();
            seen.push(pixels(&picture)[(SIZE * SIZE / 2 + SIZE / 2) as usize]);
        }
        if draws(&adapter) {
            let [fine, middle, coarse, none] = seen[..] else {
                panic!("{seen:?}");
            };
            assert!(fine[1] > fine[0] && fine[1] > fine[2], "green: {fine:?}");
            assert!(
                middle[0] > middle[2] && middle[1] > middle[2],
                "yellow: {middle:?}"
            );
            assert!(
                coarse[0] > coarse[1] && coarse[1] > coarse[2],
                "orange: {coarse:?}"
            );
            assert!(
                none[0] == none[1] && none[1] == none[2] && none[0] > 0,
                "gray: {none:?}"
            );
        }
    }
}
