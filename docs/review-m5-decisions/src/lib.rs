//! What the programs share: the software adapter, a frame loop and pictures as PPM files.
use std::error::Error;
use std::path::Path;

use pragma_renderer::core::{FrameInput, FrameReport, Renderer, SurfaceId};
use pragma_renderer::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer::pragma_rhi::{Adapter, Backends, Instance, InstanceDescriptor};

pub type Res<T> = Result<T, Box<dyn Error>>;

/// lavapipe, or another Vulkan adapter whose name contains `PRAGMA_ADAPTER`.
pub fn adapter() -> Res<(Instance, Adapter)> {
    let name = std::env::var("PRAGMA_ADAPTER").unwrap_or_else(|_| "llvmpipe".into());
    let instance = Instance::new(&InstanceDescriptor {
        backends: Backends::VULKAN,
        ..InstanceDescriptor::default()
    });
    let adapter = instance
        .try_adapters()?
        .into_iter()
        .find(|a| a.info().name.contains(&name))
        .ok_or("no such adapter")?;
    println!("adapter: {}", adapter.info().name);
    Ok((instance, adapter))
}

/// The time of the program, a pool, and the frames so far.
pub struct Loop {
    pub pool: ThreadPool,
    pub input: FrameInput,
}

impl Loop {
    pub fn new(workers: usize) -> Res<Self> {
        Ok(Self {
            pool: ThreadPool::new(PoolConfig::default().with_workers(workers))?,
            input: FrameInput::fixed(0, 1.0 / 60.0),
        })
    }

    pub fn frame(&mut self, renderer: &mut Renderer) -> Res<FrameReport> {
        let report = renderer.render(&self.pool, &self.input)?;
        self.input = self.input.next(1.0 / 60.0);
        Ok(report)
    }

    /// Some frames; prints each warning once and gives the last report.
    pub fn frames(&mut self, renderer: &mut Renderer, count: usize) -> Res<FrameReport> {
        let mut said: Vec<String> = Vec::new();
        let mut last = None;
        for _ in 0..count.max(1) {
            let report = self.frame(renderer)?;
            for warning in &report.warnings {
                let text = format!("{warning:?}");
                if !said.contains(&text) {
                    println!("  frame {}: warning {text}", report.frame);
                    said.push(text);
                }
            }
            last = Some(report);
        }
        last.ok_or_else(|| "no frame".into())
    }
}

/// `pictures/NAME.ppm`.
pub fn save(
    renderer: &mut Renderer,
    surface: SurfaceId,
    width: u32,
    height: u32,
    name: &str,
) -> Res<Vec<u8>> {
    let pixels = renderer.read_surface(surface)?;
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("pictures");
    std::fs::create_dir_all(&dir)?;
    let mut file = format!("P6\n{width} {height}\n255\n").into_bytes();
    file.extend(pixels.chunks(4).flat_map(|p| p.iter().take(3)));
    std::fs::write(dir.join(format!("{name}.ppm")), file)?;
    Ok(pixels)
}

/// The pixel at `x`, `y`.
pub fn pixel(pixels: &[u8], width: u32, x: u32, y: u32) -> [u8; 3] {
    let at = ((y * width + x) * 4) as usize;
    [pixels[at], pixels[at + 1], pixels[at + 2]]
}
