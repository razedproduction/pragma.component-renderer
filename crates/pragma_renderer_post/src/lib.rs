//! Post-processing for the pragma renderer.
//!
//! **Status: M0, repository foundation.** Planned (roadmap M3, M5): HDR scene color resolved to the output by tonemapping, FXAA, bloom, and temporal techniques on history resources of the render graph. Every part is a render feature of `pragma_renderer_core` (`docs/architecture.md` §8).
//!
//! ```
//! // Built on the renderer core, whose version it shares (lockstep, DECISIONS.md #4).
//! use pragma_renderer_post::pragma_renderer_core::RenderError;
//! # let _ = std::marker::PhantomData::<RenderError>;
//! ```
#![forbid(unsafe_code)]

/// The renderer core this crate is built on.
pub use pragma_renderer_core;
