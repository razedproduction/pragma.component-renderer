//! 2D rendering for the pragma renderer.
//!
//! **Status: editor slice R2** (roadmap): the **UI path** (DECISIONS.md #35, #55) with its final
//! API — [`UiRenderer`], a render feature that draws indexed, textured triangle lists with a
//! scissor rectangle per batch after post-processing, at each surface's native resolution; fed by
//! [`UiCommands`] with texture pages (glyph atlases, images; partial updates) and retained
//! [`UiFrame`]s per surface layer. It is the format immediate-mode UI libraries emit, so a UI
//! renderer (pragma.component-ui) is a thin adapter.
//!
//! Planned (roadmap M4): sprites from textures and atlases, batching by texture and pipeline,
//! sorting layers, 2D cameras, composition of 2D over or under a 3D scene, 9-slice sprites and
//! MSDF text. Every part is a render feature of `pragma_renderer_core` (`docs/architecture.md`
//! §7).
//!
//! ```
//! // Built on the renderer core, whose version it shares (lockstep, DECISIONS.md #4).
//! use pragma_renderer_2d::pragma_renderer_core::RenderError;
//! # let _ = std::marker::PhantomData::<RenderError>;
//! ```
#![forbid(unsafe_code)]

use pragma_renderer_core::ShaderPackage;

#[cfg(test)]
#[path = "../../pragma_renderer_core/tests/support/spirv.rs"]
#[allow(
    clippy::arithmetic_side_effects,
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::panic
)]
mod spirv;

mod atlas;
mod camera;
mod layer;
mod scene;
mod sprite;
mod ui;

pub use atlas::SpriteAtlas;
pub use camera::{Camera2d, Camera2dId, CameraSize, PixelFit, PixelPerfect};
pub use layer::{Layer, LayerDesc, LayerSpace, SpriteOrder};
pub use scene::{Scene2d, Scene2dCommands};
pub use sprite::{
    Sprite, SpriteBlend, SpriteError, SpriteFilter, SpriteId, SpriteTransform, TexelRect,
    TextureAlpha, premultiply,
};

pub use ui::{
    UiBatch, UiCommand, UiCommands, UiError, UiFilter, UiFrame, UiRenderer, UiTexture,
    UiTextureDesc, UiTextureFormat, UiTextureId, UiVertex, ui_color,
};

/// The shader modules of the 2D path.
///
/// ```
/// let modules: Vec<_> = pragma_renderer_2d::SHADERS.modules().collect();
/// assert_eq!(modules, ["pragma::pixels", "pragma::sprite", "pragma::ui"]);
/// ```
pub static SHADERS: ShaderPackage = include!("../shaders/package.rs");

/// The renderer core this crate is built on.
pub use pragma_renderer_core;
