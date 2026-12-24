# RHI findings of stage S8c

For `pragma.component-rhi`, seen at `9deafd4` (stage S11). Nothing was changed there. The program
below depends on `pragma_rhi` alone (features `native` and `wgpu`) and runs from the root of this
repository, for the SPIR-V file it reads.

| # | Finding | Kind | Effect here |
|---|---|---|---|
| 1 | On native, each `compile_render_pipeline` **hashes the whole SPIR-V** of both its stages, several times, on the calling thread | performance | most of what is left of the 0.1 ms for each prewarmed pipeline |
| 2 | On native, the barriers of a pass are inside its measured time; wgpu has them before it | difference | a likely cause of the 0.007 ms that small passes show more than on wgpu |

## 1. A pipeline's key hashes SPIR-V

**Where.** `PipelineKey` (`pragma_rhi_vk/src/transfer/render.rs`) holds both `StageModule`s. A stage is an
`Arc<Entry>`, and `Entry` (`admit.rs`) derives `Hash` over `words: Vec<u32>`, the rewritten SPIR-V of the
entry point. `enter_render_pipeline` looks the key up in `pipeline_keys` and then inserts it, and a table
that grows hashes every key it holds again. So the cost grows with the size of the shader, not with
what differs between pipelines. `pragma_rhi` has a key of its own above this, `RenderKey`, which
uses the module's serial number and is cheap. The compute table is keyed by `StageModule` too.

**Evidence.** The program below starts 96 pipelines of the lit shader, five times, with nothing but the RHI.
Against a scratch copy of the RHI where `Entry` hashes only the length of `words` (`Eq` still compares
everything, so the result is the same), on lavapipe, two runs of five each:

| 96 calls | Range | Median |
|---|---|---|
| native, `9deafd4` | 1.19-4.88 ms | 2.69 ms |
| native, length only | 0.22-0.66 ms | 0.35 ms |

wgpu took 0.12-0.66 ms in the same program. These are CPU times, but of this machine: the
GTX 650's PC has to repeat them.

**Suggestion.** Hash and compare a stage by a number given when the module is admitted, or keep a digest made
once in `Entry`. Pointer equality of the `Arc` first makes the comparison cheap as well.

**The renderer's own part is fixed.** `frame_budget --scene pipelines` took a median of 6.5 ms for its 96 pipelines,
of which about 2.5 ms went into creating the shader module again: `init` had given it back, and with it went the last
use. The renderer now keeps a module while a registered pipeline waits for its prewarm: 3.9 ms
(8 alternating runs each: 5.1-8.1 against 3.7-5.9 ms). Creating a module validates and rewrites
SPIR-V, 2-4 ms for this shader, which has to happen once.

## 2. Barriers inside the measured pass

This is read from the code. lavapipe cannot settle it: its barriers cost nothing like a GPU's.

- `PassTimer::begin` (`pragma_rhi/src/backend/native_render.rs`) records `Command::Timestamp` **before** the pass.
- When the stream is recorded (`pragma_rhi_vk/src/transfer/dispatch.rs`), `Command::Timestamp` is one of the
  commands that do not call `recorder.sync()`. Barriers still pending from earlier commands are therefore
  written after the first query.
- `record_render_pass` (`transfer/render.rs`) then calls `prepare_sampled` and `prepare_attachments`, which move
  the images to their layouts, and `recorder.sync()`, and only then `cmd_begin_render_pass`. All of it is after
  the first query too.
- wgpu-core 30.0.2 (`src/command/render.rs`, end of the render pass) puts the barriers into a command buffer of
  their own that runs before the pass, whose first timestamp is written when the pass begins.
- The RHI's decision #80 says the same, and its S11 record names this as the likely cause without a proof: 0.021
  against 0.007 ms for the smallest pass on a GTX 650.

**To settle it** on a GPU: write the first timestamp after `recorder.sync()` in `record_render_pass`, and compare the
smallest passes. If the difference goes away, it was only a matter of what is measured, and the frame costs the same.

## Program

Output of one run at `9deafd4`:

