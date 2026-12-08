//! The foundation of the pragma renderer.
//!
//! **Status: M0, repository foundation.** This crate holds the renderer's error type; the
//! design of everything below is in `docs/architecture.md` and lands milestone by milestone
//! (`docs/roadmap.md`).
//!
//! What this crate will own (roadmap M1–M2):
//!
//! - **The render graph**: passes declaring the virtual textures and buffers they read and write,
//!   compiled — once per graph shape — into a `pragma_rhi` `CommandGraph`, so passes record in
//!   parallel on the engine's `pragma_core` pool; transient resources reused across
//!   non-overlapping lifetimes; unused passes culled.
//! - **Render features**: the extension point. 3D, 2D and post-processing are features, and so
//!   is any advanced technique built later; features meet on typed blackboard slots
//!   (`SceneColor`, `SceneDepth`, …), not on each other.
//! - **The frame loop**: extract → prepare → visibility → graph → record → submit → present, with
//!   surface errors skipped and the device recovered after a loss.
//! - **GPU data, shaders, pipelines and assets**: per-frame uniform rings, a shared mesh pool, a
//!   WGSL preprocessor with permutations, a pipeline cache that never stalls a frame, and
//!   device-independent asset handles with fallbacks.
//!
//! The crate re-exports the [`pragma_rhi`] it is built with, which re-exports its `pragma_core`.
#![forbid(unsafe_code)]

mod error;

pub use error::RenderError;

/// The `pragma_rhi` this crate is built with; `pragma_rhi::pragma_core` is the matching
/// `pragma_core`. Naming them through this re-export keeps the versions equal.
///
/// ```
/// use pragma_renderer_core::pragma_rhi::{Backend, Instance, InstanceDescriptor};
///
/// let instance = Instance::new(&InstanceDescriptor::null());
/// assert!(instance.adapters().iter().any(|adapter| adapter.info().backend == Backend::Null));
/// ```
pub use pragma_rhi;
