//! 3D rendering for the pragma renderer.
//!
//! **Status: M0, repository foundation.** Planned (roadmap M3, M5): a persistent scene of mesh instances and lights with change tracking, views and cameras, parallel frustum culling, sort keys and instanced batching, a depth prepass, clustered forward+ light assignment in compute, metallic-roughness PBR materials, transparency, directional cascaded and spot shadows, image-based lighting. Every part is a render feature of `pragma_renderer_core` (`docs/architecture.md` §6).
//!
//! ```
//! // Built on the renderer core, whose version it shares (lockstep, DECISIONS.md #4).
//! use pragma_renderer_3d::pragma_renderer_core::RenderError;
//! # let _ = std::marker::PhantomData::<RenderError>;
//! ```
#![forbid(unsafe_code)]

/// The renderer core this crate is built on.
pub use pragma_renderer_core;
