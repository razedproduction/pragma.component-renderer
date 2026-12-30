//! A fast, fault-tolerant, extensible 3D and 2D renderer for game engines and frameworks built
//! on [`pragma_core`](https://docs.rs/pragma_core) and [`pragma_rhi`](https://docs.rs/pragma_rhi).
//!
//! The render core (render graph, features, commands, assets, shaders, quality levels, recovery), the 3D scene
//! ([`d3`]: PBR materials, lamps in clusters, shadows, sky, reflections), 2D alone or with 3D ([`d2`]: sprites, text, tile
//! maps, lights with shadows, and the UI path), and what is done to the picture ([`post`]: exposure, bloom, smoothing). The
//! facade re-exports the renderer's crates behind features. `docs/architecture.md` in the repository describes the
//! design and `docs/roadmap.md` what is done and what comes next;
//! `examples/render_sim.rs` runs the whole frame headless, `examples/ui_path.rs` renders the UI
//! over the scene on a GPU and `examples/views_pick.rs` shows viewport panels on render textures
//! with picking and outlines.
//!
//! | Feature | Default | Crate | Module |
//! |---|---|---|---|
//! | — | always | `pragma_renderer_core`: render graph, features, frame loop, GPU data, assets | [`core`] |
//! | `3d` | ✅ | `pragma_renderer_3d`: scenes, culling, clustered forward+ PBR, shadows | `d3` |
//! | `2d` | ✅ | `pragma_renderer_2d`: the UI path, sprites, batching, layers, 2D cameras | `d2` |
//! | `post` | ✅ | `pragma_renderer_post`: bloom, anti-aliasing, scaling (tone curves are in the core) | `post` |
//! | `vfx` | ✅ | `pragma_renderer_vfx`: particles, trails, distortion | `vfx` |
//! | `native` | ✅ | `pragma_rhi`: the Vulkan provider, `Provider::Native`; without it only the null backend is there | [`pragma_rhi`] |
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
