//! Visibility keeps its memory: how often a frame allocates does not depend on how much it tests,
//! draws and leaves out. A test of its own, because it counts for the whole process.
#![forbid(unsafe_code)]
#![allow(
    clippy::unwrap_used,
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing
)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use pragma_math::{DQuat, DVec3, Quat};
use pragma_renderer_3d::{
    AmbientOcclusion, AmbientOcclusionSettings, Atmosphere, Camera, DepthPrepass, DirectionalLight,
    Environment, Exposure, Fog, Light, LodSettings, MeshInstance, MeshInstanceId, PbrTier,
    PhysicalCamera, PointLight, QualityMode, QualityStates, Scene3d, Scene3dCommands, Surroundings,
    VisibleObjects,
};
use pragma_renderer_core::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer_core::pragma_rhi::pragma_core::tasks::{AsyncConfig, Executor};
use pragma_renderer_core::pragma_rhi::{Instance, InstanceDescriptor};
use pragma_renderer_core::{
    AlphaMode, AntiAliasing, FrameInput, ImageData, ImageFormat, LargeTransform, LinearRgba,
    MaterialDesc, MeshData, MeshLod, ProfileSink, RenderResolution, RenderSettings, RenderTarget,
    Renderer, RendererDescriptor, ResolutionScale, SpatialFrame, SurfaceDesc, Tonemapping,
};

#[global_allocator]
static ALLOCATOR: &stats_alloc::StatsAlloc<std::alloc::System> = &stats_alloc::INSTRUMENTED_SYSTEM;

/// Counts what the scopes of the scene allocate by themselves.
#[derive(Debug, Default)]
struct Own {
    start: AtomicUsize,
    sum: AtomicUsize,
}

const SCOPES: [&str; 3] = ["culling", "lights", "shadows"];

fn so_far() -> usize {
    let stats = ALLOCATOR.stats();
    stats.allocations + stats.reallocations
}

impl ProfileSink for Own {
    fn begin(&self, name: &'static str) {
        if SCOPES.contains(&name) {
            self.start.store(so_far(), Ordering::Relaxed);
        }
    }

    fn end(&self, name: &'static str) {
        if SCOPES.contains(&name) {
            let start = self.start.load(Ordering::Relaxed);
            self.sum.fetch_add(so_far() - start, Ordering::Relaxed);
        }
    }
}

