//! Effects for the pragma renderer.
//!
//! **Status: M0, repository foundation.** Planned (roadmap M6): effect assets as data (emitters of modules), GPU particle simulation in compute with indirect draws, engine-simulated particles, billboards, mesh particles, ribbons and trails, flipbooks, soft and lit particles, collisions with the depth buffer and the 2D occluder field, and distortion. Every part is a render feature of `pragma_renderer_core` (`docs/architecture.md` §8a).
//!
//! ```
//! // Built on the renderer core, whose version it shares (lockstep, DECISIONS.md #4).
//! use pragma_renderer_vfx::pragma_renderer_core::RenderError;
//! # let _ = std::marker::PhantomData::<RenderError>;
//! ```
#![forbid(unsafe_code)]

/// The renderer core this crate is built on.
pub use pragma_renderer_core;
