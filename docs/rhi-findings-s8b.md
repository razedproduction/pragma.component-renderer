# RHI findings of stage S8b

For `pragma.component-rhi`, seen at `6398c77` on lavapipe (llvmpipe, LLVM 20.1.2). Nothing was
changed there. **All six are fixed in stage S11** (`9deafd4`, which the renderer uses since S8c); the
last column says how. The program below depends on `pragma_rhi` alone (features `native` and `wgpu`) and
runs from the root of this repository, for the SPIR-V file it reads.

| # | Finding | Kind | Effect here | Fixed in S11 |
|---|---|---|---|---|
| 1 | On native, `Device::compile_render_pipeline` compiles on the **calling thread**: `vkCreateGraphicsPipelines` runs in `backend::render_job`, before anything reaches the executor. The documentation says "compiles it on `executor`'s blocking pool, off the frame thread" | bug | A prewarm or hot reload stops the frame thread for as long as the driver compiles: 200 ms for 96 lit pipelines. Not worked around | pipelines compile on the executor (RHI #77) |
| 2 | A pipeline that is installed after its shader module was destroyed stays in the pipeline cache: the module's `purge` ran before. Both providers. On native the cap of the cache bounds it; on wgpu nothing does | bug | The renderer did this in every hot reload. It now holds the module until the pipelines have arrived, which is right in any case (DECISIONS #71) | not cached when a module is gone (RHI #78) |
| 3 | On native each pending `read_texture_async` takes a memory allocation of its own, so about 4095 are possible (`maxMemoryAllocationCount`), then `OutOfMemory { bytes: 256 }` | gap | Picks that are refused are asked again in the next frame. `LimitExceeded`, or a shared readback pool, would say what is wrong | small readbacks share buffers, and a full table is `LimitExceeded` (RHI #81) |
| 4 | Null cannot simulate a window that is gone, `Lost` from `configure_surface` (L-33) | gap | That path is tested with a real window only, outside of the repository | `Surface::simulate_window_loss`; tested in `renderer.rs` |
| 5 | On native `memory_report()` is `None` and `PassTimes` has no CPU part | gap | The churn tests watch the memory of the process; `frame_budget` prints GPU time and its own CPU time | both there; `frame_budget` and the churn test use them |
| 6 | Every texel load is guarded with a branch (`image_load: ReadZeroSkipWrite` in `admit.rs`). On a GTX 650 `views_pick` takes 9.51 ms of GPU time, 8.09 ms through wgpu, and 8.61 ms with `Restrict`, the same pictures | performance | Outlines, and every later shader that loads many texels | the device checks, else `Restrict` (RHI #79) |

Output at `6398c77`:

```text
Native 1: calls 57.977393ms, all pipelines after 58.432671ms
Native 2: module destroyed first: false, 0 cached pipelines left
Native 2: module destroyed first: true, 100 cached pipelines left
Native 3: 4095 reads pending, then Some(OutOfMemory { bytes: 256 })
Wgpu 1: calls 363.125µs, all pipelines after 30.645562ms
Wgpu 2: module destroyed first: false, 0 cached pipelines left
Wgpu 2: module destroyed first: true, 100 cached pipelines left
Wgpu 3: 9000 reads pending, then None
```

```rust
use pragma_rhi::pragma_core::{jobs::*, tasks::*};
use pragma_rhi::*;
use std::time::Instant;

fn main() {
    for provider in [Provider::Native, Provider::Wgpu] {
        let instance = Instance::try_new(&InstanceDescriptor::default(), provider).unwrap();
        let adapter = instance.try_adapters().unwrap().remove(0);
        let mut device = adapter.request_device(&DeviceDescriptor::default()).unwrap();
        let pool = ThreadPool::new(PoolConfig::default().with_workers(2)).unwrap();
        let executor = Executor::new(&pool, AsyncConfig::default()).unwrap();
        // Any vertex and fragment shader without bindings.
        let spirv: Vec<u32> = std::fs::read("crates/pragma_renderer_core/tests/shaders/compiled/test.surface.spv")
            .unwrap().chunks(4).map(|b| u32::from_le_bytes(b.try_into().unwrap())).collect();
        let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor::default()).unwrap();
        let module = |d: &mut Device| d.create_shader_module(&ShaderModuleDescriptor {
            label: None, source: ShaderSource::SpirV(&spirv) }).unwrap();
        let compile = |d: &mut Device, module, bias| {
            let state = DepthStencilState {
                format: TextureFormat::Depth32Float, depth_write_enabled: true,
                depth_compare: CompareFunction::Less, stencil: Default::default(),
                bias: DepthBiasState { constant: bias, ..Default::default() } };
            d.compile_render_pipeline(&RenderPipelineDescriptor {
                label: None, layout,
                vertex: VertexState { module, entry_point: Some("vs"), buffers: &[] },
                primitive: Default::default(), multisample: Default::default(), depth_stencil: Some(state),
                fragment: Some(FragmentState { module, entry_point: Some("fs"),
                    targets: &[Some(ColorTargetState::from(TextureFormat::Rgba8Unorm))] }),
            }, &executor).unwrap()
        };

        // 1. compile_render_pipeline compiles on the calling thread.
        let shader = module(&mut device);
        let start = Instant::now();
        let pending: Vec<_> = (0..256).map(|bias| compile(&mut device, shader, bias)).collect();
        let calls = start.elapsed();
        for job in pending { device.wait_render_pipeline(job).unwrap(); }
        println!("{provider:?} 1: calls {calls:?}, all pipelines after {:?}", start.elapsed());

        // 2. A pipeline that arrives after its module was destroyed is cached for good.
        device.destroy_shader_module(shader).unwrap();
        for early in [false, true] {
            for _ in 0..100 {
                let shader = module(&mut device);
                let job = compile(&mut device, shader, 0);
                if early { device.destroy_shader_module(shader).unwrap(); }
                let pipeline = device.wait_render_pipeline(job).unwrap();
                device.destroy_render_pipeline(pipeline).unwrap();
                if !early { device.destroy_shader_module(shader).unwrap(); }
            }
            println!("{provider:?} 2: module destroyed first: {early}, {} cached pipelines left",
                device.pipeline_cache_stats().entries);
        }

        // 3. The number of small reads that can be pending.
        let texture = device.create_texture(&TextureDescriptor {
            size: Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
            format: TextureFormat::R32Uint,
            usage: TextureUsages::COPY_SRC | TextureUsages::RENDER_ATTACHMENT, ..Default::default() }).unwrap();
        let texel = Extent3d { width: 1, height: 1, depth_or_array_layers: 1 };
        let mut reads = Vec::new();
        let error = (0..9000).find_map(|_| {
            match device.read_texture_async(TexelCopyTextureInfo::new(texture), texel) {
                Ok(read) => { reads.push(read); None }
                Err(error) => Some(error),
            }
        });
        println!("{provider:?} 3: {} reads pending, then {error:?}", reads.len());
    }
}
```