/// Allocations inside 32 frames of `render`, with cameras, a spatial frame, eight objects and eight
/// lights that move.
/// `leveled` gives the mesh levels of detail, between which objects fade all the time.
/// `busy`: every camera has another exposure and tone curve in every frame, and there is fog.
/// `mapped`: every other object has a material with maps, of which one is replaced in every frame.
/// `modes`: the views are drawn in the tier `Low` with four samples, at another scale in every frame.
/// `shaded`: the sun and the first lights have shadows, and some objects have holes or let light through.
/// `mapped` and `shaded`: and there is ambient occlusion, and light of the surroundings that is another one in
/// every frame.
#[allow(clippy::too_many_arguments)]
fn allocations(
    objects: u32,
    lights: u32,
    workers: usize,
    leveled: bool,
    busy: bool,
    mapped: bool,
    modes: bool,
    shaded: bool,
) -> (usize, usize) {
    let background = ThreadPool::new(PoolConfig::default().with_workers(1)).unwrap();
    let executor = Executor::new(&background, AsyncConfig::default()).unwrap();
    let scene = Scene3d::new().with_executor(&executor);
    let adapter = Instance::new(&InstanceDescriptor::null())
        .adapters()
        .remove(0);
    let mut renderer = Renderer::new(
        &adapter,
        &RendererDescriptor::default(),
        vec![Box::new(scene), Box::new(AmbientOcclusion::new())],
    )
    .unwrap();
    // A pass allocates a little, and few lights do not reach a view in every frame: the same passes
    // in both runs.
    let mut settings = RenderSettings::default();
    settings.set(DepthPrepass::On);
    settings.set(LodSettings {
        fade: 1.0,
        ..LodSettings::default()
    });
    let around = mapped && shaded;
    if around {
        settings.set(AmbientOcclusionSettings::default());
    }
    renderer.apply_settings(settings).unwrap();
    let surface = renderer
        .add_offscreen_surface(&SurfaceDesc {
            width: 64,
            height: 64,
            ..SurfaceDesc::default()
        })
        .unwrap();
    let mut commands = renderer.commands();
    let mut mesh = MeshData::cube(1.0).unwrap();
    if leveled {
        // Smaller and smaller parts of it.
        let below = [(8, 3.0), (4, 1.6), (2, 0.8)].map(|(triangles, size)| {
            let indices = mesh.indices().iter().take(triangles * 3).copied().collect();
            let part = MeshData::new(mesh.positions().to_vec(), indices).unwrap();
            MeshLod::new(part).below(size)
        });
        mesh = mesh.with_lods(below.into()).unwrap();
    }
    let mesh = commands.add_mesh(mesh);
    let material = commands.add_material(MaterialDesc::default());
    let image = |value: u8| {
        ImageData::new(ImageFormat::Rgba8Unorm, 1, 1, vec![value, 128, 255, 255]).unwrap()
    };
    let map = commands.add_texture(image(128));
    let other = commands.add_material(MaterialDesc {
        normal_texture: mapped.then_some(map),
        occlusion_texture: mapped.then_some(map),
        alpha: if shaded {
            AlphaMode::Blend
        } else {
            AlphaMode::Opaque
        },
        ..MaterialDesc::default()
    });
    let cut = commands.add_material(MaterialDesc {
        alpha: AlphaMode::Mask { cutoff: 0.5 },
        ..MaterialDesc::default()
    });
    let ship = commands.add_spatial_frame(SpatialFrame::new(DVec3::ZERO, DQuat::IDENTITY));
    let place = |i: u32, t: u32| {
        let (x, z) = (
            f64::from(i % 200) - 100.0,
            f64::from(i / 200) - f64::from(objects / 400),
        );
        LargeTransform::from_translation(DVec3::new(x * 30.0, f64::from(t % 5), z * 30.0))
    };
    let ids: Vec<MeshInstanceId> = (0..objects)
        .map(|i| {
            let material = match i % 4 {
                0 if shaded => cut,
                0 | 2 => material,
                _ => other,
            };
            let mut instance = MeshInstance::new(mesh, material, place(i, 0));
            instance.always_draw = true;
            instance.frame = (i % 3 == 0).then_some(ship);
            commands.spawn_mesh(instance)
        })
        .collect();
    let lamp = |i: u32, t: u32| {
        Light::Point(PointLight {
            position: place(i, t).translation,
            frame: i.is_multiple_of(3).then_some(ship),
            range: 300.0,
            lumens: 1.0e7,
            shadows: (shaded && i < 40).then_some(1.0),
            ..PointLight::default()
        })
    };
    let lamps: Vec<_> = (0..lights)
        .map(|i| commands.spawn_light(lamp(i, 0)))
        .collect();
    if shaded {
        let _ = commands.spawn_light(Light::Directional(DirectionalLight {
            shadows: true,
            ..DirectionalLight::default()
        }));
    }
    let camera = |t: u32, i: u8| Camera {
        position: DVec3::new(f64::from(t % 9) * 11.0, 5.0, 0.0),
        rotation: Quat::from_rotation_y((t % 9) as f32 * 0.7 + f32::from(i)),
        exposure: if busy {
            Exposure::Physical(PhysicalCamera {
                iso: 100.0 + t as f32,
                ..PhysicalCamera::default()
            })
        } else {
            Exposure::default()
        },
        tonemapping: match (t + u32::from(i)) % 4 {
            0 if busy => Tonemapping::Reinhard,
            1 if busy => Tonemapping::Aces,
            2 if busy => Tonemapping::AgX,
            _ => Tonemapping::None,
        },
        fog: t.is_multiple_of(2),
        tier: modes.then_some(PbrTier::Low),
        anti_aliasing: modes.then_some(AntiAliasing::Msaa4),
        resolution: modes.then_some(RenderResolution::Dynamic {
            least: 0.5,
            most: 1.0,
        }),
        ..Camera::new(RenderTarget::Surface(surface))
    };
    let environment = |t: u32| Environment {
        fog: busy.then(Fog::default),
        ground: Some(LinearRgba::rgb(0.1, 0.01 * (t % 80) as f32, 0.1)),
        surroundings: if around {
            Surroundings::Sky
        } else {
            Surroundings::None
        },
        // A sky whose light changes in every frame, and what is around with it, little by little.
        atmosphere: (around && busy).then(Atmosphere::default),
        ..Environment::default()
    };
    commands.set_environment(environment(0));
    let cameras = [0u8, 1].map(|i| commands.spawn_camera(camera(0, i)));
    renderer.apply(commands).unwrap();
    let pool = ThreadPool::new(
        PoolConfig::default()
            .with_workers(workers)
            .with_watchdog(None),
    )
    .unwrap();
    let own = Arc::new(Own::default());
    renderer.set_profile_sink(Some(own.clone()));
    let mut input = FrameInput::fixed(0, 1.0 / 60.0);
    let mut report = renderer.render(&pool, &input).unwrap();
    let wanted = QualityMode::new(PbrTier::Low, AntiAliasing::Msaa4);
    let mode = |renderer: &Renderer| {
        let states = renderer.frame_data::<QualityStates>().unwrap();
        states.drawn(cameras[0]).unwrap().mode
    };
    while modes && mode(&renderer) != wanted {
        input = input.next(1.0 / 60.0);
        renderer.render_into(&pool, &input, &mut report).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let (mut count, mut lit, mut faded, mut shadows) = (0, 0, 0, 0);
    for t in 0..80 {
        let mut commands = renderer.commands();
        for (i, id) in (0u8..).zip(cameras) {
            commands.update_camera(id, camera(t, i));
        }
        for i in 0..8 {
            commands.set_mesh_transform(ids[i as usize * 7], place(i * 7, t));
            commands.update_light(lamps[i as usize * 3], lamp(i * 3, t));
        }
        let turn = DQuat::from_rotation_y(f64::from(t % 9) * 0.01);
        commands.update_spatial_frame(ship, SpatialFrame::new(DVec3::ZERO, turn));
        if around {
            commands.set_environment(environment(t));
        }
        if mapped {
            commands.replace_texture(map, image((t % 200) as u8));
        }
        renderer.apply(commands).unwrap();
        input = input.next(1.0 / 60.0);
        if modes {
            let scale = 0.5 + (t % 11) as f32 * 0.05;
            input = input.with_resolution_scale(ResolutionScale::nearest(scale));
        }
        if t == 48 {
            own.sum.store(0, Ordering::Relaxed);
        }
        let region = stats_alloc::Region::new(ALLOCATOR);
        renderer.render_into(&pool, &input, &mut report).unwrap();
        let seen = renderer.frame_data::<VisibleObjects>().unwrap();
        let visible = ids.iter().filter(|id| seen.contains(**id)).count();
        let change = region.change();
        assert!(visible > 0 && visible < ids.len(), "{visible} in frame {t}");
        lit += u32::from(report.counters.lights.visible > 0);
        shadows += report.counters.shadows.drawn;
        faded += u32::from(report.counters.lods.fading > 0);
        if t >= 48 {
            count += change.allocations + change.reallocations;
        }
    }
    assert!(!modes || mode(&renderer) == wanted);
    assert!(lit > 20, "{lit}");
    assert_eq!(shadows > 400, shaded, "{shadows}");
    assert_eq!(faded > 10, leveled, "{faded}");
    (count, own.sum.load(Ordering::Relaxed))
}

/// The smaller of two: now and then another thread of the process allocates meanwhile, as the one that
/// says that a test takes long.
fn least(run: impl Fn() -> (usize, usize)) -> usize {
    let (a, b) = (run(), run());
    let own = a.1.min(b.1);
    // A list that still grows once; everything else is of the passes of the graph.
    assert!(own <= 2, "{own} of {}", a.0);
    a.0.min(b.0)
}

#[test]
fn a_frame_allocates_the_same_whatever_it_shows() {
    for (workers, leveled) in [(1, false), (4, false), (1, true), (4, true)] {
        let [few, many] = [(600, 40), (40_000, 2_000)].map(|(objects, lights)| {
            least(|| {
                allocations(
                    objects, lights, workers, leveled, false, false, false, false,
                )
            })
        });
        println!(
            "{workers} workers, levels {leveled}: {few} allocations in 32 frames with 600 objects and 40 lights, {many} with 40,000 and 2,000"
        );
        // More objects have more levels at once, so more draws, for which the lists of commands may
        // double once more in a frame.
        let draws = if leveled { 32 } else { 0 };
        assert!(many <= few + draws, "{many} instead of {few}");
    }
    // Other exposures, tone curves and fog. In the same test, because it counts for the whole process.
    for workers in [1, 4] {
        let [neutral, busy] = [false, true]
            .map(|busy| least(|| allocations(600, 40, workers, false, busy, false, false, false)));
        assert!(busy <= neutral, "{busy} instead of {neutral}");
    }
    // Maps, and a texture that is replaced as its material is in use.
    for workers in [1, 4] {
        let [few, many] = [(600, 40), (40_000, 2_000)].map(|(objects, lights)| {
            least(|| allocations(objects, lights, workers, false, false, true, false, false))
        });
        println!("{workers} workers, maps: {few} allocations with 600 objects, {many} with 40,000");
        // Among few objects a view may see one of the two materials: a draw less, for which the lists of
        // commands and draws are shorter by up to three allocations.
        assert!(many <= few + 32 * 3, "{many} instead of {few}");
    }
    // Another mode, and another scale in every frame: a few passes more, whatever the scene has.
    for workers in [1, 4] {
        let run = |objects, lights, modes| {
            least(|| allocations(objects, lights, workers, false, false, false, modes, false))
        };
        let plain = run(600, 40, false);
        let (few, many) = (run(600, 40, true), run(8_000, 400, true));
        println!(
            "{workers} workers, modes: {few} allocations with 600 objects ({plain} without), {many} with 8,000"
        );
        assert!(many <= few + 32, "{many} instead of {few}");
    }
    // Shadows of many lights, holes and transparent objects, which are sorted.
    for workers in [1, 4] {
        let run = |objects, lights| {
            least(|| allocations(objects, lights, workers, false, false, false, false, true))
        };
        let (few, many) = (run(600, 40), run(8_000, 400));
        println!(
            "{workers} workers, shadows: {few} allocations with 600 objects, {many} with 8,000"
        );
        // More tiles with something in them: the lists of commands of a frame double up to three times more.
        assert!(many <= few + 32 * 3, "{many} instead of {few}");
    }
    // And surroundings that are made anew in every frame, on the thread of the frame.
    let run = |objects, lights| {
        least(|| allocations(objects, lights, 4, false, false, true, false, true))
    };
    let (few, many) = (run(600, 40), run(8_000, 400));
    println!("surroundings: {few} allocations with 600 objects, {many} with 8,000");
    assert!(many <= few + 32 * 3, "{many} instead of {few}");
    // The same under a sky whose tables are made anew, and which is blended into what is around.
    let run =
        |objects, lights| least(|| allocations(objects, lights, 4, false, true, true, false, true));
    let (few, many) = (run(600, 40), run(8_000, 400));
    println!("sky: {few} allocations with 600 objects, {many} with 8,000");
    assert!(many <= few + 32 * 3, "{many} instead of {few}");
}
