//! Whole-process allocation gate for a fixed shape, including recording workers.
//! Run in isolation with `cargo test -p pragma_renderer_core --test alloc -- --nocapture`.
#![forbid(unsafe_code)]

use pragma_renderer_core::pragma_rhi::{
    Instance, InstanceDescriptor,
    pragma_core::jobs::{PoolConfig, ThreadPool},
};
use pragma_renderer_core::{FrameInput, Renderer, RendererDescriptor, SurfaceDesc};

#[global_allocator]
static ALLOCATOR: &stats_alloc::StatsAlloc<std::alloc::System> = &stats_alloc::INSTRUMENTED_SYSTEM;

#[test]
fn fixed_shape_clear() -> Result<(), Box<dyn std::error::Error>> {
    let mut zero = true;
    for workers in [1, 4] {
        let instance = Instance::new(&InstanceDescriptor::null());
        let adapter = instance.adapters().remove(0);
        let mut renderer = Renderer::new(&adapter, &RendererDescriptor::default(), vec![])?;
        renderer.add_offscreen_surface(&SurfaceDesc {
            width: 16,
            height: 16,
            ..Default::default()
        })?;
        // Worker startup is synchronized, but the optional debug watchdog starts
        // afterwards. Its Windows thread name can allocate during measurement.
        // Count the entire process, including every render worker, without that observer.
        let pool = ThreadPool::new(
            PoolConfig::default()
                .with_workers(workers)
                .with_watchdog(None),
        )?;
        let mut input = FrameInput::fixed(0, 1.0 / 60.0);
        for _ in 0..8 {
            assert!(renderer.render(&pool, &input)?.presented());
            input = input.next(input.delta());
        }
        let mut report = renderer.render(&pool, &input)?;
        input = input.next(input.delta());
        let region = stats_alloc::Region::new(ALLOCATOR);
        for _ in 0..16 {
            renderer.render_into(&pool, &input, &mut report)?;
            assert!(report.presented() && report.counters.graph_cache_hit);
            assert_eq!(report.counters.passes, 1);
            input = input.next(input.delta());
        }
        let counts = region.change();
        eprintln!("16 warm clears, worker count {workers}: {counts:?}");
        zero &= counts.allocations == 0 && counts.reallocations == 0;
    }
    assert!(zero, "a fixed-shape frame still allocates");
    Ok(())
}
