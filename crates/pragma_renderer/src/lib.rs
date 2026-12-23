//! A fast, fault-tolerant, extensible 3D and 2D renderer for game engines and frameworks built
//! on [`pragma_core`](https://docs.rs/pragma_core) and [`pragma_rhi`](https://docs.rs/pragma_rhi).
//!
//! **M1 render core and editor slices R1–R3 and E4.** The render core (renderer, render graph, features,
//! commands, assets, shaders, offscreen surfaces, views on render textures, the object-id target
//! and asynchronous picking), the 3D slice (scene, cameras, a directional light, a simple lit
//! material, the sky, debug lines and shapes, the infinite grid, selection outlines) and the UI
//! path (`d2::UiRenderer`: textured triangle lists with scissor rectangles after post) with their
//! final API; the facade re-exports the renderer's crates behind features. `docs/architecture.md`
//! in the repository describes the design and `docs/roadmap.md` the order it lands in;
//! `examples/render_sim.rs` runs the whole frame headless, `examples/ui_path.rs` renders the UI
//! over the scene on a GPU and `examples/views_pick.rs` shows viewport panels on render textures
//! with picking and outlines.
//!
//! | Feature | Default | Crate | Module |
//! |---|---|---|---|
//! | — | always | `pragma_renderer_core`: render graph, features, frame loop, GPU data, assets | [`core`] |
//! | `3d` | ✅ | `pragma_renderer_3d`: scenes, culling, clustered forward+ PBR, shadows | `d3` |
//! | `2d` | ✅ | `pragma_renderer_2d`: the UI path, sprites, batching, layers, 2D cameras | `d2` |
//! | `post` | ✅ | `pragma_renderer_post`: HDR resolve, tonemapping, anti-aliasing, bloom | `post` |
//! | `vfx` | ✅ | `pragma_renderer_vfx`: particles, trails, distortion | `vfx` |
//! | `native` | ✅ | `pragma_rhi`: the direct Vulkan provider, `Provider::Native` | [`pragma_rhi`] |
//! | `wgpu` | | `pragma_rhi`: the wgpu provider (Vulkan, D3D12), the reference until gate V6 | [`pragma_rhi`] |
//! | `hot-reload` | | `pragma_renderer_core`: replaces shaders at run time with a developer's `slangc` | [`core`] |
//!
//! ```
//! use pragma_renderer::RenderError;
//! use pragma_renderer::pragma_rhi::RhiError;
//!
//! let error = RenderError::from(RhiError::DeviceLost);
//! assert!(error.is_device_lost());
//! ```
#![forbid(unsafe_code)]

pub use pragma_renderer_core as core;
pub use pragma_renderer_core::{RenderError, pragma_math, pragma_rhi};

/// 3D rendering (`pragma_renderer_3d`).
#[cfg(feature = "3d")]
pub use pragma_renderer_3d as d3;

/// 2D rendering (`pragma_renderer_2d`).
#[cfg(feature = "2d")]
pub use pragma_renderer_2d as d2;

/// Post-processing (`pragma_renderer_post`).
#[cfg(feature = "post")]
pub use pragma_renderer_post as post;

/// Effects: particles, trails, distortion (`pragma_renderer_vfx`).
#[cfg(feature = "vfx")]
pub use pragma_renderer_vfx as vfx;
