//! 2D rendering for the pragma renderer.
//!
//! **Status: M0, repository foundation.** Planned (roadmap M4): sprites from textures and atlases, batching by texture and pipeline, sorting layers, 2D cameras, and composition of 2D over or under a 3D scene. Every part is a render feature of `pragma_renderer_core` (`docs/architecture.md` §7).
//!
//! ```
//! // Built on the renderer core, whose version it shares (lockstep, DECISIONS.md #4).
//! use pragma_renderer_2d::pragma_renderer_core::RenderError;
//! # let _ = std::marker::PhantomData::<RenderError>;
//! ```
#![forbid(unsafe_code)]

/// The renderer core this crate is built on.
pub use pragma_renderer_core;