```text
31 KiB of SPIR-V with every entry point
Native: create_shader_module 3.568435ms
Native: 96 calls 2.270082ms
Native: 96 calls 1.924543ms
Native: 96 calls 3.106068ms
Native: 96 calls 1.192532ms
Native: 96 calls 3.19872ms
Wgpu: create_shader_module 1.015954ms
Wgpu: 96 calls 340.109µs
Wgpu: 96 calls 151.718µs
Wgpu: 96 calls 155.198µs
Wgpu: 96 calls 125.665µs
Wgpu: 96 calls 136.366µs
```

```rust
use pragma_rhi::pragma_core::{jobs::*, tasks::*};
use pragma_rhi::*;
use std::time::Instant;

fn main() {
    let spirv: Vec<u32> = std::fs::read("crates/pragma_renderer_3d/shaders/compiled/pragma.lit.spv")
        .unwrap().chunks(4).map(|b| u32::from_le_bytes(b.try_into().unwrap())).collect();
    println!("{} KiB of SPIR-V with every entry point", spirv.len() / 256);
    for provider in [Provider::Native, Provider::Wgpu] {
        let instance = Instance::try_new(&InstanceDescriptor::default(), provider).unwrap();
        let adapter = instance.try_adapters().unwrap().remove(0);
        let mut device = adapter.request_device(&DeviceDescriptor::default()).unwrap();
        let pool = ThreadPool::new(PoolConfig::default().with_workers(2)).unwrap();
        let executor = Executor::new(&pool, AsyncConfig::default()).unwrap();
        // The bind groups of the lit shader: u uniform, s storage, t texture, f filter.
        let groups: Vec<_> = ["u", "u", "stf", "sss"].iter().map(|kinds| {
            let entries: Vec<_> = kinds.chars().zip(0..).map(|(kind, binding)| {
                let buffer = |ty| BindingType::Buffer { ty, has_dynamic_offset: false, min_binding_size: None };
                BindGroupLayoutEntry { binding, visibility: ShaderStages::VERTEX | ShaderStages::FRAGMENT, ty: match kind {
                    'u' => buffer(BufferBindingType::Uniform),
                    's' => buffer(BufferBindingType::Storage { read_only: true }),
                    't' => BindingType::Texture { sample_type: TextureSampleType::Float { filterable: true },
                        view_dimension: TextureViewDimension::D2, multisampled: false },
                    _ => BindingType::Sampler(SamplerBindingType::Filtering) } }
            }).collect();
            device.create_bind_group_layout(&BindGroupLayoutDescriptor { label: None, entries: &entries }).unwrap()
        }).collect();
        let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor { label: None, bind_group_layouts: &groups }).unwrap();
        let start = Instant::now();
        let module = device.create_shader_module(&ShaderModuleDescriptor {
            label: None, source: ShaderSource::SpirV(&spirv) }).unwrap();
        println!("{provider:?}: create_shader_module {:?}", start.elapsed());
        let attribute = |format, offset, shader_location| VertexAttribute { format, offset, shader_location };
        let attributes = [attribute(VertexFormat::Unorm16x4, 0, 0),
            attribute(VertexFormat::Snorm16x2, 8, 1), attribute(VertexFormat::Float16x2, 12, 2)];
        let mut jobs = Vec::new();
        for round in 0..5 {
            let start = Instant::now();
            for bias in 1..=96 {
                jobs.push(device.compile_render_pipeline(&RenderPipelineDescriptor {
                    label: None, layout,
                    vertex: VertexState { module, entry_point: Some("vs"), buffers: &[VertexBufferLayout {
                        array_stride: 20, step_mode: VertexStepMode::Vertex, attributes: &attributes }] },
                    primitive: Default::default(), multisample: Default::default(),
                    depth_stencil: Some(DepthStencilState { format: TextureFormat::Depth32Float,
                        depth_write_enabled: true, depth_compare: CompareFunction::Less, stencil: Default::default(),
                        bias: DepthBiasState { constant: round * 96 + bias, ..Default::default() } }),
                    fragment: Some(FragmentState { module, entry_point: Some("fs"),
                        targets: &[Some(ColorTargetState::from(TextureFormat::Rgba16Float))] }),
                }, &executor).unwrap());
            }
            println!("{provider:?}: 96 calls {:?}", start.elapsed());
        }
        for job in jobs { device.wait_render_pipeline(job).unwrap(); }
    }
}
```
