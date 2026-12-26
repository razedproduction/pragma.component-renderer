//! How often a frame with extensions allocates: a test of its own, because it counts for the whole process.
#![allow(clippy::unwrap_used, clippy::arithmetic_side_effects)]

use gallery::{Content, Gallery, Types, pool};
use pragma_renderer::core::{
    AntiAliasing, LargeTransform, MaterialDesc, MeshData, RenderFeature, RenderResolution,
    RenderSettings, Renderer, RendererDescriptor,
};
use pragma_renderer::d3::{
    MaterialTypeStates, MeshInstance, PbrTier, QualityMode, QualityStates, Scene3d, Scene3dCommands,
};
use pragma_renderer::pragma_math::DVec3;
use pragma_renderer::pragma_rhi::pragma_core::tasks::{AsyncConfig, Executor};
use pragma_renderer::pragma_rhi::{Instance, InstanceDescriptor};
use soft_materials::{Soft, SoftTypes};

#[global_allocator]
static ALLOCATOR: &stats_alloc::StatsAlloc<std::alloc::System> = &stats_alloc::INSTRUMENTED_SYSTEM;

/// Allocations inside `render` for two times 32 frames of a settled scene.
fn allocations(name: &str, workers: usize) -> [usize; 2] {
    let adapter = Instance::new(&InstanceDescriptor::null())
        .adapters()
        .remove(0);
    let content = Content::named(name).unwrap();
    let settings = RenderSettings::default();
    let gallery = Gallery::new(&adapter, settings, (320, 180), content).unwrap();
    settled(gallery, workers)
}

/// The plain scene and a cube with a material type: one that came while it ran, or the same from the start.
/// `modes`: drawn in the tier `Low` with four samples and at a smaller scale.
fn allocations_with_type(comes: bool, modes: bool, workers: usize) -> [usize; 2] {
    let adapter = Instance::new(&InstanceDescriptor::null())
        .adapters()
        .remove(0);
    let threads = pool(2).unwrap();
    let executor = Executor::new(&threads, AsyncConfig::default()).unwrap();
    let mut scene = Scene3d::new().with_executor(&executor);
    let packaged = (!comes).then(|| SoftTypes::add_to(&mut scene));
    let outline = pragma_renderer::d3::SelectionOutline::new();
    let features: Vec<Box<dyn RenderFeature>> = vec![Box::new(scene), Box::new(outline)];
    let renderer = Renderer::new(&adapter, &RendererDescriptor::default(), features).unwrap();
    let content = Content::named("plain").unwrap();
    let mut gallery = Gallery::with(renderer, Types::default(), (320, 180), content).unwrap();
    gallery.compile().unwrap();
    let mut commands = gallery.renderer.commands();
    let cube = commands.add_mesh(MeshData::cube(1.0).unwrap());
    let material = commands.add_material(MaterialDesc::default());
    let place = LargeTransform::from_translation(DVec3::new(0.0, 3.0, 0.0));
    let _ = commands.spawn_mesh(MeshInstance::new(cube, material, place));
    let types = packaged.unwrap_or_else(|| SoftTypes::add_with(&mut commands).unwrap());
    commands.set_material_shading(material, Some(Soft::WAX.shading(types.solid)));
    gallery.renderer.apply(commands).unwrap();
    for _ in 0..10_000 {
        gallery.frame(&threads).unwrap();
        let states = gallery.renderer.frame_data::<MaterialTypeStates>();
        let mut states = states.into_iter().flat_map(MaterialTypeStates::iter);
        if states.all(|(_, state)| state.drawn.is_some() && !state.compiling && !state.waiting) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    if modes {
        gallery.view.tier = Some(PbrTier::Low);
        gallery.view.anti_aliasing = Some(AntiAliasing::Msaa4);
        gallery.view.resolution = Some(RenderResolution::Scale(0.5));
        let mut commands = gallery.renderer.commands();
        commands.update_camera(gallery.camera, gallery.view);
        gallery.renderer.apply(commands).unwrap();
        let wanted = QualityMode::new(PbrTier::Low, AntiAliasing::Msaa4);
        let start = std::time::Instant::now();
        loop {
            gallery.frame(&threads).unwrap();
            let states = gallery.renderer.frame_data::<QualityStates>().unwrap();
            let ready = states.modes().iter().all(|state| state.waiting == 0);
            if ready && states.drawn(gallery.camera).unwrap().mode == wanted {
                break;
            }
            assert!(start.elapsed().as_secs() < 60, "{states:?}");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }
    settled(gallery, workers)
}

fn settled(mut gallery: Gallery, workers: usize) -> [usize; 2] {
    let pool = pool(workers).unwrap();
    let mut report = gallery.frame(&pool).unwrap();
    let mut run = || {
        let mut count = 0;
        for _ in 0..32 {
            gallery.input = gallery.input.next(1.0 / 60.0);
            let region = stats_alloc::Region::new(ALLOCATOR);
            gallery
                .renderer
                .render_into(&pool, &gallery.input, &mut report)
                .unwrap();
            let change = region.change();
            count += change.allocations + change.reallocations;
        }
        assert!(report.warnings.is_empty());
        count
    };
    let _ = run();
    // Now and then another thread of the process allocates once meanwhile.
    [run().min(run()), run().min(run())]
}

#[test]
fn extensions_do_not_allocate_more_and_more() {
    for workers in [1, 4] {
        let [plain, idle, all] = ["plain", "idle", "all"].map(|name| allocations(name, workers));
        println!("{workers} workers, 32 frames: plain {plain:?}, idle {idle:?}, all {all:?}");
        for [first, second] in [plain, idle, all] {
            assert!(second <= first, "{second} after {first}");
        }
        // An extension with nothing to do is one more feature, but takes no memory.
        assert!(idle[0] <= plain[0], "{idle:?} {plain:?}");
        // A type that came while the scene ran takes no more than one that was there from the start.
        for modes in [false, true] {
            let [without, with] =
                [false, true].map(|comes| allocations_with_type(comes, modes, workers));
            println!(
                "{workers} workers, modes {modes}: a type from the start {without:?}, one that came {with:?}"
            );
            assert!(
                with[0] <= without[0] && with[1] <= with[0],
                "{with:?} {without:?}"
            );
        }
    }
}
