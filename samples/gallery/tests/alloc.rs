//! How often a frame with extensions allocates: a test of its own, because it counts for the whole process.
#![allow(clippy::unwrap_used, clippy::arithmetic_side_effects)]

use gallery::{Content, Gallery, pool};
use pragma_renderer::core::RenderSettings;
use pragma_renderer::pragma_rhi::{Instance, InstanceDescriptor};

#[global_allocator]
static ALLOCATOR: &stats_alloc::StatsAlloc<std::alloc::System> = &stats_alloc::INSTRUMENTED_SYSTEM;

/// Allocations inside `render` for two times 32 frames of a settled scene.
fn allocations(name: &str, workers: usize) -> [usize; 2] {
    let adapter = Instance::new(&InstanceDescriptor::null())
        .adapters()
        .remove(0);
    let content = Content::named(name).unwrap();
    let settings = RenderSettings::default();
    let mut gallery = Gallery::new(&adapter, settings, (320, 180), content).unwrap();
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
    }
}
