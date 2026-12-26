//! Post-processing for the pragma renderer: features that change the scene's color before the output pass.
//!
//! [`Upscale`] brings a scene that was drawn at a smaller resolution to the size of its view. Bloom and
//! temporal techniques are planned (roadmap M5). Every part is a render feature of
//! `pragma_renderer_core` (`docs/architecture.md` §8).
#![forbid(unsafe_code)]

/// The renderer core this crate is built on.
pub use pragma_renderer_core;

use pragma_renderer_core::ShaderPackage;

mod upscale;

pub use upscale::{Upscale, UpscaleSettings};

/// The compiled shaders of this crate.
///
/// ```
/// assert_eq!(pragma_renderer_post::SHADERS.modules().collect::<Vec<_>>(), ["pragma::upscale"]);
/// ```
pub static SHADERS: ShaderPackage = include!("../shaders/package.rs");
